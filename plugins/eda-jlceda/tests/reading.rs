//! What is read off a project and written out of it. None of it changes the project.
mod common;

use anyhow::{Context, Result};
use base64::Engine;
use common::{Answer, Host, MockCli, REVIEWED};
use serde_json::{Value, json};
use std::fs;
use std::io::Write;
use std::path::Path;

fn b64(data: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(data)
}

fn zipped(files: &[(&str, &[u8])]) -> Result<Vec<u8>> {
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, data) in files {
        zip.start_file(*name, zip::write::SimpleFileOptions::default())?;
        zip.write_all(data)?;
    }
    Ok(zip.finish()?.into_inner())
}

fn says(answer: &Answer, what: &str) -> bool {
    answer.said.to_string().contains(what)
}

#[test]
fn a_board_is_read_once_and_the_answer_says_from_which_files() -> Result<()> {
    let mock = MockCli::new(REVIEWED)?;
    let mut host = Host::with_mock(&mock)?;
    fs::write(mock.project().join("README.md"), "not the editor's")?;
    fs::create_dir(mock.project().join("panel"))?;
    fs::write(mock.project().join("panel/extra.epan2"), "a panel")?;
    let plain = host.ok("jlceda_read_board", &mock.on_project(json!({})))?;
    let keys: Vec<_> = plain.said.as_object().context("answer")?.keys().collect();
    let expected = "board build compatibility digest revision snapshot source";
    assert_eq!(keys, expected.split(' ').collect::<Vec<_>>());
    assert_eq!(mock.count("invoke|read"), 1);
    let names: Vec<_> = (plain.files_read.iter())
        .filter_map(|f| Path::new(f).file_name()?.to_str())
        .collect();
    assert_eq!(names, ["board.eprj3", "extra.epan2"]);
    assert!(!plain.changed);

    // The shapes too, in files; one read gives both.
    mock.forget()?;
    let shapes = host.ok(
        "jlceda_read_board",
        &mock.on_project(json!({"geometry": true})),
    )?;
    let said = &shapes.said;
    assert_eq!(said["pathsRelativeToRunDir"], true);
    assert_eq!(
        (mock.count("invoke|geometry"), mock.count("invoke|read")),
        (1, 0)
    );
    assert_eq!(said["digest"], plain.said["digest"]);
    assert_eq!(
        said["summary"]["boardOutline"],
        json!({"widthMm": 2.54, "heightMm": 1.27, "closed": true})
    );
    assert_eq!(said["incomplete"][0]["kind"], "unpouredCopper");
    let (snapshot, geometry) = (
        shapes.json(&said["snapshot"])?,
        shapes.json(&said["pcbGeometry"])?,
    );
    for (key, table) in plain.said["snapshot"].as_object().context("snapshot")? {
        assert_eq!(snapshot[key], *table, "{key}");
    }
    assert_eq!(
        (&snapshot["layerCount"], &geometry["layerCount"]),
        (&json!(2), &json!(2))
    );
    assert_eq!(geometry["incomplete"], said["incomplete"]);
    // The script the editor ran is no part of the outcome.
    assert_eq!(shapes.written()?.len(), 2);
    Ok(())
}

#[test]
fn an_editor_that_writes_while_it_is_read_is_noticed() -> Result<()> {
    let mock = MockCli::new(REVIEWED)?;
    // On opening it is not: the real one rewrites some files in its own format then.
    mock.mode("save_on_open")?;
    let mut host = Host::with_mock(&mock)?;
    host.ok("jlceda_read_board", &mock.on_project(json!({})))?;
    review(&mock)?;
    mock.mode("review_saves")?;
    let refused = host.err("jlceda_export_schematic", &mock.on_project(json!({})))?;
    assert!(says(&refused, "working project changed"), "{refused:?}");
    assert!(refused.written()?.is_empty());
    Ok(())
}

