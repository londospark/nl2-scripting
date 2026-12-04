/**
 * Minimal LSP client used by the integration tests. Speaks JSON-RPC over stdio
 * to target/release/nlvm-lsp (or NLVM_LSP_BIN).
 */
import { spawn } from "node:child_process";
import { fileURLToPath } from "node:url";
import * as path from "node:path";

const here = path.dirname(fileURLToPath(import.meta.url));

export const serverPath =
  process.env.NLVM_LSP_BIN || path.join(here, "..", "target", "release", "nlvm-lsp");

export class LspClient {
  constructor() {
    const isJava = serverPath.endsWith(".jar") || serverPath.endsWith(".js");
    this.proc = spawn(isJava ? process.execPath : serverPath, isJava ? [serverPath] : [], {
      stdio: ["pipe", "pipe", "pipe"],
    });
    this.buffer = Buffer.alloc(0);
    this.nextId = 1;
    this.pending = new Map();
    this.notifications = [];
    this.notifyWaiters = [];
    this.stderr = "";
    this.proc.stderr.on("data", (d) => (this.stderr += d.toString()));
    this.proc.stdout.on("data", (chunk) => this.onData(chunk));
    this.proc.on("exit", (code) => {
      for (const [, p] of this.pending) p.reject(new Error(`server exited (${code})`));
      this.pending.clear();
    });
  }

  onData(chunk) {
    this.buffer = Buffer.concat([this.buffer, chunk]);
    for (;;) {
      const headerEnd = this.buffer.indexOf("\r\n\r\n");
      if (headerEnd < 0) return;
      const header = this.buffer.slice(0, headerEnd).toString();
      const match = /Content-Length: (\d+)/i.exec(header);
      if (!match) throw new Error(`bad header: ${header}`);
      const length = Number(match[1]);
      const start = headerEnd + 4;
      if (this.buffer.length < start + length) return;
      const message = JSON.parse(this.buffer.slice(start, start + length).toString());
      this.buffer = this.buffer.slice(start + length);

      if (message.id !== undefined && this.pending.has(message.id)) {
        const { resolve, reject } = this.pending.get(message.id);
        this.pending.delete(message.id);
        if (message.error) reject(new Error(JSON.stringify(message.error)));
        else resolve(message.result);
      } else if (message.method) {
        this.notifications.push(message);
        for (const waiter of [...this.notifyWaiters]) {
          if (waiter.method === message.method) {
            waiter.resolve(message.params);
            this.notifyWaiters.splice(this.notifyWaiters.indexOf(waiter), 1);
          }
        }
      }
    }
  }

  send(method, params, id) {
    const body = JSON.stringify({
      jsonrpc: "2.0",
      method,
      params,
      ...(id !== undefined ? { id } : {}),
    });
    const buf = Buffer.from(body, "utf8");
    this.proc.stdin.write(`Content-Length: ${buf.length}\r\n\r\n`);
    this.proc.stdin.write(buf);
  }

  request(method, params) {
    const id = this.nextId++;
    return new Promise((resolve, reject) => {
      this.pending.set(id, { resolve, reject });
      this.send(method, params, id);
    });
  }

  notify(method, params) {
    this.send(method, params);
  }

  async initialize(extra = {}) {
    const result = await this.request("initialize", {
      processId: process.pid,
      rootUri: null,
      workspaceFolders: null,
      capabilities: {
        textDocument: {
          completion: { completionItem: { snippetSupport: true } },
          hover: { contentFormat: ["markdown", "plaintext"] },
          signatureHelp: {},
          definition: {},
          documentSymbol: {},
        },
      },
      ...extra,
    });
    this.notify("initialized", {});
    return result;
  }

  waitForNotification(method, timeoutMs = 5000) {
    const existing = this.notifications.find((n) => n.method === method);
    if (existing) {
      this.notifications.splice(this.notifications.indexOf(existing), 1);
      return Promise.resolve(existing.params);
    }
    return new Promise((resolve, reject) => {
      const waiter = { method, resolve };
      this.notifyWaiters.push(waiter);
      setTimeout(() => {
        const idx = this.notifyWaiters.indexOf(waiter);
        if (idx >= 0) {
          this.notifyWaiters.splice(idx, 1);
          reject(new Error(`timed out waiting for ${method}`));
        }
      }, timeoutMs);
    });
  }

  async waitForNotificationMatching(method, predicate, timeoutMs = 5000) {
    const deadline = Date.now() + timeoutMs;
    for (;;) {
      const remaining = deadline - Date.now();
      if (remaining <= 0) throw new Error(`timed out waiting for matching ${method}`);
      const params = await this.waitForNotification(method, remaining);
      if (predicate(params)) return params;
    }
  }

  async stop() {
    try {
      await this.request("shutdown", null);
      this.notify("exit", null);
    } catch {
      /* ignore */
    }
    this.proc.kill();
  }
}

export function positionOf(text, needle, occurrence = 0) {
  let index = -1;
  for (let i = 0; i <= occurrence; i++) {
    index = text.indexOf(needle, index + 1);
    if (index < 0) throw new Error(`needle not found: ${needle}`);
  }
  const before = text.slice(0, index);
  return {
    line: before.split("\n").length - 1,
    character: index - (before.lastIndexOf("\n") + 1),
    index,
  };
}

export function checker(prefix) {
  const failures = [];
  return {
    failures,
    check(name, condition, extra = "") {
      if (condition) {
        console.log(`  ok  ${prefix}${name}`);
      } else {
        console.log(`  FAIL ${prefix}${name}${extra ? ` — ${extra}` : ""}`);
        failures.push(name);
      }
    },
  };
}

export function itemLabels(result) {
  const items = result?.items ?? result ?? [];
  return items.map((i) => i.label);
}
