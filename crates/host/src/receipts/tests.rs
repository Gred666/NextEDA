use super::*;
use crate::runs::{RunArtifact, new_run_id, resolve_run_links, run_index_uri};
use nexteda_plugin_sdk::{
    FilesystemScope, OutputScope, PluginKind, PluginPermissions, PluginSignature,
};
use rmcp::model::ContentBlock;
use tempfile::{TempDir, tempdir};

struct Project {
    dir: TempDir,
    root: PathBuf,
    book: ReceiptBook,
}

impl Project {
    fn new(files: &[&str]) -> Result<Self> {
        let dir = tempdir()?;
        let root = dir.path().join("proj");
        fs::create_dir(&root)?;
        let root = root.canonicalize()?;
        for file in files {
            put(&root.join(file), file)?;
        }
        let key = SealKey::load_or_create(&dir.path().join("data"))?;
        let receipts = Receipts::new(root.join(".nexteda/runs"), key);
        let book = ReceiptBook::new(&root, receipts);
        Ok(Self { dir, root, book })
    }

    fn runs(&self) -> PathBuf {
        self.root.join(".nexteda/runs")
    }

    fn receipts(&self) -> &Receipts {
        &self.book.receipts
    }

    /// As a client writes it: no `\\?\`.
    fn abs(&self, rel: &str) -> String {
        crate::workspace::display_path(&self.root.join(rel))
    }

    fn open(&self, arguments: Value) -> Result<OpenReceipt> {
        let uri = run_index_uri("acme_check", &new_run_id()?);
        let asked = arguments.as_object().context("arguments")?;
        let links = resolve_run_links(&self.runs(), &mut asked.clone())?;
        self.book
            .open(uri, &manifest(), "check", true, Some(asked), &links)
    }

    fn close(&self, open: OpenReceipt, result: &CallToolResult) -> Result<Receipt> {
        let run = parse_run_uri(open.run())?;
        self.book.close(
            open,
            CallEnd::Answered {
                result,
                files: None,
            },
        )?;
        Ok(self.receipts().load(&run)?.context("receipt")?.0)
    }
}

fn put(path: &Path, text: &str) -> Result<()> {
    fs::create_dir_all(path.parent().context("parent")?)?;
    Ok(fs::write(path, text)?)
}

pub(crate) fn manifest() -> PluginManifest {
    PluginManifest {
        schema_version: 1,
        id: "acme.check".into(),
        name: "Receipt test".into(),
        description: None,
        version: "1.2.3".into(),
        kind: PluginKind::Process,
        license: "Apache-2.0".into(),
        entry: Some("server.mjs".into()),
        files: vec![],
        content_sha256: "ab".repeat(32),
        permissions: PluginPermissions {
            filesystem: FilesystemScope::ProjectReadonly,
            output: OutputScope::None,
            network: "none".into(),
            credentials: vec![],
            external_binary: vec![],
            devices: Vec::new(),
        },
        signature: PluginSignature {
            publisher: "test".into(),
            status: "unsigned-local".into(),
        },
        object_fingerprints: None,
        output_tools: Vec::new(),
        views: Vec::new(),
    }
}

/// `path` or `path*` when an argument names it.
fn seen(open: &OpenReceipt) -> Vec<String> {
    let mark = |i: &ReceiptInput| format!("{}{}", i.path, if i.named { "*" } else { "" });
    open.receipt.inputs.iter().map(mark).collect()
}

#[test]
fn a_named_file_brings_its_folder_and_a_named_folder_brings_all_of_it() -> Result<()> {
    let p = Project::new(&[
        "a/a.pro",
        "a/sub/a.sch",
        "b/b.sch",
        "top.sch",
        "rules/r.json",
    ])?;
    let one = p.open(json!({ "project": p.abs("a/a.pro") }))?;
    assert_eq!(seen(&one), ["a/a.pro*", "a/sub/a.sch"]);
    assert_eq!(one.receipt.inputs[0].sha256, hex_sha256(b"a/a.pro"));
    let nested = p.open(json!({ "opts": [{ "in": "a/sub/a.sch" }] }))?;
    assert_eq!(seen(&nested), ["a/sub/a.sch*"]);
    let folder = p.open(json!({ "dir": p.abs("a"), "also": p.abs("a/a.pro") }))?;
    assert_eq!(seen(&folder), ["a/a.pro*", "a/sub/a.sch*"]);
    let top = p.open(json!({ "project": p.abs("top.sch") }))?;
    let all = [
        "a/a.pro",
        "a/sub/a.sch",
        "b/b.sch",
        "rules/r.json",
        "top.sch*",
    ];
    assert_eq!(seen(&top), all, "a design may lie at the top");
    let word = p.open(json!({ "kind": "rules", "folder": "./b" }))?;
    assert_eq!(seen(&word), ["b/b.sch*"], "a word is not a folder");
    let whole = p.open(json!({ "root": p.abs("") }))?;
    assert_eq!(whole.receipt.inputs.len(), 5);
    Ok(())
}

