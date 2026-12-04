#!/usr/bin/env node
/**
 * Navigation + refactoring integration tests: references, rename, highlights,
 * folding, code actions/imports, implementation, type definition, call and
 * type hierarchies.
 */
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { pathToFileURL } from "node:url";
import { LspClient, checker, positionOf } from "./lsp-client.mjs";

const { check, failures } = checker("");
const storage = fs.mkdtempSync(path.join(os.tmpdir(), "nlvm-nav-store-"));
const workspace = fs.mkdtempSync(path.join(os.tmpdir(), "nlvm-nav-ws-"));

const helperSource = `package demo;

public class Helper {
    public int value;
    public void add() { }
}
`;

const mainSource = `package demo;

import com.nolimitscoaster.*;

public class Main extends Script {
    private Helper h = new Helper();
    private int count = 0;

    public bool onInit() {
        h.add();
        count = 1;
        h.value = count;
        Vector3f v = new Vector3f();
        boolean b = true;
        return true;
    }
}
`;

fs.writeFileSync(path.join(workspace, "Helper.nlvm"), helperSource);
fs.writeFileSync(path.join(workspace, "Main.nlvm"), mainSource);
const helperUri = pathToFileURL(path.join(workspace, "Helper.nlvm")).toString();
const mainUri = pathToFileURL(path.join(workspace, "Main.nlvm")).toString();

const client = new LspClient();
const at = (needle, extra = 0) => {
  const p = positionOf(mainSource, needle);
  return { line: p.line, character: p.character + extra };
};

