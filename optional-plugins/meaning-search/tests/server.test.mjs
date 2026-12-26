// The order of the work and the protocol, with a model that only notes what it is asked.
import assert from 'node:assert/strict';
import { PassThrough } from 'node:stream';
import { test } from 'node:test';
import { MAX_TOKENS, createEmbedder } from '../package/embedder.mjs';
import { serve } from '../package/mcp.mjs';

/** One token per character between a start and an end token; the vector says what came in. */
function fakeModel() {
  const seen = [];
  return {
    seen,
    loads: 0,
    load() {
      this.loads++;
      return Promise.resolve({
        encode: (text) => [0, ...Array.from(text, (c) => c.codePointAt(0)), 2],
        embed: async (ids) => {
          seen.push(String.fromCodePoint(...ids.slice(1, -1)));
          return Float32Array.of(ids.length, ids[0], ids.at(-1));
        },
      });
    },
  };
}

test('gives one vector per text, in order, and names the kind to the model', async () => {
  const model = fakeModel();
  const embed = createEmbedder(() => model.load());
  const vectors = await embed('passage', ['a', 'bcd']);
  assert.deepEqual(model.seen, ['passage: a', 'passage: bcd']);
  assert.deepEqual(vectors.map((v) => v[0]), [12, 14]);
});

test(`cuts a long text to ${MAX_TOKENS} tokens and keeps the end token`, async () => {
  const model = fakeModel();
  const embed = createEmbedder(() => model.load());
  const prefix = 'query: '.length;
  const [fits, over] = await embed('query', ['x'.repeat(MAX_TOKENS - 2 - prefix), 'y'.repeat(5000)]);
  assert.deepEqual([...fits], [MAX_TOKENS, 0, 2]);
  assert.deepEqual([...over], [MAX_TOKENS, 0, 2]);
  assert.equal(model.seen[1], `query: ${'y'.repeat(MAX_TOKENS - 2 - prefix)}`);
});

test('a question that arrives during a long call goes before its remaining records', async () => {
  const model = fakeModel();
  const embed = createEmbedder(() => model.load());
  const records = embed('passage', ['1', '2', '3']);
  const later = embed('passage', ['4']);
  // As from stdin: a later turn of the event loop, after the first record.
  await new Promise((resolve) => {
    const poll = () => (model.seen.length > 0 ? resolve() : setImmediate(poll));
    poll();
  });
  const question = embed('query', ['q']);
  await Promise.all([records, later, question]);
  assert.deepEqual(model.seen, ['passage: 1', 'query: q', 'passage: 2', 'passage: 3', 'passage: 4']);
});

test('loads once for calls that arrive together', async () => {
  const model = fakeModel();
  const embed = createEmbedder(() => model.load());
  assert.equal(model.loads, 0);
  await Promise.all([embed('passage', ['a']), embed('query', ['b'])]);
  await embed('query', ['c']);
  assert.equal(model.loads, 1);
});

test('a failed load fails that call, and the next one tries again', async () => {
  const model = fakeModel();
  let broken = true;
  const embed = createEmbedder(() => (broken ? Promise.reject(new Error('no such file')) : model.load()));
  await assert.rejects(embed('query', ['a']), /no such file/);
  broken = false;
  assert.equal((await embed('query', ['b'])).length, 1);
});

function connect(load) {
  const input = new PassThrough();
  const output = new PassThrough();
  serve(load, input, output);
  let text = '';
  output.on('data', (chunk) => (text += chunk));
  const send = async (line) => {
    const before = text.length;
    input.write(`${line}\n`);
    while (!text.slice(before).includes('\n')) await new Promise((resolve) => setImmediate(resolve));
    return JSON.parse(text.slice(before));
  };
  const ask = (method, params) => send(JSON.stringify({ jsonrpc: '2.0', id: 1, method, params }));
  return { send, ask, call: async (args) => (await ask('tools/call', { name: 'embed', arguments: args })).result };
}

test('speaks MCP and answers little-endian floats in base64', async () => {
  const model = fakeModel();
  const { ask, call } = connect(() => model.load());
  assert.equal((await ask('initialize', { protocolVersion: '2025-06-18' })).result.protocolVersion, '2025-06-18');
  const [tool, ...others] = (await ask('tools/list')).result.tools;
  assert.deepEqual([tool.name, tool.annotations.readOnlyHint, others], ['embed', true, []]);
  assert.equal((await ask('no/such')).error.code, -32601);
  assert.equal((await ask('tools/call', { name: 'other', arguments: {} })).error.code, -32602);
  const result = await call({ kind: 'query', texts: [''] });
  const vector = Buffer.from(result.structuredContent.vectors[0], 'base64');
  assert.deepEqual([vector.length, vector.readFloatLE(0), vector.readFloatLE(8)], [12, 9, 2]);
});

test('says what is wrong with the arguments without loading the model', async () => {
  const model = fakeModel();
  const { call } = connect(() => model.load());
  for (const [args, message] of [
    [undefined, /arguments must be an object/],
    [{ kind: 'query', texts: ['a'], 'secret text': 1 }, /^only kind and texts are accepted$/],
    [{ kind: 'secret text', texts: ['a'] }, /^kind must be "query" or "passage"$/],
    [{ kind: 'query' }, /texts must be a non-empty array of strings/],
    [{ kind: 'query', texts: [] }, /texts must be a non-empty array of strings/],
    [{ kind: 'query', texts: 'secret text' }, /texts must be a non-empty array of strings/],
    [{ kind: 'query', texts: ['a', 7] }, /texts must be a non-empty array of strings/],
  ]) {
    const result = await call(args);
    assert.equal(result.isError, true);
    assert.match(result.content[0].text, message);
  }
  assert.equal(model.loads, 0);
});

test('no error repeats a text', async () => {
  const failing = () => Promise.resolve({
    encode: () => [0, 2],
    embed: () => Promise.reject(new RangeError('secret text in a message')),
  });
  const { send, call } = connect(failing);
  const result = await call({ kind: 'query', texts: ['secret text'] });
  assert.equal(result.content[0].text, 'Could not turn a text into a vector (RangeError)');
  const broken = await send('{"texts": secret text');
  assert.deepEqual(broken.error, { code: -32700, message: 'Parse error' });

  const unloaded = connect(() => Promise.reject(new Error('no such file')));
  assert.equal((await unloaded.call({ kind: 'query', texts: ['a'] })).content[0].text, 'Could not load the model: no such file');
});