#[test]
fn work_copies_and_runs_are_told_apart_and_outside_files_are_only_named() -> Result<()> {
    let p = Project::new(&[
        "a/a.sch",
        ".nexteda/workcopy/w1/a/a.sch",
        ".nexteda/state.json",
    ])?;
    let earlier = "nexteda://run/acme_check/0000000001000-00000000/";
    put(
        &p.runs().join("acme_check/0000000001000-00000000/out/n.net"),
        "n",
    )?;
    put(
        &p.runs().join("acme_check/0000000001000-00000000/out/m.net"),
        "m",
    )?;
    put(&p.dir.path().join("private.pdf"), "x")?;
    let open = p.open(json!({
        "copy": p.abs(".nexteda/workcopy/w1/a/a.sch"),
        "net": p.abs(".nexteda/runs/acme_check/0000000001000-00000000/out/n.net"),
        "outside": crate::workspace::display_path(&p.dir.path().join("private.pdf")),
        "state": p.abs(".nexteda/state.json"),
        "climb": "../private.pdf",
        "share": r"\\nas\x\y",
    }))?;
    let inputs = &open.receipt.inputs;
    assert_eq!(
        seen(&open),
        ["a/a.sch*", "out/n.net*"],
        "a run file comes alone"
    );
    assert_eq!(inputs[0].workcopy.as_deref(), Some("w1"));
    assert_eq!(inputs[1].run.as_deref(), Some(earlier));
    let skipped: Vec<_> = open.receipt.inputs_skipped.iter().collect();
    assert_eq!(skipped.len(), 2, "{skipped:?}");
    assert!(skipped.iter().any(|s| s.path == "private.pdf"));
    assert!(
        skipped.iter().all(|s| !s.path.contains('/')),
        "no outside paths"
    );
    Ok(())
}

/// The plugin gets a local path for a run link; the receipt keeps the link, so the same call hashes
/// the same wherever the project lies, and says what each linked file held.
#[test]
fn a_run_link_in_the_arguments_is_an_input_and_hashes_the_same_anywhere() -> Result<()> {
    let run = "nexteda://run/acme_check/0000000001000-00000000";
    let link = format!("{run}/out/n%20et.net");
    let open_at = |text: &str| -> Result<Receipt> {
        let p = Project::new(&["a/a.sch"])?;
        let dir = p.runs().join("acme_check/0000000001000-00000000");
        put(&dir.join("out/n et.net"), text)?;
        put(&dir.join("shots/1.png"), "1")?;
        put(&dir.join("shots/deep/2.png"), "2")?;
        put(&dir.join("other.net"), "o")?;
        let arguments = json!({
            "netlists": [link],
            "shots": format!("{run}/shots/"),
            "note": format!("see {link}"),
        });
        Ok(p.open(arguments)?.receipt)
    };
    let (one, two) = (open_at("n")?, open_at("N")?);
    assert_eq!(one.arguments_sha256, two.arguments_sha256);
    assert_eq!(one.arguments.context("arguments")?["netlists"][0], link);
    let input = |path: &str, content: &str| ReceiptInput {
        path: path.into(),
        workcopy: None,
        run: Some(format!("{run}/")),
        named: true,
        sha256: hex_sha256(content.as_bytes()),
        sha256_after: None,
    };
    let shots = [input("shots/1.png", "1"), input("shots/deep/2.png", "2")];
    for (receipt, content) in [(&one.inputs, "n"), (&two.inputs, "N")] {
        assert_eq!(receipt[0], input("out/n et.net", content));
        assert_eq!(receipt[1..], shots);
    }
    assert_eq!(one.inputs_skipped, []);
    Ok(())
}

