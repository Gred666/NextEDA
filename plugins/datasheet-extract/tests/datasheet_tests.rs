use anyhow::Result;
use nexteda_datasheet::engine::{
    AgreementState, DualPdf, ExtractOptions, TextCheckState, TextLayerState, compute_crop_geometry,
    evaluate_cell_agreement, normalize_for_compare,
};
use nexteda_datasheet::io::{load_pdf_bytes, validate_run_dir};
use nexteda_datasheet::mcp::DatasheetMcpServer;
use nexteda_plugin_sdk::EvidenceSource;
use serde_json::{Value, json};
use sha2::Digest;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};

const PNG_MAGIC: [u8; 8] = [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];

/// Minimal valid PDF 1.4 builder with exact byte-offset xref table.
fn build_pdf(pages_streams: &[&str], to_unicode_cmap: Option<&str>) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"%PDF-1.4\n");
    let mut offsets: Vec<usize> = vec![0]; // object 0 is free

    let mut push_obj = |body: &str| -> usize {
        let id = offsets.len();
        offsets.push(out.len());
        out.extend_from_slice(format!("{id} 0 obj\n{body}\nendobj\n").as_bytes());
        id
    };

    // Reserve IDs: 1 = Catalog, 2 = Pages, 3 = Font (+ optional 4 = ToUnicode)
    let has_cmap = to_unicode_cmap.is_some();
    let first_page_id = if has_cmap { 5 } else { 4 };
    let mut page_ids = Vec::new();
    for i in 0..pages_streams.len() {
        page_ids.push(first_page_id + i * 2);
    }

    let kids_str: String = page_ids
        .iter()
        .map(|id| format!("{id} 0 R"))
        .collect::<Vec<_>>()
        .join(" ");

    let catalog_id = push_obj("<< /Type /Catalog /Pages 2 0 R >>");
    assert_eq!(catalog_id, 1);
    let pages_id = push_obj(&format!(
        "<< /Type /Pages /Kids [ {kids_str} ] /Count {} >>",
        pages_streams.len()
    ));
    assert_eq!(pages_id, 2);

    if let Some(cmap) = to_unicode_cmap {
        let font_id =
            push_obj("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /ToUnicode 4 0 R >>");
        assert_eq!(font_id, 3);
        let cmap_id = push_obj(&format!(
            "<< /Length {} >>\nstream\n{cmap}\nendstream",
            cmap.len()
        ));
        assert_eq!(cmap_id, 4);
    } else {
        let font_id = push_obj("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>");
        assert_eq!(font_id, 3);
    }

    for (i, stream) in pages_streams.iter().enumerate() {
        let content_id = first_page_id + i * 2 + 1;
        let pid = push_obj(&format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> /Contents {content_id} 0 R >>"
        ));
        assert_eq!(pid, page_ids[i]);
        let cid = push_obj(&format!(
            "<< /Length {} >>\nstream\n{stream}\nendstream",
            stream.len()
        ));
        assert_eq!(cid, content_id);
    }

    let xref_pos = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n", offsets.len()).as_bytes());
    out.extend_from_slice(b"0000000000 65535 f \n");
    for off in offsets.iter().skip(1) {
        out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n",
            offsets.len()
        )
        .as_bytes(),
    );
    out
}

/// 2-page synthetic datasheet PDF with ruled lattice tables.
fn sample_datasheet_pdf() -> Vec<u8> {
    // Page 1: Electrical Characteristics + 3x3 ruled table (x: 50, 220, 340, 460; y: 600, 640, 680, 720 in PDF bottom-up)
    let page1 = concat!(
        "BT /F1 14 Tf 50 750 Td (Electrical Characteristics) Tj ET\n",
        "0.5 w\n",
        // Horizontal lines
        "50 720 m 460 720 l S\n",
        "50 680 m 460 680 l S\n",
        "50 640 m 460 640 l S\n",
        "50 600 m 460 600 l S\n",
        // Vertical lines
        "50 600 m 50 720 l S\n",
        "220 600 m 220 720 l S\n",
        "340 600 m 340 720 l S\n",
        "460 600 m 460 720 l S\n",
        // Header row (y=695)
        "BT /F1 11 Tf 60 695 Td (Parameter) Tj ET\n",
        "BT /F1 11 Tf 230 695 Td (Max) Tj ET\n",
        "BT /F1 11 Tf 350 695 Td (Unit) Tj ET\n",
        // Row 1 (y=655)
        "BT /F1 11 Tf 60 655 Td (VDD33) Tj ET\n",
        "BT /F1 11 Tf 230 655 Td (3.6) Tj ET\n",
        "BT /F1 11 Tf 350 655 Td (V) Tj ET\n",
        // Row 2 (y=615)
        "BT /F1 11 Tf 60 615 Td (Vdrop) Tj ET\n",
        "BT /F1 11 Tf 230 615 Td (1.3) Tj ET\n",
        "BT /F1 11 Tf 350 615 Td (V) Tj ET\n",
    );

    // Page 2: Thermal Information
    let page2 = concat!(
        "BT /F1 14 Tf 50 750 Td (Thermal Information) Tj ET\n",
        "0.5 w\n",
        "50 700 m 400 700 l S\n",
        "50 660 m 400 660 l S\n",
        "50 620 m 400 620 l S\n",
        "50 620 m 50 700 l S\n",
        "250 620 m 250 700 l S\n",
        "400 620 m 400 700 l S\n",
        "BT /F1 11 Tf 60 675 Td (Symbol) Tj ET\n",
        "BT /F1 11 Tf 260 675 Td (Typ) Tj ET\n",
        "BT /F1 11 Tf 60 635 Td (Rja) Tj ET\n",
        "BT /F1 11 Tf 260 635 Td (90) Tj ET\n",
    );
    build_pdf(&[page1, page2], None)
}

/// Synthetic image/graphics-only page with ZERO text glyphs (simulates scanned page).
fn scanned_only_pdf() -> Vec<u8> {
    let page1 = "0.2 0.2 0.2 rg 60 600 400 120 re f\n";
    build_pdf(&[page1], None)
}

/// Synthetic PDF whose ToUnicode CMap maps 'A' (0x41) to U+FFFD (garbled replacement glyph).
fn garbled_pdf() -> Vec<u8> {
    let cmap = concat!(
        "/CIDInit /ProcSet findresource begin\n",
        "12 dict begin\n",
        "begincmap\n",
        "/CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n",
        "/CMapName /Adobe-Identity-UCS def\n",
        "/CMapType 2 def\n",
        "1 begincodespacerange\n<00> <FF>\nendcodespacerange\n",
        "1 beginbfchar\n<41> <FFFD>\nendbfchar\n",
        "endcmap\n",
        "CMapName currentdict /CMap defineresource pop\n",
        "end\nend",
    );
    let page1 = "BT /F1 12 Tf 60 700 Td (A) Tj ET\n";
    build_pdf(&[page1], Some(cmap))
}

