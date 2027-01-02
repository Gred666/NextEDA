//! With the installed client in half-offline mode (`docs/VERIFICATION.md`). All of it, with a
//! report: `node scripts/live-jlceda.mjs`. By hand:
//!
//!   cargo test -p nexteda-eda-jlceda --test live -- --ignored --nocapture --test-threads 1
//!
//! `NEXTEDA_EDA_CLI` names the command line when it is not on `PATH`. `NEXTEDA_EDA_SEED` is the
//! folder of an empty project with one board and one page, made in the editor: the command line can
//! only make one in the folders the editor is set up with. `NEXTEDA_EDA_PROJECT` is the folder of a
//! finished one. Only copies of both are opened.
mod common;

use anyhow::{Context, Result};
use common::{Answer, Host, copy_dir, tree};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

/// A work copy of the project that `variable` names, and a host for the installed client.
struct Bench {
    host: Host,
    manifest: PathBuf,
    source: PathBuf,
    before: Vec<(PathBuf, Vec<u8>)>,
    _dir: tempfile::TempDir,
}

impl Bench {
    fn with(variable: &str) -> Result<Self> {
        let source = std::env::var_os(variable).with_context(|| format!("set {variable}"))?;
        let source = PathBuf::from(source);
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        let copy = root.join("board");
        copy_dir(&source, &copy)?;
        let mut files = fs::read_dir(&copy)?.filter_map(|e| Some(e.ok()?.path()));
        let manifest = files.find(|p| p.extension().is_some_and(|e| e == "eprj3"));
        Ok(Self {
            host: Host::live(&root)?,
            manifest: manifest.context("no .eprj3 in that folder")?,
            before: tree(&source)?,
            source,
            _dir: dir,
        })
    }

    fn timed(&mut self, tool: &str, mut arguments: Value) -> Result<Answer> {
        arguments["workcopyManifest"] = json!(self.manifest);
        let start = Instant::now();
        let answer = self.host.call(tool, &arguments)?;
        eprintln!("{tool}: {:.1} s", start.elapsed().as_secs_f64());
        Ok(answer)
    }

    fn ok(&mut self, tool: &str, arguments: Value) -> Result<Answer> {
        let answer = self.timed(tool, arguments)?;
        anyhow::ensure!(!answer.failed, "{tool}: {}", answer.said);
        Ok(answer)
    }

    fn files(&self) -> Result<Vec<(PathBuf, Vec<u8>)>> {
        tree(self.manifest.parent().context("folder")?)
    }

    fn finish(self) -> Result<()> {
        assert!(tree(&self.source)? == self.before, "the original changed");
        Ok(())
    }
}

fn resistors(count: usize) -> Value {
    let place = (1..=count).map(|i| {
        json!({"kind": "Place", "designator": format!("R{i}"),
            "part": {"supplier_refs": [{"supplier": "LCSC", "part": "C25804"}]}})
    });
    let connect = (1..count).map(|i| {
        json!({"kind": "Connect", "net": format!("LINK{i}"),
            "from": {"component": format!("R{i}"), "pin": "2"},
            "to": {"component": format!("R{}", i + 1), "pin": "1"}})
    });
    place.chain(connect).collect()
}

fn case_1() -> Result<(Value, Value)> {
    let schematic = include_str!("../../../testcases/01-mcu-sht40-board/schematic.json");
    let layout = include_str!("fixtures/case1-layout.json");
    Ok((
        serde_json::from_str(schematic)?,
        serde_json::from_str(layout)?,
    ))
}

/// The API of the reviewed build is the one on file.
#[test]
#[ignore = "requires JLCEDA Pro 4.1.123"]
fn the_reviewed_api_is_the_one_on_file() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let report = Host::live(dir.path())?.ok("jlceda_inspect_api_drift", &json!({}))?;
    let report = &report.said["report"];
    assert_eq!(report["client"], report["baseline"], "{report}");
    for list in ["added", "unlisted", "changedSignatures", "unavailable"] {
        assert_eq!(report[list], json!([]), "{list}");
    }
    Ok(())
}

