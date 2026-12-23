# NextEDA Datasheet Parameter Extraction Plugin (`nexteda.datasheet-extract`)

Layer 2 standard MCP process plugin (`kind: "process"`, `license: "Apache-2.0"`, zero external DLLs, 100% pure safe Rust) for extracting verifiable datasheet parameters from local semiconductor PDF files.

## Dual Independent Engine Architecture

1. **Path 1 (`pdfplumber 0.4.1`, Apache-2.0, built on `lopdf 0.44` + `encoding_rs`)**: extracts structured vector tables, cell bounding boxes (`BBox`), text lines, and image inventory.
2. **Path 2 (`hayro 0.10.0`, Apache-2.0 OR MIT, `#![forbid(unsafe_code)]`, built on `hayro-syntax` + `hayro-cmap` + `hayro-font` + `vello_cpu`)**: independently parses PDF syntax, interprets content streams via `Device::draw_glyph_run` to cross-verify every cell bbox with 61 embedded Adobe CMaps (including `Adobe-GB1`), and rasterizes 200 DPI PNG page/row crops via `hayro::render_into`.

## Evidence & Safety Boundaries

- **Zero Silent Errors**: a parameter receives `evidenceSource: "datasheet"` only when `textLayer == "ok"`, `agreement == "agreed"`, and `textCheck == "match"`. Any disagreement, missing glyph, garbled glyph (`\uFFFD`/`\uFFFE`/PUA), or image-only scanned page is marked `evidenceSource: "unverified"` with an automatic 200 DPI PNG crop written into the host-assigned run directory (`_meta["io.nexteda/runDir"]`).
- **SHA-256 Byte Binding**: reads the PDF once into memory (capped at 50 MiB / 500 pages, rejecting symlinks and encrypted files) and binds every output fact to the exact file SHA-256.
- **Zero Network & Minimal Permissions**: `filesystem: "project-readonly"`, `output: "run-dir"`, `network: "none"`, `credentials: []`, `externalBinary: []`.

## Part Selection Check

`datasheet_check_selection` reads a selection record written by the model and reports five gates (identity, datasheet parameters, worst-case margin, pinout, stock), each `pass`, `unverified` or `fail`. Identity comes from a library readback file, numbers from the cited line of the SHA-256-named PDF in `datasheetDir`, stock from a query file; margins are computed by the plugin. The record format and its limits are described in `docs/器件选型.md`.