#[test]
fn a_file_that_changes_while_the_tool_runs_shows_both_contents() -> Result<()> {
    let p = Project::new(&["a/a.sch", "a/b.sch", "a/c.sch"])?;
    // A file system with whole-second times: two writes in one second look the same from outside.
    let second = UNIX_EPOCH + Duration::from_secs(unix_ms() / 1_000);
    let write = |text: &str| -> Result<()> {
        fs::write(p.root.join("a/a.sch"), text)?;
        let file = fs::File::options()
            .write(true)
            .open(p.root.join("a/a.sch"))?;
        Ok(file.set_modified(second)?)
    };
    write("a/a.sch")?;
    let open = p.open(json!({ "project": "a/a.sch" }))?;
    write("A/A.SCH")?;
    fs::remove_file(p.root.join("a/b.sch"))?;
    let receipt = p.close(open, &CallToolResult::default())?;
    let after: Vec<_> = receipt
        .inputs
        .iter()
        .map(|i| i.sha256_after.as_deref())
        .collect();
    let changed = hex_sha256(b"A/A.SCH");
    assert_eq!(after, [Some(changed.as_str()), Some(REMOVED), None]);
    assert_eq!(receipt.inputs[0].sha256, hex_sha256(b"a/a.sch"));
    Ok(())
}

