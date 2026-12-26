use anyhow::Result;
use nexteda_host::{
    FileSearchOptions, TextEncoding, read_visible_file, read_visible_file_range,
    search_visible_file,
};
use std::fs;
use std::io::Write;
use std::path::Path;
use tempfile::tempdir;

fn paginate_whole_file(
    root: &Path,
    rel: &str,
    max_bytes: usize,
) -> Result<(String, TextEncoding, bool, usize)> {
    let mut offset = 0u64;
    let mut stitched = String::new();
    let mut chunks = 0usize;
    let mut first_encoding = None;
    let mut any_uncertain = false;

    loop {
        let page = read_visible_file_range(root, rel, offset, max_bytes)?;
        if first_encoding.is_none() {
            first_encoding = Some(page.encoding);
        }
        any_uncertain |= page.encoding_uncertain;
        stitched.push_str(&page.content);
        chunks += 1;
        match page.next_offset_bytes {
            Some(next) => {
                assert!(
                    next > offset,
                    "pagination stalled at offset {offset} (next={next})"
                );
                assert!(page.truncated);
                offset = next;
            }
            None => {
                assert!(!page.truncated);
                break;
            }
        }
    }

    Ok((stitched, first_encoding.unwrap(), any_uncertain, chunks))
}

/// Acceptance 1: ~700 KB multi-line AND single-line netlists find target net in 1 call,
/// serialized JSON response < 2 KB, and match byteOffset reads back cleanly.
#[test]
fn search_700kb_multiline_and_singleline_netlist_under_2kb() -> Result<()> {
    let dir = tempdir()?;
    fs::create_dir_all(dir.path().join("hardware"))?;

    // Multi-line ~700 KB netlist.
    let mut multiline = String::with_capacity(720_000);
    for i in 0..14_000 {
        if i == 9_876 {
            multiline.push_str(
                "(net (code 9876) (name \"/PWR/VCC_SHT40_3V3\") (node U3 1) (node C12 1))\n",
            );
        } else {
            multiline.push_str(&format!(
                "(net (code {i}) (name \"/SIG/NET_{i:05}\") (node R{i} 1) (node C{i} 2))\n"
            ));
        }
    }
    assert!(multiline.len() >= 690_000);
    fs::write(dir.path().join("hardware/board.net"), &multiline)?;

    let res = search_visible_file(
        dir.path(),
        "hardware/board.net",
        "vcc_sht40_3v3",
        FileSearchOptions::default(),
    )?;
    assert_eq!(res.encoding, TextEncoding::Utf8);
    assert!(!res.encoding_uncertain);
    assert_eq!(res.total_matches, 1);
    assert!(!res.truncated);
    assert_eq!(res.matches.len(), 1);
    assert_eq!(res.matches[0].line, 9_877);
    assert!(res.matches[0].line_text.contains("VCC_SHT40_3V3"));
    assert_eq!(res.matches[0].before.len(), 2);
    assert_eq!(res.matches[0].after.len(), 2);

    let json_bytes = serde_json::to_vec(&res)?;
    assert!(
        json_bytes.len() < 2048,
        "multiline netlist search response was {} bytes (>= 2048)",
        json_bytes.len()
    );

    // Passing byteOffset directly back to read_visible_file_range starts right at that line.
    let follow = read_visible_file_range(
        dir.path(),
        "hardware/board.net",
        res.matches[0].byte_offset,
        256,
    )?;
    assert!(follow.content.starts_with("(net (code 9876)"));

    // Single-line ~700 KB minified JSON netlist.
    let mut singleline = String::with_capacity(720_000);
    singleline.push_str("{\"nets\":[");
    for i in 0..14_000 {
        if i > 0 {
            singleline.push(',');
        }
        if i == 10_500 {
            singleline.push_str(
                "{\"id\":10500,\"name\":\"/PWR/VCC_SHT40_3V3\",\"pins\":[\"U3.1\",\"C12.1\"]}",
            );
        } else {
            singleline.push_str(&format!(
                "{{\"id\":{i},\"name\":\"/SIG/NET_{i:05}\",\"pins\":[\"R{i}.1\"]}}"
            ));
        }
    }
    singleline.push_str("]}");
    assert!(singleline.len() >= 690_000);
    fs::write(dir.path().join("hardware/minified.json"), &singleline)?;

    let res2 = search_visible_file(
        dir.path(),
        "hardware/minified.json",
        "VCC_SHT40_3V3",
        FileSearchOptions::default(),
    )?;
    assert_eq!(res2.total_matches, 1);
    assert_eq!(res2.matches.len(), 1);
    assert_eq!(res2.matches[0].line, 1);
    assert!(res2.matches[0].line_text.contains("VCC_SHT40_3V3"));

    let json2_bytes = serde_json::to_vec(&res2)?;
    assert!(
        json2_bytes.len() < 2048,
        "single-line netlist search response was {} bytes (>= 2048)",
        json2_bytes.len()
    );

    let follow2 = read_visible_file_range(
        dir.path(),
        "hardware/minified.json",
        res2.matches[0].byte_offset,
        512,
    )?;
    assert!(follow2.content.contains("VCC_SHT40_3V3"));
    Ok(())
}

