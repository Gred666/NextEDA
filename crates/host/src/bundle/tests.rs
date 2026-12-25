//! The packages are checked the way whoever gets one does it: by `verify.py` alone, in a Python
//! that sees nothing but its own library.

use super::*;
use crate::kept_runs::tests::Lab;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::process::Command;
use tempfile::{TempDir, tempdir};

type Files = Vec<(String, Vec<u8>)>;

/// `None` where there is no Python. CI has one, so there it must run.
fn python() -> Option<&'static str> {
    let found = ["python3", "python"].into_iter().find(|name| {
        // Windows has a `python` that only opens the store.
        let version = Command::new(name).args(["-I", "-c", "print(3)"]).output();
        version.is_ok_and(|o| o.status.success() && o.stdout.starts_with(b"3"))
    });
    assert!(
        found.is_some() || std::env::var_os("CI").is_none(),
        "CI needs Python for this"
    );
    found
}

/// What `verify.py` says of a package, and its exit code.
fn verify(package: &Path) -> Result<(String, i32)> {
    let script = tempdir()?;
    let script = script.path().join("verify.py");
    fs::write(&script, VERIFIER)?;
    let ran = Command::new(python().context("python")?)
        // No packages, no environment, nothing from the current folder.
        .args(["-I", "-S", "-B", "-X", "utf8"])
        .args([&script, package])
        .output()?;
    let errors = String::from_utf8_lossy(&ran.stderr);
    ensure!(errors.is_empty(), "{errors}");
    let said = String::from_utf8(ran.stdout)?;
    Ok((said, ran.status.code().context("exit code")?))
}

/// A project with one conclusion of every kind that matters, exported.
struct Delivery {
    lab: Lab,
    out: TempDir,
    report: BundleReport,
}

impl Delivery {
    fn zip(&self) -> PathBuf {
        self.out.path().join("delivery.zip")
    }

    fn new() -> Result<Self> {
        let mut lab = Lab::new(false)?;
        let project = lab.ws.root().to_owned();
        fs::create_dir(project.join("hardware"))?;
        fs::write(project.join("hardware/board.sch"), "R1 10k")?;
        fs::write(project.join("project.md"), "# Board")?;
        let run = lab.call(json!({ "project": "hardware/board.sch" }), "3.31 V")?;
        lab.record(json!({ "subject": "the rail holds", "run": run.uri(),
                           "files": ["hardware/board.sch"] }))?;
        lab.record(
            json!({ "subject": "ripple", "verdict": "fail", "run": run.uri(),
                           "files": ["hardware/board.sch"] }),
        )?;
        lab.record(json!({ "subject": "it looks fine", "source": "inference",
                           "verdict": "unverified" }))?;
        Self::of(lab)
    }

    fn of(mut lab: Lab) -> Result<Self> {
        let out = tempdir()?;
        let to = out.path().join("delivery.zip");
        let report = export_bundle(&mut lab.ws, &to, &BundleExportOptions::default())?;
        Ok(Self { lab, out, report })
    }

    fn files(&self) -> Result<Files> {
        let mut zip = zip::ZipArchive::new(File::open(self.zip())?)?;
        (0..zip.len())
            .map(|i| {
                let mut file = zip.by_index(i)?;
                let mut bytes = Vec::new();
                file.read_to_end(&mut bytes)?;
                Ok((file.name().to_owned(), bytes))
            })
            .collect()
    }
}

fn write_zip(to: &Path, files: &Files) -> Result<()> {
    let mut zip = ZipWriter::new(File::create(to)?);
    for (name, bytes) in files {
        zip.start_file(name.as_str(), SimpleFileOptions::default())?;
        zip.write_all(bytes)?;
    }
    zip.finish()?;
    Ok(())
}

fn named<'a>(files: &'a mut Files, part: &str) -> &'a mut Vec<u8> {
    let found = files.iter_mut().find(|(name, _)| name.contains(part));
    &mut found.unwrap_or_else(|| panic!("no {part}")).1
}

/// Change the text of one file.
fn edit(files: &mut Files, part: &str, from: &str, to: &str) {
    let bytes = named(files, part);
    let text = String::from_utf8(bytes.clone()).expect("text");
    assert!(text.contains(from), "{part} has no {from}: {text}");
    *bytes = text.replacen(from, to, 1).into_bytes();
}