#[test]
#[ignore = "requires the JLCEDA Pro client and NEXTEDA_EDA_SEED"]
fn every_tool_works_on_a_small_board() -> Result<()> {
    let mut bench = Bench::with("NEXTEDA_EDA_SEED")?;
    let read = bench.ok("jlceda_read_board", json!({}))?.said;
    assert_eq!(
        read["snapshot"]["parts"],
        json!({}),
        "the seed must be empty"
    );
    let shapes = bench.ok("jlceda_read_board", json!({"geometry": true}))?;
    assert_eq!(shapes.said["digest"], read["digest"]);
    let checks = bench.ok("jlceda_check_design", json!({}))?.said;
    assert!(checks["checks"]["drc"].is_object(), "{checks}");

    let edit = json!({"changes": resistors(2), "render": true});
    let applied = bench.ok("jlceda_apply_changes", edit)?;
    let diff = &applied.said["semanticDiff"];
    assert_eq!(diff["partsAdded"], json!(["R1", "R2"]), "{diff}");
    assert_eq!(diff["placementsAdded"], json!(["R1", "R2"]), "{diff}");
    assert_eq!(diff["schematicNetsAdded"], json!(["LINK1"]), "{diff}");
    assert!(applied.said.get("visualsWarning").is_none(), "{applied:?}");
    for (side, kind, magic) in [
        ("before", "schematicSvg", &b"<"[..]),
        ("after", "schematicSvg", &b"<"[..]),
        ("after", "schematicPng", &b"\x89PNG"[..]),
    ] {
        let bytes = fs::read(applied.file(&applied.said["visuals"][side][kind])?)?;
        assert!(bytes.starts_with(magic) || bytes.starts_with(b"PK\x03\x04"));
    }

    let after = bench.ok("jlceda_read_board", json!({}))?.said;
    let compared = json!({"before": read["snapshot"], "after": after["snapshot"]});
    let compared = bench.host.ok("jlceda_diff_snapshots", &compared)?;
    assert_eq!(compared.said["diff"], *diff);

    let exported = bench.ok("jlceda_export_manufacturing", json!({}))?;
    let folder = exported.file(&exported.said["outputDir"])?;
    assert_eq!(fs::read_dir(&folder)?.count(), 5);
    assert!(fs::read_to_string(folder.join("design.asc"))?.contains("R1.2 R2.1"));

    let tried = bench.ok("jlceda_self_test", json!({}))?.said;
    let checks = tried["checks"].as_array().context("checks")?;
    assert!(checks.iter().all(|c| c["status"] == "works"), "{tried}");
    bench.finish()
}

/// One edit far past what a command line holds; the arguments travel in the script.
#[test]
#[ignore = "requires the JLCEDA Pro client and NEXTEDA_EDA_SEED"]
fn many_changes_go_in_one_edit() -> Result<()> {
    let mut bench = Bench::with("NEXTEDA_EDA_SEED")?;
    let applied = bench.ok("jlceda_apply_changes", json!({"changes": resistors(24)}))?;
    let diff = &applied.said["semanticDiff"];
    let count = |list: &str| diff[list].as_array().map(Vec::len);
    assert_eq!(count("partsAdded"), Some(24));
    assert_eq!(count("schematicNetsAdded"), Some(23));
    bench.finish()
}

