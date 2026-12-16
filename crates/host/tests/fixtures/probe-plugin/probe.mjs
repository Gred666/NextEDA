// Zero-dependency MCP stdio server the host's process-plugin tests launch. It reports what the
// process can see and do; it is test fixture code, not a plugin template.
import readline from 'node:readline';
import { spawn } from 'node:child_process';

let exitOnEof = true;
const probe = () => ({
  env: Object.keys(process.env).sort(),
  cwd: process.cwd(),
  pid: process.pid,
  execArgv: process.execArgv,
});
const tools = {
  probe,
  // A grandchild that keeps `dir` as its working directory and bumps `dir/beat` every 50 ms.
  spawn_beater: ({ dir }) => {
    const code = "const fs=require('fs');let n=0;setInterval(()=>fs.writeFileSync('beat',String(++n)),50)";
    const child = spawn(process.execPath, ['-e', code], { cwd: dir, stdio: 'ignore' });
    return { pid: child.pid };
  },
  ignore_eof: () => {
    exitOnEof = false;
    setInterval(() => {}, 1 << 30);
    return {};
  },
  crash: () => process.exit(3),
};

const send = (msg) => process.stdout.write(`${JSON.stringify(msg)}\n`);
const rl = readline.createInterface({ input: process.stdin });
rl.on('line', (line) => {
  const msg = JSON.parse(line);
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
        const out = tools[msg.params.name](msg.params.arguments ?? {});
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
