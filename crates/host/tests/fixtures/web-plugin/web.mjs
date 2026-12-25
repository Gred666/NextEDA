// Asks the host for web pages. Test fixture; the example for authors is examples/plugins/part-price.
import readline from 'node:readline';

const waiting = new Map();
const send = (message) => process.stdout.write(`${JSON.stringify({ jsonrpc: '2.0', ...message })}\n`);
let asked = 0;
const get = (call, url) =>
  new Promise((resolve, reject) => {
    const id = `get-${(asked += 1)}`;
    waiting.set(id, { resolve, reject });
    send({ id, method: 'io.nexteda/httpGet', params: { call, url } });
  });

let earlier;
const tools = {
  // Every page at once; a refused one is reported by its reason.
  pages: async ({ urls }, call) => {
    earlier = call;
    return Promise.all(urls.map((url) => get(call, url).catch((error) => ({ error: error.message }))));
  },
  // With the token of the last `pages` call, which is over.
  late: ({ url }) => get(earlier, url).catch((error) => ({ error: error.message })),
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
    const { protocolVersion, capabilities } = params;
    console.error(`client: ${JSON.stringify({ protocolVersion, capabilities })}`);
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
