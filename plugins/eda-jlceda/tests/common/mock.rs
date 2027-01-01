//! A stand-in for the editor's command line (`mock_lceda.rs`). The host's own test of the plugin uses
//! it too. Each test crate uses part of it.
#![allow(dead_code)]

use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

pub const REVIEWED: &str = "4.1.123.e61f456f";
pub const NEWER: &str = "4.1.124.compat01";

/// The stand-in for `lceda-pro` (`mock_lceda.rs`) and the folder it keeps its state in.
pub struct MockCli {
    pub dir: PathBuf,
    /// The work copy of an otherwise empty project.
    pub manifest: PathBuf,
    _own: tempfile::TempDir,
}

/// Compiled once for a whole test crate.
pub fn exe() -> Result<&'static Path> {
    static EXE: OnceLock<PathBuf> = OnceLock::new();
    Ok(EXE.get_or_init(|| {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"));
        let stem = format!("mock-lceda-{}", std::process::id());
        let (source, exe) = (
            dir.join(format!("{stem}.rs")),
            dir.join(format!("{stem}{}", std::env::consts::EXE_SUFFIX)),
        );
        fs::write(&source, include_str!("mock_lceda.rs")).unwrap();
        let built = Command::new("rustc")
            .args(["--crate-name", "mock_lceda"])
            .arg(&source)
            .arg("-o")
            .arg(&exe)
            .status();
        assert!(built.unwrap().success(), "rustc failed on the mock CLI");
        exe
    }))
}

impl MockCli {
    pub fn new(build: &str) -> Result<Self> {
        let own = tempfile::tempdir()?;
        let dir = own.path().canonicalize()?;
        fs::write(dir.join("build"), build)?;
        fs::create_dir_all(dir.join("answer"))?;
        let project = dir.join("hardware/board");
        fs::create_dir_all(&project)?;
        let manifest = project.join("board.eprj3");
        fs::write(&manifest, "{}")?;
        let mock = Self {
            dir,
            manifest,
            _own: own,
        };
        mock.drift(|_| {})?;
        let empty = json!({"parts": {}, "wires": {}, "nets": {}, "placements": {}, "vias": {},
            "pcbNets": {}});
        mock.answers("read", &empty)?;
        mock.answers("edit", &empty)?;
        // "<svg></svg>"; the empty board has no outline, so no PCB PDF.
        mock.answers(
            "render",
            &json!({"schematicSvg": {"base64": "PHN2Zz48L3N2Zz4=", "size": 11},
            "pcbPdfError": "no board outline"}),
        )?;
        mock.answers(
            "export_3d",
            &json!({"format": "obj", "name": "board-3d.obj", "size": 35,
            "base64": "diAwIDAgMAp2IDEwIDAgMAp2IDEwIDEwIDAKZiAxIDIgMwo="}),
        )?;
        let pin = |name: &str| json!([{"pinNumber": "1", "pinName": name}]);
        mock.answers(
            "parts",
            &json!({"parts": [
            {"lcsc": "C6186", "name": "AMS1117-3.3", "manufacturer": "AMS", "mpn": "AMS1117-3.3",
                "package": "SOT-223", "datasheet": null, "pins": pin("GND")},
            {"lcsc": "C1", "error": "is not in the part library"}]}),
        )?;
        // A clean two-layer board, 1.6 mm thick.
        mock.answers(
            "check",
            &json!({"erc": [], "stack": {"unit": "mil", "totalThickness": 62.99,
            "layers": [{"name": "TOP", "thickness": 1.38}, {"name": "Core", "thickness": 60.23},
                {"name": "BOTTOM", "thickness": 1.38}]},
            "drc": {"violations": [], "totalCount": 0, "state": "passed"}}),
        )?;
        // 100 x 50 mil with one pour that has no copper.
        let outline = json!(["R", 0, 50, 100, 50, 0, 0]);
        mock.answers(
            "geometry",
            &json!({"design": empty, "geometry": {
            "copper": [{"id": 1, "plane": false}, {"id": 2, "plane": false}],
            "layers": [], "components": {}, "footprints": {}, "pads": [],
            "tracks": [{"kind": "line", "id": "e1", "net": null, "layer": 11, "width": 10,
                "path": outline}],
            "fills": [], "pours": [{"id": "p", "net": "GND", "layer": 2, "name": "G",
                "paths": [outline]}],
            "poured": [], "regions": [], "vias": []}}),
        )?;
        Ok(mock)
    }