/// Acceptance 2: 5 MB UTF-8, GBK/GB18030, and UTF-16LE/BE files paginate end-to-end
/// with chunk boundaries cutting across multi-byte chars and surrogate pairs, stitching
/// byte-identically to the decoded original.
#[test]
fn paginate_5mb_utf8_gb18030_and_utf16_lossless() -> Result<()> {
    let dir = tempdir()?;

    // 1. 5 MB UTF-8 with 1/2/3/4-byte characters (ASCII, Ω/µ, CJK, emoji)
    let utf8_unit = "R101,10kΩ,4.7µF,电源滤波电容,温度传感器😀\n";
    let mut utf8_text = String::with_capacity(5_300_000);
    while utf8_text.len() < 5 * 1024 * 1024 {
        utf8_text.push_str(utf8_unit);
    }
    fs::write(dir.path().join("big_utf8.csv"), &utf8_text)?;
    // Use an odd/prime chunk size that frequently cuts mid-codepoint.
    let (stitched, enc, uncertain, chunks) =
        paginate_whole_file(dir.path(), "big_utf8.csv", 65_537)?;
    assert_eq!(enc, TextEncoding::Utf8);
    assert!(!uncertain);
    assert!(chunks > 75);
    assert_eq!(stitched.as_bytes(), utf8_text.as_bytes());

    // 2. 5 MB GB18030 (2-byte GBK + 4-byte GB18030 + ASCII)
    let gb_unit = "U1,AMS1117-3.3,线性稳压器,封装SOT-223,扩展字𠮷,编号12345\n";
    let mut gb_text = String::with_capacity(5_300_000);
    let mut gb_bytes = Vec::with_capacity(5_500_000);
    let (unit_encoded, _, had_errors) = encoding_rs::GB18030.encode(gb_unit);
    assert!(!had_errors);
    while gb_bytes.len() < 5 * 1024 * 1024 {
        gb_text.push_str(gb_unit);
        gb_bytes.extend_from_slice(&unit_encoded);
    }
    fs::write(dir.path().join("big_gb18030.csv"), &gb_bytes)?;
    let (stitched, enc, uncertain, chunks) =
        paginate_whole_file(dir.path(), "big_gb18030.csv", 65_537)?;
    assert_eq!(enc, TextEncoding::Gb18030);
    assert!(uncertain);
    assert!(chunks > 75);
    assert_eq!(stitched.as_bytes(), gb_text.as_bytes());

    // 3. 5 MB UTF-16LE with BOM (includes surrogate pairs 😀 and 𠮷)
    let u16_unit = "C204,100nF,去耦电容,测试😀𠮷\r\n";
    let mut u16_text = String::with_capacity(3_000_000);
    let mut u16le_bytes = vec![0xFFu8, 0xFEu8];
    let unit_le: Vec<u8> = u16_unit.encode_utf16().flat_map(u16::to_le_bytes).collect();
    while u16le_bytes.len() < 5 * 1024 * 1024 {
        u16_text.push_str(u16_unit);
        u16le_bytes.extend_from_slice(&unit_le);
    }
    fs::write(dir.path().join("big_utf16le.csv"), &u16le_bytes)?;
    // Use chunk size 65_535 (odd) and also verify a size that hits mid-surrogate.
    let (stitched, enc, uncertain, chunks) =
        paginate_whole_file(dir.path(), "big_utf16le.csv", 65_535)?;
    assert_eq!(enc, TextEncoding::Utf16Le);
    assert!(!uncertain);
    assert!(chunks > 75);
    assert_eq!(stitched.as_bytes(), u16_text.as_bytes());

    // 4. 5 MB UTF-16BE with BOM
    let mut u16be_bytes = vec![0xFEu8, 0xFFu8];
    let unit_be: Vec<u8> = u16_unit.encode_utf16().flat_map(u16::to_be_bytes).collect();
    let mut u16be_text = String::with_capacity(3_000_000);
    while u16be_bytes.len() < 5 * 1024 * 1024 {
        u16be_text.push_str(u16_unit);
        u16be_bytes.extend_from_slice(&unit_be);
    }
    fs::write(dir.path().join("big_utf16be.csv"), &u16be_bytes)?;
    let (stitched, enc, uncertain, chunks) =
        paginate_whole_file(dir.path(), "big_utf16be.csv", 65_538)?;
    assert_eq!(enc, TextEncoding::Utf16Be);
    assert!(!uncertain);
    assert!(chunks > 75);
    assert_eq!(stitched.as_bytes(), u16be_text.as_bytes());

    Ok(())
}