#[test]
fn snapshots_are_compared_only_when_they_are_whole() -> Result<()> {
    let mock = MockCli::new(REVIEWED)?;
    let mut host = Host::with_mock(&mock)?;
    let snapshot = |part: &str, sda: Value| {
        json!({"parts": {"R1": {"supplier_part": part}}, "wires": {}, "placements": {},
            "vias": {}, "pcbNets": {}, "nets": {"SDA": sda}})
    };
    let before = snapshot("C25804", json!(["U1.1", "R1.1"]));
    let after = snapshot("C23162", json!(["U1.1", "R1.1", "R2.1"]));
    let diff = host.ok(
        "jlceda_diff_snapshots",
        &json!({"before": before, "after": after}),
    )?;
    assert_eq!(diff.said["empty"], false);
    assert_eq!(diff.said["diff"]["partsModified"][0]["id"], "R1");
    // A missing table would read as "nothing changed there".
    for bad in [
        json!({"before": {"snapshot": before}, "after": {"snapshot": after}}),
        json!({"before": {"parts": {}, "nets": {}}, "after": {"parts": {}, "nets": {}}}),
        json!({"before": "not an object", "after": after}),
        json!({"before": before, "after": after, "extra": 1}),
    ] {
        host.err("jlceda_diff_snapshots", &bad)?;
    }
    assert_eq!(mock.count("--help|"), 0, "that needs no editor");
    Ok(())
}

#[test]
fn reading_the_board_gives_the_list_of_parts() -> Result<()> {
    let mock = MockCli::new(REVIEWED)?;
    let mut board = json!({"parts": {
            "U1": {"subPart": "LM358.1", "supplier_part": "C7950", "supplier": "LCSC"},
            "R1": {"subPart": "RC0603 4.7k", "supplier_part": " ", "supplier": null}},
        "wires": {}, "nets": {}, "placements": {}, "vias": {}, "pcbNets": {}});
    mock.answers("read", &board)?;
    let mut host = Host::with_mock(&mock)?;
    let read = host.ok("jlceda_read_board", &mock.on_project(json!({})))?;
    let listed = json!({"U1": {"model": "LM358", "supplierPart": "C7950", "supplier": "LCSC"},
        "R1": {"model": "RC0603 4.7k"}});
    assert_eq!(read.parts, listed, "one unit of a part is still that part");

    board["parts"] = json!({});
    mock.answers("read", &board)?;
    let read = host.ok("jlceda_read_board", &mock.on_project(json!({})))?;
    assert_eq!(read.parts, Value::Null);
    Ok(())
}

#[test]
fn a_clean_design_check_suggests_a_pass() -> Result<()> {
    let mock = MockCli::new(REVIEWED)?;
    let checked = Host::with_mock(&mock)?.ok("jlceda_check_design", &mock.on_project(json!({})))?;
    let evidence = checked.said["evidence"].as_array().context("evidence")?;
    assert_eq!(
        (evidence.len(), &evidence[0]["verdict"]),
        (1, &json!("pass"))
    );
    Ok(())
}

#[test]
fn ratlines_are_counted_in_full_and_listed_up_to_a_limit() -> Result<()> {
    let mock = MockCli::new(REVIEWED)?;
    let line = |net: &str| {
        json!({"net": net, "start": {"x": 0, "y": 0}, "end": {"x": 9, "y": 0}, "length": 9,
            "from": "R1.1", "to": null})
    };
    let lines = (0..230).map(|i| line(if i < 3 { "SDA" } else { "GND" }));
    mock.answers("ratlines", &lines.collect())?;
    let left = Host::with_mock(&mock)?.ok("jlceda_read_ratlines", &mock.on_project(json!({})))?;
    let left = left.said;
    assert_eq!(left["connections"], 230, "{left}");
    assert_eq!(left["nets"], json!({"GND": 227, "SDA": 3}));
    assert_eq!(left["ratlines"].as_array().map(Vec::len), Some(200));
    assert_eq!(left["ratlines"][0], line("SDA"));
    assert_eq!(
        left["evidence"][0]["dependsOn"],
        json!(["net:GND", "tracks:net:GND", "net:SDA", "tracks:net:SDA"])
    );
    Ok(())
}

