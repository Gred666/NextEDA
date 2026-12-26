// multilingual-e5-small on onnxruntime-web's WASM build: one thread, everything read from the
// files beside this one. The imported libraries are copied into the package as published.
import { readFileSync, readdirSync } from 'node:fs';
import path from 'node:path';
import * as ort from './ort.wasm.bundle.min.mjs';
import { Tokenizer } from './tokenizers.min.mjs';

const here = import.meta.dirname;
const read = (name) => readFileSync(path.join(here, name));
const json = (name) => JSON.parse(read(name).toString('utf8'));

export async function loadModel() {
  ort.env.wasm.numThreads = 1;
  ort.env.wasm.wasmBinary = read('ort-wasm-simd-threaded.wasm');
  const tokenizer = new Tokenizer(json('tokenizer.json'), json('tokenizer_config.json'));
  // Cut into parts because the host takes no file of 16 MiB or more.
  const parts = readdirSync(here).filter((name) => name.startsWith('model.part')).sort();
  const session = await ort.InferenceSession.create(Buffer.concat(parts.map(read)), {
    executionProviders: ['wasm'],
  });
  return {
    encode: (text) => tokenizer.encode(text).ids,
    async embed(ids) {
      const length = ids.length;
      const input = (values) => new ort.Tensor('int64', BigInt64Array.from(values, BigInt), [1, length]);
      const { last_hidden_state: hidden } = await session.run({
        input_ids: input(ids),
        attention_mask: input(ids.map(() => 1)),
        token_type_ids: input(ids.map(() => 0)),
      });
      // The mean over the tokens, scaled to unit length, as the model's card says.
      const size = hidden.dims[2];
      const vector = new Float32Array(size);
      for (let token = 0; token < length; token++) {
        for (let k = 0; k < size; k++) vector[k] += hidden.data[token * size + k];
      }
      const norm = Math.hypot(...vector);
      for (let k = 0; k < size; k++) vector[k] /= norm;
      return vector;
    },
  };
}