fn write_temp_pdf(dir: &Path, name: &str, bytes: &[u8]) -> std::path::PathBuf {
    let p = dir.join(name);
    fs::write(&p, bytes).unwrap();
    p
}

fn assert_valid_png(path: &Path) {
    let bytes = fs::read(path).expect("PNG file should exist");
    assert!(bytes.len() > 64, "PNG too small: {} bytes", bytes.len());
    assert_eq!(&bytes[..8], &PNG_MAGIC, "invalid PNG magic header");
}

#[test]
fn dual_engine_extracts_agreed_table_and_never_leaks_unread_pages() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let pdf_path = write_temp_pdf(tmp.path(), "sample.pdf", &sample_datasheet_pdf());
    let loaded = load_pdf_bytes(&pdf_path, None)?;
    let sha = loaded.sha256.clone();

    let scan_dir = tmp.path().join("run-scan");
    fs::create_dir(&scan_dir)?;
    let dual = DualPdf::open(loaded)?;
    let scan = dual.scan(&scan_dir)?;
    assert_eq!(scan.page_count, 2);
    assert_eq!(scan.pages[0].text_layer, TextLayerState::Ok);
    assert!(
        scan.target_candidates
            .iter()
            .any(|c| c.page == 1 && c.category == "electrical")
    );
    assert!(
        scan.target_candidates
            .iter()
            .any(|c| c.page == 2 && c.category == "thermal")
    );
    assert!(scan_dir.join("scan.json").is_file());

    let extract_dir = tmp.path().join("run-extract");
    fs::create_dir(&extract_dir)?;
    let report = dual.extract(
        &extract_dir,
        &ExtractOptions {
            pages: vec![1],
            crop_on_disagree: true,
            dpi: 200,
        },
    )?;

    assert_eq!(report.sha256, sha);
    assert_eq!(report.read_pages, vec![1]);
    assert!(report.unread_notice.contains("1 unread"));
    assert!(
        report.facts.iter().all(|f| f.page == 1),
        "unread page leaked into facts"
    );
    assert!(
        report.summary.agreed >= 6,
        "expected agreed cells, got {}",
        report.summary.agreed
    );
    assert_eq!(report.summary.unverified, 0);
    assert!(
        report.facts.iter().any(|f| {
            f.value == "3.6"
                && f.evidence_source == EvidenceSource::Datasheet
                && f.agreement == AgreementState::Agreed
                && f.text_check == TextCheckState::Match
                && f.cell_bbox_pt.is_some()
        }),
        "expected agreed VDD33=3.6 fact"
    );
    assert!(extract_dir.join("extract.json").is_file());
    Ok(())
}

#[test]
fn dual_engine_conflict_marks_unverified_and_writes_png_crop() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let pdf_path = write_temp_pdf(tmp.path(), "sample.pdf", &sample_datasheet_pdf());
    let loaded = load_pdf_bytes(&pdf_path, None)?;
    let dual = DualPdf::open(loaded)?;

    let run_dir = tmp.path().join("run-conflict");
    fs::create_dir(&run_dir)?;

    let report = dual.extract_with_override(
        &run_dir,
        &[1],
        true,
        150,
        Some(&|_page, _table, _idx, p1_raw| {
            if p1_raw == "1.3" {
                Some("1.8".to_owned())
            } else {
                None
            }
        }),
    )?;

    assert_eq!(report.summary.unverified, 1);
    let conflict = report
        .facts
        .iter()
        .find(|f| f.value == "1.3")
        .expect("Vdrop 1.3 cell present");
    assert_eq!(conflict.evidence_source, EvidenceSource::Unverified);
    assert_eq!(conflict.agreement, AgreementState::Differ);
    assert_eq!(conflict.text_check, TextCheckState::TextConflict);
    let crop_rel = conflict
        .crop_file
        .as_deref()
        .expect("conflict must produce a PNG crop");
    assert_valid_png(&run_dir.join(crop_rel));
    Ok(())
}

#[test]
fn scanned_and_garbled_pages_are_marked_unverified_with_png_crops() -> Result<()> {
    let tmp = tempfile::tempdir()?;

    // 1. Scanned / image-only PDF
    let scan_pdf = write_temp_pdf(tmp.path(), "scanned.pdf", &scanned_only_pdf());
    let dual_scanned = DualPdf::open(load_pdf_bytes(&scan_pdf, None)?)?;
    let run_scanned = tmp.path().join("run-scanned");
    fs::create_dir(&run_scanned)?;
    let rep_scanned = dual_scanned.extract(
        &run_scanned,
        &ExtractOptions {
            pages: vec![1],
            crop_on_disagree: true,
            dpi: 150,
        },
    )?;
    assert_eq!(rep_scanned.summary.scanned_pages, 1);
    assert_eq!(rep_scanned.summary.agreed, 0);
    assert_eq!(rep_scanned.facts.len(), 1);
    assert_eq!(
        rep_scanned.facts[0].evidence_source,
        EvidenceSource::Unverified
    );
    assert_eq!(rep_scanned.facts[0].text_check, TextCheckState::NoTextLayer);
    assert_valid_png(&run_scanned.join(rep_scanned.facts[0].crop_file.as_deref().unwrap()));

    // 2. Garbled U+FFFD PDF
    let garbled_path = write_temp_pdf(tmp.path(), "garbled.pdf", &garbled_pdf());
    let dual_garbled = DualPdf::open(load_pdf_bytes(&garbled_path, None)?)?;
    let run_garbled = tmp.path().join("run-garbled");
    fs::create_dir(&run_garbled)?;
    let rep_garbled = dual_garbled.extract(
        &run_garbled,
        &ExtractOptions {
            pages: vec![1],
            crop_on_disagree: true,
            dpi: 150,
        },
    )?;
    assert_eq!(rep_garbled.summary.garbled_pages, 1);
    assert_eq!(rep_garbled.summary.agreed, 0);
    assert!(
        rep_garbled
            .facts
            .iter()
            .all(|f| f.evidence_source == EvidenceSource::Unverified
                && f.text_check == TextCheckState::Garbled)
    );
    assert_valid_png(&run_garbled.join(rep_garbled.facts[0].crop_file.as_deref().unwrap()));
    Ok(())
}