/// BOM-less UTF-16LE/BE heuristic, UTF-8 BOM, binary rejection, and small-chunk boundary stress.
#[test]
fn encoding_detection_bomless_utf16_utf8_bom_and_binary_rejection() -> Result<()> {
    let dir = tempdir()?;

    // UTF-8 with BOM
    let mut utf8_bom = vec![0xEF, 0xBB, 0xBF];
    utf8_bom.extend_from_slice("R1,10k,电阻\n".as_bytes());
    fs::write(dir.path().join("utf8_bom.csv"), &utf8_bom)?;
    let r = read_visible_file(dir.path(), "utf8_bom.csv", 1024)?;
    assert_eq!(r.encoding, TextEncoding::Utf8Bom);
    assert!(!r.encoding_uncertain);
    assert_eq!(r.content, "R1,10k,电阻\n");
    assert_eq!(r.next_offset_bytes, None);

    // BOM-less UTF-16LE (ASCII-heavy CSV with Chinese)
    let text = "Ref,Value,Package,Note\r\nR1,10k,0603,上拉\r\nC1,100nF,0402,滤波\r\n";
    let le: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
    fs::write(dir.path().join("bomless_le.csv"), &le)?;
    let (stitched, enc, uncertain, _) = paginate_whole_file(dir.path(), "bomless_le.csv", 7)?;
    assert_eq!(enc, TextEncoding::Utf16Le);
    assert!(uncertain);
    assert_eq!(stitched, text);

    // BOM-less UTF-16BE
    let be: Vec<u8> = text.encode_utf16().flat_map(u16::to_be_bytes).collect();
    fs::write(dir.path().join("bomless_be.csv"), &be)?;
    let (stitched, enc, uncertain, _) = paginate_whole_file(dir.path(), "bomless_be.csv", 7)?;
    assert_eq!(enc, TextEncoding::Utf16Be);
    assert!(uncertain);
    assert_eq!(stitched, text);

    // Binary files rejected for both read and search.
    let png_like = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR\x00\x00\x00\x01";
    fs::write(dir.path().join("img.png"), png_like)?;
    assert!(read_visible_file(dir.path(), "img.png", 1024).is_err());
    assert!(
        search_visible_file(dir.path(), "img.png", "IHDR", FileSearchOptions::default()).is_err()
    );

    // C-string NUL-separated binary must NOT be misdetected as UTF-16LE.
    fs::write(
        dir.path().join("cstrings.bin"),
        b"abc\x00def\x00ghi\x00jkl\x00",
    )?;
    assert!(read_visible_file(dir.path(), "cstrings.bin", 1024).is_err());

    // Single NUL byte inside >200 bytes of ASCII (< 0.5% control ratio) must still be rejected.
    let mut sparse_nul = "R1,10k,0603\n".repeat(20).into_bytes();
    sparse_nul.push(0x00);
    sparse_nul.extend_from_slice(b"R2,20k,0603\n");
    fs::write(dir.path().join("sparse_nul.bin"), &sparse_nul)?;
    assert!(read_visible_file(dir.path(), "sparse_nul.bin", 1024).is_err());
    assert!(
        search_visible_file(
            dir.path(),
            "sparse_nul.bin",
            "R1",
            FileSearchOptions::default()
        )
        .is_err()
    );

    // Excessive control bytes without NUL must also be rejected.
    fs::write(
        dir.path().join("ctrl.bin"),
        b"\x01\x02\x03\x04\x05\x06\x07\x08hello",
    )?;
    assert!(read_visible_file(dir.path(), "ctrl.bin", 1024).is_err());

    // Non-UTF-8 and non-GB18030 invalid bytes (0xFF) rejected.
    fs::write(dir.path().join("bad.bin"), b"hello\xffworld\xff")?;
    assert!(read_visible_file(dir.path(), "bad.bin", 1024).is_err());

    Ok(())
}

/// Acceptance 4: Path safety applies identically to offsetBytes and query modes.
#[test]
fn path_safety_enforced_for_offset_read_and_search() -> Result<()> {
    let dir = tempdir()?;
    let outside = tempdir()?;
    fs::write(outside.path().join("secret.txt"), "TOP_SECRET_TOKEN\n")?;
    fs::create_dir_all(dir.path().join(".git"))?;
    fs::write(dir.path().join(".git/HEAD"), "ref: refs/heads/main\n")?;
    fs::create_dir_all(dir.path().join(".nexteda"))?;
    fs::write(dir.path().join(".nexteda/state.json"), "{\"epoch\":1}\n")?;
    fs::create_dir_all(dir.path().join("hardware"))?;
    fs::write(dir.path().join("hardware/ok.txt"), "safe content\n")?;

    #[cfg(windows)]
    {
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(dir.path().join("linked"))
            .arg(outside.path())
            .status()?;
        assert!(status.success());
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(outside.path(), dir.path().join("linked"))?;
    }

    let forbidden = [
        ".git/HEAD",
        ".GIT/HEAD",
        ".git./HEAD",
        ".nexteda/state.json",
        ".NEXTEDA/state.json",
        "../outside.txt",
        "linked/secret.txt",
    ];

    for bad in forbidden {
        assert!(
            read_visible_file_range(dir.path(), bad, 4, 1024).is_err(),
            "offset read should reject {bad}"
        );
        assert!(
            search_visible_file(dir.path(), bad, "e", FileSearchOptions::default()).is_err(),
            "search should reject {bad}"
        );
    }

    #[cfg(windows)]
    {
        assert!(
            read_visible_file_range(dir.path(), ".git::$INDEX_ALLOCATION/HEAD", 0, 1024).is_err()
        );
        assert!(
            search_visible_file(
                dir.path(),
                ".git::$INDEX_ALLOCATION/HEAD",
                "ref",
                FileSearchOptions::default()
            )
            .is_err()
        );
        if dir.path().join("GIT~1").is_dir() {
            assert!(read_visible_file_range(dir.path(), "GIT~1/HEAD", 2, 1024).is_err());
            assert!(
                search_visible_file(
                    dir.path(),
                    "GIT~1/HEAD",
                    "ref",
                    FileSearchOptions::default()
                )
                .is_err()
            );
        }
    }

    Ok(())
}

