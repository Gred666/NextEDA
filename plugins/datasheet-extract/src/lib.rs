//! `nexteda.datasheet-extract`: reads parameter tables and text out of datasheets and crops their
//! pages to PNG. A WebAssembly plugin like any other.
//!
//! Two parsers that share no code read every page and check each other:
//! - Path 1: `pdfplumber` 0.4.1 (`lopdf 0.44` + `encoding_rs`) for structured vector tables & bboxes.
//! - Path 2: `hayro` 0.10.0 (`hayro-syntax` + `hayro-cmap` + `hayro-font` + `vello_cpu`) for
//!   independent content-stream glyph/coordinate cross-verification and native PNG cropping.

pub mod engine;
pub mod io;
pub mod selection;
pub mod tools;

pub use tools::serve_stdio;

pub const MAX_PDF_BYTES: u64 = 50 * 1024 * 1024;
pub const MAX_RECORD_BYTES: u64 = 1024 * 1024;
/// Datasheets one selection record is checked against.
pub const MAX_SELECTION_DATASHEETS: usize = 16;
pub const MAX_PDF_PAGES: usize = 500;
pub const MAX_EXTRACT_PAGES: usize = 8;
pub const MAX_TEXT_BYTES_PER_PAGE: usize = 200 * 1024;
pub const MAX_PAGE_RESULT_BYTES: usize = 512 * 1024;
pub const MAX_PAGE_CELLS: usize = 20_000;
pub const MIN_DPI: u32 = 72;
pub const MAX_DPI: u32 = 300;
pub const DEFAULT_DPI: u32 = 200;
pub const MAX_CROP_SIDE_PX: u32 = 8_192;
pub const MAX_CROP_PIXELS: u64 = 20_000_000;
pub const MAX_AUTO_CROPS_PER_PAGE: usize = 16;