#[test]
fn parts_are_searched_without_opening_a_project() -> Result<()> {
    let mock = MockCli::new(REVIEWED)?;
    let mut host = Host::with_mock(&mock)?;
    let queries = json!({
        "queries": ["SHT40-AD1B-R2", " c6186 ", { "query": "C6186", "package": "SOT-89" }],
        "limit": 3
    });
    let found = host.ok("jlceda_search_parts", &queries)?;
    assert_eq!(
        found.said["results"],
        json!([
            { "query": "SHT40-AD1B-R2", "match": "exact", "dropped": { "communityNumbers": 1 }, "parts": [
                { "lcsc": "C2909890", "mpn": "sht40-ad1b-r2", "manufacturer": "Sensirion",
                  "package": "DFN-4-EP(1.5x1.5)", "jlcpcbClass": "Extended Part", "description": "I2C" }
            ] },
            { "query": "c6186", "match": "lcsc", "parts": [
                { "lcsc": "C6186", "mpn": "AMS1117-3.3", "manufacturer": "AMS",
                  "package": "SOT-223", "jlcpcbClass": "Basic Part" }
            ] },
            { "query": "C6186", "package": "SOT-89", "match": "none", "parts": [],
              "dropped": { "otherPackages": 1, "otherPackageNames": ["SOT-223"] } }
        ])
    );
    assert_eq!(
        (mock.count("invoke|search"), mock.count("invoke|target")),
        (1, 0)
    );

    // The library list may still be loading right after the editor starts.
    mock.mode("search_loading_once")?;
    mock.forget()?;
    host.ok("jlceda_search_parts", &queries)?;
    assert_eq!(mock.count("invoke|search"), 2);

    // An answer that lacks one of the queries is not passed on.
    mock.mode("search_other")?;
    host.err("jlceda_search_parts", &queries)?;

    mock.mode("")?;
    mock.forget()?;
    let many: Vec<String> = (0..21).map(|i| format!("R{i}")).collect();
    for bad in [
        json!({ "queries": [] }),
        json!({ "queries": many }),
        json!({ "queries": ["   "] }),
        json!({ "queries": ["x".repeat(129)] }),
        json!({ "queries": [1] }),
        json!({ "queries": [{ "package": "SMA" }] }),
        json!({ "queries": [{ "query": "SS34", "package": "-" }] }),
        json!({ "queries": ["SHT40"], "limit": 0 }),
        json!({ "queries": ["SHT40"], "limit": 11 }),
        json!({ "queries": ["SHT40"], "limit": "3" }),
        json!({ "queries": ["SHT40"], "page": 2 }),
        json!({}),
    ] {
        host.err("jlceda_search_parts", &bad)?;
        assert_eq!(mock.count("open|"), 0, "{bad} opened a session");
    }
    Ok(())
}

#[test]
fn parts_read_by_number_leave_the_library_file_the_selection_check_takes() -> Result<()> {
    let mock = MockCli::new(REVIEWED)?;
    let mut host = Host::with_mock(&mock)?;
    let lcsc = json!({ "lcsc": ["c6186", "C1"] });
    // An answer with a damaged character is refused as a whole: which one it was is lost. So is a
    // long one of which a piece is missing something.
    for (mode, what) in [
        ("damage_parts", "the official CLI damaged it"),
        (
            "long_parts short_piece",
            "characters 0 to 4000000 did not come back whole",
        ),
    ] {
        mock.mode(mode)?;
        let refused = host.err("jlceda_read_parts", &lcsc)?;
        assert!(says(&refused, what), "{mode}: {refused:?}");
        assert!(refused.written()?.is_empty());
    }
    // An answer of a little over 4 MB comes in two pieces and reads like any other.
    mock.mode("long_parts")?;
    mock.forget()?;
    let read = host.ok("jlceda_read_parts", &lcsc)?;
    assert_eq!(read.said["parts"][1]["error"], "is not in the part library");
    // Only the last one lets the editor forget the answer, or the second would have found nothing.
    assert_eq!(mock.count("invoke|piece 0..4000000"), 1);
    assert_eq!(mock.count("invoke|piece 4000000..end"), 1);
    assert!(!mock.dir.join("left").exists());
    assert_eq!(
        read.json(&read.said["library"])?,
        json!({ "C6186": { "manufacturer": "AMS", "mpn": "AMS1117-3.3", "package": "SOT-223",
                           "pins": [{ "pinNumber": "1", "pinName": "GND" }] } })
    );
    assert_eq!(
        (mock.count("invoke|parts"), mock.count("invoke|target")),
        (1, 0)
    );

    mock.forget()?;
    for bad in [
        json!({ "lcsc": ["AMS1117"] }),
        json!({ "lcsc": [] }),
        json!({ "lcsc": ["C6186"], "board": "b" }),
    ] {
        host.err("jlceda_read_parts", &bad)?;
        assert_eq!(mock.count("open|"), 0, "{bad} opened a session");
    }
    Ok(())
}