/// Acceptance 3: 100 MB streaming search finds matches accurately without loading the whole file.
#[test]
fn streaming_search_100mb_file() -> Result<()> {
    let dir = tempdir()?;
    let path = dir.path().join("huge.log");
    {
        let mut f = std::io::BufWriter::new(fs::File::create(&path)?);
        let filler = b"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\n";
        let target_bytes = 100 * 1024 * 1024usize;
        let mut written = 0usize;
        let mut line_no = 0u64;
        while written < target_bytes {
            line_no += 1;
            if line_no == 500_000 || line_no == 1_000_000 || line_no == 1_500_000 {
                let s = format!("MATCH_NET_TARGET_LINE_{line_no} value=3.3V\n");
                f.write_all(s.as_bytes())?;
                written += s.len();
            } else {
                f.write_all(filler)?;
                written += filler.len();
            }
        }
        f.flush()?;
    }

    let res = search_visible_file(
        dir.path(),
        "huge.log",
        "match_net_target_line_",
        FileSearchOptions {
            case_sensitive: false,
            context_lines: 1,
            max_matches: 2,
        },
    )?;
    assert_eq!(res.total_matches, 3);
    assert!(res.truncated);
    assert_eq!(res.matches.len(), 2);
    assert_eq!(res.matches[0].line, 500_000);
    assert_eq!(res.matches[1].line, 1_000_000);

    // Follow byteOffset on the 1,000,000th line (~65 MB into the file).
    let read = read_visible_file_range(dir.path(), "huge.log", res.matches[1].byte_offset, 128)?;
    assert!(read.content.starts_with("MATCH_NET_TARGET_LINE_1000000"));
    Ok(())
}