#[test]
fn sha256_mismatch_corrupt_pdf_run_dir_and_crop_caps_are_rejected() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let pdf_path = write_temp_pdf(tmp.path(), "sample.pdf", &sample_datasheet_pdf());

    // SHA-256 mismatch
    let err = load_pdf_bytes(&pdf_path, Some(&"0".repeat(64)))
        .err()
        .expect("wrong sha256 must fail");
    assert!(format!("{err:#}").contains("SHA-256 mismatch"));

    // Corrupt PDF
    let bad_pdf = write_temp_pdf(tmp.path(), "corrupt.pdf", b"%PDF-1.4\nnot valid pdf data\n");
    let loaded_bad = load_pdf_bytes(&bad_pdf, None)?;
    assert!(DualPdf::open(loaded_bad).is_err(), "corrupt PDF must fail");

    // run-dir negative checks
    assert!(validate_run_dir(None).is_err());
    assert!(validate_run_dir(Some(&json!("relative/path"))).is_err());
    let non_empty = tmp.path().join("non-empty");
    fs::create_dir(&non_empty)?;
    fs::write(non_empty.join("old.txt"), b"x")?;
    assert!(validate_run_dir(Some(&json!(non_empty.to_string_lossy()))).is_err());
    assert!(validate_run_dir(Some(&json!(pdf_path.to_string_lossy()))).is_err());

    // Unknown outputDir parameter rejected by MCP dispatcher
    let server = DatasheetMcpServer::new();
    let fresh_run = tmp.path().join("fresh");
    fs::create_dir(&fresh_run)?;
    let res = server.dispatch_blocking(
        "datasheet_scan",
        json!({ "pdfPath": pdf_path.to_string_lossy(), "outputDir": "C:/evil" }),
        Some(json!(fresh_run.to_string_lossy())),
    );
    assert!(res.is_err());
    assert!(
        fs::read_dir(&fresh_run)?.next().is_none(),
        "must write zero files on error"
    );

    // Crop DPI, bbox, and pixel cap checks (checked before allocation)
    assert!(compute_crop_geometry(612.0, 792.0, None, 0).is_err());
    assert!(compute_crop_geometry(612.0, 792.0, None, 301).is_err());
    assert!(compute_crop_geometry(612.0, 792.0, Some([10.0, 10.0, 10.0, 50.0]), 200).is_err());
    assert!(compute_crop_geometry(612.0, 792.0, Some([0.0, 0.0, 900.0, 100.0]), 200).is_err());
    assert!(compute_crop_geometry(5000.0, 5000.0, None, 300).is_err());
    Ok(())
}

#[test]
fn cross_process_mcp_stdio_round_trip_and_negative_guards() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let pdf_path = write_temp_pdf(tmp.path(), "sample.pdf", &sample_datasheet_pdf());
    let sha = load_pdf_bytes(&pdf_path, None)?.sha256;

    let exe = env!("CARGO_BIN_EXE_nexteda-datasheet");
    let mut child = Command::new(exe)
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;

    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());

    fn call_rpc(
        stdin: &mut std::process::ChildStdin,
        stdout: &mut BufReader<std::process::ChildStdout>,
        req: Value,
    ) -> Result<Value> {
        writeln!(stdin, "{}", serde_json::to_string(&req)?)?;
        stdin.flush()?;
        let mut line = String::new();
        stdout.read_line(&mut line)?;
        Ok(serde_json::from_str(&line)?)
    }

    let init = call_rpc(
        &mut stdin,
        &mut stdout,
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-03-26",
                "capabilities": {},
                "clientInfo": { "name": "test-client", "version": "0.1.0" }
            }
        }),
    )?;
    assert!(init["result"]["serverInfo"]["name"] == "nexteda-datasheet");

    writeln!(
        stdin,
        "{}",
        json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })
    )?;
    stdin.flush()?;

    let list = call_rpc(
        &mut stdin,
        &mut stdout,
        json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {} }),
    )?;
    let tools = list["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 5);
    for t in tools {
        assert_eq!(t["annotations"]["readOnlyHint"], true);
        assert_eq!(t["annotations"]["destructiveHint"], false);
        assert_eq!(t["annotations"]["openWorldHint"], false);
    }

    // 1. datasheet_scan with valid runDir
    let run_scan = tmp.path().join("mcp-scan");
    fs::create_dir(&run_scan)?;
    let scan_resp = call_rpc(
        &mut stdin,
        &mut stdout,
        json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "datasheet_scan",
                "arguments": { "pdfPath": pdf_path.to_string_lossy() },
                "_meta": { "io.nexteda/runDir": run_scan.to_string_lossy().replace('\\', "/") }
            }
        }),
    )?;
    assert_eq!(scan_resp["result"]["isError"], Value::Bool(false));
    assert_eq!(scan_resp["result"]["structuredContent"]["sha256"], sha);
    assert!(run_scan.join("scan.json").is_file());
    // Each result says what a conclusion from it rests on (#357): this datasheet, by hash.
    let depends = json!([format!("datasheet:{sha}")]);
    assert_eq!(
        scan_resp["result"]["structuredContent"]["evidence"],
        json!([{ "reference": "sample.pdf", "dependsOn": depends }])
    );

    // 2. datasheet_crop with bboxPt
    let run_crop = tmp.path().join("mcp-crop");
    fs::create_dir(&run_crop)?;
    let crop_resp = call_rpc(
        &mut stdin,
        &mut stdout,
        json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "datasheet_crop",
                "arguments": {
                    "pdfPath": pdf_path.to_string_lossy(),
                    "expectedSha256": sha,
                    "page": 1,
                    "bboxPt": [40.0, 60.0, 470.0, 200.0],
                    "dpi": 200
                },
                "_meta": { "io.nexteda/runDir": run_crop.to_string_lossy().replace('\\', "/") }
            }
        }),
    )?;
    assert_eq!(crop_resp["result"]["isError"], Value::Bool(false));
    assert_eq!(
        crop_resp["result"]["structuredContent"]["pathsRelativeToRunDir"],
        true
    );
    assert_valid_png(&run_crop.join("crops/p1.png"));
    assert_eq!(
        crop_resp["result"]["structuredContent"]["evidence"],
        json!([{ "reference": "sample.pdf p.1", "dependsOn": depends }])
    );

    // 3. datasheet_read_text
    let text_resp = call_rpc(
        &mut stdin,
        &mut stdout,
        json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": {
                "name": "datasheet_read_text",
                "arguments": {
                    "pdfPath": pdf_path.to_string_lossy(),
                    "expectedSha256": sha,
                    "pages": [2]
                }
            }
        }),
    )?;
    assert_eq!(text_resp["result"]["isError"], Value::Bool(false));
    assert!(
        text_resp["result"]["structuredContent"]["pages"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Thermal Information")
    );
    assert_eq!(
        text_resp["result"]["structuredContent"]["evidence"],
        json!([{ "reference": "sample.pdf p.2", "dependsOn": depends }])
    );

    // 3b. datasheet_extract names its pages and the same datasheet.
    let run_extract = tmp.path().join("mcp-extract");
    fs::create_dir(&run_extract)?;
    let extract_resp = call_rpc(
        &mut stdin,
        &mut stdout,
        json!({
            "jsonrpc": "2.0",
            "id": 50,
            "method": "tools/call",
            "params": {
                "name": "datasheet_extract",
                "arguments": {
                    "pdfPath": pdf_path.to_string_lossy(),
                    "expectedSha256": sha,
                    "pages": [1, 2]
                },
                "_meta": { "io.nexteda/runDir": run_extract.to_string_lossy().replace('\\', "/") }
            }
        }),
    )?;
    assert_eq!(
        extract_resp["result"]["isError"],
        Value::Bool(false),
        "{extract_resp}"
    );
    assert_eq!(
        extract_resp["result"]["structuredContent"]["evidence"],
        json!([{ "reference": "sample.pdf p.1,2", "dependsOn": depends }])
    );

    // 4. Negative: missing runDir on datasheet_extract
    let bad_resp = call_rpc(
        &mut stdin,
        &mut stdout,
        json!({
            "jsonrpc": "2.0",
            "id": 6,
            "method": "tools/call",
            "params": {
                "name": "datasheet_extract",
                "arguments": {
                    "pdfPath": pdf_path.to_string_lossy(),
                    "expectedSha256": sha,
                    "pages": [1]
                }
            }
        }),
    )?;
    assert_eq!(bad_resp["result"]["isError"], true);

    drop(stdin);
    let status = child.wait()?;
    assert!(status.success());
    Ok(())
}

