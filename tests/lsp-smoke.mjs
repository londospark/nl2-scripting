#!/usr/bin/env node
/**
 * End-to-end smoke test: speaks LSP over stdio to the Rust server and checks
 * the core features. Run `npm test` after `cargo build --release`.
 */
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { LspClient, checker, itemLabels, positionOf } from "./lsp-client.mjs";

const { check, failures } = checker("");
const storage = fs.mkdtempSync(path.join(os.tmpdir(), "nlvm-smoke-"));

const source = `package test;

import com.nolimitscoaster.*;

public class MyScript extends Script {
    private int counter = 0;
    private SceneObject obj;

    public bool onInit() {
        Coaster c = sim.getCoasterAt(0);
        Train t = c.getTrainAt(0);
        obj = sim.getSceneObjectForEntityId(0);
        obj.
        boolean flag = true;
        return true;
    }
}
`;

const client = new LspClient();

try {
  const init = await client.initialize({ initializationOptions: { storagePath: storage } });
  check("initialize returns capabilities", Boolean(init?.capabilities?.completionProvider));
  check("semantic tokens advertised", Boolean(init?.capabilities?.semanticTokensProvider));

  const uri = "file:///tmp/nlvm-smoke/MyScript.nlvm";
  client.notify("textDocument/didOpen", {
    textDocument: { uri, languageId: "nlvm", version: 1, text: source },
  });

  const diagnostics = await client.waitForNotification("textDocument/publishDiagnostics");
  check("diagnostic for 'boolean'", (diagnostics.diagnostics ?? []).some((d) => /bool/.test(d.message)));
  check(
    "no brace diagnostic",
    !(diagnostics.diagnostics ?? []).some((d) => /brace|Unclosed|Unmatched/.test(d.message)),
  );

  const objPos = positionOf(source, "obj.\n        boolean");
  const objDot = { line: objPos.line, character: objPos.character + 4 };
  const objCompletion = await client.request("textDocument/completion", {
    textDocument: { uri },
    position: objDot,
    context: { triggerKind: 2, triggerCharacter: "." },
  });
  const objLabels = itemLabels(objCompletion);
  check("SceneObject completion (setTranslation)", objLabels.includes("setTranslation"), objLabels.slice(0, 8).join(", "));
  check("SceneObject completion (getElementAt)", objLabels.includes("getElementAt"));
  check("instance access excludes static-only", !objLabels.includes("getTypeName"));

  const simPos = positionOf(source, "sim.");
  const simDot = { line: simPos.line, character: simPos.character + 4 };
  const simLabels = itemLabels(
    await client.request("textDocument/completion", { textDocument: { uri }, position: simDot }),
  );
  check("Simulator completion (getCoaster)", simLabels.includes("getCoaster"));

  const chained = source.replace("obj.\n", "sim.getCoasterAt(0).\n");
  client.notify("textDocument/didChange", {
    textDocument: { uri, version: 2 },
    contentChanges: [{ text: chained }],
  });
  const chainPos = positionOf(chained, "sim.getCoasterAt(0).");
  const chainDot = {
    line: chainPos.line,
    character: chainPos.character + "sim.getCoasterAt(0)".length + 1,
  };
  const chainLabels = itemLabels(
    await client.request("textDocument/completion", { textDocument: { uri }, position: chainDot }),
  );
  check("chained completion Coaster.getTrainAt", chainLabels.includes("getTrainAt"), chainLabels.slice(0, 8).join(", "));

  client.notify("textDocument/didChange", {
    textDocument: { uri, version: 3 },
    contentChanges: [{ text: source }],
  });

  const hoverPos = positionOf(source, "getCoaster");
  const hover = await client.request("textDocument/hover", {
    textDocument: { uri },
    position: { line: hoverPos.line, character: hoverPos.character + 2 },
  });
  const hoverText = JSON.stringify(hover?.contents ?? "");
  check("hover shows getCoaster docs", /getCoaster/.test(hoverText) && /Coaster/.test(hoverText));

  const sigText = source.replace("c.getTrainAt(0)", "c.getTrainAt()");
  client.notify("textDocument/didChange", {
    textDocument: { uri, version: 4 },
    contentChanges: [{ text: sigText }],
  });
  const sigPos = positionOf(sigText, "c.getTrainAt(");
  const sig = await client.request("textDocument/signatureHelp", {
    textDocument: { uri },
    position: { line: sigPos.line, character: sigPos.character + "c.getTrainAt(".length },
  });
  check("signature help for getTrainAt(int)", /getTrainAt\(int/.test(sig?.signatures?.[0]?.label ?? ""));

  const defPos = positionOf(sigText, "private SceneObject");
  const def = await client.request("textDocument/definition", {
    textDocument: { uri },
    position: { line: defPos.line, character: defPos.character + "private Scene".length },
  });
  const defUri = Array.isArray(def) ? def[0]?.uri : def?.uri;
  check("definition jumps to API stub", Boolean(defUri && defUri.includes("api-stubs")), String(defUri));
  if (defUri && defUri.includes("api-stubs")) {
    const file = decodeURIComponent(defUri.replace("file://", ""));
    const text = fs.readFileSync(file, "utf8");
    check("stub contains SceneObject docs", /class SceneObject/.test(text));
    check("stub has package declaration", /package com\.nolimitscoaster;/.test(text));
  }

  const symbols = await client.request("textDocument/documentSymbol", { textDocument: { uri } });
  const classSymbol = (symbols ?? [])[0];
  check("document symbols include class", classSymbol?.name === "MyScript");
  check("document symbols include methods", (classSymbol?.children ?? []).some((c) => c.name === "onInit"));

  const wsSymbols = await client.request("workspace/symbol", { query: "SceneObject" });
  check("workspace symbol finds SceneObject", (wsSymbols ?? []).some((s) => s.name === "SceneObject"));

  const tokens = await client.request("textDocument/semanticTokens/full", { textDocument: { uri } });
  check("semantic tokens returned", (tokens?.data ?? []).length > 0 && tokens.data.length % 5 === 0);
} catch (error) {
  console.error(error);
  console.error(client.stderr.slice(-2000));
  failures.push("exception");
} finally {
  await client.stop();
}

if (failures.length) {
  console.error(`\n${failures.length} check(s) failed: ${failures.join(", ")}`);
  process.exit(1);
}
console.log("\nAll smoke checks passed.");
