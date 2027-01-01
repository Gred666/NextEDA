// A real MCP client for `nexteda-host mcp`, used by the test case runner.
//
// Cases talk to the plugins the way an external agent does: through the host, which only forwards
// tools a human pinned. The runner plays that human with the mechanism the host already has
// (MCP elicitation, as in crates/host/tests/mcp_stdio.rs): it approves the pin prompt of the plugin
// it is asked to pin and declines every other prompt. Nothing here switches a confirmation off.
import { spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import readline from 'node:readline';

const PROTOCOL = '2025-11-25';
const SECRET_ENV = /KEY|TOKEN|SECRET|PASSWORD|CREDENTIAL/i;
export const DEFAULT_REQUEST_TIMEOUT_MS = 180_000;

export class HostMissingError extends Error {
  constructor(tried) {
    super(
      `nexteda-host binary not found (looked at: ${tried.join(', ')}).\n` +
        'Build it first:  cargo build --locked -p nexteda-host -p nexteda-wasm -p nexteda-run\n' +
        'or point NEXTEDA_HOST_BIN at an existing nexteda-host executable.',
    );
    this.name = 'HostMissingError';
  }
}

export function resolveHostBinary(repoRoot, env = process.env) {
  const exe = process.platform === 'win32' ? 'nexteda-host.exe' : 'nexteda-host';
  const candidates = env.NEXTEDA_HOST_BIN
    ? [path.resolve(env.NEXTEDA_HOST_BIN)]
    : ['debug', 'release'].map(profile => path.join(repoRoot, 'target', profile, exe));
  const found = candidates.find(file => fs.existsSync(file));
  if (!found) throw new HostMissingError(candidates);
  return found;
}

export function sha256File(file) {
  return createHash('sha256').update(fs.readFileSync(file)).digest('hex');
}

/** `nexteda.review-schematic` → `nexteda_review_schematic` (docs/插件规范.md tool namespacing). */
export function pluginSlug(pluginId) {
  return pluginId.replace(/[.-]/g, '_');
}

/** The host needs no API key; do not hand it the ones in this shell. */
export function hostEnv(env) {
  const out = {};
  for (const [key, value] of Object.entries(env)) if (!SECRET_ENV.test(key)) out[key] = value;
  out.NEXTEDA_NODE = process.execPath;
  // A case must not depend on, or write into, what this user has installed and recorded.
  out.NEXTEDA_DATA_DIR ||= path.join(os.tmpdir(), 'nexteda-testcases-data');
  // Node < 25 cannot block network under --permission; the host refuses such plugins unless told
  // the developer knows. The runner records this as a warning in result.json.
  if (Number(process.versions.node.split('.')[0]) < 25) out.NEXTEDA_ALLOW_NODE_NETWORK = '1';
  return out;
}

export class HostSession {
  #child;
  #pending = new Map();
  #nextId = 1;
  #allowPin = null;
  #stderr = [];
  /** Every elicitation the host sent: `{ message, answer }`. */
  elicitations = [];
  /** Every tools/call made through this session: `{ name, arguments, isError }`. */
  calls = [];
  #closed = false;

  static async start({ hostBin, project, pluginsDir, env = process.env, requestTimeoutMs = DEFAULT_REQUEST_TIMEOUT_MS }) {
    const session = new HostSession(requestTimeoutMs);
    session.#child = spawn(hostBin, ['mcp', '--project', project, '--plugins', pluginsDir], {
      env: hostEnv(env),
      stdio: ['pipe', 'pipe', 'pipe'],
      windowsHide: true,
    });
    session.#child.stderr.on('data', chunk => session.#stderr.push(String(chunk)));
    session.#child.on('exit', (code, signal) => {
      session.#closed = true;
      for (const { reject } of session.#pending.values()) {
        reject(new Error(`nexteda-host exited (code ${code}, signal ${signal}): ${session.stderrTail()}`));
      }
      session.#pending.clear();
    });
    readline.createInterface({ input: session.#child.stdout }).on('line', line => session.#onLine(line));
    await session.#request('initialize', {
      protocolVersion: PROTOCOL,
      capabilities: { elicitation: {} },
      clientInfo: { name: 'nexteda-testcases', version: '0.1.0' },
    });
    session.#send({ jsonrpc: '2.0', method: 'notifications/initialized' });
    return session;
  }

  constructor(requestTimeoutMs) {
    this.requestTimeoutMs = requestTimeoutMs;
  }

  stderrTail() {
    return this.#stderr.join('').split('\n').slice(-12).join('\n');
  }

  #send(message) {
    this.#child.stdin.write(`${JSON.stringify(message)}\n`);
  }

  #onLine(line) {
    if (!line.trim()) return;
    let msg;
    try {
      msg = JSON.parse(line);
    } catch {
      return;
    }
    if (msg.id !== undefined && msg.method) return this.#onServerRequest(msg);
    const waiter = this.#pending.get(msg.id);
    if (!waiter) return;
    this.#pending.delete(msg.id);
    clearTimeout(waiter.timer);
    if (msg.error) waiter.reject(new Error(`${waiter.method}: ${msg.error.message}`));
    else waiter.resolve(msg.result);
  }

  #onServerRequest(msg) {
    if (msg.method !== 'elicitation/create') {
      this.#send({ jsonrpc: '2.0', id: msg.id, error: { code: -32601, message: 'method not found' } });
      return;
    }
    const message = String(msg.params?.message ?? '');
    const approved = this.#allowPin && message.includes(this.#allowPin);
    const answer = approved ? { action: 'accept', content: { approve: true } } : { action: 'decline' };
    this.elicitations.push({ message, approved: Boolean(approved) });
    this.#send({ jsonrpc: '2.0', id: msg.id, result: answer });
  }

  #request(method, params) {
    if (this.#closed) return Promise.reject(new Error(`nexteda-host is not running: ${this.stderrTail()}`));
    const id = this.#nextId++;
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.#pending.delete(id);
        reject(new Error(`${method} timed out after ${this.requestTimeoutMs} ms`));
      }, this.requestTimeoutMs);
      this.#pending.set(id, { resolve, reject, timer, method });
      this.#send({ jsonrpc: '2.0', id, method, params });
    });
  }

  async listTools() {
    const result = await this.#request('tools/list', {});
    return result.tools;
  }

  async callTool(name, args = {}) {
    const result = await this.#request('tools/call', { name, arguments: args });
    this.calls.push({ name, arguments: args, isError: result.isError === true });
    return result;
  }

  /**
   * Pin a plugin's tools the way a human would: the host reads the plugin's own metadata, shows
   * it in an elicitation, and only this plugin's prompt is approved. Resolves to the host's answer.
   */
  async pin(pluginId) {
    this.#allowPin = pluginId;
    try {
      // The host itself waits for a plugin that is still starting.
      const result = await this.callTool('plugins_verify_tool_pins', { pluginId });
      if (result.isError === true) throw new Error(`pinning ${pluginId} failed: ${JSON.stringify(result.content)}`);
      return result.structuredContent;
    } finally {
      this.#allowPin = null;
    }
  }

  /** Read a resource a tool result linked to (a file of its run folder). */
  async readResource(uri) {
    return (await this.#request('resources/read', { uri })).contents;
  }

  /** Call a pinned plugin tool by its plugin id and tool name. */
  callPlugin(pluginId, tool, args) {
    return this.callTool(`${pluginSlug(pluginId)}__${tool}`, args);
  }

  async close() {
    if (this.#closed) return;
    this.#child.stdin.end();
    await new Promise(resolve => {
      const timer = setTimeout(() => {
        this.#child.kill();
        resolve();
      }, 10_000);
      this.#child.once('exit', () => {
        clearTimeout(timer);
        resolve();
      });
    });
  }
}