#[test]
fn normalization_preserves_signs_and_magnitude_prefixes() {
    // Equivalent Unicode minus & micro symbols normalize identically
    assert_eq!(
        normalize_for_compare("−0.3 V"),
        normalize_for_compare("-0.3V")
    );
    assert_eq!(
        normalize_for_compare("10 µA"),
        normalize_for_compare("10 μA")
    );
    assert_eq!(
        normalize_for_compare("5.1 kΩ"),
        normalize_for_compare("5.1 kohm")
    );

    // Signs and SI magnitude prefixes MUST never falsely match
    let (ag_sign, _, ev_sign, _) = evaluate_cell_agreement(TextLayerState::Ok, "-0.3 V", "0.3 V");
    assert_eq!(ag_sign, AgreementState::Differ);
    assert_eq!(ev_sign, EvidenceSource::Unverified);

    let (ag_unit, _, ev_unit, _) = evaluate_cell_agreement(TextLayerState::Ok, "10 mA", "10 µA");
    assert_eq!(ag_unit, AgreementState::Differ);
    assert_eq!(ev_unit, EvidenceSource::Unverified);

    let (ag_case, _, ev_case, _) = evaluate_cell_agreement(TextLayerState::Ok, "10 mΩ", "10 MΩ");
    assert_eq!(ag_case, AgreementState::Differ);
    assert_eq!(ev_case, EvidenceSource::Unverified);
}

/// Build a single-page PDF with custom MediaBox, optional CropBox, and optional /Rotate.
fn build_pdf_with_page_box(
    stream: &str,
    media_box: &str,
    crop_box: Option<&str>,
    rotate: Option<i32>,
) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"%PDF-1.4\n");
    let mut offsets: Vec<usize> = vec![0];
    let mut push_obj = |body: &str| -> usize {
        let id = offsets.len();
        offsets.push(out.len());
        out.extend_from_slice(format!("{id} 0 obj\n{body}\nendobj\n").as_bytes());
        id
    };
    push_obj("<< /Type /Catalog /Pages 2 0 R >>");
    push_obj("<< /Type /Pages /Kids [ 4 0 R ] /Count 1 >>");
    push_obj("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>");
    let crop_part = crop_box
        .map(|cb| format!(" /CropBox [{cb}]"))
        .unwrap_or_default();
    let rot_part = rotate.map(|r| format!(" /Rotate {r}")).unwrap_or_default();
    push_obj(&format!(
        "<< /Type /Page /Parent 2 0 R /MediaBox [{media_box}]{crop_part}{rot_part} /Resources << /Font << /F1 3 0 R >> >> /Contents 5 0 R >>"
    ));
    push_obj(&format!(
        "<< /Length {} >>\nstream\n{stream}\nendstream",
        stream.len()
    ));

    let xref_pos = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n", offsets.len()).as_bytes());
    out.extend_from_slice(b"0000000000 65535 f \n");
    for off in offsets.iter().skip(1) {
        out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n",
            offsets.len()
        )
        .as_bytes(),
    );
    out
}

/// Build a synthetic PDF declaring a Standard /Encrypt dictionary in its trailer.
fn build_encrypted_pdf() -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"%PDF-1.4\n");
    let mut offsets: Vec<usize> = vec![0];
    let mut push_obj = |body: &str| -> usize {
        let id = offsets.len();
        offsets.push(out.len());
        out.extend_from_slice(format!("{id} 0 obj\n{body}\nendobj\n").as_bytes());
        id
    };
    push_obj("<< /Type /Catalog /Pages 2 0 R >>");
    push_obj("<< /Type /Pages /Kids [ 3 0 R ] /Count 1 >>");
    push_obj("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] >>");
    push_obj(
        "<< /Filter /Standard /V 1 /R 2 /O <0000000000000000000000000000000000000000000000000000000000000000> /U <1111111111111111111111111111111111111111111111111111111111111111> /P -44 >>",
    );
    let xref_pos = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n", offsets.len()).as_bytes());
    out.extend_from_slice(b"0000000000 65535 f \n");
    for off in offsets.iter().skip(1) {
        out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R /Encrypt 4 0 R /ID [<0123456789ABCDEF> <0123456789ABCDEF>] >>\nstartxref\n{xref_pos}\n%%EOF\n",
            offsets.len()
        )
        .as_bytes(),
    );
    out
}