/// Testcase 1 drawn, laid out in one guarded edit, and exported as a 3D model. Then a short: that
/// edit must not be kept. `NEXTEDA_KEEP` names a folder to copy the outcome to,
/// the project as `project`.
#[test]
#[ignore = "requires the JLCEDA Pro client and NEXTEDA_EDA_SEED"]
fn testcase_1_is_drawn_and_laid_out() -> Result<()> {
    let (case, layout) = case_1()?;
    let keep = |answer: &Answer, files: &[&Value]| -> Result<()> {
        let Some(to) = std::env::var_os("NEXTEDA_KEEP") else {
            return Ok(());
        };
        for file in files {
            let from = answer.file(file)?;
            let name = from.file_name().context("name")?;
            fs::copy(&from, Path::new(&to).join(name))?;
        }
        Ok(())
    };
    let mut bench = Bench::with("NEXTEDA_EDA_SEED")?;
    let mut request = case["request"].clone();
    let plan = bench.ok("jlceda_plan_schematic", request.clone())?.said;
    assert_eq!(
        (&plan["drawable"], &plan["warnings"]),
        (&json!(true), &json!([]))
    );
    request["render"] = json!(true);
    let drawn = bench.ok("jlceda_apply_schematic", request)?;
    assert_eq!(
        drawn.said["openEnds"],
        json!({"unconnectedPins": [], "singlePinNets": {}, "danglingWires": []})
    );
    let pictures = &drawn.said["visuals"]["after"];
    keep(
        &drawn,
        &[&pictures["schematicPng"], &pictures["schematicSvg"]],
    )?;
    let read = bench.ok("jlceda_read_board", json!({}))?.said;
    assert_eq!(read["snapshot"]["nets"], case["netlist"]);

    // Drawing on a page that has content keeps all of it.
    let more = json!({
        "page": drawn.said["page"],
        "parts": [{"designator": "C8", "lcsc": "C14663", "x": 440, "y": 450, "rotation": 270}],
        "nets": [
            {"net": "+3V3", "pins": ["C8.1"], "as": "power"},
            {"net": "GND", "pins": ["C8.2"], "as": "ground"}
        ],
        "properties": {"C5": {"Tolerance": "10%"}}
    });
    let kept = bench.files()?;
    let added = bench.ok("jlceda_apply_schematic", more)?.said;
    let diff = &added["semanticDiff"];
    assert_eq!(
        diff["partsAdded"].as_array().map(Vec::len),
        Some(1),
        "{diff}"
    );
    assert_eq!(diff["schematicNetsAdded"], json!([]), "{diff}");
    assert_eq!(
        diff["schematicNetsModified"].as_array().map(Vec::len),
        Some(2)
    );
    // Back to the case itself for the layout.
    let folder = bench.manifest.parent().context("folder")?;
    fs::remove_dir_all(folder)?;
    for (path, bytes) in kept {
        fs::create_dir_all(path.parent().context("folder")?)?;
        fs::write(path, bytes)?;
    }

    let laid = bench.ok("jlceda_apply_pcb", layout)?.said;
    assert_eq!(
        (&laid["newViolations"], &laid["warnings"]),
        (&json!([]), &json!([]))
    );
    let placed = laid["semanticDiff"]["placementsAdded"].as_array();
    assert_eq!(placed.map(Vec::len), Some(25), "{laid}");
    let left = bench.ok("jlceda_read_ratlines", json!({}))?.said;
    assert_eq!(left["connections"], laid["unrouted"]["connections"]);
    assert!(
        left["nets"]["I2C_SDA"].as_u64().is_some_and(|n| n >= 2),
        "{left}"
    );
    let model = bench.ok("jlceda_export_3d", json!({}))?;
    assert!(model.said["faceCount"].as_u64().is_some_and(|n| n > 100));
    keep(&model, &[&model.said["objFile"], &model.said["mtlFile"]])?;

    // A GND track across the board on top, along with changes of every other kind.
    let files = bench.files()?;
    if let Some(to) = std::env::var_os("NEXTEDA_KEEP") {
        let folder = bench.manifest.parent().context("folder")?;
        copy_dir(folder, &Path::new(&to).join("project"))?;
    }
    let short = json!({
        "rollbackOnDrcRegression": true,
        "remove": {"ids": [], "nets": ["GND"]},
        "netClasses": [{"name": "SIG", "nets": ["CC1", "CC2"], "trackWidth": 8}],
        "parts": [{"designator": "R9", "x": 900, "y": 60, "side": "bottom"}],
        "tracks": [{"net": "GND", "layer": "TOP", "width": 10, "path": [[100, 250], [1700, 250]]}],
        "vias": [{"net": "GND", "x": 1150, "y": 600, "hole": 12, "diameter": 24}],
        "keepouts": [{"layer": "BOTTOM", "path": [[50, 50], [90, 50], [90, 90]], "rules": ["noWires"]}]
    });
    let back = bench.timed("jlceda_apply_pcb", short)?.said;
    assert_eq!(back["status"], "rolled_back", "{back}");
    let mut shorted = back["newViolations"]
        .as_array()
        .context("violations")?
        .iter();
    assert!(shorted.any(|v| v["error"] == "Safe Spacing" && v["distanceMil"] == 0.0));
    assert!(bench.files()? == files);
    bench.finish()
}

