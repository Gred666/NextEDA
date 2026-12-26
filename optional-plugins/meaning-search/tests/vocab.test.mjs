import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { cutTokenizer, parseIds } from '../lib/vocab.mjs';

test('reads gaps and counts', () => {
  assert.deepEqual(parseIds('# a comment 7\n0:3 2\n1:2\n'), [0, 1, 2, 5, 7, 8]);
  assert.throws(() => parseIds('0 x'), /cannot read "x"/);
});

test('the committed list holds 59000 ids, with the special tokens at both ends', () => {
  const ids = parseIds(fs.readFileSync(path.join(import.meta.dirname, '..', 'kept-ids.txt'), 'utf8'));
  assert.equal(ids.length, 59000);
  assert.deepEqual(ids.slice(0, 4), [0, 1, 2, 3]);
  assert.equal(ids.at(-1), 250001);
  assert.ok(ids.every((id, i) => i === 0 || id > ids[i - 1]));
});

const tokenizer = () => ({
  version: '1.0',
  added_tokens: [{ id: 0, content: '<s>' }, { id: 4, content: '<mask>' }],
  post_processor: { type: 'TemplateProcessing', special_tokens: { '<s>': { id: '<s>', ids: [0] } } },
  model: { type: 'Unigram', unk_id: 2, vocab: [['<s>', 0], ['a', -1], ['<unk>', 0], ['b', -2], ['<mask>', 0]] },
});

test('numbers the kept entries anew everywhere an id appears', () => {
  const original = tokenizer();
  assert.deepEqual(cutTokenizer(original, [0, 2, 3, 4]), {
    version: '1.0',
    added_tokens: [{ id: 0, content: '<s>' }, { id: 3, content: '<mask>' }],
    post_processor: { type: 'TemplateProcessing', special_tokens: { '<s>': { id: '<s>', ids: [0] } } },
    model: { type: 'Unigram', unk_id: 1, vocab: [['<s>', 0], ['<unk>', 0], ['b', -2], ['<mask>', 0]] },
  });
  assert.deepEqual(original, tokenizer());
});

test('refuses a list that loses a token the tokenizer names', () => {
  assert.throws(() => cutTokenizer(tokenizer(), [0, 2, 3]), /leave out 4/);
  assert.throws(() => cutTokenizer(tokenizer(), [0, 2, 4, 9]), /past the end/);
});