/// Edge cases: empty/BOM-only files, tiny chunk sizes (1/2/3 bytes), arbitrary mid-char offsets,
/// pure-ASCII >64 KiB header followed by GB18030, huge single-line boundary-straddling matches,
/// case sensitivity, and malformed UTF-16 rejection.
#[test]
fn edge_cases_boundaries_late_gb18030_straddling_search_and_malformed_utf16() -> Result<()> {
    let dir = tempdir()?;

    // 1. Empty & BOM-only files
    fs::write(dir.path().join("empty.txt"), b"")?;
    let r = read_visible_file(dir.path(), "empty.txt", 64)?;
    assert_eq!(r.encoding, TextEncoding::Utf8);
    assert_eq!(r.content, "");
    assert_eq!(r.bytes_read, 0);
    assert_eq!(r.next_offset_bytes, None);
    assert!(!r.truncated);

    fs::write(dir.path().join("bom_only.txt"), [0xEF, 0xBB, 0xBF])?;
    let r = read_visible_file(dir.path(), "bom_only.txt", 64)?;
    assert_eq!(r.encoding, TextEncoding::Utf8Bom);
    assert_eq!(r.content, "");
    assert_eq!(r.bytes_read, 3);
    assert_eq!(r.next_offset_bytes, None);

    // 2. Tiny chunk sizes (1, 2, 3 bytes) on multi-byte UTF-8, GB18030 (2+4 byte), UTF-16LE/BE (surrogates)
    let sample = "AΩ你😀𠮷Z";
    fs::write(dir.path().join("tiny_utf8.txt"), sample)?;
    for chunk_sz in [1, 2, 3] {
        let (stitched, enc, _, _) = paginate_whole_file(dir.path(), "tiny_utf8.txt", chunk_sz)?;
        assert_eq!(enc, TextEncoding::Utf8);
        assert_eq!(stitched, sample);
    }

    let (gb_raw, _, had_err) = encoding_rs::GB18030.encode(sample);
    assert!(!had_err);
    fs::write(dir.path().join("tiny_gb.txt"), &*gb_raw)?;
    for chunk_sz in [1, 2, 3] {
        let (stitched, enc, uncertain, _) =
            paginate_whole_file(dir.path(), "tiny_gb.txt", chunk_sz)?;
        assert_eq!(enc, TextEncoding::Gb18030);
        assert!(uncertain);
        assert_eq!(stitched, sample);
    }

    let mut le_raw = vec![0xFF, 0xFE];
    le_raw.extend(sample.encode_utf16().flat_map(u16::to_le_bytes));
    fs::write(dir.path().join("tiny_u16le.txt"), &le_raw)?;
    for chunk_sz in [1, 2, 3] {
        let (stitched, enc, uncertain, _) =
            paginate_whole_file(dir.path(), "tiny_u16le.txt", chunk_sz)?;
        assert_eq!(enc, TextEncoding::Utf16Le);
        assert!(!uncertain);
        assert_eq!(stitched, sample);
    }

    // 3. Arbitrary mid-character offsetBytes alignment (UTF-8, GB18030, UTF-16LE mid-surrogate)
    let r = read_visible_file_range(dir.path(), "tiny_utf8.txt", 4, 64)?; // mid '你' (bytes 3..6)
    assert_eq!(r.offset_bytes, 3);
    assert!(r.content.starts_with("你😀𠮷Z"));

    // In tiny_u16le.txt: BOM(0..2), 'A'(2..4), 'Ω'(4..6), '你'(6..8), '😀'(8..12)
    let r = read_visible_file_range(dir.path(), "tiny_u16le.txt", 10, 64)?; // low surrogate of 😀
    assert_eq!(r.offset_bytes, 8);
    assert!(r.content.starts_with("😀𠮷Z"));

    // 4. Pure ASCII header (> 64 KiB) followed by GB18030 Chinese
    let mut late_gb = vec![b'A'; 70_000];
    late_gb.push(b'\n');
    let tail_str = "电源网络_VCC_3V3,稳压器\n";
    let (tail_gb, _, _) = encoding_rs::GB18030.encode(tail_str);
    late_gb.extend_from_slice(&tail_gb);
    fs::write(dir.path().join("late_gb.csv"), &late_gb)?;

    let mut expected_late = "A".repeat(70_000);
    expected_late.push('\n');
    expected_late.push_str(tail_str);
    let (stitched, _, any_uncertain, _) = paginate_whole_file(dir.path(), "late_gb.csv", 10_000)?;
    assert!(any_uncertain);
    assert_eq!(stitched, expected_late);

    let sr = search_visible_file(
        dir.path(),
        "late_gb.csv",
        "电源网络_VCC_3V3",
        FileSearchOptions::default(),
    )?;
    assert_eq!(sr.encoding, TextEncoding::Gb18030);
    assert!(sr.encoding_uncertain);
    assert_eq!(sr.total_matches, 1);
    assert_eq!(sr.matches[0].line, 2);
    let follow =
        read_visible_file_range(dir.path(), "late_gb.csv", sr.matches[0].byte_offset, 128)?;
    assert!(follow.content.contains("电源网络_VCC_3V3"));

    // 5. Huge single line with matches inside the overlap band (~15.75 KiB) AND straddling
    // the 16 KiB segment boundary (verifies zero missed matches AND zero overlap duplicates).
    let mut straddle = "x".repeat(15_750);
    straddle.push_str("BOUNDARY_HIT_0");
    straddle.push_str(&"w".repeat(16_380 - straddle.len()));
    straddle.push_str("BOUNDARY_HIT_1");
    straddle.push_str(&"y".repeat(20_000));
    straddle.push_str("BOUNDARY_HIT_2");
    straddle.push_str(&"z".repeat(500));
    fs::write(dir.path().join("straddle.txt"), &straddle)?;
    let sr = search_visible_file(
        dir.path(),
        "straddle.txt",
        "BOUNDARY_HIT_",
        FileSearchOptions::default(),
    )?;
    assert_eq!(sr.total_matches, 3);
    assert_eq!(sr.matches.len(), 3);
    for (idx, tag) in [
        (0, "BOUNDARY_HIT_0"),
        (1, "BOUNDARY_HIT_1"),
        (2, "BOUNDARY_HIT_2"),
    ] {
        assert!(sr.matches[idx].line_text.contains(tag));
        let back =
            read_visible_file_range(dir.path(), "straddle.txt", sr.matches[idx].byte_offset, 256)?;
        assert!(back.content.contains(tag));
    }

    // 6. Case sensitivity (ASCII + Unicode Ω/ω)
    fs::write(
        dir.path().join("case.txt"),
        "10kΩ\n10kω\nVCC_3V3\nvcc_3v3\n",
    )?;
    let ci = search_visible_file(
        dir.path(),
        "case.txt",
        "10kΩ",
        FileSearchOptions {
            case_sensitive: false,
            context_lines: 0,
            max_matches: 10,
        },
    )?;
    assert_eq!(ci.total_matches, 2);
    let cs = search_visible_file(
        dir.path(),
        "case.txt",
        "10kΩ",
        FileSearchOptions {
            case_sensitive: true,
            context_lines: 0,
            max_matches: 10,
        },
    )?;
    assert_eq!(cs.total_matches, 1);

    // 7. Malformed UTF-16 & UTF-32LE rejection
    fs::write(
        dir.path().join("utf32le.bin"),
        [0xFF, 0xFE, 0x00, 0x00, 0x41, 0x00, 0x00, 0x00],
    )?;
    assert!(read_visible_file(dir.path(), "utf32le.bin", 64).is_err());
    fs::write(
        dir.path().join("odd_u16.bin"),
        [0xFF, 0xFE, 0x41, 0x00, 0x42],
    )?;
    assert!(read_visible_file(dir.path(), "odd_u16.bin", 64).is_err());
    // Unpaired high surrogate 0xD800 followed by 'A'
    fs::write(
        dir.path().join("lone_surr.bin"),
        [0xFF, 0xFE, 0x00, 0xD8, 0x41, 0x00],
    )?;
    assert!(read_visible_file(dir.path(), "lone_surr.bin", 64).is_err());

    // 8. Multiple distant matches on a <=16 KiB single-line minified JSON must all be found
    let mut med_single = "{\"a\":\"".to_owned();
    med_single.push_str(&"p".repeat(500));
    med_single.push_str("VCC_3V3_FIRST");
    med_single.push_str(&"q".repeat(8_500));
    med_single.push_str("VCC_3V3_SECOND");
    med_single.push_str(&"r".repeat(500));
    med_single.push_str("\"}");
    assert!(med_single.len() < 16 * 1024);
    fs::write(dir.path().join("med_single.json"), &med_single)?;
    let sr = search_visible_file(
        dir.path(),
        "med_single.json",
        "vcc_3v3_",
        FileSearchOptions::default(),
    )?;
    assert_eq!(sr.total_matches, 2);
    assert_eq!(sr.matches.len(), 2);
    assert!(sr.matches[0].line_text.contains("VCC_3V3_FIRST"));
    assert!(sr.matches[1].line_text.contains("VCC_3V3_SECOND"));
    for (idx, tag) in [(0, "VCC_3V3_FIRST"), (1, "VCC_3V3_SECOND")] {
        let back = read_visible_file_range(
            dir.path(),
            "med_single.json",
            sr.matches[idx].byte_offset,
            256,
        )?;
        assert!(back.content.contains(tag));
    }

    Ok(())
}

