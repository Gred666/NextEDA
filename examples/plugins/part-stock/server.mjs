// A NextEDA plugin that looks something up on the web, in one file with no dependencies.
// This process has no network. It asks the host for a page, on the connection it already has, and
// gets it from the sites named in nexteda-plugin.json, only while a tool is running.
import readline from 'node:readline';

const send = (message) => process.stdout.write(`${JSON.stringify({ jsonrpc: '2.0', ...message })}\n`);

const waiting = new Map();
let asked = 0;
// `call` is what the host gave with this tool call. Resolves to { status, url, contentType, body }.
const get = (call, url) =>
  new Promise((resolve, reject) => {
    const id = `get-${(asked += 1)}`;
    waiting.set(id, { resolve, reject });
    send({ id, method: 'io.nexteda/httpGet', params: { call, url: String(url) } });
  });

async function lookUp(call, code) {
  const url = new URL('https://jlcsearch.tscircuit.com/api/search');
  url.search = new URLSearchParams({ q: code, limit: '5' });
  const page = await get(call, url);
  if (page.status !== 200) throw new Error(`jlcsearch answered HTTP ${page.status} for ${code}`);
  // The search is by text, so keep only the part that was asked for.
  const part = JSON.parse(page.body).components.find((c) => `C${c.lcsc}` === code);
  if (!part) return { code, found: false };
  const { mfr, package: footprint, stock, price, stock_checked_at: checkedAt } = part;
  return { code, found: true, mfr, footprint, stock, price, checkedAt };
}

const tools = {
  part_stock: {
    title: '查几颗料的库存',
    description:
      'Stock and unit price of JLCPCB parts by LCSC code (C25804), from the public jlcsearch catalogue. For a whole BOM pass every code at once. The figures are as old as checkedAt says.',
    inputSchema: {
      type: 'object',
      properties: {
        codes: {
          type: 'array',
          items: { type: 'string', pattern: '^C[0-9]+$' },
          minItems: 1,
          maxItems: 200,
        },
      },
      required: ['codes'],
      additionalProperties: false,
    },
    annotations: { readOnlyHint: true },
    run: async ({ codes }, call) => ({ parts: await Promise.all(codes.map((c) => lookUp(call, c))) }),
  },
};

async function answer(method, params) {
  if (method === 'initialize') {
    return {
      protocolVersion: params.protocolVersion,
      capabilities: { tools: {} },
      serverInfo: { name: 'part-stock', version: '0.1.0' },
    };
  }
  if (method === 'ping') return {};
  if (method === 'tools/list') {
    return { tools: Object.entries(tools).map(([name, { run, ...tool }]) => ({ name, ...tool })) };
  }
  if (method === 'tools/call') {
    try {
      const { call } = params._meta?.['io.nexteda/network'] ?? {};
      const result = await tools[params.name].run(params.arguments ?? {}, call);
      return { content: [{ type: 'text', text: JSON.stringify(result) }], structuredContent: result };
    } catch (error) {
      // A tool that failed is still an answer; the model reads why.
      return { content: [{ type: 'text', text: error.message }], isError: true };
    }
  }
  return undefined;
}

readline.createInterface({ input: process.stdin }).on('line', async (line) => {
  const { id, method, params, result, error } = JSON.parse(line);
  if (id === undefined) return; // a notification: nothing to answer
  if (method === undefined) {
    // The host's answer to one of our requests.
    const { resolve, reject } = waiting.get(id);
    waiting.delete(id);
    if (error) reject(new Error(error.message));
    else resolve(result);
    return;
  }
  const reply = await answer(method, params);
  if (reply) send({ id, result: reply });
  else send({ id, error: { code: -32601, message: `unknown method ${method}` } });
});
