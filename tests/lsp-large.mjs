#!/usr/bin/env node
/** Large-workspace indexing and request latency. */
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { pathToFileURL } from "node:url";
import { LspClient, checker, itemLabels, positionOf } from "./lsp-client.mjs";

const { check, failures } = checker("");
const storage = fs.mkdtempSync(path.join(os.tmpdir(), "nlvm-large-store-"));
const workspace = fs.mkdtempSync(path.join(os.tmpdir(), "nlvm-large-ws-"));

const COUNT = 250;
for (let i = 0; i < COUNT; i++) {
  fs.writeFileSync(
    path.join(workspace, `C${i}.nlvm`),
    `package big;\npublic class C${i} {\n    public int v${i};\n}\n`,
  );
}
const mainSource = `package big;
import com.nolimitscoaster.*;
public class Main extends Script {
    private C0 a = new C0();
    public bool onInit() {
        a.
        return true;
    }
}
`;
fs.writeFileSync(path.join(workspace, "Main.nlvm"), mainSource);
const mainUri = pathToFileURL(path.join(workspace, "Main.nlvm")).toString();

const client = new LspClient();
try {
  const rootUri = pathToFileURL(workspace).toString();
  const started = performance.now();
  const init = await client.initialize({
    rootUri,
    workspaceFolders: [{ uri: rootUri, name: "big" }],
    initializationOptions: { storagePath: storage },
  });
  const initMs = performance.now() - started;
  check("initialize over large workspace", Boolean(init?.capabilities), `${initMs.toFixed(0)} ms`);
  check("indexing under 20s", initMs < 20000, `${initMs.toFixed(0)} ms`);

  client.notify("textDocument/didOpen", {
    textDocument: { uri: mainUri, languageId: "nlvm", version: 1, text: mainSource },
  });
  const dot = positionOf(mainSource, "a.\n");
  const t1 = performance.now();
  const labels = itemLabels(
    await client.request("textDocument/completion", {
      textDocument: { uri: mainUri },
      position: { line: dot.line, character: dot.character + 2 },
    }),
  );
  const completionMs = performance.now() - t1;
  check("cross-workspace completion finds v0", labels.includes("v0"), labels.slice(0, 6).join(", "));
  check("completion under 2s", completionMs < 2000, `${completionMs.toFixed(1)} ms`);

  const refsStart = performance.now();
  const refs = await client.request("textDocument/references", {
    textDocument: { uri: mainUri },
    position: (() => { const p = positionOf(mainSource, "private C0"); return { line: p.line, character: p.character + "private ".length }; })(),
    context: { includeDeclaration: true },
  });
  const refsMs = performance.now() - refsStart;
  check("references over large workspace", (refs ?? []).length >= 2, `${refsMs.toFixed(0)} ms`);
  check("references under 5s", refsMs < 5000, `${refsMs.toFixed(0)} ms`);

  console.log(
    `       files ${COUNT + 1}, init ${initMs.toFixed(0)} ms, completion ${completionMs.toFixed(1)} ms, references ${refsMs.toFixed(0)} ms`,
  );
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
console.log("\nAll large-workspace checks passed.");