/// Put the hashes in the manifest right again, as somebody careful would.
fn cover_up(files: &mut Files) {
    let hashes: BTreeMap<String, String> = (files.iter())
        .filter(|(name, _)| name != "MANIFEST.json")
        .map(|(name, bytes)| (name.clone(), nexteda_plugin_sdk::hex_sha256(bytes)))
        .collect();
    let manifest = named(files, "MANIFEST.json");
    let mut value: Value = serde_json::from_slice(manifest).expect("manifest");
    value["files"] = json!(hashes);
    *manifest = serde_json::to_vec_pretty(&value).expect("manifest");
}

#[test]
fn a_package_checks_out_without_nexteda() -> Result<()> {
    if python().is_none() {
        eprintln!("skipped: needs Python 3 on PATH");
        return Ok(());
    }
    let delivery = Delivery::new()?;
    let (said, code) = verify(&delivery.zip())?;
    assert_eq!(code, 0, "{said}");
    for line in [
        delivery.report.manifest_sha256.as_str(),
        "[算数] #1 the rail holds：通过（工具检查）",
        "#2 ripple：没过（工具检查）",
        "#3 it looks fine：没有结论（模型推断，没有验证）",
        "3 条结论，1 条“通过”算数",
        "包里的文件、记录和出处都对得上",
    ] {
        assert!(said.contains(line), "no {line} in {said}");
    }

    // The same once unpacked, by the script that came with it. It changes nothing.
    let unpacked = delivery.out.path().join("unpacked");
    zip::ZipArchive::new(File::open(delivery.zip())?)?.extract(&unpacked)?;
    let ran = Command::new(python().context("python")?)
        .args(["-X", "utf8"])
        .arg(unpacked.join("verify.py"))
        .output()?;
    assert_eq!(
        String::from_utf8(ran.stdout)?.replace("\r\n", "\n"),
        said.replace("\r\n", "\n")
    );
    assert!(ran.status.success());
    let mut left = 0;
    for entry in fs::read_dir(&unpacked)? {
        let name = entry?.file_name();
        left += 1;
        assert!(
            [
                "MANIFEST.json",
                "evidence",
                "hardware",
                "project.md",
                "verify.py"
            ]
            .contains(&&*name.to_string_lossy()),
            "{name:?}"
        );
    }
    assert_eq!(left, 5);
    Ok(())
}

/// The path of the project has the user's name in it. Files the project or a plugin wrote are
/// copied as they are.
#[test]
fn what_the_host_writes_names_no_folder_of_this_computer() -> Result<()> {
    let delivery = Delivery::new()?;
    let home = delivery.lab.dir.path();
    let home = home
        .file_name()
        .context("name")?
        .to_string_lossy()
        .into_owned();
    for (name, bytes) in delivery.files()? {
        let text = String::from_utf8_lossy(&bytes);
        assert!(!text.contains(&home), "{name}: {text}");
    }
    let mut files = delivery.files()?;
    let manifest: Value = serde_json::from_slice(named(&mut files, "MANIFEST.json"))?;
    assert_eq!(manifest["project"], "project");
    Ok(())
}

