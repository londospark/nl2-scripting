#!/usr/bin/env node
/**
 * Package the VS Code extension with the platform's server binary bundled in
 * bin/. Build the server first:
 *
 *   cargo build --release -p nlvm-lsp
 *   npm run package:bundled
 */
import { copyFileSync, existsSync, mkdirSync, rmSync } from "node:fs";
import { spawnSync } from "node:child_process";

const exe = process.platform === "win32" ? "nlvm-lsp.exe" : "nlvm-lsp";
const source = process.env.NLVM_LSP_BIN || `target/release/${exe}`;

if (!existsSync(source)) {
  console.error(`Missing ${source}. Run: cargo build --release -p nlvm-lsp`);
  process.exit(1);
}

mkdirSync("bin", { recursive: true });
copyFileSync(source, `bin/${exe}`);

const result = spawnSync(
  "npx",
  ["vsce", "package", "--no-dependencies", "--allow-missing-repository"],
  { stdio: "inherit", shell: process.platform === "win32" },
);

rmSync("bin", { recursive: true, force: true });
process.exit(result.status ?? 1);