/// On the official four-layer reference board the editor renders about 8.6 MB, more than one answer
/// may carry.
#[test]
#[ignore = "requires the JLCEDA Pro client and NEXTEDA_EDA_PROJECT"]
fn a_finished_project_is_rendered_and_exported_for_review() -> Result<()> {
    let mut bench = Bench::with("NEXTEDA_EDA_PROJECT")?;
    let rendered = bench.ok("jlceda_render_visuals", json!({}))?;
    for kind in ["schematicSvg", "schematicPng", "pcbPdf"] {
        let file = rendered.file(&rendered.said["visuals"][kind])?;
        eprintln!("{kind}: {} bytes", fs::metadata(file)?.len());
    }

    let review = bench.ok("jlceda_export_schematic", json!({}))?;
    assert_eq!(review.said["incomplete"], json!([]));
    let folder = review.file(&review.said["outputDir"])?;
    let load = |name: &str| -> Result<Value> {
        Ok(serde_json::from_slice(&fs::read(folder.join(name))?)?)
    };
    let listed = load("board.enet")?["components"].take();
    let listed = listed.as_object().context("components")?;
    assert_eq!(
        load("pins.json")?.as_array().map(Vec::len),
        Some(listed.len())
    );
    let (geometry, wiring) = (load("geometry.json")?, load("wiring.json")?);
    let pages = review.said["pages"].as_array().context("pages")?;
    assert_eq!(wiring["pages"].as_array().map(Vec::len), Some(pages.len()));
    for (n, page) in pages.iter().enumerate() {
        let drawn = &geometry["pages"][format!("page-{}", n + 1)];
        assert_eq!(drawn["pageName"], page["name"]);
        let svg = fs::read_to_string(folder.join(page["drawing"].as_str().context("svg")?))?;
        assert!(svg.contains(drawn["svgViewBox"].as_str().context("svgViewBox")?));
        for (uid, part) in drawn["components"].as_object().context("components")? {
            assert_eq!(part["designator"], listed[uid]["props"]["Designator"]);
            assert!(part["bbox"]["maxX"].as_f64() > part["bbox"]["minX"].as_f64());
        }
    }
    bench.finish()
}

/// Draws a capacitor on page `NEXTEDA_EDA_PAGE` of a project with more pages. A page without parts
/// used to read as having no nets, so the nets of the other pages looked as if this drawing had
/// made them.
#[test]
#[ignore = "requires the JLCEDA Pro client, NEXTEDA_EDA_PROJECT and NEXTEDA_EDA_PAGE"]
fn one_page_of_several_is_drawn_on() -> Result<()> {
    let page = std::env::var("NEXTEDA_EDA_PAGE").context("set NEXTEDA_EDA_PAGE")?;
    let mut bench = Bench::with("NEXTEDA_EDA_PROJECT")?;
    let mut request = json!({
        "page": page,
        "nets": [
            {"net": "NEXTEDA_LIVE_A", "pins": ["C99.1"]},
            {"net": "NEXTEDA_LIVE_B", "pins": ["C99.2"]}
        ]
    });
    // The first free spot of a few around the page frame.
    let mut drawable = false;
    for (x, y) in [(100, 100), (1000, 100), (100, 760), (600, 100), (1000, 400)] {
        request["parts"] =
            json!([{"designator": "C99", "lcsc": "C14663", "x": x, "y": y, "rotation": 270}]);
        let plan = bench.ok("jlceda_plan_schematic", request.clone())?;
        drawable = plan.said["drawable"] == true;
        if drawable {
            break;
        }
    }
    assert!(drawable, "no free spot for C99 on {page}");
    let drawn = bench.ok("jlceda_apply_schematic", request)?.said;
    let diff = &drawn["semanticDiff"];
    assert_eq!(diff["partsAdded"], json!(["C99"]), "{diff}");
    let nets = json!(["NEXTEDA_LIVE_A", "NEXTEDA_LIVE_B"]);
    assert_eq!(diff["schematicNetsAdded"], nets, "{diff}");
    assert_eq!(diff["schematicNetsModified"], json!([]), "{diff}");
    assert_eq!(diff["schematicNetsRemoved"], json!([]), "{diff}");
    bench.finish()
}

/// The parts of the SHT40 board and the ten common needs of #369, each asked by its complete part
/// number: the part chosen beforehand is listed, whichever maker comes first.
#[test]
#[ignore = "requires the JLCEDA Pro client and the online part catalog"]
fn parts_are_found_in_the_library() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut host = Host::live(dir.path())?;
    let queries = json!([
        "C6186", "ESP32-C3-WROOM-02-N4", { "query": "SS34", "package": "SMA" }, "BQ24073",
        "NOSUCHPART123XYZ", "C99999999"
    ]);
    let found = host
        .ok("jlceda_search_parts", &json!({ "queries": queries }))?
        .said;
    eprintln!("{}", serde_json::to_string_pretty(&found["results"])?);
    let results = found["results"].as_array().context("results")?.iter();
    let matches: Vec<_> = results
        .map(|r| r["match"].as_str().unwrap_or("?"))
        .collect();
    assert_eq!(
        matches,
        ["lcsc", "exact", "exact", "similar", "none", "none"]
    );

    let needs = [
        ("AMS1117-3.3", "C6186"),
        ("SS34", "C8678"),
        ("AO3400A", "C20917"),
        ("AO3401A", "C15127"),
        ("ESP32-C3-WROOM-02-N4", "C2934560"),
        ("SHT40-AD1B-R2", "C2909890"),
        ("TYPE-C-31-M-12", "C165948"),
        ("TPD4E05U06DQAR", "C125795"),
        ("0402WGF1002TCE", "C25744"),
        ("CL05B104KO5NNNC", "C1525"),
    ];
    let queries = json!({ "queries": needs.map(|(mpn, _)| mpn) });
    let found = host.ok("jlceda_search_parts", &queries)?.said;
    for (i, (mpn, lcsc)) in needs.into_iter().enumerate() {
        let result = &found["results"][i];
        assert_eq!(result["match"], "exact", "{mpn}: {result}");
        let mut listed = result["parts"].as_array().context("parts")?.iter();
        assert!(listed.any(|part| part["lcsc"] == lcsc), "{mpn}: {result}");
    }
    Ok(())
}

