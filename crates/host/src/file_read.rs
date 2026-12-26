//! Encoding-aware, byte-offset paginated file reading and constant-memory streaming
//! keyword search for visible project files.

use crate::workspace::{DEFAULT_READ_MAX_BYTES, MAX_READ_BYTES, resolve_visible_file};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::VecDeque;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

pub const DEFAULT_CONTEXT_LINES: u32 = 2;
pub const MAX_CONTEXT_LINES: u32 = 10;
pub const DEFAULT_MAX_MATCHES: u32 = 20;
pub const MAX_MAX_MATCHES: u32 = 100;
const DETECT_SAMPLE_BYTES: usize = 64 * 1024;
const STREAM_CHUNK_BYTES: usize = 64 * 1024;
const LONG_LINE_RAW_THRESHOLD: usize = 16 * 1024;
const MAX_QUERY_BYTES: usize = 2 * 1024;
const CLIP_AROUND_CHARS: usize = 80;
const MAX_UNCLIPPED_LINE_CHARS: usize = CLIP_AROUND_CHARS * 2 + 80;
const MAX_CONTEXT_LINE_CHARS: usize = 160;
const GB18030_RESYNC_WINDOW: usize = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TextEncoding {
    #[serde(rename = "utf-8")]
    Utf8,
    #[serde(rename = "utf-8-bom")]
    Utf8Bom,
    #[serde(rename = "gb18030")]
    Gb18030,
    #[serde(rename = "utf-16le")]
    Utf16Le,
    #[serde(rename = "utf-16be")]
    Utf16Be,
}

impl TextEncoding {
    fn is_utf16(self) -> bool {
        matches!(self, Self::Utf16Le | Self::Utf16Be)
    }