/// Two pages: J1 and R1 on the first, U1 on the second, one finding of the official check, and C9
/// in the netlist but on no page.
fn review(mock: &MockCli) -> Result<()> {
    let drawings = ["SCH_S_1-Power_2026-12-23.svg", "SCH_S_2-MCU_2026-12-23.svg"]
        .map(|name| (name, format!("<svg viewBox=\"0 0 9 9\">{name}</svg>")));
    let drawings = drawings
        .each_ref()
        .map(|(name, svg)| (*name, svg.as_bytes()));
    let enet = json!({"version":"2.0.0","components":{
        "g1":{"props":{"Designator":"J1"}},"g2":{"props":{"Designator":"R1"}},"g3":{"props":{"Designator":"U1"}},
        "g4":{"props":{"Designator":"C9"}}}});
    mock.answers("review", &json!({"unnumbered":0,
        "drc":[{"type":"warn","rule":"SHOWDANDLING","primitives":[{"primitiveId":"w9","sheet":"pg2","name":"EN"}]}],
        "pages":[{"id":"pg1","name":"Power"},{"id":"pg2","name":"MCU"}],
        "enet":b64(enet.to_string().as_bytes()), "bom":b64(b"Designator\tValue"),
        "drawings":b64(&zipped(&drawings)?)}))?;
    let part = |uid: &str, name: &str, x: i32| {
        json!({"id":format!("id-{uid}"),"uid":uid,"designator":name,"unit":"",
            "pins":[{"number":"1","name":"A","pinType":"IN","noConnect":x == 0,"x":x,"y":5}]})
    };
    mock.answers("reviewPage", &json!({"parts":[part("g1", "J1", 0), part("g2", "R1", 20)],
        "names":[{"id":"f1","uid":"","kind":"netflag","net":"GND","pins":[{"number":"1","name":"","pinType":"","noConnect":false,"x":30,"y":5}]}],
        "links":[],"other":[],"wires":[{"id":"w1","net":"GND","line":[20,5,30,5]}],
        "boxes":{"id-g1":{"minX":0,"minY":0,"maxX":9,"maxY":9}}}))?;
    mock.answers(
        "reviewPage-2",
        &json!({"parts":[part("g3", "U1", 7)],"names":[],"links":[],"other":[],
        "wires":[{"id":"w9","net":"EN","line":[7,5,9,5]}],
        "boxes":{"w9":{"minX":7,"minY":5,"maxX":9,"maxY":5}}}),
    )
}