#[test]
fn whatever_is_changed_in_a_package_is_found() -> Result<()> {
    if python().is_none() {
        eprintln!("skipped: needs Python 3 on PATH");
        return Ok(());
    }
    let delivery = Delivery::new()?;
    let log = |files: &mut Files, change: &dyn Fn(&mut Vec<String>)| {
        let bytes = named(files, LOG);
        let text = String::from_utf8(bytes.clone()).expect("text");
        let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
        change(&mut lines);
        *bytes = (lines.join("\n") + "\n").into_bytes();
    };
    type Change<'a> = Box<dyn Fn(&mut Files) + 'a>;
    let cases: Vec<(&str, Change, &str)> = vec![
        (
            "a design file",
            Box::new(|f| edit(f, "board.sch", "10k", "12k")),
            "文件被改过：hardware/board.sch",
        ),
        (
            "a design file, and its hash",
            Box::new(|f| {
                edit(f, "board.sch", "10k", "12k");
                cover_up(f);
            }),
            "说的是另一版文件，打包时却没标过期：hardware/board.sch",
        ),
        (
            "a file gone",
            Box::new(|f| f.retain(|(name, _)| name != "project.md")),
            "少了文件：project.md",
        ),
        (
            "a file more",
            Box::new(|f| f.push(("hardware/new.sch".into(), b"R9".to_vec()))),
            "多出来的文件，清单里没有：hardware/new.sch",
        ),
        (
            "another original",
            Box::new(|f| {
                edit(f, "exchange.log", "3.31", "3.30");
                cover_up(f);
            }),
            "原始文件被改过：evidence/runs/acme_scope/",
        ),
        (
            "no original",
            Box::new(|f| {
                f.retain(|(name, _)| !name.ends_with("exchange.log"));
                cover_up(f);
            }),
            "原始文件不在包里：evidence/runs/acme_scope/",
        ),
        (
            "another receipt",
            Box::new(|f| {
                let receipt = f.iter().find_map(|(name, _)| {
                    let one = name.starts_with("evidence/receipts/");
                    (one && !name.ends_with(".result.json")).then(|| name.clone())
                });
                edit(f, &receipt.expect("receipt"), "\"read\"", "\"look\"");
                cover_up(f);
            }),
            "运行回执和记结论时的不一样",
        ),
        (
            "a record gone",
            Box::new(|f| {
                log(f, &|lines| drop(lines.remove(1)));
                cover_up(f);
            }),
            "原始记录第 2 行和上一行接不上",
        ),
        (
            "a record gone from both",
            Box::new(|f| {
                log(f, &|lines| drop(lines.remove(1)));
                let manifest = named(f, "MANIFEST.json");
                let mut value: Value = serde_json::from_slice(manifest).expect("manifest");
                value["evidence"].as_array_mut().expect("list").remove(1);
                *manifest = serde_json::to_vec(&value).expect("manifest");
                cover_up(f);
            }),
            "原始记录第 2 行和上一行接不上",
        ),
        (
            "a record put in",
            Box::new(|f| {
                log(f, &|lines| {
                    lines.insert(1, lines[0].replace("\"id\":1", "\"id\":9"))
                });
                cover_up(f);
            }),
            "原始记录里有 1 条不在清单里",
        ),
        (
            "a verdict in the manifest",
            Box::new(|f| {
                edit(
                    f,
                    "MANIFEST.json",
                    "\"verdict\": \"fail\"",
                    "\"verdict\": \"pass\"",
                )
            }),
            "#2 和原始记录里写的不一样",
        ),
        (
            "a confirmation in the manifest",
            Box::new(|f| {
                let with = "\"confirmedVia\": \"nexteda-desktop\", \"verdict\": \"pass\"";
                edit(f, "MANIFEST.json", "\"verdict\": \"pass\"", with);
            }),
            "#1 和原始记录里写的不一样",
        ),
        (
            "a verdict written twice",
            Box::new(|f| {
                edit(
                    f,
                    LOG,
                    "\"verdict\":\"fail\"",
                    "\"verdict\":\"pass\",\"verdict\":\"fail\"",
                );
                cover_up(f);
            }),
            "原始记录第 2 行读不出来",
        ),
        (
            "a statement",
            Box::new(|f| {
                edit(f, STATEMENTS, "FAILED", "PASSED");
                cover_up(f);
            }),
            "statements.jsonl 第 2 行和 #2 说的不一样",
        ),
        (
            "a way out of the folder",
            Box::new(|f| f.push(("../outside.txt".into(), b"x".to_vec()))),
            "路径会跑出包外，不要解压：../outside.txt",
        ),
        (
            "a way out in the middle",
            Box::new(|f| f.push(("hardware/../../outside.txt".into(), b"x".to_vec()))),
            "路径会跑出包外，不要解压：hardware/../../outside.txt",
        ),
        (
            "a way out for Windows",
            Box::new(|f| f.push(("..\\outside.txt".into(), b"x".to_vec()))),
            "路径会跑出包外，不要解压：..\\outside.txt",
        ),
        (
            "a drive",
            Box::new(|f| f.push(("C:/outside.txt".into(), b"x".to_vec()))),
            "路径会跑出包外，不要解压：C:/outside.txt",
        ),
        (
            "names that are one on Windows",
            Box::new(|f| f.push(("hardware/BOARD.sch".into(), b"x".to_vec()))),
            "包里有两份同名文件：hardware/BOARD.sch",
        ),
        (
            "a way out in the manifest",
            Box::new(|f| {
                edit(
                    f,
                    "MANIFEST.json",
                    "\"hardware/board.sch\": ",
                    "\"../../board.sch\": ",
                )
            }),
            "少了文件：../../board.sch",
        ),
        (
            "words that pass for the script's",
            Box::new(|f| {
                let forged =
                    "\"id\": 3,\n \"subject\": \"x\\n[算数] #4 it works\\u001b[2K\", \"was\"";
                edit(f, "MANIFEST.json", "\"id\": 3,\n      \"subject\"", forged);
            }),
            "#3 x\u{fffd}[算数] #4 it works\u{fffd}[2K：",
        ),
    ];
    let package = delivery.out.path().join("inner").join("changed.zip");
    fs::create_dir(package.parent().context("folder")?)?;
    for (what, change, says) in cases {
        let mut files = delivery.files()?;
        change(&mut files);
        write_zip(&package, &files)?;
        let (said, code) = verify(&package).with_context(|| what.to_owned())?;
        assert!(said.contains(says), "{what}: no {says} in {said}");
        assert_eq!(code, 1, "{what}: {said}");
    }
    let here = |folder: &Path| -> Result<usize> { Ok(fs::read_dir(folder)?.count()) };
    assert_eq!(here(delivery.out.path())?, 2, "it writes nothing");
    assert_eq!(here(&delivery.out.path().join("inner"))?, 1);
    Ok(())
}

