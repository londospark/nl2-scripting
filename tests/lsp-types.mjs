#!/usr/bin/env node
/** Type checking, override-aware rename, and the new automatic fixes. */
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { pathToFileURL } from "node:url";
import { LspClient, checker, positionOf } from "./lsp-client.mjs";

const { check, failures } = checker("");
const storage = fs.mkdtempSync(path.join(os.tmpdir(), "nlvm-types-store-"));
const workspace = fs.mkdtempSync(path.join(os.tmpdir(), "nlvm-types-ws-"));

const files = {
  "Base.nlvm": `package demo;
public class Base {
    public void ping() { }
    public void ping(int x) { }
}
`,
  "Derived.nlvm": `package demo;
public class Derived extends Base {
    public void ping() { }
}
`,
  "Caller.nlvm": `package demo;
public class Caller {
    void f(Base b, Derived d) { b.ping(); d.ping(); b.ping(1); }
}
`,
  "TypeErr.nlvm": `package demo;
import com.nolimitscoaster.*;
public class TypeErr extends Script {
    Missing missing;
    void f() {
        int x = "s";
        sim.getCoasterAt("x");
        sim.getCoasterAt();
        if (1) { }
    }
}
`,
  "BadIface.nlvm": `package demo;
import com.nolimitscoaster.*;
public class BadIface implements FrameListener { }
`,
  "Abstract.nlvm": `package demo;
import com.nolimitscoaster.*;
public class Abstract {
    void f() { FrameListener l = new FrameListener(); }
}
`,
  "AccessA.nlvm": `package demo;
public class AccessA { private int secret; }
`,
  "AccessB.nlvm": `package demo;
public class AccessB { void f(AccessA a) { int x = a.secret; } }
`,
  "Switch.nlvm": `package demo;
public class Switch {
    void f(int i) {
        int x = 0;
        if (i == 0) { x = 1; } else if (i == 1) { x = 2; } else { x = 3; }
    }
}
`,
  "Width.nlvm": `package demo;
public class Width {
    double d = 1.0;
    long l = 1L;
}
`,
  "Suppress.nlvm": `package demo;
import nlvm.math3d.*;
public class Suppress {
    void f() { for (int i = 0; i < 2; i++) { Vector3f v = new Vector3f(); } }
}
`,
};

const uris = {};
for (const [name, text] of Object.entries(files)) {
  fs.writeFileSync(path.join(workspace, name), text);
  uris[name] = pathToFileURL(path.join(workspace, name)).toString();
}

const client = new LspClient();
const at = (name, needle, extra = 0) => {
  const p = positionOf(files[name], needle);
  return { line: p.line, character: p.character + extra };
};
const codesOf = (diagnostics) => (diagnostics ?? []).map((d) => d.code);

async function open(name) {
  client.notify("textDocument/didOpen", {
    textDocument: {
      uri: uris[name],
      languageId: "nlvm",
      version: 1,
      text: files[name],
    },
  });
  return client.waitForNotificationMatching(
    "textDocument/publishDiagnostics",
    (p) => p.uri === uris[name],
  );
}

