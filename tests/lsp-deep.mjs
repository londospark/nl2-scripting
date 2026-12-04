#!/usr/bin/env node
/**
 * Deep integration tests: workspace indexing, cross-file navigation,
 * incremental sync, CRLF, hostile input and request stress.
 */
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { pathToFileURL } from "node:url";
import { LspClient, checker, itemLabels, positionOf } from "./lsp-client.mjs";

const { check, failures } = checker("");
const storage = fs.mkdtempSync(path.join(os.tmpdir(), "nlvm-deep-store-"));
const workspace = fs.mkdtempSync(path.join(os.tmpdir(), "nlvm-deep-ws-"));

const helperSource = `package demo;

public class Helper {
    public int value;
    public int add(int a, int b) { return a + b; }
    public void reset() { value = 0; }
}
`;

const mainSource = `package demo;

import com.nolimitscoaster.*;

public class Main extends Script {
    private Helper helper = new Helper();

    public bool onInit() {
        helper.
        helper.add(1, 2);
        return true;
    }
}
`;

fs.writeFileSync(path.join(workspace, "Helper.nlvm"), helperSource);
fs.writeFileSync(path.join(workspace, "Main.nlvm"), mainSource);

const helperUri = pathToFileURL(path.join(workspace, "Helper.nlvm")).toString();
const mainUri = pathToFileURL(path.join(workspace, "Main.nlvm")).toString();

const client = new LspClient();

