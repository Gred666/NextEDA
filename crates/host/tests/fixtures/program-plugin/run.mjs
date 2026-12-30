// Asks the host to run a program. Test fixture.
import readline from 'node:readline';

const waiting = new Map();
const send = (message) => process.stdout.write(`${JSON.stringify({ jsonrpc: '2.0', ...message })}\n`);
let asked = 0;
const run = (call, want) =>
  new Promise((resolve) => {
    const id = `run-${(asked += 1)}`;
    waiting.set(id, resolve);
    send({ id, method: 'io.nexteda/run', params: { call, ...want } });
  });

readline.createInterface({ input: process.stdin }).on('line', async (line) => {
  const { id, method, params, result, error } = JSON.parse(line);
  if (id === undefined) return;
  if (method === undefined) {
    waiting.get(id)(error ? { refused: error.message } : result);
    waiting.delete(id);
  } else if (method === 'initialize') {
    const { protocolVersion } = params;
    send({ id, result: { protocolVersion, capabilities: { tools: {} }, serverInfo: { name: 'run', version: '0' } } });
  } else if (method === 'tools/list') {
    const tool = { name: 'run', inputSchema: { type: 'object' }, annotations: { readOnlyHint: true } };
    send({ id, result: { tools: [tool] } });
  } else if (method === 'tools/call') {
    const answer = await run(params._meta['io.nexteda/programs'].call, params.arguments);
    send({ id, result: { content: [], structuredContent: answer } });
  }
});
