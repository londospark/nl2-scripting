#!/usr/bin/env node
/**
 * Package a platform-specific VSIX with that platform's server binary in bin/.
 *
 *   node tools/package-vsix.mjs [--target linux-x64]
 *
 * The target defaults to the host. `NLVM_LSP_BIN` overrides the binary path
 * (used by the release workflow, which downloads artifacts).
 */
import {
  copyFileSync,
  existsSync,
  mkdirSync,
  readdirSync,
  renameSync,
  rmSync,
  statSync,
} from "node:fs";
import { spawnSync } from "node:child_process";
import { createRequire } from "node:module";

const require = createRequire(import.meta.url);
const pkg = require("../package.json");

function hostTarget() {
  const platform =
    process.platform === "win32"
      ? "win32"
      : process.platform === "darwin"
        ? "darwin"
        : "linux";
  const arch = process.arch === "arm64" ? "arm64" : "x64";
  return `${platform}-${arch}`;
}

function rustTarget(target) {
  const map = {
    "linux-x64": "x86_64-unknown-linux-gnu",
    "linux-arm64": "aarch64-unknown-linux-gnu",
    "darwin-x64": "x86_64-apple-darwin",
    "darwin-arm64": "aarch64-apple-darwin",
    "win32-x64": "x86_64-pc-windows-msvc",
    "win32-arm64": "aarch64-pc-windows-msvc",
  };
  return map[target] ?? null;
}

const args = process.argv.slice(2);
let target = hostTarget();
for (let i = 0; i < args.length; i++) {
  if (args[i] === "--target" && args[i + 1]) {
    target = args[i + 1];
    i++;
  }
}

const exe = target.startsWith("win32") ? "nlvm-lsp.exe" : "nlvm-lsp";
const rt = rustTarget(target);
const candidates = [
  process.env.NLVM_LSP_BIN,
  rt ? `target/${rt}/release/${exe}` : null,
  `target/release/${exe}`,
].filter(Boolean);

const source = candidates.find((candidate) => existsSync(candidate));
if (!source) {
  console.error(
    `No ${exe} found for ${target}. Tried:\n${candidates.map((c) => `  ${c}`).join("\n")}\n` +
      "Build it with: cargo build --release -p nlvm-lsp",
  );
  process.exit(1);
}

rmSync("bin", { recursive: true, force: true });
mkdirSync("bin", { recursive: true });
copyFileSync(source, `bin/${exe}`);
if (!target.startsWith("win32")) {
  try {
    const { chmodSync } = require("node:fs");
    chmodSync(`bin/${exe}`, 0o755);
  } catch {
    /* ignore */
  }
}

const vsceArgs = [
  "vsce",
  "package",
  "--no-dependencies",
  "--allow-missing-repository",
  "--target",
  target,
];

const result = spawnSync("npx", vsceArgs, {
  stdio: "inherit",
  shell: process.platform === "win32",
});

rmSync("bin", { recursive: true, force: true });
if (result.status !== 0) {
  process.exit(result.status ?? 1);
}

// vsce names the file after package.json; make the target explicit so four
// platform builds can coexist in one release.
const produced = readdirSync(".")
  .filter((name) => name.endsWith(".vsix"))
  .map((name) => ({ name, mtime: statSync(name).mtimeMs }))
  .sort((a, b) => b.mtime - a.mtime)[0];

if (produced) {
  const wanted = `nl2-scripting-${pkg.version}-${target}.vsix`;
  if (produced.name !== wanted) {
    renameSync(produced.name, wanted);
  }
  console.log(`Artifact: ${wanted}`);
}
