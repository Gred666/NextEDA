// Zero-dependency MCP stdio plugin for the host's textEmbedding tests. No model: the vector is
// counted from the text's characters, so the same text always gives the same one.
// A text holding one of these words makes it misbehave, which is the only way to tell an
// installed plugin anything: `zzcrash` exits, `zzhang` never answers, `zzshort` answers with
// vectors of the wrong length, `zzecho` writes the texts to stderr and errors with them.
// Test fixture code, not a plugin template.
import readline from 'node:readline';

const vector = (kind, text) => {
  const values = new Float32Array(32);
  values[0] = kind === 'query' ? 1 : 2;
  for (let i = 0; i < text.length; i++) values[(text.charCodeAt(i) + i) % 32] += 1;
  return Buffer.from(values.buffer).toString('base64');
};

const tools = [
  {
    name: 'embed',
    description: 'Turn texts into vectors.',
    inputSchema: {
      type: 'object',
      required: ['kind', 'texts'],
      properties: { kind: { enum: ['query', 'passage'] }, texts: { type: 'array', items: { type: 'string' } } },
      additionalProperties: false,
    },
    annotations: { readOnlyHint: true },
  },
];

const send = (msg) => process.stdout.write(`${JSON.stringify(msg)}\n`);
readline.createInterface({ input: process.stdin }).on('line', (line) => {
  const msg = JSON.parse(line);
  if (msg.id === undefined) return;
  const reply = (result) => send({ jsonrpc: '2.0', id: msg.id, result });
  switch (msg.method) {
    case 'initialize':
      return reply({ protocolVersion: msg.params.protocolVersion, capabilities: { tools: {} }, serverInfo: { name: 'embed', version: '0.0.0' } });
    case 'ping':
      return reply({});
    case 'tools/list':
      return reply({ tools });
    case 'tools/call': {
      const { kind, texts } = msg.params.arguments;
      const asked = (word) => texts.some((text) => text.includes(word));
      if (asked('zzcrash')) process.exit(1);
      if (asked('zzhang')) return undefined;
      if (asked('zzecho')) {
        process.stderr.write(`${texts.join('\n')}\n`);
        return send({ jsonrpc: '2.0', id: msg.id, error: { code: -32000, message: texts.join(' ') } });
      }
      const out = { vectors: texts.map((text) => vector(kind, text)) };
      if (asked('zzshort')) out.vectors = out.vectors.map((v) => v.slice(0, 8));
      return reply({ content: [{ type: 'text', text: `${out.vectors.length} vectors` }], structuredContent: out });
    }
    default:
      return send({ jsonrpc: '2.0', id: msg.id, error: { code: -32601, message: 'method not found' } });
  }
});