#[test]
fn a_schematic_is_exported_for_review_as_one_folder() -> Result<()> {
    let mock = MockCli::new(REVIEWED)?;
    review(&mock)?;
    mock.mode("two_pages")?;
    for file in ["p1.esch2", "board.epcb2", "panel.epan2"] {
        fs::write(mock.project().join(file), "")?;
    }
    let mut host = Host::with_mock(&mock)?;
    let done = host.ok("jlceda_export_schematic", &mock.on_project(json!({})))?;
    let result = &done.said;
    let files =
        "board.enet bom.csv drc.json pins.json wiring.json geometry.json page-1.svg page-2.svg";
    let files: Vec<_> = files.split(' ').collect();
    assert_eq!(result["files"], json!(files));
    assert_eq!(
        result["pages"],
        json!([{"name":"Power","parts":2,"drawing":"page-1.svg"},{"name":"MCU","parts":1,"drawing":"page-2.svg"}])
    );
    assert_eq!(result["checkFindings"], 1);
    assert_eq!(
        result["incomplete"],
        json!(["\"C9\" (g4) of the netlist is on no page"])
    );
    let folder = done.file(&result["outputDir"])?;
    assert_eq!(fs::read_dir(&folder)?.count(), files.len());
    assert_eq!(done.written()?.len(), files.len());
    let load = |name: &str| -> Result<Value> {
        Ok(serde_json::from_slice(&fs::read(folder.join(name))?)?)
    };
    assert_eq!(fs::read(folder.join("bom.csv"))?, b"Designator\tValue");
    assert!(fs::read_to_string(folder.join("page-2.svg"))?.contains("2-MCU"));
    // The official check as it answered, which the review reads as a plain list.
    assert_eq!(load("drc.json")?[0]["rule"], "SHOWDANDLING");
    let pins = load("pins.json")?;
    assert_eq!(pins[0]["designator"], "J1");
    assert_eq!(pins[0]["pins"][0]["noConnect"], true);
    let pages = load("geometry.json")?["pages"].take();
    assert_eq!(pages["page-1"]["components"]["g1"]["bbox"]["maxX"], 9);
    assert_eq!(pages["page-1"]["drcPrimitives"], json!({}));
    assert_eq!(pages["page-2"]["drcPrimitives"]["w9"]["bbox"]["minX"], 7);
    assert_eq!(pages["page-2"]["svgPath"], "page-2.svg");
    assert_eq!(pages["page-2"]["svgViewBox"], "0 0 9 9");
    let wiring = load("wiring.json")?;
    assert_eq!(wiring["schemaVersion"], 1);
    assert_eq!(
        wiring["pages"][0]["names"],
        json!([{"id":"f1","kind":"netflag","net":"GND","points":[[30.0,5.0]]}])
    );
    assert_eq!(
        wiring["pages"][0]["pins"][1],
        json!({"uid":"g2","designator":"R1","number":"1","point":[20.0,5.0]})
    );
    assert_eq!(wiring["pages"][1]["wires"][0]["net"], "EN");
    // One session: the schematic once, then each page once.
    assert_eq!(mock.count("open|"), 1);
    assert_eq!(
        (mock.count("invoke|review"), mock.count("invoke|reviewPage")),
        (1, 2)
    );
    // What the review reads comes off the sheets: laying out the board later leaves it standing.
    let read = done.files_read.join(" ");
    assert!(
        read.contains("p1.esch2") && read.contains(".eprj3"),
        "{read}"
    );
    assert!(!read.contains("epcb2") && !read.contains("epan2"), "{read}");

    // Parts without a number: the editor would change the project, so nothing is read or written.
    mock.answers("review", &json!({"unnumbered": 2}))?;
    mock.forget()?;
    let refused = host.err("jlceda_export_schematic", &mock.on_project(json!({})))?;
    assert_eq!(refused.said["status"], "unsupported", "{refused:?}");
    assert!(says(&refused, "2 parts have no number"), "{refused:?}");
    assert_eq!(mock.count("invoke|reviewPage"), 0);
    assert!(refused.written()?.is_empty());
    Ok(())
}

#[test]
fn a_picture_must_be_one_and_a_missing_one_says_why() -> Result<()> {
    let mock = MockCli::new(REVIEWED)?;
    let mut host = Host::with_mock(&mock)?;
    let on_it = mock.on_project(json!({}));
    let sized = |data: &[u8]| json!({"base64": b64(data), "size": data.len()});
    let svg = sized(b"<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>");
    let png = sized(&[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00]);
    let pdf = sized(b"%PDF-1.7\n%%EOF\n");

    let done = host.ok("jlceda_render_visuals", &on_it)?;
    let visuals = &done.said["visuals"];
    assert_eq!(done.said["pathsRelativeToRunDir"], true);
    assert_eq!(visuals["schematicSvg"], "render/schematic-svg.svg");
    assert_eq!(visuals["pcbPdfError"], "no board outline");
    assert_eq!(
        fs::read(done.file(&visuals["schematicSvg"])?)?,
        b"<svg></svg>"
    );

    // Several pages come as a ZIP and stay one.
    let pages = sized(&zipped(&[("page1.svg", b"<svg></svg>")])?);
    mock.answers(
        "render",
        &json!({"schematicSvg": pages, "schematicPng": png, "pcbPdf": pdf}),
    )?;
    let done = host.ok("jlceda_render_visuals", &on_it)?;
    assert_eq!(
        done.said["visuals"]["schematicSvg"],
        "render/schematic-svg.zip"
    );
    assert_eq!(done.written()?.len(), 3);

    let mut short = svg.clone();
    short["size"] = json!(3);
    for (answer, what) in [
        (
            json!({"schematicSvg": svg, "schematicPng": sized(b"<html>"), "pcbPdf": pdf}),
            "magic bytes",
        ),
        (json!({"schematicSvg": svg}), "or the reason it is missing"),
        (
            json!({"schematicSvg": short, "pcbPdf": pdf}),
            "size mismatch",
        ),
        (json!({"pcbPdf": pdf}), "no schematic visual"),
    ] {
        mock.answers("render", &answer)?;
        let refused = host.err("jlceda_render_visuals", &on_it)?;
        assert!(says(&refused, what), "{refused:?}");
        assert!(refused.written()?.is_empty(), "not even the good ones");
    }
    Ok(())
}