#[test]
fn cropbox_pages_align_dual_engine_and_crop_coordinates() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    // MediaBox is 684x864, CropBox trims 36pt on every side -> visible 612x792.
    let stream = concat!(
        "BT /F1 14 Tf 90 780 Td (Electrical Characteristics) Tj ET\n",
        "0.5 w\n",
        "90 750 m 450 750 l S\n",
        "90 710 m 450 710 l S\n",
        "90 670 m 450 670 l S\n",
        "90 670 m 90 750 l S\n",
        "270 670 m 270 750 l S\n",
        "450 670 m 450 750 l S\n",
        "BT /F1 11 Tf 100 725 Td (Parameter) Tj ET\n",
        "BT /F1 11 Tf 280 725 Td (Max) Tj ET\n",
        "BT /F1 11 Tf 100 685 Td (VDD33) Tj ET\n",
        "BT /F1 11 Tf 280 685 Td (3.6V) Tj ET\n",
    );
    let bytes = build_pdf_with_page_box(stream, "0 0 684 864", Some("36 36 648 828"), None);
    let pdf_path = write_temp_pdf(tmp.path(), "cropbox.pdf", &bytes);
    let dual = DualPdf::open(load_pdf_bytes(&pdf_path, None)?)?;

    let scan_dir = tmp.path().join("run-scan");
    fs::create_dir(&scan_dir)?;
    let scan = dual.scan(&scan_dir)?;
    assert_eq!(scan.pages[0].width_pt, 612.0);
    assert_eq!(scan.pages[0].height_pt, 792.0);

    let ext_dir = tmp.path().join("run-ext");
    fs::create_dir(&ext_dir)?;
    let report = dual.extract(
        &ext_dir,
        &ExtractOptions {
            pages: vec![1],
            crop_on_disagree: true,
            dpi: 150,
        },
    )?;
    assert_eq!(
        report.summary.unverified, 0,
        "CropBox shift must not cause false disagreements: {:?}",
        report.facts
    );
    let vdd = report
        .facts
        .iter()
        .find(|f| f.value == "3.6V")
        .expect("3.6V fact present");
    assert_eq!(vdd.evidence_source, EvidenceSource::Datasheet);

    // Passing the reported row_bbox_pt directly into datasheet_crop must succeed.
    let crop_dir = tmp.path().join("run-crop");
    fs::create_dir(&crop_dir)?;
    let cropped = dual.crop(&crop_dir, 1, vdd.row_bbox_pt, 150)?;
    assert_valid_png(&crop_dir.join(&cropped.file));

    // Also verify /Rotate 90 with non-zero CropBox reports rotated visible dimensions (720x540).
    let rot_bytes = build_pdf_with_page_box(stream, "0 0 612 792", Some("36 36 576 756"), Some(90));
    let rot_path = write_temp_pdf(tmp.path(), "cropbox_rot90.pdf", &rot_bytes);
    let rot_dual = DualPdf::open(load_pdf_bytes(&rot_path, None)?)?;
    let rot_scan_dir = tmp.path().join("run-rot-scan");
    fs::create_dir(&rot_scan_dir)?;
    let rot_scan = rot_dual.scan(&rot_scan_dir)?;
    assert_eq!(rot_scan.pages[0].width_pt, 720.0);
    assert_eq!(rot_scan.pages[0].height_pt, 540.0);
    Ok(())
}

#[test]
fn superscript_baseline_jitter_cells_do_not_panic_and_preserve_order() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    // Create a 2x2 ruled table where cell (0,0) has 36 glyphs stepping by 1.5pt in top-down y
    // while decreasing in x (violating strict weak ordering under `(a.y - b.y).abs() <= 3.0`),
    // plus a clean superscript/subscript reading-order cell in (1,0): line 1 at y=650 ("VDD"),
    // line 2 at y=635 ("3.3V").
    let mut stream = String::from(concat!(
        "0.5 w\n",
        "50 760 m 460 760 l S\n",
        "50 670 m 460 670 l S\n",
        "50 610 m 460 610 l S\n",
        "50 610 m 50 760 l S\n",
        "400 610 m 400 760 l S\n",
        "460 610 m 460 760 l S\n",
        "BT /F1 9 Tf 410 710 Td (V) Tj ET\n",
        "BT /F1 9 Tf 60 650 Td (VDD) Tj ET\n",
        "BT /F1 9 Tf 60 635 Td (3.3V) Tj ET\n",
        "BT /F1 9 Tf 410 640 Td (1) Tj ET\n",
    ));
    // Stepping y by 1.5pt down (PDF y decreasing) while x decreases creates C < B < A < C cycles
    // for every triple across 36 glyphs; non-transitive `sort_by` either panics or scrambles order.
    let chars: Vec<char> = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ".chars().collect();
    for (i, ch) in chars.iter().enumerate() {
        let x = 385.0 - (i as f64) * 9.0;
        let y = 748.0 - (i as f64) * 1.8;
        stream.push_str(&format!("BT /F1 7 Tf {x:.1} {y:.1} Td ({ch}) Tj ET\n"));
    }
    let pdf_path = write_temp_pdf(tmp.path(), "jitter.pdf", &build_pdf(&[&stream], None));
    let dual = DualPdf::open(load_pdf_bytes(&pdf_path, None)?)?;
    let run_dir = tmp.path().join("run-jitter");
    fs::create_dir(&run_dir)?;
    let report = dual.extract(
        &run_dir,
        &ExtractOptions {
            pages: vec![1],
            crop_on_disagree: false,
            dpi: 150,
        },
    )?;
    let top_cell = report
        .facts
        .iter()
        .find(|f| f.row_index == Some(0) && f.col_index == Some(0))
        .expect("cell (0,0) present");
    // Topmost glyph ('0') must precede bottommost glyph ('Z') in path2_raw.
    let pos_0 = top_cell.path2_raw.find('0').expect("'0' in path2_raw");
    let pos_z = top_cell.path2_raw.find('Z').expect("'Z' in path2_raw");
    assert!(
        pos_0 < pos_z,
        "topmost glyph '0' must precede bottommost 'Z', got {:?}",
        top_cell.path2_raw
    );
    Ok(())
}

#[test]
fn scanned_vector_grid_and_path1_missed_cell_never_silently_drop() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    // Case A: Vector table grid with ZERO text glyphs (e.g., rasterized text inside vector grid).
    let grid_only = concat!(
        "0.5 w\n",
        "50 720 m 400 720 l S\n",
        "50 680 m 400 680 l S\n",
        "50 640 m 400 640 l S\n",
        "50 640 m 50 720 l S\n",
        "220 640 m 220 720 l S\n",
        "400 640 m 400 720 l S\n",
    );
    let pdf_path = write_temp_pdf(tmp.path(), "grid_only.pdf", &build_pdf(&[grid_only], None));
    let dual = DualPdf::open(load_pdf_bytes(&pdf_path, None)?)?;
    let run_dir = tmp.path().join("run-grid-only");
    fs::create_dir(&run_dir)?;
    let report = dual.extract(
        &run_dir,
        &ExtractOptions {
            pages: vec![1],
            crop_on_disagree: true,
            dpi: 150,
        },
    )?;
    assert_eq!(report.summary.scanned_pages, 1);
    assert_eq!(
        report.facts.len(),
        1,
        "scanned grid page must emit unverified fact"
    );
    assert_eq!(report.facts[0].evidence_source, EvidenceSource::Unverified);
    assert_eq!(report.facts[0].text_check, TextCheckState::NoTextLayer);
    assert_valid_png(&run_dir.join(report.facts[0].crop_file.as_deref().unwrap()));

    // Case B: Path 1 empty cell while Path 2 extracts text -> must NOT be skipped silently.
    let (ag, tc, ev, _) = evaluate_cell_agreement(TextLayerState::Ok, "", "3.6 V");
    assert_eq!(ag, AgreementState::Single);
    assert_eq!(tc, TextCheckState::TextUnverifiable);
    assert_eq!(ev, EvidenceSource::Unverified);

    // Also verify end-to-end via extract_with_override on a table with an empty Path 1 cell.
    let sparse_table = concat!(
        "0.5 w\n",
        "50 720 m 400 720 l S\n",
        "50 680 m 400 680 l S\n",
        "50 640 m 400 640 l S\n",
        "50 640 m 50 720 l S\n",
        "220 640 m 220 720 l S\n",
        "400 640 m 400 720 l S\n",
        "BT /F1 11 Tf 60 695 Td (Param) Tj ET\n",
        "BT /F1 11 Tf 230 695 Td (Max) Tj ET\n",
        "BT /F1 11 Tf 60 655 Td (VDD) Tj ET\n",
        // Cell (row 1, col 1) intentionally has no Path 1 text.
    );
    let sparse_pdf = write_temp_pdf(tmp.path(), "sparse.pdf", &build_pdf(&[sparse_table], None));
    let dual_sparse = DualPdf::open(load_pdf_bytes(&sparse_pdf, None)?)?;
    let run_sparse = tmp.path().join("run-sparse");
    fs::create_dir(&run_sparse)?;
    let rep_sparse = dual_sparse.extract_with_override(
        &run_sparse,
        &[1],
        true,
        150,
        Some(&|_page, _table, rc, _p1| {
            if rc == 1001 {
                Some("3.6 V".to_owned())
            } else {
                None
            }
        }),
    )?;
    let missed = rep_sparse
        .facts
        .iter()
        .find(|f| f.row_index == Some(1) && f.col_index == Some(1))
        .expect("cell found only by Path 2 must not be silently dropped");
    assert_eq!(missed.evidence_source, EvidenceSource::Unverified);
    assert_eq!(missed.agreement, AgreementState::Single);
    assert_eq!(missed.text_check, TextCheckState::TextUnverifiable);
    assert_valid_png(&run_sparse.join(missed.crop_file.as_deref().unwrap()));
    Ok(())
}