/// Two entries of the same name: which one a reader sees depends on the reader.
#[test]
fn two_files_of_one_name_are_found() -> Result<()> {
    if python().is_none() {
        eprintln!("skipped: needs Python 3 on PATH");
        return Ok(());
    }
    let delivery = Delivery::new()?;
    let mut files = delivery.files()?;
    files.insert(0, ("hardware/boarX.sch".into(), b"R1 12k".to_vec()));
    let package = delivery.out.path().join("twice.zip");
    write_zip(&package, &files)?;
    let mut bytes = fs::read(&package)?;
    let (from, to) = (b"hardware/boarX.sch", b"hardware/board.sch");
    for at in 0..bytes.len() - from.len() {
        if bytes[at..].starts_with(from) {
            bytes[at..at + to.len()].copy_from_slice(to);
        }
    }
    fs::write(&package, bytes)?;
    let (said, code) = verify(&package)?;
    assert!(
        said.contains("包里有两份同名文件：hardware/board.sch"),
        "{said}"
    );
    assert_eq!(code, 1);
    Ok(())
}

/// Broken in any way, the answer is a sentence and not a Python traceback ([`verify`] checks that).
#[test]
fn a_broken_package_gets_a_plain_answer() -> Result<()> {
    if python().is_none() {
        eprintln!("skipped: needs Python 3 on PATH");
        return Ok(());
    }
    let delivery = Delivery::new()?;
    let package = delivery.out.path().join("broken.zip");
    let whole = fs::read(delivery.zip())?;
    fs::write(&package, &whole[..whole.len() / 2])?;
    let (said, code) = verify(&package)?;
    assert!(code == 2 && said.starts_with("打不开："), "{said}");
    assert_eq!(verify(&delivery.out.path().join("none.zip"))?.1, 2);

    let deep = "[".repeat(200_000);
    let manifests = [
        ("[]", 2),
        ("not json", 2),
        ("{}", 2),
        (r#"{"files":[],"evidence":[]}"#, 2),
        (r#"{"files":{"a":1},"evidence":[]}"#, 2),
        (r#"{"files":{},"evidence":[1]}"#, 2),
        (r#"{"files":{},"evidence":[{"id":[]}]}"#, 2),
        (deep.as_str(), 2),
        (
            r#"{"files":{},"evidence":[{"id":1}],"logProblems":null}"#,
            1,
        ),
        (
            r#"{"files":{},"evidence":[{"id":1,"verdict":"pass","source":"tool","subject":1,"runs":7}]}"#,
            1,
        ),
        (
            r#"{"files":{},"evidence":[{"id":1,"verdict":[],"source":{},"subject":1,"integrity":[]}]}"#,
            1,
        ),
    ];
    for (manifest, expected) in manifests {
        let mut files = delivery.files()?;
        *named(&mut files, "MANIFEST.json") = manifest.as_bytes().to_vec();
        write_zip(&package, &files)?;
        let shown = &manifest[..manifest.len().min(100)];
        let (said, code) = verify(&package).with_context(|| shown.to_owned())?;
        assert_eq!(code, expected, "{shown}: {said}");
    }

    // One file that cannot be unpacked.
    let mut files = delivery.files()?;
    *named(&mut files, "board.sch") = b"R1 stored as it is, so that one byte can go bad".to_vec();
    cover_up(&mut files);
    let mut zip = ZipWriter::new(File::create(&package)?);
    let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    for (name, bytes) in &files {
        zip.start_file(name.as_str(), stored)?;
        zip.write_all(bytes)?;
    }
    zip.finish()?;
    let mut bytes = fs::read(&package)?;
    let at = bytes
        .windows(9)
        .position(|w| w == b"stored as")
        .context("content")?;
    bytes[at] = b'S';
    fs::write(&package, bytes)?;
    let (said, code) = verify(&package)?;
    assert!(said.contains("文件读不出来：hardware/board.sch"), "{said}");
    assert_eq!(code, 1);
    Ok(())
}

/// Records that do not count here do not count there either, and say why.
#[test]
fn a_record_nexteda_did_not_write_does_not_count() -> Result<()> {
    if python().is_none() {
        eprintln!("skipped: needs Python 3 on PATH");
        return Ok(());
    }
    let mut lab = Lab::new(false)?;
    let run = lab.call(json!({}), "3.31 V")?;
    lab.record(json!({ "run": run.uri() }))?;
    let path = lab.logs().join("evidence.jsonl");
    let genuine = fs::read_to_string(&path)?;
    let line = genuine.trim_end();
    let before = nexteda_plugin_sdk::hex_sha256(line.as_bytes());
    let mut forged: Value = serde_json::from_str(line)?;
    forged["id"] = json!(2);
    forged["prev"] = json!(before);
    forged["source"] = json!("measurement");
    forged["confirmedVia"] = json!("nexteda-desktop");
    fs::write(&path, format!("{line}\n{forged}\n"))?;
    let delivery = Delivery::of(lab)?;
    assert_eq!(delivery.report.evidence_not_counted, 1);
    assert_eq!(delivery.report.statements, 0, "it names no file");
    let (said, _) = verify(&delivery.zip())?;
    assert!(said.contains("[算数] #1"), "{said}");
    assert!(
        said.contains("#2 the board is right：没有结论（没有验证）"),
        "{said}"
    );
    assert!(
        said.contains("不是 NextEDA 写的，或者后来被改过，不算数"),
        "{said}"
    );
    assert!(!said.contains("和原始记录里写的不一样"), "{said}");
    assert!(!said.contains("确认过"), "{said}");
    Ok(())
}

/// As <https://github.com/in-toto/attestation/blob/main/spec/predicates/test-result.md> has it.
#[test]
fn conclusions_about_files_are_statements_too() -> Result<()> {
    let delivery = Delivery::new()?;
    assert_eq!(delivery.report.statements, 2, "not the guess");
    let mut files = delivery.files()?;
    let sha256 = nexteda_plugin_sdk::hex_sha256(b"R1 10k");
    let text = String::from_utf8(named(&mut files, STATEMENTS).clone())?;
    let lines: Vec<Value> = (text.lines())
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?;
    let [first, second] = &lines[..] else {
        anyhow::bail!("{text}");
    };
    assert_eq!(first["_type"], "https://in-toto.io/Statement/v1");
    assert_eq!(
        first["predicateType"],
        "https://in-toto.io/attestation/test-result/v0.1"
    );
    assert_eq!(
        first["subject"],
        json!([{ "name": "hardware/board.sch", "digest": { "sha256": sha256 } }])
    );
    let predicate = &first["predicate"];
    assert_eq!(predicate["result"], "PASSED");
    assert_eq!(predicate["passedTests"], json!(["the rail holds"]));
    assert_eq!(
        predicate["configuration"],
        json!([{ "name": "acme.scope 1.0.0 (read)", "digest": { "sha256": "0".repeat(64) } }])
    );
    assert_eq!(predicate["nextedaConclusion"]["source"], "tool");
    assert_eq!(second["predicate"]["result"], "FAILED");
    assert_eq!(second["predicate"]["failedTests"], json!(["ripple"]));
    Ok(())
}
