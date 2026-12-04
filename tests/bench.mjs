#!/usr/bin/env node
/**
 * Latency benchmark for the NLVM language server.
 *
 * Measures cold start (spawn -> initialize response) and steady-state
 * completion/hover latency over a realistic script.
 *
 *   node tests/bench.mjs
 */
import { spawn } from "node:child_process";
import { fileURLToPath } from "node:url";
import * as path from "node:path";
import * as fs from "node:fs";
import * as os from "node:os";

const here = path.dirname(fileURLToPath(import.meta.url));
const bin =
  process.env.NLVM_LSP_BIN || path.join(here, "..", "target", "release", "nlvm-lsp");
const storage = fs.mkdtempSync(path.join(os.tmpdir(), "nlvm-bench-"));

const source = `package test;

import com.nolimitscoaster.*;
import nlvm.math3d.*;

public class MyScript extends Script {
    private int counter = 0;
    private SceneObject obj;
    private float timer = 0.0f;

    public bool onInit() {
        Coaster c = sim.getCoasterAt(0);
        Train t = c.getTrainAt(0);
        obj = sim.getSceneObjectForEntityId(0);
        obj.setTranslation(new Vector3f(0.0f, 1.0f, 0.0f));
        return true;
    }

    public void onNextFrame(float tick) {
        timer += tick;
        if (timer > 1.0f) {
            timer = 0.0f;
            obj.setRotation(new Vector3f(0.0f, timer, 0.0f));
        }
    }
}
`;

class Client {
  constructor() {
    this.proc = spawn(bin, [], { stdio: ["pipe", "pipe", "pipe"] });
    this.buf = Buffer.alloc(0);
    this.id = 1;
    this.pending = new Map();
    this.proc.stdout.on("data", (c) => this.onData(c));
  }
  onData(chunk) {
    this.buf = Buffer.concat([this.buf, chunk]);
    for (;;) {
      const h = this.buf.indexOf("\r\n\r\n");
      if (h < 0) return;
      const len = Number(/Content-Length: (\d+)/i.exec(this.buf.slice(0, h).toString())[1]);
      if (this.buf.length < h + 4 + len) return;
      const msg = JSON.parse(this.buf.slice(h + 4, h + 4 + len).toString());
      this.buf = this.buf.slice(h + 4 + len);
      if (msg.id !== undefined && this.pending.has(msg.id)) {
        const { resolve } = this.pending.get(msg.id);
        this.pending.delete(msg.id);
        resolve(msg.result);
      }
    }
  }
  send(method, params, id) {
    const body = JSON.stringify({ jsonrpc: "2.0", method, params, ...(id !== undefined ? { id } : {}) });
    this.proc.stdin.write(`Content-Length: ${Buffer.byteLength(body)}\r\n\r\n${body}`);
  }
  request(method, params) {
    const id = this.id++;
    return new Promise((resolve) => {
      this.pending.set(id, { resolve });
      this.send(method, params, id);
    });
  }
  notify(method, params) {
    this.send(method, params);
  }
}

function percentile(sorted, p) {
  return sorted[Math.min(sorted.length - 1, Math.floor((p / 100) * sorted.length))];
}

const t0 = performance.now();
const client = new Client();
await client.request("initialize", {
  processId: process.pid,
  rootUri: null,
  workspaceFolders: null,
  capabilities: {},
  initializationOptions: { storagePath: storage },
});
const coldStart = performance.now() - t0;
client.notify("initialized", {});

const uri = "file:///tmp/nlvm-bench/MyScript.nlvm";
client.notify("textDocument/didOpen", {
  textDocument: { uri, languageId: "nlvm", version: 1, text: source },
});

const line = source.split("\n").findIndex((l) => l.includes("obj.setTranslation"));
const dot = { line, character: source.split("\n")[line].indexOf("obj.") + 4 };

const completionTimes = [];
for (let i = 0; i < 300; i++) {
  const t = performance.now();
  await client.request("textDocument/completion", {
    textDocument: { uri },
    position: dot,
    context: { triggerKind: 2, triggerCharacter: "." },
  });
  completionTimes.push(performance.now() - t);
}

const hoverTimes = [];
for (let i = 0; i < 300; i++) {
  const t = performance.now();
  await client.request("textDocument/hover", {
    textDocument: { uri },
    position: { line, character: dot.character - 5 },
  });
  hoverTimes.push(performance.now() - t);
}

const semanticTimes = [];
for (let i = 0; i < 100; i++) {
  const t = performance.now();
  await client.request("textDocument/semanticTokens/full", { textDocument: { uri } });
  semanticTimes.push(performance.now() - t);
}

client.notify("exit", null);
client.proc.kill();

for (const [name, times] of [
  ["completion", completionTimes],
  ["hover", hoverTimes],
  ["semanticTokens", semanticTimes],
]) {
  const sorted = [...times].sort((a, b) => a - b);
  console.log(
    `${name.padEnd(15)} p50 ${percentile(sorted, 50).toFixed(2)} ms   ` +
      `p95 ${percentile(sorted, 95).toFixed(2)} ms   ` +
      `p99 ${percentile(sorted, 99).toFixed(2)} ms   ` +
      `max ${sorted[sorted.length - 1].toFixed(2)} ms`,
  );
}
const size = fs.statSync(bin).size;
console.log(`\ncold start      ${coldStart.toFixed(1)} ms`);
console.log(`binary          ${(size / 1024 / 1024).toFixed(2)} MiB`);
console.log(`source          ${source.split("\n").length} lines`);
