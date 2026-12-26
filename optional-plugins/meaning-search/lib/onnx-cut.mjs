// Keep some rows of the large two-dimensional tensors of an ONNX file. Only those tensors are
// written anew; every other byte is copied, so nothing else about the model can change.
// Field numbers: https://github.com/onnx/onnx/blob/main/onnx/onnx.proto
const MODEL_GRAPH = 7;
const GRAPH_INITIALIZER = 5;
const TENSOR_DIMS = 1;
const TENSOR_NAME = 8;
const TENSOR_RAW_DATA = 9;

const VARINT = 0;
const FIXED64 = 1;
const BYTES = 2;
const FIXED32 = 5;

function readVarint(buffer, at) {
  let value = 0;
  for (let scale = 1; ; scale *= 128) {
    if (at >= buffer.length) throw new Error('the ONNX file ends in the middle of a number');
    const byte = buffer[at++];
    value += (byte & 0x7f) * scale;
    if (byte < 0x80) return [value, at];
  }
}

function varint(value) {
  const bytes = [];
  for (; value >= 0x80; value = Math.floor(value / 128)) bytes.push((value % 128) | 0x80);
  bytes.push(value);
  return Buffer.from(bytes);
}

/** The fields of one message: `raw` is the whole field, `data` what it holds. */
function fields(buffer) {
  const out = [];
  for (let at = 0; at < buffer.length; ) {
    const start = at;
    let tag;
    [tag, at] = readVarint(buffer, at);
    const [field, wire] = [Math.floor(tag / 8), tag % 8];
    let from = at;
    let value;
    if (wire === VARINT) [value, at] = readVarint(buffer, at);
    else if (wire === FIXED64) at += 8;
    else if (wire === FIXED32) at += 4;
    else if (wire === BYTES) {
      const [length, next] = readVarint(buffer, at);
      [from, at] = [next, next + length];
    } else throw new Error(`the ONNX file has a field of unknown wire type ${wire}`);
    if (at > buffer.length) throw new Error('the ONNX file ends in the middle of a field');
    out.push({ field, wire, value, data: buffer.subarray(from, at), raw: buffer.subarray(start, at) });
  }
  return out;
}

const bytesField = (field, parts) => {
  const length = parts.reduce((sum, part) => sum + part.length, 0);
  return [varint(field * 8 + BYTES), varint(length), ...parts];
};

/** `dims` is written one number per field or packed into one, depending on the writer. */
function readDims(dimFields) {
  return dimFields.flatMap(({ wire, value, data }) => {
    if (wire === VARINT) return [value];
    const out = [];
    for (let at = 0; at < data.length; ) {
      let dim;
      [dim, at] = readVarint(data, at);
      out.push(dim);
    }
    return out;
  });
}

function cutTensor(tensor, rows, minRows) {
  const inner = fields(tensor);
  const dimFields = inner.filter((f) => f.field === TENSOR_DIMS);
  const dims = readDims(dimFields);
  if (dims.length !== 2 || dims[0] < minRows) return undefined;
  const name = inner.find((f) => f.field === TENSOR_NAME)?.data.toString('utf8');
  const raw = inner.find((f) => f.field === TENSOR_RAW_DATA)?.data;
  if (!raw || raw.length % dims[0] !== 0) throw new Error(`tensor ${name} does not hold its values as raw_data`);
  if (rows.some((row) => row >= dims[0])) throw new Error(`tensor ${name} has only ${dims[0]} rows`);
  const width = raw.length / dims[0];
  const kept = Buffer.concat(rows.map((row) => raw.subarray(row * width, (row + 1) * width)));
  const shape = [rows.length, dims[1]];
  const packed = dimFields[0].wire === BYTES;
  const newDims = packed
    ? bytesField(TENSOR_DIMS, shape.map(varint))
    : shape.flatMap((dim) => [varint(TENSOR_DIMS * 8 + VARINT), varint(dim)]);
  const parts = inner.flatMap((f) => {
    if (f.field === TENSOR_RAW_DATA) return bytesField(TENSOR_RAW_DATA, [kept]);
    if (f.field !== TENSOR_DIMS) return [f.raw];
    return f === dimFields[0] ? newDims : [];
  });
  return { name, parts };
}

/** A copy of `model` where every 2-D tensor with at least `minRows` rows holds only `rows`. */
export function cutRows(model, rows, minRows) {
  const names = [];
  const out = fields(model).flatMap((outer) => {
    if (outer.field !== MODEL_GRAPH) return [outer.raw];
    const graph = fields(outer.data).flatMap((f) => {
      const cut = f.field === GRAPH_INITIALIZER && cutTensor(f.data, rows, minRows);
      if (!cut) return [f.raw];
      names.push(cut.name);
      return bytesField(GRAPH_INITIALIZER, cut.parts);
    });
    return bytesField(MODEL_GRAPH, graph);
  });
  if (names.length === 0) throw new Error(`no tensor with ${minRows} rows or more to cut`);
  return { model: Buffer.concat(out), names };
}
