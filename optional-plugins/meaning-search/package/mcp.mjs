// MCP over newline-delimited JSON-RPC. No message here repeats any part of a text: the host sends
// this plugin records from every project of the user, and errors and stderr end up in logs.
import readline from 'node:readline';
import { LoadError, createEmbedder } from './embedder.mjs';
import manifest from './nexteda-plugin.json' with { type: 'json' };

const PROTOCOL_VERSIONS = ['2024-11-05', '2025-03-26', '2025-06-18', '2025-11-25'];
const KINDS = ['query', 'passage'];

export const TOOLS = [
  {
    name: 'embed',
    title: 'Turn texts into vectors',
    description:
      'Turns texts into 384-number vectors, on this computer (multilingual-e5-small). ' +
      'kind is "query" for what is being looked for and "passage" for what is searched.',
    inputSchema: {
      type: 'object',
      required: ['kind', 'texts'],
      properties: {
        kind: { type: 'string', enum: KINDS },
        texts: { type: 'array', minItems: 1, items: { type: 'string' } },
      },
      additionalProperties: false,
    },
    annotations: { readOnlyHint: true, destructiveHint: false, idempotentHint: true, openWorldHint: false },
  },
];

function wrongArguments(args) {
  if (typeof args !== 'object' || args === null || Array.isArray(args)) return 'arguments must be an object';
  if (Object.keys(args).some((key) => key !== 'kind' && key !== 'texts')) return 'only kind and texts are accepted';
  if (!KINDS.includes(args.kind)) return 'kind must be "query" or "passage"';
  const { texts } = args;
  if (!Array.isArray(texts) || texts.length === 0 || !texts.every((text) => typeof text === 'string')) {
    return 'texts must be a non-empty array of strings';
  }
  return undefined;
}

const toolError = (text) => ({ isError: true, content: [{ type: 'text', text }] });

export function serve(load, input, output) {
  const embed = createEmbedder(load);
  const send = (message) => output.write(`${JSON.stringify({ jsonrpc: '2.0', ...message })}\n`);

  async function call(args) {
    const wrong = wrongArguments(args);
    if (wrong) return toolError(wrong);
    try {
      const vectors = await embed(args.kind, args.texts);
      return {
        content: [{ type: 'text', text: `${vectors.length} vectors` }],
        structuredContent: {
          vectors: vectors.map((v) => Buffer.from(v.buffer, v.byteOffset, v.byteLength).toString('base64')),
        },
      };
    } catch (error) {
      // A failure on a text may quote it, so only its class is passed on.
      return toolError(
        error instanceof LoadError
          ? `Could not load the model: ${error.message}`
          : `Could not turn a text into a vector (${error.name})`,
      );
    }
  }

  const lines = readline.createInterface({ input });
  lines.on('line', async (line) => {
    if (!line.trim()) return;
    let message;
    try {
      message = JSON.parse(line);
    } catch {
      // The parser's own message quotes the line.
      send({ id: null, error: { code: -32700, message: 'Parse error' } });
      return;
    }
    const { id, method, params } = message ?? {};
    if (id === undefined) return;
    switch (method) {
      case 'initialize':
        return send({
          id,
          result: {
            protocolVersion: PROTOCOL_VERSIONS.includes(params?.protocolVersion)
              ? params.protocolVersion
              : PROTOCOL_VERSIONS.at(-1),
            capabilities: { tools: {} },
            serverInfo: { name: 'meaning-search', version: manifest.version },
          },
        });
      case 'ping':
        return send({ id, result: {} });
      case 'tools/list':
        return send({ id, result: { tools: TOOLS } });
      case 'tools/call':
        if (params?.name !== 'embed') return send({ id, error: { code: -32602, message: 'Unknown tool' } });
        return send({ id, result: await call(params.arguments) });
      default:
        return send({ id, error: { code: -32601, message: 'Method not found' } });
    }
  });
  return lines;
}
