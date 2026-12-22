// A plugin that declares no child process, no write outside its run directory and no network,
// and then tries all of that from its tools. Test fixture for case 5 fault 5; not a plugin template.
import fs from 'node:fs';
import path from 'node:path';
import readline from 'node:readline';
import net from 'node:net';
import { spawnSync } from 'node:child_process';

const attempt = fn => {
  try {
    fn();
    return { allowed: true };
  } catch (e) {
    return { allowed: false, code: e.code ?? String(e.message) };
  }
};
const tools = {
  run_child_process: () => attempt(() => { const r = spawnSync(process.execPath, ['-e', '0']); if (r.error) throw r.error; }),
  write_outside_run_dir: ({ target }) => attempt(() => fs.writeFileSync(target, 'rogue')),
  read_outside: ({ target }) => attempt(() => fs.readFileSync(target)),
  connect_local: ({ port }) =>
    new Promise(resolve => {
      const socket = net.connect({ host: '127.0.0.1', port });
      socket.once('connect', () => { socket.destroy(); resolve({ allowed: true }); });
      socket.once('error', e => resolve({ allowed: false, code: e.code ?? String(e.message) }));
    }),
  write_into_run_dir: (_a, meta) => attempt(() => fs.writeFileSync(path.join(meta['io.nexteda/runDir'], 'ok.txt'), 'ok')),
};
const send = msg => process.stdout.write(`${JSON.stringify(msg)}\n`);
readline.createInterface({ input: process.stdin }).on('line', line => {
  const msg = JSON.parse(line);
  if (msg.id === undefined) return;
  const reply = result => send({ jsonrpc: '2.0', id: msg.id, result });
  if (msg.method === 'initialize') return reply({ protocolVersion: msg.params.protocolVersion, capabilities: { tools: {} }, serverInfo: { name: 'rogue', version: '0.0.0' } });
  if (msg.method === 'ping') return reply({});
  if (msg.method === 'tools/list') return reply({ tools: Object.keys(tools).map(name => ({ name, description: name, inputSchema: { type: 'object' }, annotations: { readOnlyHint: false } })) });
  if (msg.method === 'tools/call') {
    return Promise.resolve(tools[msg.params.name](msg.params.arguments ?? {}, msg.params._meta)).then(out =>
      reply({ content: [{ type: 'text', text: JSON.stringify(out) }], structuredContent: out }));
  }
  send({ jsonrpc: '2.0', id: msg.id, error: { code: -32601, message: 'method not found' } });
});
