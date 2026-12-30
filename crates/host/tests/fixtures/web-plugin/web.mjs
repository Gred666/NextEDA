// Asks the host for the web. Test fixture; the example for authors is examples/plugins/part-stock.
import readline from 'node:readline';

const waiting = new Map();
const send = (message) => process.stdout.write(`${JSON.stringify({ jsonrpc: '2.0', ...message })}\n`);
let asked = 0;
// `want` is an address, or `{ url, method, body }` to send something.
const get = (call, want) =>
  new Promise((resolve, reject) => {
    const id = `get-${(asked += 1)}`;
    waiting.set(id, { resolve, reject });
    send({ id, method: 'io.nexteda/http', params: typeof want === 'string' ? { call, url: want } : { call, ...want } });
  });

let earlier;
let host;
const tools = {
  // Every page at once; a refused one is reported by its reason.
  pages: async ({ urls }, call) => {
    earlier = call;
    return Promise.all(urls.map((url) => get(call, url).catch((error) => ({ error: error.message }))));
  },
  // With the token of the last `pages` call, which is over.
  late: ({ url }) => get(earlier, url).catch((error) => ({ error: error.message })),
  // What the host said about itself.
  host: () => host,
  // Without asking the host.
  direct: ({ url }) =>
    fetch(url).then(
      async (page) => ({ status: page.status, body: await page.text() }),
      (error) => ({ error: error.cause?.code ?? error.message }),
    ),
};

readline.createInterface({ input: process.stdin }).on('line', async (line) => {
  const { id, method, params, result, error } = JSON.parse(line);
  if (id === undefined) return;
  if (method === undefined) {
    const { resolve, reject } = waiting.get(id);
    waiting.delete(id);
    if (error) reject(new Error(error.message));
    else resolve(result);
  } else if (method === 'initialize') {
    const { protocolVersion } = params;
    host = params;
    send({
      id,
      result: { protocolVersion, capabilities: { tools: {} }, serverInfo: { name: 'web', version: '0' } },
    });
  } else if (method === 'tools/list') {
    const tool = (name) => ({ name, inputSchema: { type: 'object' }, annotations: { readOnlyHint: true } });
    send({ id, result: { tools: Object.keys(tools).map(tool) } });
  } else if (method === 'tools/call') {
    const call = params._meta?.['io.nexteda/network']?.call;
    const answer = await tools[params.name](params.arguments, call);
    send({ id, result: { content: [{ type: 'text', text: JSON.stringify(answer) }] } });
  }
});
