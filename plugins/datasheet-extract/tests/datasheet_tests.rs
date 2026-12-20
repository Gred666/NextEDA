use anyhow::Result;
use nexteda_datasheet::engine::{
    AgreementState, DualPdf, ExtractOptions, TextCheckState, TextLayerState, compute_crop_geometry,
    evaluate_cell_agreement, normalize_for_compare,
};
use nexteda_datasheet::io::{load_pdf_bytes, validate_run_dir};
use nexteda_datasheet::mcp::DatasheetMcpServer;
use nexteda_plugin_sdk::EvidenceSource;
use serde_json::{Value, json};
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
    assert_eq!(tools.len(), 4);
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
