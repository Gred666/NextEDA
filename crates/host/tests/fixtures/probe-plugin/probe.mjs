// Zero-dependency MCP stdio server the host's process-plugin tests launch. It reports what the
// process can see and do; it is test fixture code, not a plugin template.
import fs from 'node:fs';
import path from 'node:path';
import readline from 'node:readline';
import { spawn } from 'node:child_process';

let exitOnEof = true;
// Calls to `hang` never answered, by request id, with their run directory.
const hanging = new Map();
const HANG = Symbol('hang');
const probe = () => ({
  env: Object.keys(process.env).sort(),
  cwd: process.cwd(),
  pid: process.pid,
  execArgv: process.execArgv,
});
const tools = {
  // With a host run directory (`_meta["io.nexteda/runDir"]`), also leaves probe.json there.
  probe: (_args, meta) => {
    const out = { ...probe(), runDir: meta?.['io.nexteda/runDir'] ?? null };
    if (out.runDir) fs.writeFileSync(path.join(out.runDir, 'probe.json'), JSON.stringify(out));
    return out;
  },
  // Reads `file` and says which arguments arrived.
  read: (args) => ({ args, text: fs.readFileSync(args.file, 'utf8') }),
  // A grandchild that keeps `dir` as its working directory and appends a byte to `dir/beat` every 50 ms.
  spawn_beater: ({ dir }) => {
    const code = "const fs=require('fs');setInterval(()=>fs.appendFileSync('beat','.'),50)";
    const child = spawn(process.execPath, ['-e', code], { cwd: dir, stdio: 'ignore' });
    return { pid: child.pid };
  },
  ignore_eof: () => {
    exitOnEof = false;
    setInterval(() => {}, 1 << 30);
    return {};
  },
  crash: () => process.exit(3),
  // Answers after `ms`.
  slow: ({ ms }) => new Promise((done) => setTimeout(done, ms, probe())),
  // Never answers. Leaves `started` in its run directory, and `cancelled` once the call is cancelled.
  hang: (_args, meta, id) => {
    const dir = meta?.['io.nexteda/runDir'] ?? null;
    if (dir) fs.writeFileSync(path.join(dir, 'started'), '');
    hanging.set(id, dir);
    return HANG;
  },
};

const send = (msg) => process.stdout.write(`${JSON.stringify(msg)}\n`);
const rl = readline.createInterface({ input: process.stdin });
rl.on('line', (line) => {
  const msg = JSON.parse(line);
  if (msg.method === 'notifications/cancelled') {
    const dir = hanging.get(msg.params.requestId);
    if (dir) fs.writeFileSync(path.join(dir, 'cancelled'), String(msg.params.reason ?? ''));
    hanging.delete(msg.params.requestId);
    return;
  }
  if (msg.id === undefined) return;
  const reply = (result) => send({ jsonrpc: '2.0', id: msg.id, result });
  switch (msg.method) {
    case 'initialize':
      return reply({
        protocolVersion: msg.params.protocolVersion,
        capabilities: { tools: {} },
        serverInfo: { name: 'probe', version: '0.0.0' },
      });
    case 'ping':
      return reply({});
    case 'tools/list':
      return reply({ tools: Object.keys(tools).map((name) => ({ name, inputSchema: { type: 'object' } })) });
    case 'tools/call':
      try {
        const out = tools[msg.params.name](msg.params.arguments ?? {}, msg.params._meta, msg.id);
        if (out === HANG) return;
        if (out instanceof Promise) return void out.then((late) => reply({ content: [], structuredContent: late }));
        return reply({ content: [{ type: 'text', text: JSON.stringify(out) }], structuredContent: out });
      } catch (e) {
        return reply({ content: [{ type: 'text', text: String(e.code || e.message) }], isError: true });
      }
    default:
      return send({ jsonrpc: '2.0', id: msg.id, error: { code: -32601, message: 'method not found' } });
  }
});
rl.on('close', () => {
  if (exitOnEof) process.exit(0);
});