/// UTF-16LE and UTF-16BE streaming search (multi-line + >16 KiB single-line with surrogate pairs)
/// and byteOffset read-back verification.
#[test]
fn search_utf16le_and_utf16be_multiline_and_long_singleline_with_surrogates() -> Result<()> {
    let dir = tempdir()?;

    let multiline = "Header,Ref,Value,Note\r\nR1,10k,0603,上拉😀\r\nU3,SHT40,VCC_SHT40_3V3,温湿度𠮷\r\nC12,100nF,0402,去耦\r\n";
    let mut ml_le = vec![0xFFu8, 0xFE];
    ml_le.extend(multiline.encode_utf16().flat_map(u16::to_le_bytes));
    fs::write(dir.path().join("ml_le.csv"), &ml_le)?;

    let mut ml_be = vec![0xFEu8, 0xFF];
    ml_be.extend(multiline.encode_utf16().flat_map(u16::to_be_bytes));
    fs::write(dir.path().join("ml_be.csv"), &ml_be)?;

    for (name, expected_enc) in [
        ("ml_le.csv", TextEncoding::Utf16Le),
        ("ml_be.csv", TextEncoding::Utf16Be),
    ] {
        let sr = search_visible_file(
            dir.path(),
            name,
            "vcc_sht40_3v3",
            FileSearchOptions {
                case_sensitive: false,
                context_lines: 1,
                max_matches: 10,
            },
        )?;
        assert_eq!(sr.encoding, expected_enc);
        assert!(!sr.encoding_uncertain);
        assert_eq!(sr.total_matches, 1);
        assert_eq!(sr.matches.len(), 1);
        assert_eq!(sr.matches[0].line, 3);
        assert!(sr.matches[0].line_text.contains("VCC_SHT40_3V3"));
        assert!(sr.matches[0].line_text.contains('𠮷'));
        assert_eq!(sr.matches[0].before, vec!["R1,10k,0603,上拉😀"]);
        assert_eq!(sr.matches[0].after, vec!["C12,100nF,0402,去耦"]);

        let back = read_visible_file_range(dir.path(), name, sr.matches[0].byte_offset, 256)?;
        assert!(back.content.starts_with("U3,SHT40,VCC_SHT40_3V3,温湿度𠮷"));
    }

    // >16 KiB single-line UTF-16LE and UTF-16BE with surrogate pairs and 2 distant hits
    let mut long_text = "😀𠮷".repeat(3_000); // 12,000 UTF-16 code units = 24,000 raw bytes (> 16 KiB)
    long_text.push_str("NET_U16_HIT_A");
    long_text.push_str(&"电阻".repeat(5_000)); // 10,000 raw bytes
    long_text.push_str("NET_U16_HIT_B");
    long_text.push_str(&"a".repeat(500));

    let mut sl_le = vec![0xFFu8, 0xFE];
    sl_le.extend(long_text.encode_utf16().flat_map(u16::to_le_bytes));
    fs::write(dir.path().join("sl_le.txt"), &sl_le)?;

    let mut sl_be = vec![0xFEu8, 0xFF];
    sl_be.extend(long_text.encode_utf16().flat_map(u16::to_be_bytes));
    fs::write(dir.path().join("sl_be.txt"), &sl_be)?;

    for (name, expected_enc) in [
        ("sl_le.txt", TextEncoding::Utf16Le),
        ("sl_be.txt", TextEncoding::Utf16Be),
    ] {
        let sr = search_visible_file(
            dir.path(),
            name,
            "net_u16_hit_",
            FileSearchOptions::default(),
        )?;
        assert_eq!(sr.encoding, expected_enc);
        assert_eq!(sr.total_matches, 2);
        assert_eq!(sr.matches.len(), 2);
        for (idx, tag) in [(0, "NET_U16_HIT_A"), (1, "NET_U16_HIT_B")] {
            assert!(sr.matches[idx].line_text.contains(tag));
            let back = read_visible_file_range(dir.path(), name, sr.matches[idx].byte_offset, 512)?;
            assert!(back.content.contains(tag));
        }
    }

    Ok(())
}