    pub fn project(&self) -> &Path {
        self.manifest.parent().unwrap()
    }

    /// The arguments of a call on the project.
    pub fn on_project(&self, mut more: Value) -> Value {
        more["workcopyManifest"] = json!(self.manifest);
        more
    }

    /// What the script `action` answers; `<action>-after` once the project was edited.
    pub fn answers(&self, action: &str, value: &Value) -> Result<()> {
        let file = self.dir.join("answer").join(format!("{action}.json"));
        Ok(fs::write(file, value.to_string())?)
    }

    /// Answer every query for the API with the reviewed one, after `edit` changed that.
    pub fn drift(&self, edit: impl FnOnce(&mut Value)) -> Result<()> {
        let mut api: Value = serde_json::from_str(include_str!("../../templates/v1/api.json"))?;
        edit(&mut api);
        let dir = self.dir.join("doc");
        if dir.exists() {
            fs::remove_dir_all(&dir)?;
        }
        fs::create_dir_all(&dir)?;
        let write = |key: String, value: Value| {
            let answer = json!({ "ok": true, "value": value }).to_string();
            fs::write(dir.join(format!("{key}.json")), answer)
        };
        let named = |names: &Value| -> Vec<Value> {
            let names = names.as_array().into_iter().flatten();
            names.map(|name| json!({ "name": name })).collect()
        };
        write(
            "doc__api".into(),
            json!({ "types": named(&api["catalog"]) }),
        )?;
        for (owner, methods) in api["classes"].as_object().context("classes")? {
            let key = format!("doc__api__--class-name__{owner}");
            write(key, json!({ "methods": named(methods) }))?;
        }
        for (key, signature) in api["signatures"].as_object().context("signatures")? {
            let (owner, method) = key.split_once('.').context("signature key")?;
            let key = format!("doc__api__--class-name__{owner}__--method-name__{method}");
            write(key, signature.clone())?;
        }
        Ok(())
    }

    /// The reviewed API, but with the signatures at `keys` changed.
    pub fn drift_at(&self, keys: &[&str]) -> Result<()> {
        self.drift(|api| {
            for key in keys {
                let is_async = &mut api["signatures"][key]["isAsync"];
                *is_async = json!(is_async != true);
            }
        })
    }

    pub fn mode(&self, mode: &str) -> Result<()> {
        Ok(fs::write(self.dir.join("mode"), mode)?)
    }

    fn lines(&self, file: &str) -> Vec<String> {
        let text = fs::read_to_string(self.dir.join(file)).unwrap_or_default();
        text.lines().map(str::to_owned).collect()
    }

    /// How many processes ran with this `<first argument>|<action>`.
    pub fn count(&self, line: &str) -> usize {
        self.lines("calls.log")
            .iter()
            .filter(|l| *l == line)
            .count()
    }

    /// `<action, open or close>|<session>` in order.
    pub fn events(&self) -> Vec<String> {
        self.lines("events.log")
    }

    pub fn forget(&self) -> Result<()> {
        fs::write(self.dir.join("events.log"), "")?;
        Ok(fs::write(self.dir.join("calls.log"), "")?)
    }

    pub fn open_sessions(&self) -> Vec<String> {
        let rows = self.lines("sessions.tsv").into_iter();
        let open = rows.filter(|row| row.split('\t').nth(3) == Some("open"));
        open.filter_map(|row| Some(row.split('\t').next()?.to_owned()))
            .collect()
    }

    /// The editor says from now on that `owner` opened the session.
    pub fn hand_over(&self, id: &str, owner: &str) -> Result<()> {
        let rows = self.lines("sessions.tsv").into_iter().map(|row| {
            let mut row: Vec<_> = row.split('\t').collect();
            if row[0] == id {
                row[2] = owner;
            }
            row.join("\t") + "\n"
        });
        Ok(fs::write(
            self.dir.join("sessions.tsv"),
            rows.collect::<String>(),
        )?)
    }
}
