#!/usr/bin/env node
/** Native filesystem watching: create/delete .nlvm files without a client. */
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { pathToFileURL } from "node:url";
import { LspClient, checker } from "./lsp-client.mjs";

const { check, failures } = checker("");
const storage = fs.mkdtempSync(path.join(os.tmpdir(), "nlvm-watch-store-"));
const workspace = fs.mkdtempSync(path.join(os.tmpdir(), "nlvm-watch-ws-"));

async function waitFor(client, predicate, timeout = 6000) {
  const deadline = Date.now() + timeout;
  while (Date.now() < deadline) {
    const symbols = await client.request("workspace/symbol", { query: "Watched" });
    if (predicate(symbols ?? [])) return true;
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
  return false;
}

const client = new LspClient();
try {
  const rootUri = pathToFileURL(workspace).toString();
  await client.initialize({
    rootUri,
    workspaceFolders: [{ uri: rootUri, name: "watch" }],
    initializationOptions: { storagePath: storage },
  });

  const file = path.join(workspace, "Watched.nlvm");
  fs.writeFileSync(file, "package w;\npublic class Watched { public int value; }\n");
  check("new file indexed by the watcher", await waitFor(client, (s) => s.some((x) => x.name === "Watched")));

  fs.rmSync(file);
  check("deleted file removed by the watcher", await waitFor(client, (s) => !s.some((x) => x.name === "Watched")));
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
console.log("\nAll file-watching checks passed.");
