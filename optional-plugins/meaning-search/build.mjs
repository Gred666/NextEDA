#!/usr/bin/env node
// Builds the installable plugin: dist/meaning-search/ and dist/meaning-search-<version>.zip.
// Everything it downloads is pinned here and checked before use. See docs/按意思搜经验插件.md.
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { parseArgs } from 'node:util';
import { fetchPinned } from './lib/fetch.mjs';
import { checkLimits } from './lib/limits.mjs';
import { cutRows } from './lib/onnx-cut.mjs';
import { readTarGz } from './lib/tar.mjs';
import { cutTokenizer, parseIds } from './lib/vocab.mjs';
import { zipFiles } from './lib/zip.mjs';

const here = import.meta.dirname;

// The authors' own repository, which states the MIT licence. Copies of the model elsewhere state none.
const REPOSITORY = 'intfloat/multilingual-e5-small';
const REVISION = '614241f622f53c4eeff9890bdc4f31cfecc418b3';
const MODEL = {
  model: {
    name: 'model_qint8_avx512_vnni.onnx',
    path: 'onnx/model_qint8_avx512_vnni.onnx',
    size: 118346824,
    sha256: 'dd476dd0c2514e9b9be83aeb3853fac0763e0bdf4a71645407587d77c48a2d88',
  },
  tokenizer: {
    name: 'tokenizer.json',
    path: 'tokenizer.json',
    size: 17082730,
    sha256: '0b44a9d7b51c3c62626640cda0e2c2f70fdacdc25bbbd68038369d14ebdf4c39',
  },
  config: {
    name: 'tokenizer_config.json',
    path: 'tokenizer_config.json',
    size: 443,
    sha256: 'a1d6bc8734a6f635dc158508bef000f8e2e5a759c7d92f984b2c86e5ff53425b',
  },
};
const PACKAGES = {
  ort: {
    name: 'onnxruntime-web-1.31.1.tgz',
    path: 'onnxruntime-web/-/onnxruntime-web-1.31.1.tgz',
    size: 34586352,
    integrity: 'sha512-5GeH+bWQ+HxM10z7erGlsWqryrwMbSvm/1tkIsKTT48g0fI19VXVVC435t4t7VsPdSQeS7NmuZPXrQ73k82URw==',
    files: {
      'package/dist/ort.wasm.bundle.min.mjs': 'ort.wasm.bundle.min.mjs',
      'package/dist/ort-wasm-simd-threaded.wasm': 'ort-wasm-simd-threaded.wasm',
    },
  },
  tokenizers: {
    name: 'tokenizers-0.3.0.tgz',
    path: '@huggingface/tokenizers/-/tokenizers-0.3.0.tgz',
    size: 127299,
    integrity: 'sha512-QcDF5ptcpX7hy2UBY2cMfNXnixwlvnIfEb8KQQU+UrrpPJZ9DCCuD5aBYfhrAQB0Q/IL7R3aOOXKoCWEUUJkUA==',
    files: {
      'package/dist/tokenizers.min.mjs': 'tokenizers.min.mjs',
      'package/LICENSE': 'LICENSE-tokenizers.txt',
    },
  },
};
// npm's onnxruntime-web leaves out the notices of what is compiled into its .wasm.
const NOTICES = {
  name: 'onnxruntime-1.31.1-ThirdPartyNotices.txt',
  size: 338088,
  sha256: '143764b952fdb1a7c69ce653bfba74a7744d6a8a573bfb73e235fba356c83de3',
};
// The cut model the retrieval numbers in docs/经验库.md were measured with has exactly these bytes.
const CUT_MODEL_SHA256 = '0f1a757f2f097685dc5d4365272bbbdbad372c4c6b80da5089bc73c657cc9a23';

const PART_BYTES = 15_000_000;

const sha256 = (data) => createHash('sha256').update(data).digest('hex');

async function main() {
  const { values: options } = parseArgs({
    options: {
      hf: { type: 'string', default: 'https://huggingface.co' },
      npm: { type: 'string', default: 'https://registry.npmjs.org' },
      ort: { type: 'string', default: 'https://cdn.jsdelivr.net/gh/microsoft/onnxruntime@v1.31.1' },
      cache: { type: 'string', default: path.join(here, '.cache') },
      out: { type: 'string', default: path.join(here, 'dist') },
    },
  });
  const fetched = {};
  for (const [key, pin] of Object.entries(MODEL)) {
    const url = `${options.hf}/${REPOSITORY}/resolve/${REVISION}/${pin.path}`;
    fetched[key] = await fetchPinned(url, pin, options.cache);
  }
  for (const [key, pin] of Object.entries(PACKAGES)) {
    fetched[key] = await fetchPinned(`${options.npm}/${pin.path}`, pin, options.cache);
  }
  const notices = await fetchPinned(`${options.ort}/ThirdPartyNotices.txt`, NOTICES, options.cache);

  const files = {};
  const own = path.join(here, 'package');
  for (const name of fs.readdirSync(own)) files[name] = fs.readFileSync(path.join(own, name));
  files.LICENSE = fs.readFileSync(path.join(here, '..', '..', 'LICENSE'));
  for (const [key, pin] of Object.entries(PACKAGES)) {
    const inside = readTarGz(fs.readFileSync(fetched[key]), Object.keys(pin.files));
    for (const [from, to] of Object.entries(pin.files)) files[to] = inside[from];
  }

  files['NOTICES-onnxruntime.txt'] = fs.readFileSync(notices);

  const tokenizer = JSON.parse(fs.readFileSync(fetched.tokenizer, 'utf8'));
  const keep = parseIds(fs.readFileSync(path.join(here, 'kept-ids.txt'), 'utf8'));
  files['tokenizer.json'] = Buffer.from(JSON.stringify(cutTokenizer(tokenizer, keep)));
  files['tokenizer_config.json'] = fs.readFileSync(fetched.config);
  // The embedding tensors have one row per token, and the model has a few more than the tokenizer.
  const { model } = cutRows(fs.readFileSync(fetched.model), keep, tokenizer.model.vocab.length);
  if (sha256(model) !== CUT_MODEL_SHA256) {
    throw new Error(`the cut model is ${sha256(model)}, expected ${CUT_MODEL_SHA256}`);
  }
  for (let part = 0; part * PART_BYTES < model.length; part++) {
    files[`model.part${String(part).padStart(2, '0')}`] = model.subarray(part * PART_BYTES, (part + 1) * PART_BYTES);
  }

  const manifest = JSON.parse(files['nexteda-plugin.json'].toString('utf8'));
  manifest.files = Object.keys(files).filter((name) => name !== 'nexteda-plugin.json').sort();
  files['nexteda-plugin.json'] = Buffer.from(`${JSON.stringify(manifest, null, 2)}\n`);

  const zip = zipFiles(files);
  const total = checkLimits(files, zip);
  const folder = path.join(options.out, 'meaning-search');
  fs.rmSync(folder, { recursive: true, force: true });
  fs.mkdirSync(folder, { recursive: true });
  for (const [name, data] of Object.entries(files)) fs.writeFileSync(path.join(folder, name), data);
  const zipPath = path.join(options.out, `meaning-search-${manifest.version}.zip`);
  fs.writeFileSync(zipPath, zip);
  console.log(`${folder}: ${Object.keys(files).length} files, ${total} bytes`);
  console.log(`${zipPath}: ${zip.length} bytes, sha256 ${sha256(zip)}`);
}

main().catch((error) => {
  console.error(error.message);
  process.exitCode = 1;
});