/// Runs `body` in a session of its own on the page of a test project, as a person would draw there,
/// and saves. In it `identity` names the page and `inner` takes the value out of an answer.
fn by_hand(manifest: &Path, body: &str) -> Result<Value> {
    let cli = std::env::var_os("NEXTEDA_EDA_CLI").unwrap_or_else(|| "lceda-pro".into());
    let ask = |args: &[&str]| -> Result<Value> {
        let out = std::process::Command::new(&cli).args(args).output()?;
        let answer: Value = serde_json::from_slice(&out.stdout)?;
        anyhow::ensure!(answer["ok"] == true, "lceda-pro {}: {answer}", args[0]);
        Ok(answer["value"].clone())
    };
    let manifest = manifest.to_str().context("manifest")?;
    let opened = ask(&["open", "--headless", "true", "--path", manifest])?;
    let session = opened["sessionId"].as_str().context("sessionId")?;
    let script = format!(
        r#"const inner = (answer) => {{ if (answer?.ok !== true) throw Error(JSON.stringify(answer)); return answer.value; }};
const pause = (ms) => new Promise((go) => setTimeout(go, ms));
for (let n = 0; n < 20 && !(await eda.sys_Environment.getUserInfo())?.uuid; n++) await pause(250);
let sch;
for (let n = 0; n < 8 && !sch; n++) {{
  if (await eda.dmt_Project.waitForReady(undefined, 3000)) {{
    sch = (await eda.dmt_Schematic.getAllSchematicsInfo())?.find((s) => s.parentBoardName);
  }}
  if (!sch && {project}) await eda.dmt_Project.openProject({project});
  if (!sch) await pause(500);
}}
if (!sch) throw Error("project not ready");
const projectId = (await eda.dmt_Project.getCurrentProjectInfo()).uuid;
const identity = {{ projectId, schematicName: sch.name, pageName: sch.page[0].name }};
const tab = await eda.dmt_EditorControl.openDocument(sch.page[0].uuid);
await eda.dmt_EditorControl.waitForDocumentReady(tab, 8000);
await eda.sch_Document.waitForAllDocsConsistent({{ timeoutMs: 6000 }});
const done = await (async () => {{{body}}})();
await pause(1500);
await eda.sch_Document.save();
inner(await eda.sch_SourceDocument.waitForPersistReady({{ projectId, timeoutMs: 6000 }}));
return done ?? null;"#,
        project = opened["projectId"],
    );
    let file = tempfile::NamedTempFile::new()?;
    fs::write(file.path(), script)?;
    let file = file.path().to_str().context("script")?;
    let run = ["invoke", "--session", session, "--code-file", file];
    let drawn = ask(&[&run[..], &["--timeout", "90000"]].concat());
    let closed = ask(&["session", "close", "--session", session, "--destroy"]);
    let drawn = drawn?;
    closed?;
    Ok(drawn)
}

/// Add schematic `netport` symbols wired to the given pins on an existing test project copy.
fn add_netports(manifest: &Path, ports: &[(&str, &str, &str)]) -> Result<()> {
    let body = format!(
        r#"for (const [designator, number, net] of {}) {{
  const pin = inner(await eda.sch_SourcePrimitiveComponent.get({{ ...identity, designator }})).pins
    .find((p) => p.pinNumber === number);
  await eda.sch_PrimitiveComponent.createNetPort("BI", net, pin.x - 50, pin.y, 0, false);
  inner(await eda.sch_SourcePrimitiveWire.add({{ ...identity, line: [pin.x, pin.y, pin.x - 50, pin.y] }}));
}}"#,
        json!(ports)
    );
    by_hand(manifest, &body)?;
    Ok(())
}