/// Real MCP stdio integration test for `workspace_read_file` pagination, search, encoding,
/// parameter validation, and path safety.
#[test]
fn mcp_stdio_workspace_read_file_pagination_search_and_validation() -> Result<()> {
    use serde_json::{Value, json};
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};

    let project = tempdir()?;
    let data = tempdir()?;
    fs::create_dir_all(project.path().join("hardware"))?;
    fs::create_dir_all(project.path().join(".git"))?;
    fs::write(project.path().join(".git/HEAD"), "ref: refs/heads/main\n")?;

    let (gb_bytes, _, _) =
        encoding_rs::GB18030.encode("第一行,R1,10k\n第二行,NET_SDA,上拉\n第三行,C1,100nF\n");
    fs::write(project.path().join("hardware/bom_gbk.csv"), &*gb_bytes)?;

    let mut child = Command::new(env!("CARGO_BIN_EXE_nexteda-host"))
        .args(["mcp", "--project"])
        .arg(project.path())
        .arg("--readonly")
        .env("NEXTEDA_DATA_DIR", data.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;

    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut next_id = 1u64;

    let send_rpc = |stdin: &mut std::process::ChildStdin,
                    stdout: &mut BufReader<std::process::ChildStdout>,
                    next_id: &mut u64,
                    method: &str,
                    params: Value|
     -> Result<Value> {
        let id = *next_id;
        *next_id += 1;
        let req = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params
        });
        writeln!(stdin, "{}", serde_json::to_string(&req)?)?;
        stdin.flush()?;
        loop {
            let mut line = String::new();
            stdout.read_line(&mut line)?;
            let msg: Value = serde_json::from_str(line.trim())?;
            if msg.get("id").and_then(Value::as_u64) == Some(id) {
                return Ok(msg);
            }
        }
    };

    let _init = send_rpc(
        &mut stdin,
        &mut stdout,
        &mut next_id,
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "test", "version": "0.1" }
        }),
    )?;
    writeln!(
        stdin,
        "{}",
        json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })
    )?;
    stdin.flush()?;

    let mut call = |args: Value| -> Result<Value> {
        let resp = send_rpc(
            &mut stdin,
            &mut stdout,
            &mut next_id,
            "tools/call",
            json!({ "name": "workspace_read_file", "arguments": args }),
        )?;
        Ok(resp["result"].clone())
    };

    // 1. Search GBK file via MCP
    let sr = call(json!({
        "path": "hardware/bom_gbk.csv",
        "query": "net_sda",
        "contextLines": 1,
        "maxMatches": 5
    }))?;
    assert_eq!(sr["isError"], false);
    let sc = &sr["structuredContent"];
    assert_eq!(sc["encoding"], "gb18030");
    assert_eq!(sc["encodingUncertain"], true);
    assert_eq!(sc["totalMatches"], 1);
    assert_eq!(sc["matches"][0]["line"], 2);
    assert_eq!(sc["matches"][0]["before"], json!(["第一行,R1,10k"]));
    assert_eq!(sc["matches"][0]["after"], json!(["第三行,C1,100nF"]));

    // 2. Pass byteOffset back to offsetBytes via MCP
    let offset = sc["matches"][0]["byteOffset"].as_u64().unwrap();
    let rd = call(json!({
        "path": "hardware/bom_gbk.csv",
        "offsetBytes": offset,
        "maxBytes": 100
    }))?;
    assert_eq!(rd["isError"], false);
    assert!(
        rd["structuredContent"]["content"]
            .as_str()
            .unwrap()
            .starts_with("第二行,NET_SDA,上拉")
    );

    // 3. Path safety & strict validation via MCP
    for bad_args in [
        json!({ "path": ".git/HEAD", "query": "ref" }),
        json!({ "path": ".git/HEAD", "offsetBytes": 4 }),
        json!({ "path": "hardware/bom_gbk.csv", "query": "" }),
        json!({ "path": "hardware/bom_gbk.csv", "query": "R1", "offsetBytes": 5 }),
        json!({ "path": "hardware/bom_gbk.csv", "query": "R1", "contextLines": 11 }),
        json!({ "path": "hardware/bom_gbk.csv", "query": "R1", "maxMatches": 0 }),
        json!({ "path": "hardware/bom_gbk.csv", "unknownParam": 1 }),
    ] {
        let res = call(bad_args)?;
        assert_eq!(res["isError"], true);
    }

    drop(stdin);
    let _ = child.wait();
    Ok(())
}