#[test]
fn oversize_page_discards_facts_writes_only_oversize_png_and_no_orphan_crops() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    // Build a 1-page table with 50 rows x 10 cols = 500 cells (~1200+ bytes/fact -> > 512 KiB JSON)
    // and inject disagreement on every cell to test orphan-crop prevention.
    let mut stream = String::from("0.5 w\n");
    let rows = 68usize;
    let cols = 10usize;
    let x0 = 20.0;
    let dx = 55.0;
    let y_top = 770.0;
    let dy = 11.0;
    let x1 = x0 + dx * cols as f64;
    let y_bot = y_top - dy * rows as f64;
    for r in 0..=rows {
        let y = y_top - dy * r as f64;
        stream.push_str(&format!("{x0:.1} {y:.1} m {x1:.1} {y:.1} l S\n"));
    }
    for c in 0..=cols {
        let x = x0 + dx * c as f64;
        stream.push_str(&format!("{x:.1} {y_bot:.1} m {x:.1} {y_top:.1} l S\n"));
    }
    for r in 0..rows {
        let y = y_top - dy * r as f64 - 8.5;
        for c in 0..cols {
            let x = x0 + dx * c as f64 + 3.0;
            stream.push_str(&format!(
                "BT /F1 5 Tf {x:.1} {y:.1} Td (R{r}C{c}Val) Tj ET\n"
            ));
        }
    }
    let pdf_path = write_temp_pdf(tmp.path(), "oversize.pdf", &build_pdf(&[&stream], None));
    let dual = DualPdf::open(load_pdf_bytes(&pdf_path, None)?)?;
    let run_dir = tmp.path().join("run-oversize");
    fs::create_dir(&run_dir)?;
    let long_mismatch = "M".repeat(500);
    let report = dual.extract_with_override(
        &run_dir,
        &[1],
        true,
        100,
        Some(&|_page, _table, _rc, _p1| Some(long_mismatch.clone())),
    )?;
    assert_eq!(report.summary.oversize_pages, 1);
    assert!(report.page_summaries[0].oversize);
    assert!(report.facts.is_empty());
    assert!(
        report.files.contains(&"crops/p1_oversize.png".to_owned()),
        "oversize page should produce crops/p1_oversize.png, got {:?}",
        report.files
    );
    assert_valid_png(&run_dir.join("crops/p1_oversize.png"));
    // Zero orphan row crops on disk or in report.files
    assert_eq!(
        report.files,
        vec![
            "extract.json".to_owned(),
            "crops/p1_oversize.png".to_owned()
        ],
        "must not leave orphan row crops in report.files"
    );
    let disk_crops: Vec<String> = fs::read_dir(run_dir.join("crops"))?
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(disk_crops, vec!["p1_oversize.png".to_owned()]);
    Ok(())
}

