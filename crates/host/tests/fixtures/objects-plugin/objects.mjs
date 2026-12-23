// Zero-dependency MCP stdio plugin for the host's objectFingerprints tests (#357). A `*.board`
// file is JSON `{ "R5": "10k VCC/EN" }`; `part:R5` is fingerprinted as the SHA-256 of its value.
// Test fixture code, not a plugin template.
import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import readline from 'node:readline';

// Like a real editor plugin, it opens only the private copy the host made in this call's run
// directory, never the project itself.
const fingerprint = ({ projectRoot, files, objects }, runDir) => {
  if (!runDir || path.resolve(projectRoot) !== path.resolve(runDir, 'copy')) {
    throw new Error(`projectRoot ${projectRoot} is not this call's copy`);
  }
  const objectsOut = {};
  const unknown = {};
  const board = JSON.parse(fs.readFileSync(path.join(projectRoot, files[0]), 'utf8'));
  for (const key of objects) {
    const name = key.slice(key.indexOf(':') + 1);
    if (Object.hasOwn(board, name)) objectsOut[key] = crypto.createHash('sha256').update(board[name]).digest('hex');
    else unknown[key] = 'not on this board';
  }
  return { objects: objectsOut, unknown };
};

const tools = [
  {
    name: 'board_object_fingerprints',
    description: 'Fingerprint parts on a test board.',
    inputSchema: { type: 'object' },
    annotations: { readOnlyHint: true },
  },
  // The same, without readOnlyHint: the host must refuse to call it for fingerprints.
  { name: 'board_object_fingerprints_unmarked', inputSchema: { type: 'object' } },
];

const send = (msg) => process.stdout.write(`${JSON.stringify(msg)}\n`);
readline.createInterface({ input: process.stdin }).on('line', (line) => {
  const msg = JSON.parse(line);
  if (msg.id === undefined) return;
  const reply = (result) => send({ jsonrpc: '2.0', id: msg.id, result });
  switch (msg.method) {
    case 'initialize':
      return reply({ protocolVersion: msg.params.protocolVersion, capabilities: { tools: {} }, serverInfo: { name: 'objects', version: '0.0.0' } });
    case 'ping':
      return reply({});
    case 'tools/list':
      return reply({ tools });
    case 'tools/call':
      try {
        const out = fingerprint(msg.params.arguments ?? {}, msg.params._meta?.['io.nexteda/runDir']);
        return reply({ content: [{ type: 'text', text: JSON.stringify(out) }], structuredContent: out });
      } catch (e) {
        return reply({ content: [{ type: 'text', text: String(e.code || e.message) }], isError: true });
      }
    default:
      return send({ jsonrpc: '2.0', id: msg.id, error: { code: -32601, message: 'method not found' } });
  }
});