    fn is_utf16_le(self) -> bool {
        matches!(self, Self::Utf16Le)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileReadResult {
    pub path: String,
    pub content: String,
    pub encoding: TextEncoding,
    pub encoding_uncertain: bool,
    pub size_bytes: u64,
    pub offset_bytes: u64,
    pub bytes_read: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_offset_bytes: Option<u64>,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileSearchOptions {
    pub case_sensitive: bool,
    pub context_lines: u32,
    pub max_matches: u32,
}

impl Default for FileSearchOptions {
    fn default() -> Self {
        Self {
            case_sensitive: false,
            context_lines: DEFAULT_CONTEXT_LINES,
            max_matches: DEFAULT_MAX_MATCHES,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchMatch {
    pub line: u64,
    pub byte_offset: u64,
    pub line_text: String,
    pub before: Vec<String>,
    pub after: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileSearchResult {
    pub path: String,
    pub encoding: TextEncoding,
    pub encoding_uncertain: bool,
    pub size_bytes: u64,
    pub query: String,
    pub total_matches: u64,
    pub truncated: bool,
    pub matches: Vec<SearchMatch>,
}

#[derive(Debug, Clone, Copy)]
struct DetectedEncoding {
    encoding: TextEncoding,
    bom_len: usize,
    uncertain: bool,
    seen_non_ascii_utf8: bool,
}

/// Backward-compatible helper reading from byte offset 0.
pub fn read_visible_file(root: &Path, rel: &str, max_bytes: usize) -> Result<FileReadResult> {
    read_visible_file_range(root, rel, 0, max_bytes)
}

/// Path-safe, encoding-aware, byte-offset paginated read of a visible project file.
pub fn read_visible_file_range(
    root: &Path,
    rel: &str,
    offset_bytes: u64,
    max_bytes: usize,
) -> Result<FileReadResult> {
    let cap = max_bytes.clamp(1, MAX_READ_BYTES);
    let (norm, full, _) = resolve_visible_file(root, rel)?;
    let mut file = File::open(&full)?;
    let meta = file.metadata()?;
    ensure!(meta.is_file(), "path is not a regular file: {norm}");
    let size_bytes = meta.len();

    let mut detected = probe_encoding(&mut file, size_bytes, &norm)?;
    if offset_bytes >= size_bytes {
        return Ok(FileReadResult {
            path: norm,
            content: String::new(),
            encoding: detected.encoding,
            encoding_uncertain: detected.uncertain,
            size_bytes,
            offset_bytes,
            bytes_read: 0,
            next_offset_bytes: None,
            truncated: false,
        });
    }

    let bom_u64 = detected.bom_len as u64;
    let (reported_offset, mut data_start) = if offset_bytes == 0 {
        (0u64, bom_u64)
    } else if offset_bytes < bom_u64 {
        (bom_u64, bom_u64)
    } else {
        let aligned = align_start_offset(&mut file, offset_bytes, bom_u64, detected.encoding)?;
        (aligned, aligned)
    };

    if data_start >= size_bytes {
        let bytes_read = usize::try_from(size_bytes.saturating_sub(reported_offset)).unwrap_or(0);
        return Ok(FileReadResult {
            path: norm,
            content: String::new(),
            encoding: detected.encoding,
            encoding_uncertain: detected.uncertain,
            size_bytes,
            offset_bytes: reported_offset,
            bytes_read,
            next_offset_bytes: None,
            truncated: false,
        });
    }

    let bom_accounted = usize::try_from(data_start.saturating_sub(reported_offset)).unwrap_or(0);
    let payload_budget = cap.saturating_sub(bom_accounted);
    let available = usize::try_from(size_bytes - data_start).unwrap_or(usize::MAX);
    let read_len = payload_budget.saturating_add(4).min(available);
    let mut buf = read_exact_at(&mut file, data_start, read_len)?;
    let more_after_buf = (data_start + buf.len() as u64) < size_bytes;

    // If header probe was pure ASCII (tentatively UTF-8) and this later chunk is valid GB18030,
    // upgrade seamlessly: all prior ASCII bytes decode identically in UTF-8 and GB18030.
    if detected.encoding == TextEncoding::Utf8 && !detected.seen_non_ascii_utf8 {
        validate_no_binary_bytes(&buf, &norm)?;
        if is_hard_utf8_error(&buf, more_after_buf) {
            let new_start = align_start_offset(&mut file, offset_bytes, 0, TextEncoding::Gb18030)?;
            if new_start != data_start {
                data_start = new_start;
                let avail2 = usize::try_from(size_bytes - data_start).unwrap_or(usize::MAX);
                let len2 = cap.saturating_add(4).min(avail2);
                buf = read_exact_at(&mut file, data_start, len2)?;
            }
            detected.encoding = TextEncoding::Gb18030;
            detected.uncertain = true;
        }
    }

    let final_reported = if offset_bytes == 0 { 0 } else { data_start };
    let final_bom_accounted =
        usize::try_from(data_start.saturating_sub(final_reported)).unwrap_or(0);
    let final_budget = cap.saturating_sub(final_bom_accounted);
    let is_at_eof_after_buf = data_start + buf.len() as u64 >= size_bytes;

    let take_len = select_chunk_end(
        &buf,
        final_budget,
        detected.encoding,
        !is_at_eof_after_buf,
        &norm,
    )?;
    let content = decode_chunk_strict(&buf[..take_len], detected.encoding, &norm)?;
    let end_pos = data_start + take_len as u64;
    let next_offset_bytes = (end_pos < size_bytes).then_some(end_pos);
    let truncated = next_offset_bytes.is_some();
    let bytes_read = usize::try_from(end_pos - final_reported).unwrap_or(take_len);

    Ok(FileReadResult {
        path: norm,
        content,
        encoding: detected.encoding,
        encoding_uncertain: detected.uncertain,
        size_bytes,
        offset_bytes: final_reported,
        bytes_read,
        next_offset_bytes,
        truncated,
    })
}

/// Path-safe, constant-memory streaming keyword search across a visible project file.
pub fn search_visible_file(
    root: &Path,
    rel: &str,
    query: &str,
    opts: FileSearchOptions,
) -> Result<FileSearchResult> {
    let (norm, full, _) = resolve_visible_file(root, rel)?;
    ensure!(!query.is_empty(), "parameter \"query\" must not be empty");
    ensure!(
        query.len() <= MAX_QUERY_BYTES,
        "parameter \"query\" exceeds maximum length of {MAX_QUERY_BYTES} bytes"
    );
    ensure!(
        !query.contains(['\n', '\r']),
        "parameter \"query\" must not contain newline characters"
    );
    ensure!(
        opts.context_lines <= MAX_CONTEXT_LINES,
        "parameter \"contextLines\" must be between 0 and {MAX_CONTEXT_LINES}"
    );
    ensure!(
        (1..=MAX_MAX_MATCHES).contains(&opts.max_matches),
        "parameter \"maxMatches\" must be between 1 and {MAX_MAX_MATCHES}"
    );

    let mut file = File::open(&full)?;
    let meta = file.metadata()?;
    ensure!(meta.is_file(), "path is not a regular file: {norm}");
    let size_bytes = meta.len();

    let mut detected = probe_encoding(&mut file, size_bytes, &norm)?;
    file.seek(SeekFrom::Start(detected.bom_len as u64))?;

    let matcher = Matcher::new(query, opts.case_sensitive);
    let context_lines = opts.context_lines as usize;
    let max_matches = opts.max_matches as usize;

    let mut state = StreamSearchState::new(
        norm.clone(),
        detected.bom_len as u64,
        context_lines,
        max_matches,
    );

    let mut read_tmp = vec![0u8; STREAM_CHUNK_BYTES];
    let mut eof = false;

    loop {
        if !eof && state.avail().len() < STREAM_CHUNK_BYTES {
            state.compact_if_needed();
            let n = file.read(&mut read_tmp)?;
            if n == 0 {
                eof = true;
            } else {
                state.raw_buf.extend_from_slice(&read_tmp[..n]);
            }
        }

        if state.avail().is_empty() {
            if eof {
                break;
            }
            continue;
        }

        // Drain as many complete lines/segments as available in `raw_buf`.
        let mut progressed = false;
        loop {
            let avail_len = state.avail().len();
            if avail_len == 0 {
                break;
            }

            let nl = find_raw_lf(state.avail(), detected.encoding);
            let nl_len = if detected.encoding.is_utf16() { 2 } else { 1 };

            if !state.in_long_line {
                if let Some(nl_pos) = nl {
                    if nl_pos <= LONG_LINE_RAW_THRESHOLD {
                        state.process_normal_line(
                            nl_pos,
                            nl_pos + nl_len,
                            &mut detected,
                            &matcher,
                        )?;
                        progressed = true;
                        continue;
                    }
                } else if eof && avail_len <= LONG_LINE_RAW_THRESHOLD {
                    state.process_normal_line(avail_len, avail_len, &mut detected, &matcher)?;
                    progressed = true;
                    continue;
                } else if !eof && avail_len <= LONG_LINE_RAW_THRESHOLD {
                    break;
                }
            }

            // Huge single-line streaming path: process bounded aligned segments with overlap.
            let (seg_raw_len, after_consume, is_line_end) = match nl {
                Some(nl_pos) if nl_pos <= LONG_LINE_RAW_THRESHOLD => {
                    (nl_pos, nl_pos + nl_len, true)
                }
                None if eof && avail_len <= LONG_LINE_RAW_THRESHOLD => (avail_len, avail_len, true),
                _ => {
                    if !eof && avail_len < LONG_LINE_RAW_THRESHOLD {
                        break;
                    }
                    let cut = select_segment_boundary(
                        state.avail(),
                        LONG_LINE_RAW_THRESHOLD,
                        &mut detected,
                        &state.path,
                    )?;
                    (cut, cut, false)
                }
            };

            state.process_long_line_segment(
                seg_raw_len,
                after_consume,
                is_line_end,
                query,
                &mut detected,
                &matcher,
            )?;
            progressed = true;
        }

        if !progressed && eof {
            break;
        }
    }

    let truncated = state.total_matches > state.matches.len() as u64;
    Ok(FileSearchResult {
        path: norm,
        encoding: detected.encoding,
        encoding_uncertain: detected.uncertain,
        size_bytes,
        query: query.to_owned(),
        total_matches: state.total_matches,
        truncated,
        matches: state.matches,
    })
}

/// MCP dispatch entry point for `workspace_read_file`.
pub(crate) fn handle_mcp_read_file(root: &Path, args: &Value) -> Result<Value> {
    let map = args
        .as_object()
        .context("workspace_read_file arguments must be an object")?;
    ensure_known_keys(
        map,
        &[
            "path",
            "offsetBytes",
            "maxBytes",
            "query",
            "caseSensitive",
            "contextLines",
            "maxMatches",
        ],
    )?;

    let path = map
        .get("path")
        .and_then(Value::as_str)
        .context("missing string parameter \"path\"")?;
    let offset_bytes = parse_optional_u64(map, "offsetBytes", 0)?;
    let max_bytes =
        parse_optional_usize_in_range(map, "maxBytes", DEFAULT_READ_MAX_BYTES, 1, MAX_READ_BYTES)?;
    let query = parse_optional_str(map, "query")?;
    let case_sensitive = parse_optional_bool(map, "caseSensitive", false)?;
    let context_lines = parse_optional_u32_in_range(
        map,
        "contextLines",
        DEFAULT_CONTEXT_LINES,
        0,
        MAX_CONTEXT_LINES,
    )?;
    let max_matches =
        parse_optional_u32_in_range(map, "maxMatches", DEFAULT_MAX_MATCHES, 1, MAX_MAX_MATCHES)?;

    if let Some(q) = query {
        // Validate path safety before checking mode-specific parameter combinations.
        let _ = resolve_visible_file(root, path)?;
        ensure!(
            offset_bytes == 0,
            "parameter \"offsetBytes\" cannot be combined with \"query\"; omit \"query\" to read from a byte offset"
        );
        let res = search_visible_file(
            root,
            path,
            q,
            FileSearchOptions {
                case_sensitive,
                context_lines,
                max_matches,
            },
        )?;
        Ok(serde_json::to_value(res)?)
    } else {
        let res = read_visible_file_range(root, path, offset_bytes, max_bytes)?;
        Ok(serde_json::to_value(res)?)
    }
}

// ---------------------------------------------------------------------------
// Encoding detection & validation
// ---------------------------------------------------------------------------

fn probe_encoding(file: &mut File, size_bytes: u64, norm: &str) -> Result<DetectedEncoding> {
    if size_bytes == 0 {
        return Ok(DetectedEncoding {
            encoding: TextEncoding::Utf8,
            bom_len: 0,
            uncertain: false,
            seen_non_ascii_utf8: false,
        });
    }
    let sample_len = usize::try_from(size_bytes.min(DETECT_SAMPLE_BYTES as u64)).unwrap_or(0);
    let sample = read_exact_at(file, 0, sample_len)?;
    let truncated = size_bytes > sample.len() as u64;

    // 1. BOM sniff
    if sample.starts_with(&[0xEF, 0xBB, 0xBF]) {
        let body = &sample[3..];
        validate_no_binary_bytes(body, norm)?;
        let valid_len = validate_utf8_prefix(body, truncated, norm)?;
        let seen_non_ascii = body[..valid_len].iter().any(|&b| b >= 0x80);
        return Ok(DetectedEncoding {
            encoding: TextEncoding::Utf8Bom,
            bom_len: 3,
            uncertain: false,
            seen_non_ascii_utf8: seen_non_ascii,
        });
    }
    if sample.starts_with(&[0xFF, 0xFE]) {
        ensure!(
            size_bytes.is_multiple_of(2),
            "file {norm:?} has UTF-16LE BOM but odd byte length ({size_bytes})"
        );
        let body = &sample[2..];
        let even = body.len() & !1;
        validate_utf16_bytes(&body[..even], true, truncated, norm)?;
        return Ok(DetectedEncoding {
            encoding: TextEncoding::Utf16Le,
            bom_len: 2,
            uncertain: false,
            seen_non_ascii_utf8: false,
        });
    }
    if sample.starts_with(&[0xFE, 0xFF]) {
        ensure!(
            size_bytes.is_multiple_of(2),
            "file {norm:?} has UTF-16BE BOM but odd byte length ({size_bytes})"
        );
        let body = &sample[2..];
        let even = body.len() & !1;
        validate_utf16_bytes(&body[..even], false, truncated, norm)?;
        return Ok(DetectedEncoding {
            encoding: TextEncoding::Utf16Be,
            bom_len: 2,
            uncertain: false,
            seen_non_ascii_utf8: false,
        });
    }

    // 2. BOM-less UTF-16LE / UTF-16BE odd/even-NUL heuristic on ASCII-heavy text
    if size_bytes >= 2
        && size_bytes.is_multiple_of(2)
        && sample.contains(&0)
        && let Some(enc) = detect_bomless_utf16(&sample, truncated, norm)
    {
        return Ok(DetectedEncoding {
            encoding: enc,
            bom_len: 0,
            uncertain: true,
            seen_non_ascii_utf8: false,
        });
    }

    // 3. Binary rejection (NUL bytes or excessive control bytes)
    validate_no_binary_bytes(&sample, norm)?;

    // 4. Strict UTF-8 validation
    if let Ok(valid_len) = validate_utf8_prefix(&sample, truncated, norm) {
        let seen_non_ascii = sample[..valid_len].iter().any(|&b| b >= 0x80);
        return Ok(DetectedEncoding {
            encoding: TextEncoding::Utf8,
            bom_len: 0,
            uncertain: false,
            seen_non_ascii_utf8: seen_non_ascii,
        });
    }

    // 5. Strict GB18030 validation (uncertain because no BOM)
    if let Ok(prefix_len) = gb18030_complete_prefix(&sample, truncated)
        && encoding_rs::GB18030
            .decode_without_bom_handling_and_without_replacement(&sample[..prefix_len])
            .is_some()
    {
        return Ok(DetectedEncoding {
            encoding: TextEncoding::Gb18030,
            bom_len: 0,
            uncertain: true,
            seen_non_ascii_utf8: false,
        });
    }

    bail!("file {norm:?} is not valid UTF-8, GB18030, or UTF-16 text (binary file?)")
}

fn is_ascii_text_byte(b: u8) -> bool {
    (0x20..=0x7E).contains(&b) || matches!(b, b'\t' | b'\n' | b'\r' | 0x0C)
}

fn is_disallowed_control_byte(b: u8) -> bool {
    (b < 0x20 && !matches!(b, b'\t' | b'\n' | b'\r' | 0x0C)) || b == 0x7F
}

fn detect_bomless_utf16(sample: &[u8], truncated: bool, norm: &str) -> Option<TextEncoding> {
    let even_len = sample.len() & !1;
    if even_len < 2 {
        return None;
    }
    let slice = &sample[..even_len];
    let units = even_len / 2;
    let mut ascii_le = 0usize;
    let mut ascii_be = 0usize;
    let mut odd_nuls = 0usize;
    let mut even_nuls = 0usize;

    for pair in slice.chunks_exact(2) {
        let (b0, b1) = (pair[0], pair[1]);
        if b0 == 0 && b1 == 0 {
            return None;
        }
        if b1 == 0 {
            odd_nuls += 1;
            if is_ascii_text_byte(b0) {
                ascii_le += 1;
            }
        }
        if b0 == 0 {
            even_nuls += 1;
            if is_ascii_text_byte(b1) {
                ascii_be += 1;
            }
        }
    }

    // Require ASCII-heavy text (>= 60% ASCII/whitespace code units) and clear endianness dominance
    // so NUL-delimited C strings like "abc\0def\0" are rejected as binary.
    if ascii_le * 10 >= units * 6
        && even_nuls * 10 <= odd_nuls
        && validate_utf16_bytes(slice, true, truncated, norm).is_ok()
    {
        return Some(TextEncoding::Utf16Le);
    }
    if ascii_be * 10 >= units * 6
        && odd_nuls * 10 <= even_nuls
        && validate_utf16_bytes(slice, false, truncated, norm).is_ok()
    {
        return Some(TextEncoding::Utf16Be);
    }
    None
}

fn validate_no_binary_bytes(bytes: &[u8], norm: &str) -> Result<()> {
    if bytes.contains(&0) {
        bail!("binary file rejected (NUL byte found): {norm:?}");
    }
    let ctrl = bytes
        .iter()
        .filter(|&&b| is_disallowed_control_byte(b))
        .count();
    if !bytes.is_empty() && ctrl * 50 > bytes.len() {
        bail!("binary file rejected (excessive control bytes): {norm:?}");
    }
    Ok(())
}

fn validate_utf8_prefix(
    bytes: &[u8],
    allow_trailing_incomplete: bool,
    norm: &str,
) -> Result<usize> {
    match std::str::from_utf8(bytes) {
        Ok(_) => Ok(bytes.len()),
        Err(err) if allow_trailing_incomplete && err.error_len().is_none() => Ok(err.valid_up_to()),
        Err(_) => bail!("file {norm:?} contains invalid UTF-8 bytes"),
    }
}

fn is_hard_utf8_error(bytes: &[u8], allow_trailing_incomplete: bool) -> bool {
    match std::str::from_utf8(bytes) {
        Ok(_) => false,
        Err(err) => !(allow_trailing_incomplete && err.error_len().is_none()),
    }
}

fn read_u16_unit(pair: &[u8], le: bool) -> u16 {
    if le {
        u16::from_le_bytes([pair[0], pair[1]])
    } else {
        u16::from_be_bytes([pair[0], pair[1]])
    }
}

fn validate_utf16_bytes(
    bytes: &[u8],
    le: bool,
    allow_trailing_high_surrogate: bool,
    norm: &str,
) -> Result<()> {
    ensure!(
        bytes.len().is_multiple_of(2),
        "file {norm:?} has odd byte length for UTF-16"
    );
    let total_units = bytes.len() / 2;
    let mut expect_low = false;
    let mut ctrl_units = 0usize;

    for pair in bytes.chunks_exact(2) {
        let u = read_u16_unit(pair, le);
        ensure!(
            u != 0x0000,
            "binary file rejected (UTF-16 NUL code unit): {norm:?}"
        );
        if expect_low {
            ensure!(
                (0xDC00..=0xDFFF).contains(&u),
                "file {norm:?} contains unpaired UTF-16 high surrogate"
            );
            expect_low = false;
            continue;
        }
        if (0xD800..=0xDBFF).contains(&u) {
            expect_low = true;
            continue;
        }
        ensure!(
            !(0xDC00..=0xDFFF).contains(&u),
            "file {norm:?} contains unpaired UTF-16 low surrogate"
        );
        ensure!(
            u != 0xFFFE && u != 0xFFFF,
            "file {norm:?} contains invalid UTF-16 noncharacter (0x{u:04X})"
        );
        if (u < 0x20 && !matches!(u, 0x09 | 0x0A | 0x0D | 0x0C)) || u == 0x7F {
            ctrl_units += 1;
        }
    }
    ensure!(
        !expect_low || allow_trailing_high_surrogate,
        "file {norm:?} ends with unpaired UTF-16 high surrogate"
    );
    ensure!(
        total_units == 0 || ctrl_units * 50 <= total_units,
        "binary file rejected (excessive UTF-16 control units): {norm:?}"
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// Deterministic boundary alignment & decoding
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GbStep {
    Complete(usize),
    Incomplete,
    Invalid,
}

fn gb18030_step(bytes: &[u8]) -> GbStep {
    let b1 = bytes[0];
    if b1 <= 0x80 {
        return GbStep::Complete(1);
    }
    if b1 == 0xFF {
        return GbStep::Invalid;
    }
    if bytes.len() < 2 {
        return GbStep::Incomplete;
    }
    let b2 = bytes[1];
    if (0x40..=0x7E).contains(&b2) || (0x80..=0xFE).contains(&b2) {
        return GbStep::Complete(2);
    }
    if (0x30..=0x39).contains(&b2) {
        if bytes.len() < 3 {
            return GbStep::Incomplete;
        }
        let b3 = bytes[2];
        if !(0x81..=0xFE).contains(&b3) {
            return GbStep::Invalid;
        }
        if bytes.len() < 4 {
            return GbStep::Incomplete;
        }
        let b4 = bytes[3];
        if !(0x30..=0x39).contains(&b4) {
            return GbStep::Invalid;
        }
        return GbStep::Complete(4);
    }
    GbStep::Invalid
}

fn gb18030_complete_prefix(bytes: &[u8], allow_trailing_incomplete: bool) -> Result<usize> {
    let mut i = 0;
    while i < bytes.len() {
        match gb18030_step(&bytes[i..]) {
            GbStep::Complete(len) => i += len,
            GbStep::Incomplete if allow_trailing_incomplete => return Ok(i),
            GbStep::Incomplete | GbStep::Invalid => bail!("invalid GB18030 byte sequence"),
        }
    }
    Ok(i)
}

/// Align an arbitrary caller-supplied start offset to an exact character boundary.
fn align_start_offset(
    file: &mut File,
    offset: u64,
    bom_len: u64,
    encoding: TextEncoding,
) -> Result<u64> {
    if offset <= bom_len {
        return Ok(bom_len);
    }
    match encoding {
        TextEncoding::Utf8 | TextEncoding::Utf8Bom => {
            let back = (offset - bom_len).min(3);
            let probe_start = offset - back;
            let probe = read_exact_at(file, probe_start, (back + 1) as usize)?;
            let mut idx = back as usize;
            while idx > 0 && (probe[idx] & 0xC0) == 0x80 {
                idx -= 1;
            }
            Ok(probe_start + idx as u64)
        }
        TextEncoding::Utf16Le | TextEncoding::Utf16Be => {
            let mut pos = offset & !1;
            if pos < bom_len {
                return Ok(bom_len);
            }
            if pos >= bom_len + 2 {
                let pair = read_exact_at(file, pos, 2)?;
                if pair.len() == 2 {
                    let u = read_u16_unit(&pair, encoding.is_utf16_le());
                    if (0xDC00..=0xDFFF).contains(&u) {
                        pos -= 2;
                    }
                }
            }
            Ok(pos)
        }
        TextEncoding::Gb18030 => {
            // Every byte < 0x30 (whitespace, newlines, commas, ASCII punctuation) can never appear
            // as byte 2, 3, or 4 of any GB18030 sequence, so it is an exact synchronization anchor.
            let win_len = offset.min(GB18030_RESYNC_WINDOW as u64) as usize;
            let win_start = offset - win_len as u64;
            let win = read_exact_at(file, win_start, win_len)?;
            let anchor_rel = if win_start == 0 {
                Some(0usize)
            } else {
                win.iter().rposition(|&b| b < 0x30).map(|pos| pos + 1)
            };
            if let Some(start_rel) = anchor_rel {
                let mut i = start_rel;
                while i < win.len() {
                    match gb18030_step(&win[i..]) {
                        GbStep::Complete(len) => i += len,
                        GbStep::Incomplete => {
                            // `offset` landed inside the multi-byte char starting at `win_start + i`.
                            return Ok(win_start + i as u64);
                        }
                        GbStep::Invalid => break,
                    }
                }
                return Ok(offset);
            }
            // No < 0x30 sync byte in the preceding 64 KiB (e.g. uninterrupted CJK stream):
            // sequential pagination via `nextOffsetBytes` is already aligned; verify forward.
            Ok(offset)
        }
    }
}

/// Select the largest complete character boundary `<= budget`, guaranteeing at least one complete
/// character whenever `buf` is non-empty so pagination always makes forward progress.
fn select_chunk_end(
    buf: &[u8],
    budget: usize,
    encoding: TextEncoding,
    more_bytes_follow: bool,
    norm: &str,
) -> Result<usize> {
    if buf.is_empty() {
        return Ok(0);
    }
    match encoding {
        TextEncoding::Utf8 | TextEncoding::Utf8Bom => {
            validate_no_binary_bytes(buf, norm)?;
            let limit = budget.min(buf.len());
            if limit > 0 {
                match std::str::from_utf8(&buf[..limit]) {
                    Ok(_) => return Ok(limit),
                    Err(err) if err.error_len().is_none() && err.valid_up_to() > 0 => {
                        return Ok(err.valid_up_to());
                    }
                    Err(err) if err.error_len().is_some() => {
                        bail!("file {norm:?} contains invalid UTF-8 bytes");
                    }
                    Err(_) => {}
                }
            }
            // Budget was smaller than the first character: take the first complete UTF-8 char.
            let valid_len = validate_utf8_prefix(buf, more_bytes_follow, norm)?;
            let first = std::str::from_utf8(&buf[..valid_len])?
                .chars()
                .next()
                .context("unexpected empty UTF-8 buffer")?;
            Ok(first.len_utf8())
        }
        TextEncoding::Gb18030 => {
            validate_no_binary_bytes(buf, norm)?;
            let limit = budget.min(buf.len());
            let mut i = 0;
            while i < limit {
                match gb18030_step(&buf[i..]) {
                    GbStep::Complete(len) => {
                        if i + len <= limit {
                            i += len;
                        } else if i == 0 {
                            // Budget smaller than first char: emit the single complete char.
                            return Ok(len);
                        } else {
                            break;
                        }
                    }
                    GbStep::Incomplete if more_bytes_follow => break,
                    GbStep::Incomplete | GbStep::Invalid => {
                        bail!("file {norm:?} contains invalid GB18030 byte sequence");
                    }
                }
            }
            if i == 0 {
                match gb18030_step(buf) {
                    GbStep::Complete(len) => Ok(len),
                    GbStep::Incomplete | GbStep::Invalid => {
                        bail!("file {norm:?} contains invalid GB18030 byte sequence")
                    }
                }
            } else {
                Ok(i)
            }
        }
        TextEncoding::Utf16Le | TextEncoding::Utf16Be => {
            let le = encoding.is_utf16_le();
            let mut end = (budget.min(buf.len())) & !1;
            if end == 0 {
                ensure!(buf.len() >= 2, "file {norm:?} truncated mid-UTF-16 unit");
                let first = read_u16_unit(&buf[..2], le);
                if (0xD800..=0xDBFF).contains(&first) {
                    ensure!(
                        buf.len() >= 4,
                        "file {norm:?} ends with unpaired UTF-16 high surrogate"
                    );
                    return Ok(4);
                }
                return Ok(2);
            }
            let last = read_u16_unit(&buf[end - 2..end], le);
            if (0xD800..=0xDBFF).contains(&last) {
                if end > 2 {
                    end -= 2;
                } else {
                    ensure!(
                        buf.len() >= 4,
                        "file {norm:?} ends with unpaired UTF-16 high surrogate"
                    );
                    end = 4;
                }
            }
            Ok(end)
        }
    }
}

fn decode_chunk_strict(bytes: &[u8], encoding: TextEncoding, norm: &str) -> Result<String> {
    match encoding {
        TextEncoding::Utf8 | TextEncoding::Utf8Bom => {
            validate_no_binary_bytes(bytes, norm)?;
            let s = std::str::from_utf8(bytes)
                .with_context(|| format!("file {norm:?} contains invalid UTF-8 bytes"))?;
            Ok(s.to_owned())
        }
        TextEncoding::Gb18030 => {
            validate_no_binary_bytes(bytes, norm)?;
            let s = encoding_rs::GB18030
                .decode_without_bom_handling_and_without_replacement(bytes)
                .with_context(|| format!("file {norm:?} contains invalid GB18030 bytes"))?;
            Ok(s.into_owned())
        }
        TextEncoding::Utf16Le | TextEncoding::Utf16Be => {
            let le = encoding.is_utf16_le();
            validate_utf16_bytes(bytes, le, false, norm)?;
            let enc = if le {
                encoding_rs::UTF_16LE
            } else {
                encoding_rs::UTF_16BE
            };
            let s = enc
                .decode_without_bom_handling_and_without_replacement(bytes)
                .with_context(|| format!("file {norm:?} contains invalid UTF-16 bytes"))?;
            Ok(s.into_owned())
        }
    }
}

fn read_exact_at(file: &mut File, offset: u64, len: usize) -> Result<Vec<u8>> {
    file.seek(SeekFrom::Start(offset))?;
    let mut buf = vec![0u8; len];
    let mut read_total = 0;
    while read_total < len {
        let n = file.read(&mut buf[read_total..])?;
        if n == 0 {
            break;
        }
        read_total += n;
    }
    buf.truncate(read_total);
    Ok(buf)
}

// ---------------------------------------------------------------------------
// Constant-memory streaming keyword search
// ---------------------------------------------------------------------------

enum Matcher {
    Exact(String),
    AsciiInsensitive { lower: Vec<u8> },
    UnicodeInsensitive { lower: String },
}

impl Matcher {
    fn new(query: &str, case_sensitive: bool) -> Self {
        if case_sensitive || !query_has_case(query) {
            Self::Exact(query.to_owned())
        } else if query.is_ascii() {
            Self::AsciiInsensitive {
                lower: query.as_bytes().to_ascii_lowercase(),
            }
        } else {
            Self::UnicodeInsensitive {
                lower: query.to_lowercase(),
            }
        }
    }

    /// Find the first match at or after `from_byte` in `haystack`, returning `(start, end)` byte indices.
    /// It is called once per match, so it may only read up to the match it returns: anything that
    /// walks the whole rest of the line turns a long line full of matches into minutes.
    fn find_from(&self, haystack: &str, from_byte: usize) -> Option<(usize, usize)> {
        let tail = haystack.get(from_byte..)?;
        match self {
            Self::Exact(q) => tail
                .find(q.as_str())
                .map(|rel| (from_byte + rel, from_byte + rel + q.len())),
            Self::AsciiInsensitive { lower } => find_ascii_case_insensitive(tail.as_bytes(), lower)
                .map(|rel| (from_byte + rel, from_byte + rel + lower.len())),
            Self::UnicodeInsensitive { lower } => find_unicode_case_insensitive_span(tail, lower)
                .map(|(s, e)| (from_byte + s, from_byte + e)),
        }
    }
}

fn query_has_case(s: &str) -> bool {
    s.chars().any(|c| {
        let mut lo = c.to_lowercase();
        let mut up = c.to_uppercase();
        lo.next() != Some(c) || lo.next().is_some() || up.next() != Some(c) || up.next().is_some()
    })
}

fn find_ascii_case_insensitive(haystack: &[u8], needle_lower: &[u8]) -> Option<usize> {
    let nlen = needle_lower.len();
    if nlen == 0 || haystack.len() < nlen {
        return None;
    }
    let first = needle_lower[0];
    let first_upper = first.to_ascii_uppercase();
    let end = haystack.len() - nlen;
    let mut i = 0;
    while i <= end {
        let b = haystack[i];
        if (b == first || b == first_upper)
            && haystack[i..i + nlen].eq_ignore_ascii_case(needle_lower)
        {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn find_unicode_case_insensitive_span(
    haystack: &str,
    needle_lower: &str,
) -> Option<(usize, usize)> {
    let needle_chars: Vec<char> = needle_lower.chars().collect();
    if needle_chars.is_empty() {
        return None;
    }
    for (start_idx, _) in haystack.char_indices() {
        let mut ni = 0;
        let mut matched_end = None;
        for (rel_idx, ch) in haystack[start_idx..].char_indices() {
            let mut ok = true;
            for lc in ch.to_lowercase() {
                if ni < needle_chars.len() && needle_chars[ni] == lc {
                    ni += 1;
                } else {
                    ok = false;
                    break;
                }
            }
            if !ok {
                break;
            }
            if ni == needle_chars.len() {
                matched_end = Some(start_idx + rel_idx + ch.len_utf8());
                break;
            }
        }
        if let Some(end_idx) = matched_end {
            return Some((start_idx, end_idx));
        }
    }
    None
}

struct StreamSearchState {
    path: String,
    raw_buf: Vec<u8>,
    buf_pos: usize,
    buf_file_offset: u64,
    line_no: u64,
    in_long_line: bool,
    long_line_started_at_raw: u64,
    long_line_min_match_raw: u64,
    long_line_preview: Option<String>,
    context_lines: usize,
    max_matches: usize,
    before_ring: VecDeque<String>,
    pending_after: VecDeque<(usize, usize)>,
    matches: Vec<SearchMatch>,
    total_matches: u64,
    decoded_scratch: String,
}

impl StreamSearchState {
    fn new(path: String, start_offset: u64, context_lines: usize, max_matches: usize) -> Self {
        Self {
            path,
            raw_buf: Vec::with_capacity(STREAM_CHUNK_BYTES + 4096),
            buf_pos: 0,
            buf_file_offset: start_offset,
            line_no: 1,
            in_long_line: false,
            long_line_started_at_raw: 0,
            long_line_min_match_raw: 0,
            long_line_preview: None,
            context_lines,
            max_matches,
            before_ring: VecDeque::with_capacity(context_lines),
            pending_after: VecDeque::new(),
            matches: Vec::new(),
            total_matches: 0,
            decoded_scratch: String::with_capacity(LONG_LINE_RAW_THRESHOLD),
        }
    }

    fn avail(&self) -> &[u8] {
        &self.raw_buf[self.buf_pos..]
    }

    fn current_file_offset(&self) -> u64 {
        self.buf_file_offset + self.buf_pos as u64
    }

    fn consume(&mut self, n: usize) {
        self.buf_pos += n;
        if self.buf_pos == self.raw_buf.len() {
            self.buf_file_offset += self.buf_pos as u64;
            self.raw_buf.clear();
            self.buf_pos = 0;
        }
    }

    fn compact_if_needed(&mut self) {
        if self.buf_pos > 0 {
            let rem = self.raw_buf.len() - self.buf_pos;
            self.raw_buf.copy_within(self.buf_pos.., 0);
            self.raw_buf.truncate(rem);
            self.buf_file_offset += self.buf_pos as u64;
            self.buf_pos = 0;
        }
    }

    fn push_after_context(&mut self, line_text: &str) {
        if self.pending_after.is_empty() {
            return;
        }
        let clipped = clip_context_line(line_text);
        let mut remaining = VecDeque::with_capacity(self.pending_after.len());
        while let Some((match_idx, left)) = self.pending_after.pop_front() {
            self.matches[match_idx].after.push(clipped.clone());
            if left > 1 {
                remaining.push_back((match_idx, left - 1));
            }
        }
        self.pending_after = remaining;
    }

    fn push_before_context(&mut self, line_text: &str) {
        if self.context_lines == 0 || self.matches.len() >= self.max_matches {
            return;
        }
        let mut slot = if self.before_ring.len() == self.context_lines {
            let mut s = self.before_ring.pop_front().unwrap();
            s.clear();
            s
        } else {
            String::new()
        };
        write_clipped_context_line(line_text, &mut slot);
        self.before_ring.push_back(slot);
    }

    fn process_normal_line(
        &mut self,
        raw_end: usize,
        consume_len: usize,
        detected: &mut DetectedEncoding,
        matcher: &Matcher,
    ) -> Result<()> {
        let line_raw_offset = self.current_file_offset();
        let line_bytes_len = strip_trailing_raw_cr(&self.avail()[..raw_end], detected.encoding);
        let start = self.buf_pos;
        let end = start + line_bytes_len;

        decode_raw_slice_into(
            &self.raw_buf[start..end],
            detected,
            &self.path,
            &mut self.decoded_scratch,
        )?;

        if !self.pending_after.is_empty() {
            let text_snapshot = self.decoded_scratch.clone();
            self.push_after_context(&text_snapshot);
        }

        let mut search_from = 0usize;
        let mut line_is_clipped: Option<bool> = None;
        while let Some((m_start, m_end)) = matcher.find_from(&self.decoded_scratch, search_from) {
            self.total_matches += 1;
            let clipped_line = *line_is_clipped.get_or_insert_with(|| {
                self.decoded_scratch.chars().count() > MAX_UNCLIPPED_LINE_CHARS
            });
            if self.matches.len() < self.max_matches {
                let (clipped, clip_start_utf8) =
                    clip_around_match(&self.decoded_scratch, m_start, m_end, false, false);
                let byte_offset = if clip_start_utf8 == 0 {
                    line_raw_offset
                } else {
                    line_raw_offset
                        + raw_delta_for_utf8_prefix(
                            &self.raw_buf[start..end],
                            &self.decoded_scratch,
                            clip_start_utf8,
                            detected.encoding,
                        )
                };
                let match_idx = self.matches.len();
                self.matches.push(SearchMatch {
                    line: self.line_no,
                    byte_offset,
                    line_text: clipped,
                    before: self.before_ring.iter().cloned().collect(),
                    after: Vec::new(),
                });
                if self.context_lines > 0 {
                    self.pending_after
                        .push_back((match_idx, self.context_lines));
                }
            }
            if !clipped_line {
                break;
            }
            search_from = m_end.max(m_start + 1);
            while search_from < self.decoded_scratch.len()
                && !self.decoded_scratch.is_char_boundary(search_from)
            {
                search_from += 1;
            }
        }

        if self.context_lines > 0 && self.matches.len() < self.max_matches {
            let mut slot = if self.before_ring.len() == self.context_lines {
                let mut s = self.before_ring.pop_front().unwrap();
                s.clear();
                s
            } else {
                String::new()
            };
            write_clipped_context_line(&self.decoded_scratch, &mut slot);
            self.before_ring.push_back(slot);
        }

        self.consume(consume_len);
        self.line_no += 1;
        Ok(())
    }

    fn process_long_line_segment(
        &mut self,
        seg_raw_len: usize,
        after_consume: usize,
        is_line_end: bool,
        query: &str,
        detected: &mut DetectedEncoding,
        matcher: &Matcher,
    ) -> Result<()> {
        let seg_raw_offset = self.current_file_offset();
        let trimmed_len = if is_line_end {
            strip_trailing_raw_cr(&self.avail()[..seg_raw_len], detected.encoding)
        } else {
            seg_raw_len
        };
        let start = self.buf_pos;
        let end = start + trimmed_len;

        decode_raw_slice_into(
            &self.raw_buf[start..end],
            detected,
            &self.path,
            &mut self.decoded_scratch,
        )?;

        if !self.in_long_line {
            self.in_long_line = true;
            self.long_line_started_at_raw = seg_raw_offset;
            self.long_line_min_match_raw = seg_raw_offset;
            let preview = clip_context_line(&self.decoded_scratch);
            if !self.pending_after.is_empty() {
                self.push_after_context(&preview);
            }
            self.long_line_preview = Some(preview);
        }

        let context_pad_raw = 384usize;
        let query_max_raw = max_query_raw_bytes(query, detected.encoding);
        let cutoff_rel_raw = if is_line_end {
            trimmed_len
        } else {
            trimmed_len.saturating_sub(query_max_raw + context_pad_raw)
        };
        let cutoff_abs_raw = seg_raw_offset + cutoff_rel_raw as u64;

        let mut search_from = 0usize;
        // How far into the segment the last match was, decoded and on disk. Each match is measured
        // from there: from the start of the segment again every time is quadratic.
        let (mut measured, mut measured_raw) = (0usize, 0u64);
        while let Some((m_start, m_end)) = matcher.find_from(&self.decoded_scratch, search_from) {
            let m_raw_rel = measured_raw
                + raw_delta_for_utf8_prefix(
                    &self.raw_buf[start + measured_raw as usize..end],
                    &self.decoded_scratch[measured..],
                    m_start - measured,
                    detected.encoding,
                );
            (measured, measured_raw) = (m_start, m_raw_rel);
            let m_raw_abs = seg_raw_offset + m_raw_rel;
            if !is_line_end && m_raw_abs >= cutoff_abs_raw {
                break;
            }
            if m_raw_abs >= self.long_line_min_match_raw {
                self.total_matches += 1;
                if self.matches.len() < self.max_matches {
                    let has_more_before = seg_raw_offset > self.long_line_started_at_raw;
                    let has_more_after = !is_line_end;
                    let (clipped, clip_start_utf8) = clip_around_match(
                        &self.decoded_scratch,
                        m_start,
                        m_end,
                        has_more_before,
                        has_more_after,
                    );
                    let clip_raw_rel = raw_delta_for_utf8_prefix(
                        &self.raw_buf[start..end],
                        &self.decoded_scratch,
                        clip_start_utf8,
                        detected.encoding,
                    );
                    let match_idx = self.matches.len();
                    self.matches.push(SearchMatch {
                        line: self.line_no,
                        byte_offset: seg_raw_offset + clip_raw_rel,
                        line_text: clipped,
                        before: self.before_ring.iter().cloned().collect(),
                        after: Vec::new(),
                    });
                    if self.context_lines > 0 {
                        self.pending_after
                            .push_back((match_idx, self.context_lines));
                    }
                }
            }
            search_from = m_end.max(m_start + 1);
            while search_from < self.decoded_scratch.len()
                && !self.decoded_scratch.is_char_boundary(search_from)
            {
                search_from += 1;
            }
        }

        if is_line_end {
            let preview = self.long_line_preview.take().unwrap_or_default();
            self.push_before_context(&preview);
            self.consume(after_consume);
            self.in_long_line = false;
            self.long_line_started_at_raw = 0;
            self.long_line_min_match_raw = 0;
            self.line_no += 1;
        } else {
            self.long_line_min_match_raw = cutoff_abs_raw;
            let desired_next_rel = cutoff_rel_raw.saturating_sub(context_pad_raw);
            let next_rel = align_raw_rel_within_segment(
                &self.raw_buf[start..end],
                desired_next_rel,
                detected.encoding,
            );
            // Guarantee strict forward progress on exact character boundaries.
            let step = if next_rel > 0 && next_rel < trimmed_len {
                next_rel
            } else {
                trimmed_len
            };
            self.consume(step);
        }
        Ok(())
    }
}

fn find_raw_lf(bytes: &[u8], encoding: TextEncoding) -> Option<usize> {
    match encoding {
        TextEncoding::Utf8 | TextEncoding::Utf8Bom | TextEncoding::Gb18030 => {
            bytes.iter().position(|&b| b == b'\n')
        }
        TextEncoding::Utf16Le => bytes
            .chunks_exact(2)
            .position(|pair| pair == [0x0A, 0x00])
            .map(|i| i * 2),
        TextEncoding::Utf16Be => bytes
            .chunks_exact(2)
            .position(|pair| pair == [0x00, 0x0A])
            .map(|i| i * 2),
    }
}

fn strip_trailing_raw_cr(bytes: &[u8], encoding: TextEncoding) -> usize {
    match encoding {
        TextEncoding::Utf8 | TextEncoding::Utf8Bom | TextEncoding::Gb18030 => {
            bytes.strip_suffix(b"\r").map_or(bytes.len(), |s| s.len())
        }
        TextEncoding::Utf16Le => bytes
            .strip_suffix(&[0x0D, 0x00])
            .map_or(bytes.len(), |s| s.len()),
        TextEncoding::Utf16Be => bytes
            .strip_suffix(&[0x00, 0x0D])
            .map_or(bytes.len(), |s| s.len()),
    }
}

fn select_segment_boundary(
    avail: &[u8],
    budget: usize,
    detected: &mut DetectedEncoding,
    norm: &str,
) -> Result<usize> {
    if detected.encoding == TextEncoding::Utf8 && !detected.seen_non_ascii_utf8 {
        let probe_len = budget.min(avail.len());
        validate_no_binary_bytes(&avail[..probe_len], norm)?;
        if is_hard_utf8_error(&avail[..probe_len], true) {
            detected.encoding = TextEncoding::Gb18030;
            detected.uncertain = true;
        }
    }
    select_chunk_end(avail, budget, detected.encoding, true, norm)
}

fn decode_raw_slice_into(
    raw: &[u8],
    detected: &mut DetectedEncoding,
    norm: &str,
    out: &mut String,
) -> Result<()> {
    out.clear();
    if raw.is_empty() {
        return Ok(());
    }
    match detected.encoding {
        TextEncoding::Utf8 | TextEncoding::Utf8Bom => {
            validate_no_binary_bytes(raw, norm)?;
            match std::str::from_utf8(raw) {
                Ok(s) => {
                    if !detected.seen_non_ascii_utf8 && raw.iter().any(|&b| b >= 0x80) {
                        detected.seen_non_ascii_utf8 = true;
                    }
                    out.push_str(s);
                    Ok(())
                }
                Err(_)
                    if detected.encoding == TextEncoding::Utf8 && !detected.seen_non_ascii_utf8 =>
                {
                    let s = encoding_rs::GB18030
                        .decode_without_bom_handling_and_without_replacement(raw)
                        .with_context(|| format!("file {norm:?} contains invalid text bytes"))?;
                    detected.encoding = TextEncoding::Gb18030;
                    detected.uncertain = true;
                    out.push_str(&s);
                    Ok(())
                }
                Err(_) => bail!("file {norm:?} contains invalid UTF-8 bytes"),
            }
        }
        TextEncoding::Gb18030 => {
            validate_no_binary_bytes(raw, norm)?;
            let s = encoding_rs::GB18030
                .decode_without_bom_handling_and_without_replacement(raw)
                .with_context(|| format!("file {norm:?} contains invalid GB18030 bytes"))?;
            out.push_str(&s);
            Ok(())
        }
        TextEncoding::Utf16Le | TextEncoding::Utf16Be => {
            let le = detected.encoding.is_utf16_le();
            validate_utf16_bytes(raw, le, false, norm)?;
            let enc = if le {
                encoding_rs::UTF_16LE
            } else {
                encoding_rs::UTF_16BE
            };
            let s = enc
                .decode_without_bom_handling_and_without_replacement(raw)
                .with_context(|| format!("file {norm:?} contains invalid UTF-16 bytes"))?;
            out.push_str(&s);
            Ok(())
        }
    }
}

fn max_query_raw_bytes(query: &str, encoding: TextEncoding) -> usize {
    match encoding {
        TextEncoding::Utf8 | TextEncoding::Utf8Bom => query.len(),
        TextEncoding::Gb18030 => query.chars().count() * 4,
        TextEncoding::Utf16Le | TextEncoding::Utf16Be => query.encode_utf16().count() * 2,
    }
}

/// Exact raw byte delta corresponding to a UTF-8 byte prefix `decoded[..utf8_pos]` inside `raw`.
fn raw_delta_for_utf8_prefix(
    raw: &[u8],
    decoded: &str,
    utf8_pos: usize,
    encoding: TextEncoding,
) -> u64 {
    match encoding {
        TextEncoding::Utf8 | TextEncoding::Utf8Bom => utf8_pos as u64,
        TextEncoding::Utf16Le | TextEncoding::Utf16Be => decoded[..utf8_pos]
            .chars()
            .map(|c| (c.len_utf16() * 2) as u64)
            .sum(),
        TextEncoding::Gb18030 => {
            // Every valid GB18030 sequence (1/2/4 bytes) decodes to exactly 1 Unicode scalar value.
            let target_chars = decoded[..utf8_pos].chars().count();
            let mut raw_idx = 0usize;
            for _ in 0..target_chars {
                match gb18030_step(&raw[raw_idx..]) {
                    GbStep::Complete(len) => raw_idx += len,
                    GbStep::Incomplete | GbStep::Invalid => break,
                }
            }
            raw_idx as u64
        }
    }
}

/// Align `desired` downward to an exact character boundary inside `raw` (which starts on a valid boundary).
fn align_raw_rel_within_segment(raw: &[u8], desired: usize, encoding: TextEncoding) -> usize {
    let target = desired.min(raw.len());
    match encoding {
        TextEncoding::Utf8 | TextEncoding::Utf8Bom => {
            let mut pos = target;
            while pos > 0 && pos < raw.len() && (raw[pos] & 0xC0) == 0x80 {
                pos -= 1;
            }
            pos
        }
        TextEncoding::Utf16Le | TextEncoding::Utf16Be => {
            let mut pos = target & !1;
            if pos >= 2 && pos < raw.len() {
                let u = read_u16_unit(&raw[pos..pos + 2], encoding.is_utf16_le());
                if (0xDC00..=0xDFFF).contains(&u) {
                    pos -= 2;
                }
            }
            pos
        }
        TextEncoding::Gb18030 => {
            let mut i = 0;
            while i < target {
                match gb18030_step(&raw[i..]) {
                    GbStep::Complete(len) if i + len <= target => i += len,
                    _ => break,
                }
            }
            i
        }
    }
}

fn clip_context_line(line: &str) -> String {
    let mut out = String::new();
    write_clipped_context_line(line, &mut out);
    out
}

fn write_clipped_context_line(line: &str, out: &mut String) {
    match line.char_indices().nth(MAX_CONTEXT_LINE_CHARS) {
        Some((idx, _)) => {
            out.push_str(&line[..idx]);
            out.push_str("...");
        }
        None => out.push_str(line),
    }
}

/// Clip a line cleanly around `(match_start, match_end)`, returning `(clipped_text, clip_start_utf8)`.
fn clip_around_match(
    line: &str,
    match_start: usize,
    match_end: usize,
    force_left_ellipsis: bool,
    force_right_ellipsis: bool,
) -> (String, usize) {
    let total_chars = line.chars().count();
    if !force_left_ellipsis && !force_right_ellipsis && total_chars <= MAX_UNCLIPPED_LINE_CHARS {
        return (line.to_owned(), 0);
    }

    let left_start = line[..match_start]
        .char_indices()
        .rev()
        .nth(CLIP_AROUND_CHARS.saturating_sub(1))
        .map_or(0, |(idx, _)| idx);

    let right_end = line[match_end..]
        .char_indices()
        .nth(CLIP_AROUND_CHARS)
        .map_or(line.len(), |(idx, _)| match_end + idx);

    let clipped_left = force_left_ellipsis || left_start > 0;
    let clipped_right = force_right_ellipsis || right_end < line.len();

    let mut out = String::with_capacity((right_end - left_start) + 6);
    if clipped_left {
        out.push_str("...");
    }
    out.push_str(&line[left_start..right_end]);
    if clipped_right {
        out.push_str("...");
    }
    (out, left_start)
}

// ---------------------------------------------------------------------------
// Strict MCP argument parsing helpers
// ---------------------------------------------------------------------------

fn ensure_known_keys(map: &Map<String, Value>, allowed: &[&str]) -> Result<()> {
    for key in map.keys() {
        ensure!(
            allowed.contains(&key.as_str()),
            "unknown parameter {key:?} for workspace_read_file"
        );
    }
    Ok(())
}

fn parse_optional_str<'a>(map: &'a Map<String, Value>, key: &str) -> Result<Option<&'a str>> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.as_str())),
        Some(_) => bail!("parameter {key:?} must be a string"),
    }
}

fn parse_optional_bool(map: &Map<String, Value>, key: &str, default: bool) -> Result<bool> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(Value::Bool(b)) => Ok(*b),
        Some(_) => bail!("parameter {key:?} must be a boolean"),
    }
}

fn parse_optional_u64(map: &Map<String, Value>, key: &str, default: u64) -> Result<u64> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => v
            .as_u64()
            .with_context(|| format!("parameter {key:?} must be a non-negative integer")),
    }
}

fn parse_optional_usize_in_range(
    map: &Map<String, Value>,
    key: &str,
    default: usize,
    min: usize,
    max: usize,
) -> Result<usize> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => {
            let Some(n) = v.as_u64() else {
                bail!("parameter {key:?} must be an integer between {min} and {max}");
            };
            let Ok(val) = usize::try_from(n) else {
                bail!("parameter {key:?} must be an integer between {min} and {max}");
            };
            ensure!(
                (min..=max).contains(&val),
                "parameter {key:?} must be an integer between {min} and {max}"
            );
            Ok(val)
        }
    }
}

fn parse_optional_u32_in_range(
    map: &Map<String, Value>,
    key: &str,
    default: u32,
    min: u32,
    max: u32,
) -> Result<u32> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => {
            let Some(n) = v.as_u64() else {
                bail!("parameter {key:?} must be an integer between {min} and {max}");
            };
            let Ok(val) = u32::try_from(n) else {
                bail!("parameter {key:?} must be an integer between {min} and {max}");
            };
            ensure!(
                (min..=max).contains(&val),
                "parameter {key:?} must be an integer between {min} and {max}"
            );
            Ok(val)
        }
    }
}