#[test]
fn junction_ancestor_symlink_parent_traversal_and_encrypted_pdf_are_rejected() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let real_dir = tmp.path().join("real");
    let empty_sub = real_dir.join("empty_sub");
    fs::create_dir_all(&empty_sub)?;
    let real_pdf = write_temp_pdf(&real_dir, "sample.pdf", &sample_datasheet_pdf());
    let _ = &real_pdf;

    // Create a real OS directory junction (Windows) or directory symlink (Unix)
    let link_dir = tmp.path().join("link_dir");
    #[cfg(windows)]
    {
        let status = Command::new("cmd")
            .args([
                "/C",
                "mklink",
                "/J",
                &link_dir.to_string_lossy(),
                &real_dir.to_string_lossy(),
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()?;
        assert!(status.success(), "mklink /J should succeed on Windows");
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&real_dir, &link_dir)?;
    }

    // 1. Direct junction as runDir rejected
    let empty_target = tmp.path().join("empty_target");
    fs::create_dir(&empty_target)?;
    let link_run = tmp.path().join("link_run");
    #[cfg(windows)]
    {
        let status = Command::new("cmd")
            .args([
                "/C",
                "mklink",
                "/J",
                &link_run.to_string_lossy(),
                &empty_target.to_string_lossy(),
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()?;
        assert!(status.success());
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&empty_target, &link_run)?;
    }
    let direct_run_res = validate_run_dir(Some(&json!(link_run.to_string_lossy())));
    // 2. Empty plain subdir INSIDE an ancestor junction rejected
    let nested_run_res =
        validate_run_dir(Some(&json!(link_dir.join("empty_sub").to_string_lossy())));
    // 3. Parent directory traversal `..` in runDir rejected
    let dotdot_run = tmp.path().join("real").join("..").join("empty_target");
    let dotdot_res = validate_run_dir(Some(&json!(dotdot_run.to_string_lossy())));
    // 4. PDF reached through ancestor junction rejected
    let nested_pdf_res = load_pdf_bytes(&link_dir.join("sample.pdf"), None);

    // Clean up junctions/symlinks before asserting so tempdir drop always succeeds cleanly
    #[cfg(windows)]
    {
        let _ = fs::remove_dir(&link_dir);
        let _ = fs::remove_dir(&link_run);
    }
    #[cfg(unix)]
    {
        let _ = fs::remove_file(&link_dir);
        let _ = fs::remove_file(&link_run);
    }

    assert!(direct_run_res.is_err(), "direct junction runDir must fail");
    assert!(
        nested_run_res.is_err(),
        "ancestor junction runDir must fail"
    );
    assert!(dotdot_res.is_err(), "runDir with .. component must fail");
    assert!(
        nested_pdf_res.is_err(),
        "PDF behind ancestor junction must fail"
    );

    // 5. Encrypted PDF rejected
    let enc_pdf = write_temp_pdf(tmp.path(), "encrypted.pdf", &build_encrypted_pdf());
    let loaded_enc = load_pdf_bytes(&enc_pdf, None)?;
    assert!(
        DualPdf::open(loaded_enc).is_err(),
        "encrypted PDF must be rejected"
    );
    Ok(())
}

#[test]
fn duplicate_page_overflow_zero_page_nan_and_edge_bbox_are_rejected() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let pdf_path = write_temp_pdf(tmp.path(), "sample.pdf", &sample_datasheet_pdf());
    let sha = load_pdf_bytes(&pdf_path, None)?.sha256;
    let server = DatasheetMcpServer::new();

    // 9 duplicate pages rejected by MCP fail-fast BEFORE opening PDF, and independently by DualPdf::extract
    let run1 = tmp.path().join("run-dup");
    fs::create_dir(&run1)?;
    let dup_err = server
        .dispatch_blocking(
            "datasheet_extract",
            json!({
                "pdfPath": tmp.path().join("does-not-exist.pdf").to_string_lossy(),
                "expectedSha256": sha,
                "pages": [1, 1, 1, 1, 1, 1, 1, 1, 1]
            }),
            Some(json!(run1.to_string_lossy())),
        )
        .expect_err("9 duplicate pages must fail fast before opening PDF");
    assert!(
        format!("{dup_err:#}").contains("exceeding per-call limit"),
        "expected pages limit error before PDF open, got {dup_err:#}"
    );
    assert!(fs::read_dir(&run1)?.next().is_none());

    let dual = DualPdf::open(load_pdf_bytes(&pdf_path, Some(&sha))?)?;
    assert!(
        dual.extract(
            &run1,
            &ExtractOptions {
                pages: vec![1; 9],
                crop_on_disagree: false,
                dpi: 150,
            },
        )
        .is_err(),
        "DualPdf::extract must independently reject >8 duplicate page entries"
    );

    // Page 0 and empty pages rejected cleanly
    let run2 = tmp.path().join("run-zero");
    fs::create_dir(&run2)?;
    assert!(
        server
            .dispatch_blocking(
                "datasheet_extract",
                json!({ "pdfPath": pdf_path.to_string_lossy(), "expectedSha256": sha, "pages": [0] }),
                Some(json!(run2.to_string_lossy())),
            )
            .is_err()
    );
    assert!(
        server
            .dispatch_blocking(
                "datasheet_extract",
                json!({ "pdfPath": pdf_path.to_string_lossy(), "expectedSha256": sha, "pages": [] }),
                Some(json!(run2.to_string_lossy())),
            )
            .is_err()
    );

    // NaN / Inf / negative off-page bbox rejected
    assert!(compute_crop_geometry(612.0, 792.0, Some([f64::NAN, 0.0, 10.0, 10.0]), 200).is_err());
    assert!(
        compute_crop_geometry(612.0, 792.0, Some([0.0, 0.0, f64::INFINITY, 10.0]), 200).is_err()
    );
    let neg_err = compute_crop_geometry(612.0, 792.0, Some([-0.8, 10.0, -0.2, 50.0]), 200)
        .expect_err("off-page negative bbox must fail");
    assert!(format!("{neg_err:#}").contains("outside page bounds"));

    // Near-edge sliver must not round to zero-width reported bbox [612.0, ..., 612.0, ...]
    let (reported_rect, w_px, _h_px) =
        compute_crop_geometry(612.0, 792.0, Some([611.999, 10.0, 612.0, 50.0]), 200)?;
    assert!(w_px >= 1);
    assert!(
        reported_rect[2] > reported_rect[0],
        "reported bbox must retain positive width, got {reported_rect:?}"
    );
    Ok(())
}

#[test]
fn cancelled_request_aborts_without_writing_run_files() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let pdf_path = write_temp_pdf(tmp.path(), "sample.pdf", &sample_datasheet_pdf());
    let sha = load_pdf_bytes(&pdf_path, None)?.sha256;
    let server = DatasheetMcpServer::new();

    // 1. Pre-cancelled scan aborts before touching disk and writes zero files
    let run_scan = tmp.path().join("run-cancel-scan");
    fs::create_dir(&run_scan)?;
    let err = server
        .dispatch_blocking_with_cancel(
            "datasheet_scan",
            json!({ "pdfPath": tmp.path().join("never-opened.pdf").to_string_lossy() }),
            Some(json!(run_scan.to_string_lossy())),
            &|| true,
        )
        .expect_err("cancelled scan must fail");
    assert!(format!("{err:#}").contains("cancelled"));
    assert!(
        fs::read_dir(&run_scan)?.next().is_none(),
        "cancelled scan must write zero files"
    );

    // 2. Mid-flight cancellation during multi-page extract writes zero files
    let dual = DualPdf::open(load_pdf_bytes(&pdf_path, Some(&sha))?)?;
    let run_ext = tmp.path().join("run-cancel-ext");
    fs::create_dir(&run_ext)?;
    let checks = std::cell::Cell::new(0usize);
    let err = dual
        .extract_with_cancel(
            &run_ext,
            &ExtractOptions {
                pages: vec![1, 2],
                crop_on_disagree: true,
                dpi: 150,
            },
            &|| {
                let n = checks.get() + 1;
                checks.set(n);
                n >= 3
            },
        )
        .expect_err("mid-flight cancelled extract must fail");
    assert!(format!("{err:#}").contains("cancelled"));
    assert!(
        fs::read_dir(&run_ext)?.next().is_none(),
        "mid-flight cancelled extract must leave zero files"
    );
    Ok(())
}

