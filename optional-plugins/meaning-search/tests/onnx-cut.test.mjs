// A hand-made ONNX file, small enough to read: the writer here is separate from the one under test.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { cutRows } from '../lib/onnx-cut.mjs';

const varint = (n) => {
  const out = [];
  for (; n >= 0x80; n = Math.floor(n / 128)) out.push((n % 128) | 0x80);
  return Buffer.from([...out, n]);
};
const number = (field, value) => Buffer.concat([varint(field * 8), varint(value)]);
const bytes = (field, ...parts) => {
  const data = Buffer.concat(parts.map((p) => Buffer.from(p)));
  return Buffer.concat([varint(field * 8 + 2), varint(data.length), data]);
};

// TensorProto: dims 1, data_type 2, name 8, raw_data 9.
const tensor = (name, dims, raw, { packed = false } = {}) =>
  bytes(
    5,
    ...(packed ? [bytes(1, ...dims.map(varint))] : dims.map((d) => number(1, d))),
    number(2, 3),
    bytes(8, Buffer.from(name)),
    bytes(9, raw),
  );
const rows = (width, ...values) => Buffer.from(values.flatMap((v) => Array(width).fill(v)));

// ModelProto: ir_version 1, producer_name 2, graph 7. GraphProto: node 1, initializer 5.
const model = (...graph) => Buffer.concat([number(1, 8), bytes(2, Buffer.from('test')), bytes(7, ...graph), number(1, 9)]);
const node = bytes(1, Buffer.from('a node, long enough that the lengths around it need two bytes'.repeat(3)));
const bias = tensor('bias', [4], Buffer.from([1, 2, 3, 4]));
const weight = tensor('weight', [2, 3], Buffer.from([1, 2, 3, 4, 5, 6]));

for (const packed of [false, true]) {
  test(`keeps the named rows and copies everything else (${packed ? 'packed' : 'one by one'} dims)`, () => {
    const big = (name, ...values) => tensor(name, [values.length, 100], rows(100, ...values), { packed });
    const cut = cutRows(model(node, big('words', 10, 11, 12, 13, 14, 15), bias, weight), [0, 2, 5], 6);
    assert.deepEqual(cut.names, ['words']);
    assert.deepEqual(cut.model, model(node, big('words', 10, 12, 15), bias, weight));
  });
}

test('cuts every tensor with enough rows', () => {
  const a = tensor('a', [3, 1], rows(1, 1, 2, 3));
  const b = tensor('b', [4, 2], rows(2, 4, 5, 6, 7));
  const cut = cutRows(model(a, b), [1], 3);
  assert.deepEqual(cut.names, ['a', 'b']);
  assert.deepEqual(cut.model, model(tensor('a', [1, 1], rows(1, 2)), tensor('b', [1, 2], rows(2, 5))));
});

test('refuses what it cannot cut correctly', () => {
  const words = tensor('words', [3, 2], rows(2, 1, 2, 3));
  assert.throws(() => cutRows(model(words), [0, 3], 3), /only 3 rows/);
  assert.throws(() => cutRows(model(words), [0], 4), /no tensor with 4 rows/);
  const elsewhere = bytes(5, number(1, 3), number(1, 2), number(2, 1), bytes(8, Buffer.from('floats')));
  assert.throws(() => cutRows(model(elsewhere), [0], 3), /floats does not hold its values as raw_data/);
  assert.throws(() => cutRows(model(words).subarray(0, 20), [0], 3), /ends in the middle/);
});