/// Reproducible 100 MB streaming search timing benchmark (median of 3 runs, multi-line & single-line).
/// Run with:
/// `cargo test --release --locked -p nexteda-host --test file_read bench_100mb_streaming_search -- --ignored --nocapture`
#[test]
#[ignore = "100 MB benchmark; run explicitly with --release -- --ignored --nocapture"]
fn bench_100mb_streaming_search() -> Result<()> {
    use std::time::Instant;

    let dir = tempdir()?;
    // 100 MB multi-line file
    let ml_path = dir.path().join("bench_100mb_multiline.log");
    {
        let mut f = std::io::BufWriter::new(fs::File::create(&ml_path)?);
        let filler = b"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\n";
        let target = 100 * 1024 * 1024usize;
        let mut written = 0usize;
        let mut line = 0u64;
        while written < target {
            line += 1;
            if line == 500_000 || line == 1_000_000 || line == 1_500_000 {
                let s = format!("BENCH_TARGET_NET_{line} VCC_3V3\n");
                f.write_all(s.as_bytes())?;
                written += s.len();
            } else {
                f.write_all(filler)?;
                written += filler.len();
            }
        }
        f.flush()?;
    }

    // 100 MB single-line file
    let sl_path = dir.path().join("bench_100mb_singleline.json");
    {
        let mut f = std::io::BufWriter::new(fs::File::create(&sl_path)?);
        let filler = vec![b'a'; 64 * 1024];
        for i in 0..1600 {
            if i == 800 {
                f.write_all(b"\"BENCH_TARGET_NET_SINGLE\"")?;
            }
            f.write_all(&filler)?;
        }
        f.flush()?;
    }

    let mut ml_ms = Vec::new();
    for _ in 0..3 {
        let t0 = Instant::now();
        let res = search_visible_file(
            dir.path(),
            "bench_100mb_multiline.log",
            "bench_target_net_",
            FileSearchOptions::default(),
        )?;
        assert_eq!(res.total_matches, 3);
        ml_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    let mut ml_sorted = ml_ms.clone();
    ml_sorted.sort_by(|a, b| a.total_cmp(b));

    let mut sl_ms = Vec::new();
    for _ in 0..3 {
        let t0 = Instant::now();
        let res = search_visible_file(
            dir.path(),
            "bench_100mb_singleline.json",
            "bench_target_net_single",
            FileSearchOptions::default(),
        )?;
        assert_eq!(res.total_matches, 1);
        sl_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    let mut sl_sorted = sl_ms.clone();
    sl_sorted.sort_by(|a, b| a.total_cmp(b));

    println!(
        "100 MB multiline runs (ms): {ml_ms:.2?}, median: {:.2} ms",
        ml_sorted[1]
    );
    println!(
        "100 MB singleline runs (ms): {sl_ms:.2?}, median: {:.2} ms",
        sl_sorted[1]
    );
    Ok(())
}

/// A minified export is one long line. Finding every match in it has to cost as much as reading it
/// once: measuring each match from the start of its segment took minutes on a file this size.
#[test]
fn a_long_line_full_of_matches_is_searched_in_one_pass() -> Result<()> {
    // Enough that either way of going quadratic passes the limit below.
    const COUNT: usize = 400_000;
    let root = tempdir()?;
    let text = "1kΩ,".repeat(COUNT);
    let utf16: Vec<u8> = [0xFF, 0xFE]
        .into_iter()
        .chain(text.encode_utf16().flat_map(u16::to_le_bytes))
        .collect();
    fs::write(root.path().join("utf8.txt"), &text)?;
    fs::write(root.path().join("utf16.txt"), utf16)?;
    fs::write(
        root.path().join("gbk.txt"),
        &encoding_rs::GB18030.encode(&text).0,
    )?;

    for file in ["utf8.txt", "utf16.txt", "gbk.txt"] {
        let started = std::time::Instant::now();
        let found = search_visible_file(root.path(), file, "kΩ", FileSearchOptions::default())?;
        assert_eq!(found.total_matches, COUNT as u64, "{file}");
        assert!(
            started.elapsed().as_secs() < 20,
            "{file}: {:?}",
            started.elapsed()
        );
    }
    Ok(())
}
