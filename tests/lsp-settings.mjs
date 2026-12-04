#!/usr/bin/env node
/** Diagnostics settings: typeChecking off/warnings/errors and per-code ignore. */
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { LspClient, checker, positionOf } from "./lsp-client.mjs";

const { check, failures } = checker("");
const storage = fs.mkdtempSync(path.join(os.tmpdir(), "nlvm-settings-store-"));
const uri = "file:///tmp/nlvm-settings/TypeErr.nlvm";
const source = `package demo;
import com.nolimitscoaster.*;
public class TypeErr extends Script {
    double d = 1.0;
    void f() {
        int x = "s";
        if (1) { }
    }
}
`;
const codesOf = (p) => (p.diagnostics ?? []).map((d) => d.code);
const hasType = (p) => codesOf(p).includes("nlvm-type");
const hasCondition = (p) => codesOf(p).includes("nlvm-condition");
const hasTip = (p) => codesOf(p).includes("nlvm-prefer-32bit");

const client = new LspClient();
try {
  await client.initialize({
    initializationOptions: {
      storagePath: storage,
      typeChecking: "off",
      diagnosticsTips: false,
    },
  });
  client.notify("textDocument/didOpen", {
    textDocument: { uri, languageId: "nlvm", version: 1, text: source },
  });
  const first = await client.waitForNotificationMatching(
    "textDocument/publishDiagnostics",
    (p) => p.uri === uri,
  );
  check("typeChecking off suppresses checker errors", !hasType(first) && !hasCondition(first), JSON.stringify(codesOf(first)));
  check("tips off suppresses hints", !hasTip(first), JSON.stringify(codesOf(first)));

  client.notify("workspace/didChangeConfiguration", {
    settings: { nl2: { diagnostics: { typeChecking: "warnings", tips: true } } },
  });
  const warnings = await client.waitForNotificationMatching(
    "textDocument/publishDiagnostics",
    (p) => p.uri === uri && hasType(p),
  );
  const typeDiag = (warnings.diagnostics ?? []).find((d) => d.code === "nlvm-type");
  check("warnings mode publishes checker errors", Boolean(typeDiag), JSON.stringify(codesOf(warnings)));
  check("warnings mode downgrades severity", typeDiag?.severity === 2, String(typeDiag?.severity));
  check("tips re-enabled", hasTip(warnings), JSON.stringify(codesOf(warnings)));

  client.notify("workspace/didChangeConfiguration", {
    settings: { nl2: { diagnostics: { ignore: ["nlvm-type"] } } },
  });
  const ignored = await client.waitForNotificationMatching(
    "textDocument/publishDiagnostics",
    (p) => p.uri === uri && hasCondition(p) && !hasType(p),
  );
  check("ignored code disappears", !hasType(ignored), JSON.stringify(codesOf(ignored)));
  check("other codes remain", hasCondition(ignored), JSON.stringify(codesOf(ignored)));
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
console.log("\nAll settings checks passed.");