#[test]
fn the_receipt_says_who_ran_what_and_what_came_out() -> Result<()> {
    let p = Project::new(&["a.sch"])?;
    let open = p.open(json!({ "project": "a.sch", "deep": true }))?;
    let uri = open.run().to_owned();
    let mut result = CallToolResult::structured(json!({ "evidence": [
        { "subject": "U1 供电", "verdict": "fail", "dependsOn": ["ref:U1"] },
        { "subject": "效率", "verdict": "unverified" },
        { "subject": "U2 供电", "verdict": "pass" },
        { "reference": "整次检查" },
    ]}));
    result.content = vec![ContentBlock::text("2 checks")];
    let files = RunIndex {
        uri: uri.clone(),
        files: vec![RunArtifact {
            path: "r.json".into(),
            uri: format!("{uri}r.json"),
            size_bytes: 2,
            sha256: hex_sha256(b"{}"),
            mime_type: "application/json",
        }],
        total_bytes: 2,
        rejected_links: vec![],
    };
    p.book.close(
        open,
        CallEnd::Answered {
            result: &result,
            files: Some(&files),
        },
    )?;
    let run = parse_run_uri(&uri)?;
    let (receipt, sha) = p.receipts().load(&run)?.context("receipt")?;
    assert_eq!(receipt.run, uri);
    assert_eq!(receipt.plugin.id, "acme.check");
    assert_eq!(receipt.plugin.version, "1.2.3");
    assert_eq!(receipt.plugin.content_sha256, "ab".repeat(32));
    assert_eq!(
        (receipt.tool.as_str(), receipt.outcome),
        ("check", Outcome::Ok)
    );
    let arguments = json!({ "project": "a.sch", "deep": true });
    assert_eq!(receipt.arguments_sha256, canonical_sha256(&arguments)?);
    assert_eq!(receipt.arguments, Some(arguments));
    assert!(receipt.ended_unix_ms >= receipt.started_unix_ms);
    assert_eq!(receipt.outputs[0].sha256, hex_sha256(b"{}"));
    let against: Vec<_> = receipt
        .reported_failures
        .iter()
        .map(|f| (f.subject.as_str(), f.verdict.as_str()))
        .collect();
    assert_eq!(against, [("U1 供电", "fail"), ("效率", "unverified")]);
    let objects = |n: usize| receipt.reported_failures[n].depends_on.clone();
    assert_eq!(objects(0), Some(vec!["ref:U1".to_owned()]));
    assert_eq!(objects(1), None, "not said, so it may be any");
    let on_disk = p
        .root
        .join(format!(".nexteda/receipts/acme_check/{}.json", run.run_id));
    assert_eq!(sha, hex_sha256(&fs::read(on_disk)?));

    // The index of a run without a directory still opens, with the receipt and the answer in it.
    let read = |uri: &str| -> Result<Value> {
        match p.receipts().read_run(uri)?.context("index")? {
            ResourceContents::TextResourceContents { text, .. } => Ok(serde_json::from_str(&text)?),
            other => panic!("{other:?}"),
        }
    };
    let index = read(&uri)?;
    assert_eq!(index["receipt"], serde_json::to_value(&receipt)?);
    assert_eq!(index["result"]["content"][0]["text"], "2 checks");
    // An answer edited afterwards is not passed off as what the tool said.
    let answer = p.root.join(format!(
        ".nexteda/receipts/acme_check/{}.result.json",
        run.run_id
    ));
    fs::write(answer, r#"{"content":[]}"#)?;
    assert!(read(&uri)?.get("result").is_none());
    assert!(
        p.receipts()
            .read_run("nexteda://run/acme_check/0000000001000-00000000/")?
            .is_none()
    );
    Ok(())
}

#[test]
fn failures_and_oversized_data_are_recorded_as_such() -> Result<()> {
    let p = Project::new(&[])?;
    let said_no = CallToolResult::error(vec![ContentBlock::text("no such board")]);
    let receipt = p.close(p.open(json!({}))?, &said_no)?;
    assert_eq!(receipt.outcome, Outcome::ToolError);
    assert_eq!(receipt.error.as_deref(), Some("no such board"));

    let open = p.open(json!({ "text": "x".repeat(MAX_ARGUMENT_BYTES) }))?;
    let run = parse_run_uri(open.run())?;
    let huge = CallToolResult::success(vec![ContentBlock::text("y".repeat(MAX_RESULT_BYTES))]);
    let receipt = p.close(open, &huge)?;
    assert!(receipt.arguments.is_none() && receipt.arguments_sha256.len() == 64);
    let result = receipt.result.context("result")?;
    assert!(!result.kept && result.size_bytes > MAX_RESULT_BYTES as u64);
    let dir = p.root.join(".nexteda/receipts/acme_check");
    assert!(!dir.join(format!("{}.result.json", run.run_id)).exists());

    for outcome in [Outcome::Cancelled, Outcome::Timeout, Outcome::Failed] {
        let open = p.open(json!({}))?;
        let run = parse_run_uri(open.run())?;
        let error = "why".to_owned();
        p.book.close(open, CallEnd::Unanswered { outcome, error })?;
        let (receipt, _) = p.receipts().load(&run)?.context("receipt")?;
        assert_eq!(
            (receipt.outcome, receipt.error.as_deref()),
            (outcome, Some("why"))
        );
        assert!(receipt.result.is_none());
    }
    Ok(())
}

#[test]
fn a_whole_result_the_tool_does_not_vouch_for_is_noted() {
    let noted = |result: Value| -> Vec<(String, bool)> {
        reported_failures(Some(&result))
            .into_iter()
            .map(|f| (f.verdict, f.depends_on.is_some()))
            .collect()
    };
    for (result, verdict) in [
        (json!({ "verdict": "fail" }), "fail"),
        (json!({ "verdict": "unverified" }), "unverified"),
        (json!({ "evidenceSource": "unverified" }), "unverified"),
        (json!({ "source": "inference" }), "unverified"),
        (
            json!({ "verdict": "pass", "evidenceSource": "unverified" }),
            "unverified",
        ),
    ] {
        assert_eq!(noted(result), [(verdict.to_owned(), false)]);
    }
    for fine in [
        json!({ "verdict": "pass", "evidenceSource": "tool" }),
        json!({ "verdict": "looks good" }),
        json!({ "evidence": [{ "reference": "check" }] }),
        json!("text"),
    ] {
        assert_eq!(noted(fine), []);
    }
    // Entries say more than the summary above them.
    let entry = json!({ "subject": "R1", "verdict": "fail", "dependsOn": ["part:R1"] });
    let one = json!({ "verdict": "fail", "evidence": [entry] });
    assert_eq!(noted(one), [("fail".to_owned(), true)]);
    let many = noted(json!({ "evidence": vec![entry; MAX_REPORTED_FAILURES + 3] }));
    assert_eq!(many.len(), MAX_REPORTED_FAILURES + 1);
    assert_eq!(many.last(), Some(&("fail".to_owned(), false)));
}

#[test]
fn a_folder_over_the_limit_is_left_out_and_said_so() -> Result<()> {
    let p = Project::new(&["a/1", "a/2", "a/3"])?;
    let place = p.book.place(&p.root.join("a")).context("place")?;
    let list = |files, bytes| {
        let mut out = Vec::new();
        list_folder(&p.root.join("a"), &place, &mut (files, bytes), &mut out).map(|()| out.len())
    };
    assert_eq!(list(3, 9)?, 3);
    assert!(list(2, 9).is_err() && list(3, 8).is_err());

    for i in 0..MAX_FOLDER_FILES {
        fs::write(p.root.join(format!("a/f{i}")), "")?;
    }
    let open = p.open(json!({ "project": "a/1" }))?;
    assert_eq!(
        seen(&open),
        ["a/1*"],
        "the named file itself is always there"
    );
    assert_eq!(open.receipt.inputs_skipped[0].path, "a/");
    Ok(())
}

#[test]
fn links_are_not_followed_to_inputs_or_receipts() -> Result<()> {
    let p = Project::new(&["a/a.sch"])?;
    let outside = p.dir.path().join("outside");
    put(&outside.join("secret.txt"), "s")?;
    if !link_dir(&outside, &p.root.join("a/leak"))? {
        eprintln!("skipped: cannot create a directory link here");
        return Ok(());
    }
    let open = p.open(json!({ "project": "a/a.sch", "via": p.abs("a/leak/secret.txt") }))?;
    assert_eq!(seen(&open), ["a/a.sch*"]);
    assert_eq!(open.receipt.inputs_skipped[0].path, "secret.txt");

    fs::create_dir_all(p.root.join(".nexteda"))?;
    assert!(link_dir(&outside, &p.root.join(".nexteda/receipts"))?);
    assert!(p.close(open, &CallToolResult::default()).is_err());
    assert_eq!(
        fs::read_dir(&outside)?.count(),
        1,
        "nothing written outside"
    );
    Ok(())
}

fn link_dir(target: &Path, link: &Path) -> Result<bool> {
    #[cfg(windows)]
    let made = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(crate::workspace::display_path(link).replace('/', "\\"))
        .arg(target)
        .output()?
        .status
        .success();
    #[cfg(not(windows))]
    let made = std::os::unix::fs::symlink(target, link).is_ok();
    Ok(made)
}

/// Whoever can write a file can write a receipt. Without the host's mark it carries nothing.
#[test]
fn nothing_rests_on_a_receipt_the_host_did_not_write() -> Result<()> {
    type Harm = fn(&Project, &RunUri, &Path) -> Result<()>;
    let edit: Harm = |_, _, path| {
        let text = fs::read_to_string(path)?;
        Ok(fs::write(path, text.replace("\"tool_error\"", "\"ok\""))?)
    };
    let write_by_hand: Harm = |p, run, path| {
        let (mut receipt, ..) = p.receipts().read(run)?.context("receipt")?;
        receipt.outcome = Outcome::Ok;
        Ok(fs::write(path, serde_json::to_vec(&receipt)?)?)
    };
    let mark_with_another_key: Harm = |p, run, path| {
        let (mut receipt, ..) = p.receipts().read(run)?.context("receipt")?;
        receipt.outcome = Outcome::Ok;
        let key = SealKey::load_or_create(&p.dir.path().join("another"))?;
        Ok(fs::write(
            path,
            key.seal(KIND, serde_json::to_vec(&receipt)?)?,
        )?)
    };
    let another_run_s: Harm = |p, _, path| {
        let open = p.open(json!({}))?;
        let good = parse_run_uri(open.run())?;
        p.close(open, &CallToolResult::default())?;
        let good = path.with_file_name(format!("{}.json", good.run_id));
        Ok(fs::copy(good, path).map(drop)?)
    };
    let a_marked_log_line: Harm = |p, run, path| {
        let (mut receipt, ..) = p.receipts().read(run)?.context("receipt")?;
        receipt.outcome = Outcome::Ok;
        let marked = p
            .receipts()
            .key
            .seal("evidence", serde_json::to_vec(&receipt)?)?;
        Ok(fs::write(path, marked)?)
    };
    let from_a_newer_host: Harm = |p, run, path| {
        let (mut receipt, ..) = p.receipts().read(run)?.context("receipt")?;
        receipt.schema_version = SCHEMA_VERSION + 1;
        let marked = p.receipts().key.seal(KIND, serde_json::to_vec(&receipt)?)?;
        Ok(fs::write(path, marked)?)
    };
    for (harm, said) in [
        (edit, "changed since"),
        (
            write_by_hand,
            "did not mark receipts yet, or not by NextEDA",
        ),
        (mark_with_another_key, "another key"),
        (another_run_s, "changed since"),
        (a_marked_log_line, "changed since"),
        (from_a_newer_host, "update NextEDA"),
    ] {
        let p = Project::new(&[])?;
        let open = p.open(json!({}))?;
        let uri = open.run().to_owned();
        let run = parse_run_uri(&uri)?;
        let failed = CallToolResult::error(vec![ContentBlock::text("3 violations")]);
        p.close(open, &failed)?;
        let path = receipts_root(&p.runs()).join(format!("acme_check/{}.json", run.run_id));
        harm(&p, &run, &path)?;
        let refused = p.receipts().load(&run).expect_err(said).to_string();
        assert!(
            refused.contains(said) && refused.contains("Run the tool again"),
            "{refused}"
        );
        // It can still be read, with a word on why it does not count.
        let Some(ResourceContents::TextResourceContents { text, .. }) =
            p.receipts().read_run(&uri)?
        else {
            panic!("no index: {said}")
        };
        let index: Value = serde_json::from_str(&text)?;
        assert!(
            index["receiptProblem"]
                .as_str()
                .is_some_and(|w| w.contains(said)),
            "{index}"
        );
    }
    Ok(())
}