#[test]
fn manufacturing_files_are_written_only_when_they_match_the_design() -> Result<()> {
    let mock = MockCli::new(REVIEWED)?;
    let mut host = Host::with_mock(&mock)?;
    let table = |text: &str| {
        let text = format!("\u{feff}{text}");
        b64(&text
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>())
    };
    let enet = |net: &str| {
        b64(json!({"version": "2.0.0", "components": {"gge1": {
            "props": {"Designator": "R1", "Supplier Part": "C25804"},
            "pinInfoMap": {"1": {"net": net}, "2": {"net": ""}}}}})
        .to_string()
        .as_bytes())
    };
    let gerber = zipped(&[
        ("Gerber_TopLayer.GTL", b"%FSLAX46Y46*%\nM02*\n"),
        (
            "Drill_PTH_Through_Via.DRL",
            b"M48\nMETRIC\nT01C0.3048\n%\nT01\nX2.5400Y-5.0800\nM30\n",
        ),
    ])?;
    let mut answer = json!({
        "design": {
            "parts": {"R1": {"id": "c1", "supplier_part": "C25804",
                "pins": [{"pinNumber": "1"}, {"pinNumber": "2"}]}},
            "wires": {}, "nets": {}, "pcbNets": {}, "printed": ["U6"],
            "placements": {"R1": {"id": "p1", "x": 100, "y": -200, "layer": 1, "rotation": 0},
                "U6": {"id": "p6", "x": 0, "y": 100, "layer": 2, "rotation": 0}},
            "vias": {"V1": {"x": 100, "y": -200, "hole": 12}}},
        "files": {
            "design.asc": b64(b"!PADS-POWERPCB-V9.0!\n*END*\n"),
            "board.enet": enet(""),
            "bom.csv": table("Designator\tQuantity\tSupplier Part\nR1\t1\tC25804\n"),
            "positions.csv": table("Designator\tRef X\tRef Y\tPins\tLayer\tRotation\nR1\t2.540mm\t-5.080mm\t2\tT\t0\nU6\t0mm\t2.540mm\t0\tB\t0\n"),
            "gerber.zip": b64(&gerber)}
    });
    mock.answers("export", &answer)?;
    let done = host.ok("jlceda_export_manufacturing", &mock.on_project(json!({})))?;
    // A component without pads is named, not refused.
    assert_eq!(done.said["printed"], json!(["U6"]));
    let listed = done.said["files"].as_array().context("files")?;
    assert!(listed.contains(&json!("board.enet")));
    let folder = done.file(&done.said["outputDir"])?;
    for name in listed {
        assert!(
            folder.join(name.as_str().context("name")?).is_file(),
            "{name}"
        );
    }

    answer["files"]["board.enet"] = json!(enet("GND"));
    mock.answers("export", &answer)?;
    let refused = host.err("jlceda_export_manufacturing", &mock.on_project(json!({})))?;
    assert!(says(&refused, "only in the .enet netlist"), "{refused:?}");
    assert!(refused.written()?.is_empty());
    Ok(())
}

#[test]
fn a_3d_model_is_an_obj() -> Result<()> {
    let mock = MockCli::new(REVIEWED)?;
    let mut host = Host::with_mock(&mock)?;
    let refused = host.err(
        "jlceda_export_3d",
        &mock.on_project(json!({"format": "step"})),
    )?;
    assert!(
        says(&refused, "unsupported 3D export format"),
        "{refused:?}"
    );
    assert_eq!(mock.count("open|"), 0);
    let done = host.ok("jlceda_export_3d", &mock.on_project(json!({})))?;
    let said = &done.said;
    assert_eq!(
        (&said["format"], &said["betaApi"]),
        (&json!("obj"), &json!(true))
    );
    assert_eq!(
        (&said["faceCount"], &said["pathsRelativeToRunDir"]),
        (&json!(1), &json!(true))
    );
    assert!(done.file(&said["objFile"])?.is_file());
    Ok(())
}
