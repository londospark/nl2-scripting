#!/usr/bin/env node
/** Works with a client that advertises no optional capabilities. */
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { LspClient, checker, itemLabels, positionOf } from "./lsp-client.mjs";

const { check, failures } = checker("");
const storage = fs.mkdtempSync(path.join(os.tmpdir(), "nlvm-min-store-"));
const uri = "file:///tmp/nlvm-minimal/Min.nlvm";
const source = `package min;
import com.nolimitscoaster.*;
public class Min extends Script {
    private SceneObject obj;
    public bool onInit() {
        obj.
        boolean b = true;
        return true;
    }
}
`;
const client = new LspClient();
try {
  // Deliberately empty capabilities: no snippets, markdown, nested symbols or
  // workspace-edit resource operations.
  const result = await client.request("initialize", {
    processId: process.pid,
    rootUri: null,
    workspaceFolders: null,
    capabilities: {},
    initializationOptions: { storagePath: storage },
  });
  client.notify("initialized", {});
  check("server starts for a minimal client", Boolean(result?.capabilities?.completionProvider));

  client.notify("textDocument/didOpen", {
    textDocument: { uri, languageId: "nlvm", version: 1, text: source },
  });
  const diagnostics = await client.waitForNotification("textDocument/publishDiagnostics");

  const pos = positionOf(source, "obj.\n");
  const labels = itemLabels(
    await client.request("textDocument/completion", {
      textDocument: { uri },
      position: { line: pos.line, character: pos.character + 4 },
    }),
  );
  check("completion without client capabilities", labels.includes("setTranslation"));

  const hoverAt = positionOf(source, "onInit");
  const hover = await client.request("textDocument/hover", {
    textDocument: { uri },
    position: { line: hoverAt.line, character: hoverAt.character + 2 },
  });
  check("hover without markdown support", Boolean(hover));

  const sig = await client.request("textDocument/signatureHelp", {
    textDocument: { uri },
    position: (() => { const p = positionOf(source, "onInit()"); return { line: p.line, character: p.character + "onInit(".length }; })(),
  });
  check("signature help without client capabilities", sig === null || Array.isArray(sig?.signatures));

  const symbols = await client.request("textDocument/documentSymbol", { textDocument: { uri } });
  check("nested symbols still returned", (symbols ?? [])[0]?.name === "Min");

  const folds = await client.request("textDocument/foldingRange", { textDocument: { uri } });
  check("folding ranges returned", (folds ?? []).length >= 1);

  const boolDiag = (diagnostics.diagnostics ?? []).find((d) => d.code === "nlvm-bool");
  const actions = await client.request("textDocument/codeAction", {
    textDocument: { uri },
    range: boolDiag.range,
    context: { diagnostics: [boolDiag] },
  });
  check("code actions without resource-operation support", (actions ?? []).length >= 1);

  const refs = await client.request("textDocument/references", {
    textDocument: { uri },
    position: positionOf(source, "obj;"),
    context: { includeDeclaration: true },
  });
  check("references without client capabilities", Array.isArray(refs));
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
console.log("\nAll minimal-client checks passed.");