try {
  const rootUri = pathToFileURL(workspace).toString();
  await client.initialize({
    rootUri,
    workspaceFolders: [{ uri: rootUri, name: "demo" }],
    initializationOptions: { storagePath: storage },
  });

  const typeDiag = await open("TypeErr.nlvm");
  const typeCodes = codesOf(typeDiag.diagnostics);
  check("type mismatch diagnosed", typeCodes.includes("nlvm-type"), JSON.stringify(typeCodes));
  check("wrong argument type diagnosed", typeCodes.includes("nlvm-call"), JSON.stringify(typeCodes));
  check("non-bool condition diagnosed", typeCodes.includes("nlvm-condition"), JSON.stringify(typeCodes));
  check("unknown type diagnosed", typeCodes.includes("nlvm-type"), JSON.stringify(typeCodes));

  const ifaceDiag = await open("BadIface.nlvm");
  check(
    "missing interface method diagnosed",
    codesOf(ifaceDiag.diagnostics).includes("nlvm-interface"),
    JSON.stringify(codesOf(ifaceDiag.diagnostics)),
  );

  const abstractDiag = await open("Abstract.nlvm");
  check(
    "abstract instantiation diagnosed",
    codesOf(abstractDiag.diagnostics).includes("nlvm-abstract"),
    JSON.stringify(codesOf(abstractDiag.diagnostics)),
  );

  await open("AccessA.nlvm");
  const accessDiag = await open("AccessB.nlvm");
  check(
    "private access diagnosed",
    codesOf(accessDiag.diagnostics).includes("nlvm-access"),
    JSON.stringify(codesOf(accessDiag.diagnostics)),
  );

  // Override-aware rename across files.
  await open("Base.nlvm");
  await open("Derived.nlvm");
  await open("Caller.nlvm");
  const rename = await client.request("textDocument/rename", {
    textDocument: { uri: uris["Base.nlvm"] },
    position: at("Base.nlvm", "public void ping()", "public void ".length + 1),
    newName: "pong",
  });
  const changes = rename?.changes ?? {};
  const baseCount = changes[uris["Base.nlvm"]]?.length ?? 0;
  const derivedCount = changes[uris["Derived.nlvm"]]?.length ?? 0;
  const callerCount = changes[uris["Caller.nlvm"]]?.length ?? 0;
  check("rename leaves the int overload alone", baseCount === 1, String(baseCount));
  check("rename updates the override", derivedCount === 1, String(derivedCount));
  check("rename updates both call sites", callerCount === 2, String(callerCount));

  // Switch conversion.
  const switchDiag = await open("Switch.nlvm");
  const switchDiagnostic = (switchDiag.diagnostics ?? []).find((d) => d.code === "nlvm-switch");
  check("switch hint present", Boolean(switchDiagnostic), JSON.stringify(codesOf(switchDiag.diagnostics)));
  const switchActions = await client.request("textDocument/codeAction", {
    textDocument: { uri: uris["Switch.nlvm"] },
    range: switchDiagnostic.range,
    context: { diagnostics: [switchDiagnostic] },
  });
  const switchFix = (switchActions ?? []).find((a) => a.title === "Convert to switch");
  const switchText = switchFix?.edit?.changes?.[uris["Switch.nlvm"]]?.[0]?.newText ?? "";
  check("switch fix generates a switch", switchText.includes("switch (i)"), switchText);
  check("switch fix has cases and default", switchText.includes("case 0:") && switchText.includes("default:"), switchText);
  check("switch fix keeps breaks", switchText.includes("break;"), switchText);

  // 32-bit width change with literal adjustment.
  const widthDiag = await open("Width.nlvm");
  const widthActions = await client.request("textDocument/codeAction", {
    textDocument: { uri: uris["Width.nlvm"] },
    range: { start: { line: 0, character: 0 }, end: { line: 99, character: 0 } },
    context: { diagnostics: widthDiag.diagnostics ?? [] },
  });
  const floatFix = (widthActions ?? []).find((a) => a.title === "Change to 'float'");
  const floatEdits = floatFix?.edit?.changes?.[uris["Width.nlvm"]] ?? [];
  check("float fix changes the type", floatEdits.some((e) => e.newText === "float"), JSON.stringify(floatEdits));
  check("float fix adjusts the literal", floatEdits.some((e) => e.newText === "1.0f"), JSON.stringify(floatEdits));
  const intFix = (widthActions ?? []).find((a) => a.title === "Change to 'int'");
  const intEdits = intFix?.edit?.changes?.[uris["Width.nlvm"]] ?? [];
  check("int fix changes the type", intEdits.some((e) => e.newText === "int"), JSON.stringify(intEdits));
  check("int fix strips the L suffix", intEdits.some((e) => e.newText === "1"), JSON.stringify(intEdits));

  // Suppress hint fix, then apply it and confirm the hint is gone.
  const suppressDiag = await open("Suppress.nlvm");
  const loopDiag = (suppressDiag.diagnostics ?? []).find((d) => d.code === "nlvm-new-in-loop");
  check("new-in-loop hint present", Boolean(loopDiag), JSON.stringify(codesOf(suppressDiag.diagnostics)));
  const suppressActions = await client.request("textDocument/codeAction", {
    textDocument: { uri: uris["Suppress.nlvm"] },
    range: loopDiag.range,
    context: { diagnostics: [loopDiag] },
  });
  const suppressFix = (suppressActions ?? []).find((a) => a.title === "Suppress this hint");
  const suppressEdit = suppressFix?.edit?.changes?.[uris["Suppress.nlvm"]]?.[0];
  check(
    "suppress fix inserts a marker",
    (suppressEdit?.newText ?? "").includes("nl2: ignore-next-line"),
    JSON.stringify(suppressEdit),
  );
  client.notify("textDocument/didChange", {
    textDocument: { uri: uris["Suppress.nlvm"], version: 2 },
    contentChanges: [{ range: suppressEdit.range, text: suppressEdit.newText }],
  });
  const after = await client.waitForNotificationMatching(
    "textDocument/publishDiagnostics",
    (p) =>
      p.uri === uris["Suppress.nlvm"] &&
      !codesOf(p.diagnostics).includes("nlvm-new-in-loop"),
  );
  check(
    "suppressed hint disappears",
    !codesOf(after.diagnostics).includes("nlvm-new-in-loop"),
    JSON.stringify(codesOf(after.diagnostics)),
  );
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
console.log("\nAll type-checking checks passed.");