/// Removing parts and disconnecting pins across all four real wire/symbol shapes: direct 3-pin
/// wire (partial cut & redraw), T-junction, power symbol (`netflag`), and schematic port
/// (`netport`) (#375).
#[test]
#[ignore = "requires the JLCEDA Pro client and NEXTEDA_EDA_SEED"]
fn removing_and_disconnecting_work_on_all_wire_shapes() -> Result<()> {
    let mut bench = Bench::with("NEXTEDA_EDA_SEED")?;
    // Place 8 resistors on clear grid positions:
    // - R1, R2, R3 stacked vertically share a direct 3-pin wire on BUS_A (pin 2 at x=220).
    // - R4, R5, R6 meet at a T-junction on T_NET at (550, 700).
    // - R1.1 and R4.1 carry +3V3 power symbols (`netflag`).
    // - R7.1 and R8.1 carry PORT_A schematic ports (`netport`, added via createNetPort below).
    let setup = json!({
        "parts": [
            {"designator": "R1", "lcsc": "C25804", "x": 200, "y": 700},
            {"designator": "R2", "lcsc": "C25804", "x": 200, "y": 600},
            {"designator": "R3", "lcsc": "C25804", "x": 200, "y": 500},
            {"designator": "R4", "lcsc": "C25804", "x": 450, "y": 700},
            {"designator": "R5", "lcsc": "C25804", "x": 650, "y": 700},
            {"designator": "R6", "lcsc": "C25804", "x": 590, "y": 580},
            {"designator": "R7", "lcsc": "C25804", "x": 450, "y": 400},
            {"designator": "R8", "lcsc": "C25804", "x": 650, "y": 400}
        ],
        "nets": [
            {"net": "+3V3", "pins": ["R1.1", "R4.1"], "as": "power"},
            {"net": "GND", "pins": ["R2.1", "R3.1", "R5.2", "R6.2", "R7.2", "R8.2"], "as": "ground"}
        ],
        "wires": [
            {"net": "BUS_A", "points": ["R1.2", "R2.2", "R3.2"]},
            {"net": "T_NET", "points": ["R4.2", [550, 700], "R5.1"]},
            {"net": "T_NET", "points": [[550, 700], [550, 580], "R6.1"]}
        ]
    });
    let drawn = bench.ok("jlceda_apply_schematic", setup)?.said;
    assert_eq!(drawn["status"], "verified", "{drawn}");

    // Attach two `netport` symbols for PORT_A on R7.1 and R8.1 and confirm the net forms.
    add_netports(
        &bench.manifest,
        &[("R7", "1", "PORT_A"), ("R8", "1", "PORT_A")],
    )?;
    let with_ports = bench.ok("jlceda_read_board", json!({}))?.said;
    assert_eq!(
        with_ports["snapshot"]["nets"]["PORT_A"],
        json!(["R7.1", "R8.1"]),
        "{with_ports}"
    );

    // Cut R3.2 off the 3-pin wire (partial cut & redraw) and remove R3 (plus its GND netflag),
    // cut R6.1 off the T-junction, cut R4.1 off its +3V3 netflag, and cut R7.1 off its PORT_A netport.
    let edit = json!({
        "remove": ["R3"],
        "disconnect": ["R6.1", "R4.1", "R7.1"]
    });
    let plan = bench.ok("jlceda_plan_schematic", edit.clone())?.said;
    assert_eq!(plan["drawable"], true, "{plan}");
    assert_eq!(plan["removes"]["parts"], json!(["R3"]), "{plan}");
    assert_eq!(plan["removes"]["symbols"], json!(3), "{plan}");
    let after_edit = bench.ok("jlceda_apply_schematic", edit)?.said;
    assert_eq!(after_edit["status"], "verified", "{after_edit}");

    let board = bench.ok("jlceda_read_board", json!({}))?.said;
    let parts = board["snapshot"]["parts"].as_object().context("parts")?;
    assert!(!parts.contains_key("R3"), "R3 must be removed: {board}");
    for kept in ["R1", "R2", "R4", "R5", "R6", "R7", "R8"] {
        assert!(parts.contains_key(kept), "{kept} must stay: {board}");
    }
    let nets = &board["snapshot"]["nets"];
    assert_eq!(nets["BUS_A"], json!(["R1.2", "R2.2"]), "{nets}");
    assert_eq!(nets["T_NET"], json!(["R4.2", "R5.1"]), "{nets}");
    assert_eq!(nets["+3V3"], json!(["R1.1"]), "{nets}");
    assert_eq!(nets["PORT_A"], json!(["R8.1"]), "{nets}");
    bench.finish()
}