try {
  const rootUri = pathToFileURL(workspace).toString();
  const init = await client.initialize({
    rootUri,
    workspaceFolders: [{ uri: rootUri, name: "demo" }],
    initializationOptions: { storagePath: storage },
  });
  const caps = init.capabilities;
  check("references advertised", caps.referencesProvider === true);
  check("rename advertised", caps.renameProvider?.prepareProvider === true);
  check("documentHighlight advertised", caps.documentHighlightProvider === true);
  check("foldingRange advertised", caps.foldingRangeProvider === true || caps.foldingRangeProvider?.workDoneProgress !== undefined);
  check("codeAction advertised", Boolean(caps.codeActionProvider));
  check("implementation advertised", caps.implementationProvider === true);
  check("typeDefinition advertised", caps.typeDefinitionProvider === true);
  check("callHierarchy advertised", caps.callHierarchyProvider === true);
  check("typeHierarchy advertised", caps.typeHierarchyProvider === true);

  client.notify("textDocument/didOpen", {
    textDocument: { uri: mainUri, languageId: "nlvm", version: 1, text: mainSource },
  });
  const diagnostics = await client.waitForNotification("textDocument/publishDiagnostics");

  // References on the field `count`.
  const refs = await client.request("textDocument/references", {
    textDocument: { uri: mainUri },
    position: at("private int count", 12),
    context: { includeDeclaration: true },
  });
  check("references finds field uses", (refs ?? []).length >= 3, JSON.stringify(refs));

  // prepareRename + rename.
  const prep = await client.request("textDocument/prepareRename", {
    textDocument: { uri: mainUri },
    position: at("private int count", 12),
  });
  check("prepareRename returns a range", Boolean(prep?.range ?? prep?.start), JSON.stringify(prep));

  const rename = await client.request("textDocument/rename", {
    textDocument: { uri: mainUri },
    position: at("private int count", 12),
    newName: "total",
  });
  const mainEdits = rename?.changes?.[mainUri] ?? [];
  check("rename edits declaration and uses", mainEdits.length >= 3, String(mainEdits.length));
  check("rename uses the new name", mainEdits.every((e) => e.newText === "total"));

  // API members are read-only.
  let apiRenameRejected = false;
  try {
    await client.request("textDocument/rename", {
      textDocument: { uri: mainUri },
      position: at("extends Script", 8),
      newName: "MyScript",
    });
  } catch {
    apiRenameRejected = true;
  }
  check("rename rejects API members", apiRenameRejected);

  // Document highlights.
  const highlights = await client.request("textDocument/documentHighlight", {
    textDocument: { uri: mainUri },
    position: at("count = 1", 1),
  });
  check("document highlights occurrences", (highlights ?? []).length >= 3, String(highlights?.length));
  check("document highlights include a write", (highlights ?? []).some((h) => h.kind === 3));

  // Folding.
  const folds = await client.request("textDocument/foldingRange", { textDocument: { uri: mainUri } });
  check("folding has the class and method", (folds ?? []).length >= 2, String(folds?.length));

  // Code action for boolean.
  const boolDiag = (diagnostics.diagnostics ?? []).find((d) => d.code === "nlvm-bool");
  check("boolean diagnostic present", Boolean(boolDiag));
  const actions = await client.request("textDocument/codeAction", {
    textDocument: { uri: mainUri },
    range: boolDiag.range,
    context: { diagnostics: [boolDiag] },
  });
  const boolFix = (actions ?? []).find((a) => a.title?.includes("boolean"));
  const boolEdit = boolFix?.edit?.changes?.[mainUri]?.[0];
  check("quick fix replaces with bool", boolEdit?.newText === "bool", JSON.stringify(boolFix));

  // Organize imports: Vector3f is used but not imported.
  const organize = await client.request("textDocument/codeAction", {
    textDocument: { uri: mainUri },
    range: { start: { line: 0, character: 0 }, end: { line: 0, character: 0 } },
    context: { diagnostics: [], only: ["source.organizeImports"] },
  });
  const orgFix = (organize ?? []).find((a) => a.title === "Organize imports");
  const orgText = orgFix?.edit?.changes?.[mainUri]?.[0]?.newText ?? "";
  check("organize imports keeps the API wildcard", orgText.includes("import com.nolimitscoaster.*;"), orgText);
  check("organize imports adds Vector3f", orgText.includes("import nlvm.math3d.Vector3f;"), orgText);

  // Implementation of the Script API class → Main.
  const impl = await client.request("textDocument/implementation", {
    textDocument: { uri: mainUri },
    position: at("extends Script", 8),
  });
  const implList = Array.isArray(impl) ? impl : impl ? [impl] : [];
  check("implementation finds Main", implList.some((l) => l.uri === mainUri), JSON.stringify(implList));

  // Type definition of the field `h` → Helper.nlvm.
  const typedef = await client.request("textDocument/typeDefinition", {
    textDocument: { uri: mainUri },
    position: at("private Helper h", "private Helper ".length),
  });
  const td = Array.isArray(typedef) ? typedef[0] : typedef;
  check("typeDefinition resolves Helper", td?.uri === helperUri, JSON.stringify(typedef));

  // Call hierarchy on h.add().
  const prepCall = await client.request("textDocument/prepareCallHierarchy", {
    textDocument: { uri: mainUri },
    position: at("h.add", 2),
  });
  check("call hierarchy prepares add", prepCall?.[0]?.name === "add", JSON.stringify(prepCall));
  const incoming = await client.request("callHierarchy/incomingCalls", { item: prepCall[0] });
  check(
    "incoming calls include onInit",
    (incoming ?? []).some((c) => c.from?.name === "onInit"),
    JSON.stringify(incoming),
  );

  const prepRun = await client.request("textDocument/prepareCallHierarchy", {
    textDocument: { uri: mainUri },
    position: at("public bool onInit", "public bool ".length),
  });
  const outgoing = await client.request("callHierarchy/outgoingCalls", { item: prepRun[0] });
  check(
    "outgoing calls include add",
    (outgoing ?? []).some((c) => c.to?.name === "add"),
    JSON.stringify(outgoing),
  );

  // Type hierarchy: Script ← Main.
  const prepType = await client.request("textDocument/prepareTypeHierarchy", {
    textDocument: { uri: mainUri },
    position: at("extends Script", 8),
  });
  check("type hierarchy prepares Script", prepType?.[0]?.name === "Script", JSON.stringify(prepType));
  const typeSubs = await client.request("typeHierarchy/subtypes", { item: prepType[0] });
  check(
    "type hierarchy subtypes include Main",
    (typeSubs ?? []).some((t) => t.name === "Main"),
    JSON.stringify(typeSubs),
  );

  const prepMain = await client.request("textDocument/prepareTypeHierarchy", {
    textDocument: { uri: mainUri },
    position: at("class Main", 6),
  });
  const typeSupers = await client.request("typeHierarchy/supertypes", { item: prepMain[0] });
  check(
    "type hierarchy supertypes include Script",
    (typeSupers ?? []).some((t) => t.name === "Script"),
    JSON.stringify(typeSupers),
  );

  // New diagnostics + fix for static final.
  const tipsSource = "package demo;\nclass Tips {\n  final int X = 1;\n  void f() { }\n}\n";
  const tipsUri = pathToFileURL(path.join(workspace, "Tips.nlvm")).toString();
  client.notify("textDocument/didOpen", {
    textDocument: { uri: tipsUri, languageId: "nlvm", version: 1, text: tipsSource },
  });
  const tips = await client.waitForNotificationMatching(
    "textDocument/publishDiagnostics",
    (p) => p.uri === tipsUri && (p.diagnostics ?? []).length > 0,
  );
  const staticFinal = (tips.diagnostics ?? []).find((d) => d.code === "nlvm-static-final");
  check("static-final diagnostic present", Boolean(staticFinal), JSON.stringify(tips.diagnostics));
  const tipsActions = await client.request("textDocument/codeAction", {
    textDocument: { uri: tipsUri },
    range: staticFinal.range,
    context: { diagnostics: [staticFinal] },
  });
  const staticFix = (tipsActions ?? []).find((a) => a.title?.includes("static"));
  check(
    "static-final quick fix inserts static",
    staticFix?.edit?.changes?.[tipsUri]?.[0]?.newText === "static ",
    JSON.stringify(staticFix),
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
console.log("\nAll navigation checks passed.");
