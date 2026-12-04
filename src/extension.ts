import * as fs from "node:fs";
import * as path from "node:path";

import { type ExtensionContext, Uri, commands, window, workspace } from "vscode";
import {
  LanguageClient,
  type LanguageClientOptions,
  type ServerOptions,
  TransportKind,
} from "vscode-languageclient/node";

let client: LanguageClient | undefined;

function serverCommand(context: ExtensionContext): string {
  const configured = workspace
    .getConfiguration("nl2")
    .get<string>("serverPath")
    ?.trim();

  // An explicit non-default path wins. The default value is the bare name
  // "nlvm-lsp", which must not shadow the platform binary bundled in the VSIX.
  if (configured && configured !== "nlvm-lsp") {
    return configured;
  }

  const exe = process.platform === "win32" ? "nlvm-lsp.exe" : "nlvm-lsp";
  const bundled = context.asAbsolutePath(path.join("bin", exe));
  if (fs.existsSync(bundled)) {
    try {
      if (process.platform !== "win32") {
        fs.chmodSync(bundled, 0o755);
      }
    } catch {
      /* best effort: extraction may have kept a read-only mode */
    }
    return bundled;
  }
  return configured || "nlvm-lsp";
}

function serverOptions(context: ExtensionContext): ServerOptions {
  const command = serverCommand(context);
  return {
    run: { command, args: [], transport: TransportKind.stdio },
    debug: { command, args: [], transport: TransportKind.stdio },
  };
}

function diagnosticsSettings() {
  const config = workspace.getConfiguration("nl2.diagnostics");
  return {
    tips: config.get<boolean>("tips", true),
    typeChecking: config.get<string>("typeChecking", "errors"),
    ignore: config.get<string[]>("ignore", []),
  };
}

function clientOptions(context: ExtensionContext): LanguageClientOptions {
  return {
    documentSelector: [
      { scheme: "file", language: "nlvm" },
      { scheme: "untitled", language: "nlvm" },
    ],
    initializationOptions: {
      storagePath: context.globalStorageUri.fsPath,
      diagnosticsTips: diagnosticsSettings().tips,
      typeChecking: diagnosticsSettings().typeChecking,
      ignoredCodes: diagnosticsSettings().ignore,
    },
    synchronize: {
      fileEvents: workspace.createFileSystemWatcher("**/*.nlvm"),
    },
    outputChannel: window.createOutputChannel("NoLimits 2 Scripting", { log: true }),
  };
}

export function activate(context: ExtensionContext): void {
  client = new LanguageClient(
    "nlvm",
    "NoLimits 2 Scripting",
    serverOptions(context),
    clientOptions(context),
  );
  void client.start();

  context.subscriptions.push(
    workspace.onDidChangeConfiguration((event) => {
      if (
        !event.affectsConfiguration("nl2.diagnostics.tips") &&
        !event.affectsConfiguration("nl2.diagnostics.typeChecking") &&
        !event.affectsConfiguration("nl2.diagnostics.ignore")
      ) {
        return;
      }
      const settings = diagnosticsSettings();
      void client?.sendNotification("workspace/didChangeConfiguration", {
        settings: {
          nl2: {
            diagnostics: {
              tips: settings.tips,
              typeChecking: settings.typeChecking,
              ignore: settings.ignore,
            },
          },
        },
      });
    }),
    commands.registerCommand("nl2.openApiReference", () => {
      void commands.executeCommand(
        "vscode.open",
        Uri.parse("https://nolimitscoaster.com/nolimits2/help/api/"),
      );
    }),
    commands.registerCommand("nl2.restartServer", async () => {
      await client?.stop();
      client = new LanguageClient(
        "nlvm",
        "NoLimits 2 Scripting",
        serverOptions(context),
        clientOptions(context),
      );
      await client.start();
    }),
  );
}

export function deactivate(): Thenable<void> | undefined {
  return client?.stop();
}