/// What people draw on the canvas and the plugin does not: a symbol right on a pin, two parts that
/// touch, a part of two units and a short symbol; and a new wire that ends on one that stays.
#[test]
#[ignore = "requires the JLCEDA Pro client and NEXTEDA_EDA_SEED"]
fn pins_keep_their_nets_when_a_page_drawn_by_hand_is_cut() -> Result<()> {
    let mut bench = Bench::with("NEXTEDA_EDA_SEED")?;
    let drawn = by_hand(
        &bench.manifest,
        r#"
const ask = ["C25804", "C2059153"], more = ["C999999901", "C999999902", "C999999903"];
const found = await eda.lib_Device.getByLcscIds([...ask, ...more]);
const [resistor, amplifier] = ask.map((id) => found.find((d) => JSON.stringify(d).includes(`"${id}"`)));
const source = eda.sch_SourcePrimitiveComponent, canvas = eda.sch_PrimitiveComponent;
const put = async (designator, x, y) => inner(await source.add({ ...identity,
  libraryUuid: resistor.libraryUuid, name: resistor.name, designator, x, y }));
const wire = async (line, net) => inner(await eda.sch_SourcePrimitiveWire.add({ ...identity, line, ...(net && { net }) }));
for (const [name, x, y] of [["R1", 200, 700], ["R2", 300, 700], ["R3", 200, 550], ["R4", 240, 550],
  ["R5", 200, 400], ["R6", 400, 400], ["R7", 290, 300], ["R8", 600, 700], ["R9", 800, 700],
  ["R10", 200, 200], ["R11", 800, 550]]) await put(name, x, y);
const symbol = amplifier.symbol, units = (await eda.lib_Symbol.get(symbol.uuid, symbol.libraryUuid)).subPartNames;
for (const [i, unit] of units.entries()) {
  const half = await canvas.create(amplifier, 600 + 200 * i, 250, unit, 0, false, true, true);
  // Without an ID of its own the editor gives it one, and writes that down, in the next netlist.
  await half.setState_Designator("U1").setState_UniqueId("gge900").done();
}
await pause(1500);
await canvas.createNetFlag("Ground", "GND", 220, 700, 0, false);
await eda.sch_PrimitiveWire.create([220, 700, 280, 700]);
await wire([220, 550, 220, 500], "TOUCH");
await wire([820, 550, 860, 550], "TOUCH");
await wire([220, 400, 380, 400], "JOIN");
await wire([220, 200, 260, 200], "AMP");
for (const half of await canvas.getAll("part")) {
  if (half.getState_Designator() !== "U1") continue;
  const pin = (await half.getAllPins()).find((p) => ["3", "5"].includes(p.getState_PinNumber()));
  const [x, y] = [pin.getState_X(), pin.getState_Y()];
  await wire([x, y, x - 30, y], "AMP");
}
const short = await canvas.createShortCircuitFlag(700, 700, 0, false);
await wire([620, 700, 690, 700]);
await wire([710, 700, 780, 700]);
return short.getState_ComponentType();
"#,
    )?;
    assert_eq!(drawn, "short_symbol");
    let nets = |board: Answer| board.said["snapshot"]["nets"].clone();
    let before = nets(bench.ok("jlceda_read_board", json!({}))?);

    let plan = bench.ok("jlceda_plan_schematic", json!({"disconnect": ["R8.2"]}))?;
    let problems = plan.said["problems"].to_string();
    assert!(
        problems.contains("ends on a short_symbol at (690, 700)"),
        "{problems}"
    );

    let edit = json!({
        "disconnect": ["R2.1"],
        "remove": ["R4", "U1"],
        "wires": [{"net": "JOIN", "points": ["R7.2", [340, 300], [340, 400]]}]
    });
    let cut = bench.ok("jlceda_apply_schematic", edit)?;
    assert_eq!(cut.said["status"], "verified", "{}", cut.said);
    let after = nets(bench.ok("jlceda_read_board", json!({}))?);
    let mut expected = before;
    expected["GND"] = json!(["R1.2"]);
    expected["TOUCH"] = json!(["R11.2", "R3.2"]);
    expected["JOIN"] = json!(["R5.2", "R6.1", "R7.2"]);
    expected["AMP"] = json!(["R10.2"]);
    assert_eq!(after, expected);
    bench.finish()
}

