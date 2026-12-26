# What is in this package and where it comes from

Built by `optional-plugins/meaning-search/build.mjs` of NextEDA from the pinned files below. It is
not an official NextEDA, Hugging Face or Microsoft release.

| Files | From | Licence |
|---|---|---|
| `server.mjs`, `mcp.mjs`, `embedder.mjs`, `model.mjs`, `nexteda-plugin.json` | NextEDA, `optional-plugins/meaning-search/package/` | Apache-2.0, `LICENSE` |
| `model.part*`, `tokenizer.json`, `tokenizer_config.json` | https://huggingface.co/Xenova/multilingual-e5-small, revision `761b726dd34fb83930e26aab4e9ac3899aa1fa78` (`onnx/model_quantized.onnx`), an ONNX copy of https://huggingface.co/intfloat/multilingual-e5-small | MIT as the original model states, `LICENSE-model.txt`; the ONNX repository states no licence of its own |
| `ort.wasm.bundle.min.mjs`, `ort-wasm-simd-threaded.wasm` | npm `onnxruntime-web` 1.31.1, unchanged | MIT, `LICENSE-onnxruntime.txt`; what is compiled into it, `NOTICES-onnxruntime.txt` (https://github.com/microsoft/onnxruntime, tag `v1.31.1`) |
| `tokenizers.min.mjs` | npm `@huggingface/tokenizers` 0.3.0, unchanged | Apache-2.0, `LICENSE-tokenizers.txt` |

## Changes to the model

The vocabulary was cut from 250002 entries to 59000: Chinese characters and the words with them,
numbers, capitalised abbreviations, symbols and the Latin words most used in engineering text. The
rows of the other entries were removed from the embedding tensor, the ids in `tokenizer.json` were
numbered anew, and nothing else in the model was changed. The file was then split into parts of
15,000,000 bytes; joined in name order they are the model. Text in other languages gives poor
vectors with this copy.