try {
  const rootUri = pathToFileURL(workspace).toString();
  const init = await client.initialize({
    rootUri,
    workspaceFolders: [{ uri: rootUri, name: "demo" }],
    initializationOptions: { storagePath: storage },
  });
  check("initialize ok", Boolean(init?.capabilities));

  client.notify("textDocument/didOpen", {
    textDocument: { uri: mainUri, languageId: "nlvm", version: 1, text: mainSource },
  });

  // Workspace indexing: Helper was never opened, only indexed from disk.
  const dot = positionOf(mainSource, "helper.\n");
  const afterDot = { line: dot.line, character: dot.character + "helper.".length };
  const completion = itemLabels(
    await client.request("textDocument/completion", { textDocument: { uri: mainUri }, position: afterDot }),
  );
  check("cross-file completion finds Helper.add", completion.includes("add"), completion.slice(0, 10).join(", "));
  check("cross-file completion finds Helper.value", completion.includes("value"));
  check("cross-file completion finds Helper.reset", completion.includes("reset"));

  // Definition of the type and of a member both target Helper.nlvm.
  const typePos = positionOf(mainSource, "private Helper");
  const typeDef = await client.request("textDocument/definition", {
    textDocument: { uri: mainUri },
    position: { line: typePos.line, character: typePos.character + "private Help".length },
  });
  check(
    "definition of workspace type",
    (Array.isArray(typeDef) ? typeDef[0]?.uri : typeDef?.uri) === helperUri,
    JSON.stringify(typeDef),
  );

  const addPos = positionOf(mainSource, "helper.add");
  const addDef = await client.request("textDocument/definition", {
    textDocument: { uri: mainUri },
    position: { line: addPos.line, character: addPos.character + "helper.ad".length },
  });
  check(
    "definition of workspace member",
    (Array.isArray(addDef) ? addDef[0]?.uri : addDef?.uri) === helperUri,
    JSON.stringify(addDef),
  );

  const hover = await client.request("textDocument/hover", {
    textDocument: { uri: mainUri },
    position: { line: addPos.line, character: addPos.character + "helper.ad".length },
  });
  const hoverText = JSON.stringify(hover?.contents ?? "");
  check("hover on cross-file member", /add/.test(hoverText));

  // Signature help in a cross-file call.
  const callable = mainSource.replace("        helper.\n", "        helper.add(1, \n");
  client.notify("textDocument/didChange", {
    textDocument: { uri: mainUri, version: 2 },
    contentChanges: [{ text: callable }],
  });
  const sigPos = positionOf(callable, "helper.add(1, ");
  const sig = await client.request("textDocument/signatureHelp", {
    textDocument: { uri: mainUri },
    position: { line: sigPos.line, character: sigPos.character + "helper.add(1, ".length },
  });
  check("cross-file signature help", /add\(int a, int b\)/.test(sig?.signatures?.[0]?.label ?? ""), sig?.signatures?.[0]?.label);
  check("active parameter is second", sig?.activeParameter === 1, String(sig?.activeParameter));

  // Incremental sync: insert a field via a ranged edit, then complete it.
  client.notify("textDocument/didChange", {
    textDocument: { uri: mainUri, version: 3 },
    contentChanges: [{ text: mainSource }],
  });
  const insertAt = positionOf(mainSource, "import com.nolimitscoaster.*;");
  const lineText = mainSource.split("\n")[insertAt.line];
  client.notify("textDocument/didChange", {
    textDocument: { uri: mainUri, version: 4 },
    contentChanges: [
      {
        range: {
          start: { line: insertAt.line, character: lineText.length },
          end: { line: insertAt.line, character: lineText.length },
        },
        text: "\n// inserted by test",
      },
    ],
  });
  const afterInsert = await client.request("textDocument/documentSymbol", {
    textDocument: { uri: mainUri },
  });
  check("incremental edit keeps symbols valid", (afterInsert ?? [])[0]?.name === "Main");

  // Diagnostics update on change.
  client.notify("textDocument/didChange", {
    textDocument: { uri: mainUri, version: 5 },
    contentChanges: [{ text: mainSource.replace("public bool onInit", "public boolean onInit") }],
  });
  const diag = await client.waitForNotificationMatching(
    "textDocument/publishDiagnostics",
    (p) => p.uri === mainUri && (p.diagnostics ?? []).some((d) => /bool/.test(d.message)),
  );
  check("didChange republishes diagnostics", (diag.diagnostics ?? []).some((d) => /bool/.test(d.message)));

  // CRLF document.
  const crlf = "package demo;\r\nimport com.nolimitscoaster.*;\r\npublic class Crlf extends Script {\r\n    private SceneObject obj;\r\n    public bool onInit() {\r\n        obj.\r\n        return true;\r\n    }\r\n}\r\n";
  const crlfUri = pathToFileURL(path.join(workspace, "Crlf.nlvm")).toString();
  client.notify("textDocument/didOpen", {
    textDocument: { uri: crlfUri, languageId: "nlvm", version: 1, text: crlf },
  });
  const crlfDot = positionOf(crlf, "obj.\r\n");
  const crlfLabels = itemLabels(
    await client.request("textDocument/completion", {
      textDocument: { uri: crlfUri },
      position: { line: crlfDot.line, character: crlfDot.character + 4 },
    }),
  );
  check("CRLF document completion", crlfLabels.includes("setTranslation"), crlfLabels.slice(0, 6).join(", "));

  // Hostile documents must not error the server.
  const hostile = [
    "",
    "{{{",
    "class",
    "class X {",
    "/*",
    "\"",
    "class 日本語 { bool ñ; }",
    "class X { void f() { obj. } }",
    "class X { void f( { } } }",
  ];
  let hostileOk = true;
  for (let i = 0; i < hostile.length; i++) {
    const uri = pathToFileURL(path.join(workspace, `Hostile${i}.nlvm`)).toString();
    client.notify("textDocument/didOpen", {
      textDocument: { uri, languageId: "nlvm", version: 1, text: hostile[i] },
    });
    for (const offset of [0, 1, 3, 7, 12]) {
      const position = { line: 0, character: offset };
      try {
        await client.request("textDocument/completion", { textDocument: { uri }, position });
        await client.request("textDocument/hover", { textDocument: { uri }, position });
        await client.request("textDocument/signatureHelp", { textDocument: { uri }, position });
        await client.request("textDocument/definition", { textDocument: { uri }, position });
        await client.request("textDocument/semanticTokens/full", { textDocument: { uri } });
      } catch (error) {
        hostileOk = false;
        console.error(`hostile[${i}] @${offset}: ${error}`);
      }
    }
  }
  check("hostile documents never error", hostileOk);

  // Stress: many sequential requests.
  client.notify("textDocument/didChange", {
    textDocument: { uri: mainUri, version: 6 },
    contentChanges: [{ text: mainSource }],
  });
  const stressDot = positionOf(mainSource, "helper.\n");
  let stressOk = 0;
  const started = performance.now();
  for (let i = 0; i < 200; i++) {
    const labels = itemLabels(
      await client.request("textDocument/completion", {
        textDocument: { uri: mainUri },
        position: { line: stressDot.line, character: stressDot.character + "helper.".length },
      }),
    );
    if (labels.includes("add")) stressOk++;
  }
  const elapsed = performance.now() - started;
  check("200 completions succeed", stressOk === 200, `${stressOk}/200`);
  console.log(`       stress: ${elapsed.toFixed(1)} ms total, ${(elapsed / 200).toFixed(2)} ms/request`);

  // Workspace symbol and semantic tokens on a workspace file.
  const wsSymbols = await client.request("workspace/symbol", { query: "Helper" });
  check("workspace symbol finds workspace class", (wsSymbols ?? []).some((s) => s.name === "Helper"));
  const tokens = await client.request("textDocument/semanticTokens/full", { textDocument: { uri: mainUri } });
  check("semantic tokens well formed", (tokens?.data ?? []).length % 5 === 0 && tokens.data.length > 0);
} catch (error) {
  console.error(error);
  console.error(client.stderr.slice(-3000));
  failures.push("exception");
} finally {
  await client.stop();
}

if (failures.length) {
  console.error(`\n${failures.length} check(s) failed: ${failures.join(", ")}`);
  process.exit(1);
}
console.log("\nAll deep checks passed.");