/// #375 acceptance: inject Case 5's shared CC resistor fault on Case 1, verify `review-schematic`
/// catches R061, fix in place via disconnect + add part/nets, and verify R061/R048 clear while
/// every other part, net, and coordinate stays identical.
#[test]
#[ignore = "requires the JLCEDA Pro client, NEXTEDA_EDA_SEED, and node"]
fn testcase_5_shared_cc_resistor_is_fixed_in_place() -> Result<()> {
    let (case, _) = case_1()?;
    let mut bench = Bench::with("NEXTEDA_EDA_SEED")?;

    // Build faulty Case 1 request: drop R2, merge CC2 pins (J1.CC2, D1.D2-) into CC1.
    let mut faulty = case["request"].clone();
    let r2 = faulty["parts"]
        .as_array()
        .context("parts")?
        .iter()
        .find(|p| p["designator"] == "R2")
        .context("R2")?
        .clone();
    faulty["parts"]
        .as_array_mut()
        .context("parts")?
        .retain(|p| p["designator"] != "R2");
    let nets = faulty["nets"].as_array_mut().context("nets")?;
    for entry in nets.iter_mut() {
        if entry["net"] == "GND" {
            entry["pins"]
                .as_array_mut()
                .context("GND pins")?
                .retain(|p| p != "R2.2");
        } else if entry["net"] == "CC1" {
            let pins = entry["pins"].as_array_mut().context("CC1 pins")?;
            pins.push(json!("J1.CC2"));
            pins.push(json!("D1.D2-"));
        }
    }
    nets.retain(|entry| entry["net"] != "CC2");

    bench.ok("jlceda_apply_schematic", faulty)?;
    let before_fix = bench.ok("jlceda_read_board", json!({}))?.said;

    let review_rules = |bench: &mut Bench| -> Result<Vec<String>> {
        let exported = bench.ok("jlceda_export_schematic", json!({}))?;
        let folder = exported.file(&exported.said["outputDir"])?;
        let out = tempfile::tempdir()?;
        let repo = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .context("repo root")?;
        let script = repo.join("plugins/review-schematic/scripts/review.mjs");
        let end = std::process::Command::new("node")
            .args([
                script.to_str().context("script path")?,
                "run",
                "--netlist",
                folder.join("board.enet").to_str().context("enet")?,
                "--bom",
                folder.join("bom.csv").to_str().context("bom")?,
                "--drc",
                folder.join("drc.json").to_str().context("drc")?,
                "--mode",
                "standard",
                "--no-screenshots",
                "--out",
                out.path().to_str().context("out")?,
            ])
            .output()?;
        anyhow::ensure!(
            end.status.success(),
            "review.mjs failed: {}",
            String::from_utf8_lossy(&end.stderr)
        );
        let lint: Value = serde_json::from_slice(&fs::read(out.path().join("lint.json"))?)?;
        let rules = lint["findings"]
            .as_array()
            .context("findings")?
            .iter()
            .filter_map(|f| f["ruleId"].as_str().map(str::to_owned))
            .collect();
        Ok(rules)
    };

    let before_rules = review_rules(&mut bench)?;
    assert!(
        before_rules.iter().any(|r| r == "R061"),
        "expected R061 on shared CC resistor fault: {before_rules:?}"
    );

    // Fix in place: disconnect J1.CC2 and D1.D2- from CC1, place R2 back, wire CC2 & GND.
    let fix = json!({
        "disconnect": ["J1.CC2", "D1.D2-"],
        "parts": [r2],
        "nets": [
            {"net": "CC2", "pins": ["J1.CC2", "R2.1", "D1.D2-"]},
            {"net": "GND", "pins": ["R2.2"], "as": "ground"}
        ]
    });
    let fixed = bench.ok("jlceda_apply_schematic", fix)?.said;
    assert_eq!(fixed["status"], "verified", "{fixed}");

    let after_fix = bench.ok("jlceda_read_board", json!({}))?.said;
    assert_eq!(after_fix["snapshot"]["nets"], case["netlist"]);
    for (name, old_part) in before_fix["snapshot"]["parts"]
        .as_object()
        .context("before parts")?
    {
        let new_part = &after_fix["snapshot"]["parts"][name];
        assert_eq!(new_part["x"], old_part["x"], "{name} x moved");
        assert_eq!(new_part["y"], old_part["y"], "{name} y moved");
        assert_eq!(
            new_part["supplier_part"], old_part["supplier_part"],
            "{name} part changed"
        );
    }

    let after_rules = review_rules(&mut bench)?;
    assert!(
        !after_rules.iter().any(|r| r == "R061" || r == "R048"),
        "CC resistor findings must be gone after fix: {after_rules:?}"
    );
    bench.finish()
}
