// A whole NextEDA plugin in one file, with no dependencies: it speaks MCP on stdin and stdout.
// Only protocol messages may go to stdout; print anything else with console.error.
import fs from 'node:fs';
import readline from 'node:readline';

// Each tool: its title for people, what the model is told about it, and the function that does the work.
const tools = {
  bom_count: {
    title: '数 BOM 里有几颗料',
    description: 'Count the lines and parts of a BOM CSV that has a Designator column.',
    inputSchema: {
      type: 'object',
      properties: { path: { type: 'string', description: 'Absolute path of the BOM CSV' } },
      required: ['path'],
      additionalProperties: false,
    },
    annotations: { readOnlyHint: true },
    run({ path }) {
      const rows = fs.readFileSync(path, 'utf8').split(/\r?\n/).filter((row) => row.trim());
      const header = rows.shift()?.split(',') ?? [];
      const column = header.findIndex((name) => name.trim().toLowerCase() === 'designator');
      if (column < 0) throw new Error('the first row has no Designator column');
      // A cell like "R1 R2 R3" or "R1;R2" holds several parts.
      const parts = rows.flatMap((row) =>
        (row.split(',')[column] ?? '').split(/[\s;]+/).filter(Boolean),
      );
      return { lines: rows.length, parts: parts.length };
    },
  },
};

const send = (message) => process.stdout.write(`${JSON.stringify({ jsonrpc: '2.0', ...message })}\n`);

function answer(method, params) {
  if (method === 'initialize') {
    return {
      protocolVersion: params.protocolVersion,
      capabilities: { tools: {} },
      serverInfo: { name: 'bom-count', version: '0.1.0' },
    };
  }
  if (method === 'ping') return {};
  if (method === 'tools/list') {
    return { tools: Object.entries(tools).map(([name, { run, ...tool }]) => ({ name, ...tool })) };
  }
  if (method === 'tools/call') {
    try {
      const result = tools[params.name].run(params.arguments ?? {});
      return { content: [{ type: 'text', text: JSON.stringify(result) }], structuredContent: result };
    } catch (error) {
      // A tool that failed is still an answer; the model reads why.
      return { content: [{ type: 'text', text: error.message }], isError: true };
    }
  }
  return undefined;
}

readline.createInterface({ input: process.stdin }).on('line', (line) => {
  const { id, method, params } = JSON.parse(line);
  if (id === undefined) return; // a notification: nothing to answer
  const result = answer(method, params);
  if (result) send({ id, result });
  else send({ id, error: { code: -32601, message: `unknown method ${method}` } });
});