#[test]
fn multi_row_conflict_uses_valid_single_pass_crops_and_respects_cap() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    // 20-row x 2-col table where all rows disagree -> produces exactly MAX_AUTO_CROPS_PER_PAGE (16)
    // valid PNG crops via the single-pass full-page Pixmap slicing path, and rows 16..20 carry
    // a clean cap note without a leading semicolon.
    let mut stream = String::from("0.5 w\n");
    let rows = 20usize;
    let y_top = 760.0;
    let dy = 30.0;
    let y_bot = y_top - dy * rows as f64;
    for r in 0..=rows {
        let y = y_top - dy * r as f64;
        stream.push_str(&format!("50 {y:.1} m 400 {y:.1} l S\n"));
    }
    stream.push_str(&format!("50 {y_bot:.1} m 50 {y_top:.1} l S\n"));
    stream.push_str(&format!("220 {y_bot:.1} m 220 {y_top:.1} l S\n"));
    stream.push_str(&format!("400 {y_bot:.1} m 400 {y_top:.1} l S\n"));
    for r in 0..rows {
        let y = y_top - dy * r as f64 - 20.0;
        stream.push_str(&format!("BT /F1 9 Tf 60 {y:.1} Td (Param{r}) Tj ET\n"));
        stream.push_str(&format!("BT /F1 9 Tf 230 {y:.1} Td ({r}.5V) Tj ET\n"));
    }
    let pdf_path = write_temp_pdf(tmp.path(), "many_rows.pdf", &build_pdf(&[&stream], None));
    let dual = DualPdf::open(load_pdf_bytes(&pdf_path, None)?)?;
    let run_dir = tmp.path().join("run-many");
    fs::create_dir(&run_dir)?;
    let report = dual.extract_with_override(
        &run_dir,
        &[1],
        true,
        150,
        Some(&|_page, _table, _rc, _p1| Some("DIFF".to_owned())),
    )?;
    assert_eq!(
        report.files.len(),
        1 + nexteda_datasheet::MAX_AUTO_CROPS_PER_PAGE
    );
    for rel in report.files.iter().skip(1) {
        assert_valid_png(&run_dir.join(rel));
    }
    let capped_fact = report
        .facts
        .iter()
        .find(|f| f.row_index == Some(19))
        .expect("row 19 present");
    assert!(capped_fact.crop_file.is_none());
    let note = capped_fact.note.as_deref().unwrap_or("");
    assert!(note.contains("auto-crop cap"));
    assert!(
        !note.starts_with(';'),
        "note must not start with semicolon: {note:?}"
    );
    Ok(())
}

/// A table caption printed just above the top rule (as most datasheets do) belongs to no cell:
/// the header cells under it must still agree instead of turning unverified.
#[test]
fn caption_just_above_the_table_does_not_leak_into_header_cells() -> Result<()> {
    let page = concat!(
        "BT /F1 11 Tf 50 722 Td (Table 6-1. Absolute Maximum Ratings) Tj ET\n",
        "0.5 w\n",
        "50 720 m 460 720 l S\n",
        "50 680 m 460 680 l S\n",
        "50 640 m 460 640 l S\n",
        "50 640 m 50 720 l S\n",
        "220 640 m 220 720 l S\n",
        "340 640 m 340 720 l S\n",
        "460 640 m 460 720 l S\n",
        "BT /F1 11 Tf 60 695 Td (Parameter) Tj ET\n",
        "BT /F1 11 Tf 230 695 Td (Max) Tj ET\n",
        "BT /F1 11 Tf 350 695 Td (Unit) Tj ET\n",
        "BT /F1 11 Tf 60 655 Td (VDD33) Tj ET\n",
        "BT /F1 11 Tf 230 655 Td (3.6) Tj ET\n",
        "BT /F1 11 Tf 350 655 Td (V) Tj ET\n",
    );
    let tmp = tempfile::tempdir()?;
    let pdf_path = write_temp_pdf(tmp.path(), "caption.pdf", &build_pdf(&[page], None));
    let dual = DualPdf::open(load_pdf_bytes(&pdf_path, None)?)?;
    let run = tmp.path().join("run");
    fs::create_dir(&run)?;
    let report = dual.extract(
        &run,
        &ExtractOptions {
            pages: vec![1],
            crop_on_disagree: true,
            dpi: 200,
        },
    )?;
    let header: Vec<_> = report
        .facts
        .iter()
        .filter(|f| f.row_index == Some(0))
        .collect();
    assert_eq!(header.len(), 3, "{:?}", report.facts);
    for f in header {
        assert_eq!(
            f.evidence_source,
            EvidenceSource::Datasheet,
            "header cell {:?} picked up the caption: {:?}",
            f.value,
            f.path2_raw
        );
    }
    assert_eq!(report.summary.unverified, 0);
    Ok(())
}

#[test]
fn selection_check_reads_the_cited_page_from_the_sha_named_cache() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let pdf = build_pdf(
        &[concat!(
            "BT /F1 10 Tf 72 750 Td (Acme Inc.) Tj ET ",
            "BT /F1 10 Tf 300 720 Td (Min) Tj 40 0 Td (Typ) Tj 40 0 Td (Max) Tj 40 0 Td (Unit) Tj ET ",
            "BT /F1 10 Tf 72 700 Td (Acme Current Limit) Tj 228 0 Td (900) Tj 40 0 Td (1100) Tj ",
            "40 0 Td (1500) Tj 40 0 Td (mA) Tj ET"
        )],
        None,
    );
    let sha = sha2::Sha256::digest(&pdf)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    fs::write(dir.path().join(format!("{sha}.pdf")), &pdf)?;
    let record = dir.path().join("record.json");
    let write = |value: u32| {
        fs::write(
            &record,
            json!({
                "role": "LDO", "critical": false, "reason": "r", "datasheet": sha,
                "part": {"lcsc": "C1", "manufacturer": "Acme", "mpn": "A", "package": "P"},
                "inputs": {"ilim": {"value": value, "unit": "mA", "source": "datasheet",
                    "kind": "min", "page": 1, "quote": "Current Limit"}},
                "checks": [{"name": "限流", "expr": "ilim", "atLeast": "0.5"}]
            })
            .to_string(),
        )
    };
    let server = DatasheetMcpServer::new();
    let args = json!({"recordPath": record, "datasheets": [dir.path().join(format!("{sha}.pdf"))]});
    let gate = |report: &Value, name: &str| {
        report["gates"]
            .as_array()
            .unwrap()
            .iter()
            .find(|g| g["gate"] == name)
            .unwrap()["status"]
            .clone()
    };

    write(900)?;
    let report = server.dispatch_blocking("datasheet_check_selection", args.clone(), None)?;
    assert_eq!(gate(&report, "parameters"), "pass", "{report}");
    assert_eq!(gate(&report, "worstCase"), "pass", "{report}");
    assert_eq!(report["status"], "unverified");

    write(1100)?;
    let report = server.dispatch_blocking("datasheet_check_selection", args.clone(), None)?;
    assert_eq!(gate(&report, "parameters"), "fail", "{report}");

    // Another file under the same name is another datasheet, so the cited one is not there.
    let mut other = pdf.clone();
    other.extend_from_slice(b"\n%changed");
    fs::write(dir.path().join(format!("{sha}.pdf")), other)?;
    let report = server.dispatch_blocking("datasheet_check_selection", args.clone(), None)?;
    assert_eq!(gate(&report, "parameters"), "unverified", "{report}");

    // Cancellation and a repeated call leave nothing behind.
    let cancelled =
        server.dispatch_blocking_with_cancel("datasheet_check_selection", args, None, &|| true);
    assert!(cancelled.is_err());
    Ok(())
}
