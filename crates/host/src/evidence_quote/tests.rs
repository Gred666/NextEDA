use super::*;
use crate::receipts::{CallEnd, ReceiptBook};
use crate::runs::{new_run_id, resolve_links, run_index_uri};
use nexteda_evidence::{Identity, Notary};
use nexteda_plugin_sdk::PluginManifest;
use nexteda_plugin_sdk::web::WebRequest;
use rmcp::model::CallToolResult;
use serde_json::json;
use std::fs;
use std::path::PathBuf;

const ROW: &str = "Supply voltage VDD 1.08 3.3 3.6 V";
const OTHER: &str = "bb00000000000000000000000000000000000000000000000000000000000002";

/// A project whose user has one datasheet in the cache.
struct Lab {
    dir: tempfile::TempDir,
    root: PathBuf,
    cache: DatasheetCache,
    receipts: Receipts,
    sheet: Datasheet,
}

impl Lab {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("proj");
        fs::create_dir_all(root.join("docs")).unwrap();
        let root = root.canonicalize().unwrap();
        fs::write(root.join("docs/part.pdf"), "%PDF-1.4 part").unwrap();
        fs::write(root.join("docs/notes.md"), ROW).unwrap();
        let data = dir.path().join("data");
        let own = Identity::load_or_create(&data).unwrap();
        let notary = Notary::new(own, Default::default(), "p");
        let receipts = Receipts::new(root.join(".nexteda/runs"), notary);
        let cache = DatasheetCache::new(&data);
        let sheet = cache.import(&root.join("docs/part.pdf"), None).unwrap();
        Self {
            dir,
            root,
            cache,
            receipts,
            sheet,
        }
    }

    /// A call of anyone's tool that only reads.
    fn read(&self, arguments: Value, answer: Value) -> String {
        self.call(arguments, CallToolResult::structured(answer), |_, _| {})
    }

    /// The same for a file it was given beside other arguments.
    fn read_sheet(&self, answer: Value) -> String {
        self.read(json!({ "file": self.sheet.link }), answer)
    }

    fn call(
        &self,
        arguments: Value,
        answer: CallToolResult,
        change: impl FnOnce(&mut PluginManifest, &mut Vec<WebRequest>),
    ) -> String {
        let mut plugin: PluginManifest = serde_json::from_value(json!({
            "schemaVersion": 1, "id": "someone.reads", "name": "n", "version": "1.0.0",
            "kind": "process", "license": "MIT", "files": [], "contentSha256": "ab".repeat(32),
            "permissions": { "filesystem": "project-readonly", "network": "none" },
            "signature": { "publisher": "someone", "status": "unsigned" }
        }))
        .unwrap();
        let mut web = Vec::new();
        change(&mut plugin, &mut web);
        let runs = self.receipts.runs_root();
        let asked = arguments.as_object().unwrap();
        let links = resolve_links(runs, &self.cache, &mut asked.clone()).unwrap();
        let uri = run_index_uri("someone_reads", &new_run_id().unwrap());
        let book = ReceiptBook::new(&self.root, self.receipts.clone());
        let open = book.open(uri.clone(), &plugin, "read", true, Some(asked), &links);
        let mut open = open.unwrap();
        open.set_web_requests(web);
        let end = CallEnd::Answered {
            result: &answer,
            files: None,
        };
        book.close(open, end).unwrap();
        uri
    }

    fn look_up(&self, quote: Value) -> Result<EvidenceQuote> {
        let input = self.quoting(quote);
        let found = look_up(&[input], &self.cache, &self.receipts)?;
        Ok(found.into_iter().next().expect("one quote"))
    }

    fn quoting(&self, quote: Value) -> EvidenceInput {
        let key = format!("datasheet:{}", self.sheet.sha256);
        input(json!({ "dependsOn": [key], "quotes": [quote] }))
    }
}

fn input(value: Value) -> EvidenceInput {
    let mut all = json!({ "subject": "VDD limit", "verdict": "pass", "source": "datasheet", "reference": "part.pdf p.1" });
    all.as_object_mut()
        .expect("object")
        .extend(value.as_object().expect("object").clone());
    serde_json::from_value(all).expect("evidence")
}

fn page(page: u64, text: &str) -> Value {
    json!({ "pages": [{ "page": page, "textLayer": "ok", "text": text }] })
}

#[track_caller]
fn refused<T>(outcome: Result<T>, says: &str) {
    let Err(err) = outcome else {
        panic!("must be refused with {says:?}")
    };
    let text = format!("{err:#}");
    assert!(text.contains(says), "{text}");
}

#[test]
fn a_quote_says_enough_and_names_one_datasheet() -> Result<()> {
    let (sheet, other) = (
        format!("datasheet:{}", "a".repeat(64)),
        format!("datasheet:{OTHER}"),
    );
    let of = |depends_on: Value, quote: Value| {
        let input = input(json!({ "dependsOn": depends_on, "quotes": [quote] }));
        quoted(&input).map(|q| q.into_iter().map(|(sheet, _)| sheet).collect::<Vec<_>>())
    };
    for (text, says) in [
        ("3.6 V", "too little"),
        ("1.08 3.3 3.6", "too little"),
        ("  V D  ", "too little"),
        (&*"long ".repeat(200), "at most 600"),
        ("Tolerance \u{e001}5 %", "not known"),
    ] {
        refused(of(json!([sheet]), json!({ "text": text })), says);
    }
    let some = "VDD 3.6 V max";
    refused(of(json!([]), json!({ "text": some })), "names 0");
    refused(
        of(json!([sheet, other]), json!({ "text": some })),
        "names 2",
    );
    let nowhere = json!({ "text": some, "page": 0 });
    refused(of(json!([sheet]), nowhere), "from 1");
    let by_name = json!({ "text": some, "datasheet": "part.pdf" });
    refused(of(json!([]), by_name), "64 hex");
    for given in [OTHER.to_owned(), OTHER.to_uppercase(), other.clone()] {
        let quote = json!({ "text": some, "datasheet": given });
        assert_eq!(of(json!([sheet]), quote)?, [OTHER]);
    }
    let lab = Lab::new();
    lab.read_sheet(page(1, ROW));
    let many = vec![lab.quoting(json!({ "text": ROW })); MAX_QUOTES + 1];
    refused(look_up(&many, &lab.cache, &lab.receipts), "at most 100");
    Ok(())
}

#[test]
fn the_words_are_looked_for_in_what_any_tool_read_there() -> Result<()> {
    let lab = Lab::new();
    refused(lab.look_up(json!({ "text": ROW })), &lab.sheet.link);
    let run = lab.read_sheet(page(7, ROW));
    let found = lab.look_up(json!({ "text": "VDD 1.08  3.3 3.6 V" }))?;
    assert_eq!((found.page, &found.run), (Some(7), &run));
    assert_eq!(found.datasheet, lab.sheet.sha256);
    let uri = crate::runs::parse_run_uri(&run)?;
    let receipt = lab.receipts.load(&uri)?.expect("receipt");
    assert_eq!(found.receipt_sha256, receipt.sha256);
    assert_eq!(
        lab.look_up(json!({ "text": ROW, "page": 7 }))?.page,
        Some(7)
    );

    let no = |quote: Value, says: &str| refused(lab.look_up(quote), says);
    no(json!({ "text": ROW, "page": 1 }), "page 1 of datasheet");
    no(
        json!({ "text": "VDD 1.08 3.3 5.5 V" }),
        "no tool here has read",
    );
    no(json!({ "text": "Supply voltage VDD 1.0" }), "longer word");
    lab.read_sheet(page(9, " "));
    no(json!({ "text": ROW, "page": 9 }), "source \"user\"");
    // Another tool may have read more of it.
    let run = lab.read_sheet(page(3, "Tolerance is 5 % over temperature"));
    assert_eq!(lab.look_up(json!({ "text": "Tolerance is 5 %" }))?.run, run);
    Ok(())
}

#[test]
fn a_tool_need_not_know_pages_or_fields() -> Result<()> {
    let lab = Lab::new();
    lab.read_sheet(json!({ "found": [{ "words": ROW }] }));
    let found = lab.look_up(json!({ "text": ROW, "page": 4 }))?;
    assert_eq!(found.page, None, "nobody saw which page");
    let lab = Lab::new();
    let plain = CallToolResult::success(vec![rmcp::model::ContentBlock::text(ROW)]);
    lab.call(json!({ "file": lab.sheet.link }), plain, |_, _| {});
    assert_eq!(lab.look_up(json!({ "text": ROW }))?.page, None);
    // The words may stand beside the fields.
    let lab = Lab::new();
    let mut both = CallToolResult::structured(json!({ "pages": 3 }));
    both.content = vec![rmcp::model::ContentBlock::text(ROW)];
    lab.call(json!({ "file": lab.sheet.link }), both, |_, _| {});
    lab.look_up(json!({ "text": ROW }))?;
    // Where it does tell pages apart, what else it says is not the datasheet's.
    let lab = Lab::new();
    let mut answer = page(1, "Absolute maximum ratings");
    answer["note"] = json!(ROW);
    lab.read_sheet(answer);
    refused(lab.look_up(json!({ "text": ROW })), "no tool here has read");
    Ok(())
}

#[test]
fn a_tool_repeating_what_it_was_told_shows_nothing() -> Result<()> {
    let lab = Lab::new();
    let find = |find: &str, answer: Value| {
        lab.read(json!({ "file": lab.sheet.link, "find": find }), answer)
    };
    let made_up = "VDD max 5.5 V";
    find(
        made_up,
        json!({ "message": format!("No match for: {made_up}") }),
    );
    let quote = json!({ "text": format!("match for: {made_up}") });
    refused(lab.look_up(quote), "itself given to the tool");
    // A word to search by is no such thing, nor is one that a page of its own has.
    let run = find("VDD", json!({ "rows": [ROW] }));
    assert_eq!(lab.look_up(json!({ "text": ROW }))?.run, run);
    let more = "Operating temperature -40 125 C";
    let run = find("Operating temperature", page(2, more));
    assert_eq!(lab.look_up(json!({ "text": more }))?.run, run);
    Ok(())
}

#[test]
fn an_answer_that_may_not_be_the_datasheets_words_shows_nothing() -> Result<()> {
    let unread = "no tool here has read datasheet";
    let link = |lab: &Lab| lab.sheet.link.clone();
    type Call = fn(&Lab, String);
    let cases: [(&str, Call); 9] = [
        ("the caller's words", |lab, link| {
            lab.read(json!({ "file": link, "find": ROW }), page(1, ROW));
        }),
        ("put together from pieces", |lab, link| {
            let find = json!(["Supply voltage VDD", 1.08, "3.3", { "to": "3.6 V" }]);
            lab.read(json!({ "file": link, "find": find }), page(1, ROW));
        }),
        ("a file beside it", |lab, link| {
            let both = json!({ "file": link, "notes": "docs/notes.md" });
            lab.read(both, page(1, ROW));
        }),
        ("a file the host could not note", |lab, link| {
            let outside = lab.dir.path().join("mine.txt");
            fs::write(&outside, ROW).unwrap();
            let outside = outside.to_string_lossy().into_owned();
            lab.read(json!({ "file": link, "also": outside }), page(1, ROW));
        }),
        ("a record nobody signed", |lab, link| {
            let run = lab.read(json!({ "file": link }), page(1, ROW));
            let run = crate::runs::parse_run_uri(&run).unwrap();
            let read = lab.receipts.load(&run).unwrap().unwrap();
            let kept = lab.root.join(".nexteda/receipts/someone_reads");
            let bare = serde_json::to_vec(&read.receipt).unwrap();
            fs::write(kept.join(format!("{}.json", run.run_id)), bare).unwrap();
        }),
        ("another file", |lab, _| {
            lab.read(json!({ "file": "docs/notes.md" }), page(1, ROW));
        }),
        ("a script of the caller's", |lab, link| {
            let answer = CallToolResult::structured(page(1, ROW));
            lab.call(json!({ "file": link }), answer, |plugin, _| {
                plugin.script_tools = vec!["read".into()];
            });
        }),
        ("a call that failed", |lab, link| {
            let answer = CallToolResult::structured_error(page(1, ROW));
            lab.call(json!({ "file": link }), answer, |_, _| {});
        }),
        ("a call that reached the web", |lab, link| {
            let answer = CallToolResult::structured(page(1, ROW));
            lab.call(json!({ "file": link }), answer, |_, web| {
                let page = json!({ "url": "https://example.com/", "sent": true, "durationMs": 1 });
                web.push(serde_json::from_value(page).unwrap());
            });
        }),
    ];
    for (what, call) in cases {
        let lab = Lab::new();
        call(&lab, link(&lab));
        let says = match what {
            "the caller's words" | "put together from pieces" => "itself given to the tool",
            _ => unread,
        };
        let Err(err) = lab.look_up(json!({ "text": ROW })) else {
            panic!("{what} counted");
        };
        assert!(err.to_string().contains(says), "{what}: {err}");
        // Read as it should be, the same words count.
        lab.read_sheet(page(1, ROW));
        lab.look_up(json!({ "text": ROW }))?;
    }
    Ok(())
}

#[test]
fn an_answer_changed_since_shows_nothing() -> Result<()> {
    let lab = Lab::new();
    let run = lab.read_sheet(page(1, "Absolute maximum ratings"));
    let id = run.trim_end_matches('/').rsplit('/').next().unwrap();
    let kept = lab.root.join(".nexteda/receipts/someone_reads");
    let answer = kept.join(format!("{id}.result.json"));
    let text = fs::read_to_string(&answer)?;
    fs::write(&answer, text.replace("Absolute maximum ratings", ROW))?;
    refused(lab.look_up(json!({ "text": ROW })), "no tool here has read");
    // One whose answer cannot be read at all does not keep the others from counting.
    fs::remove_file(&answer)?;
    fs::create_dir(&answer)?;
    // The same file in the project is the same datasheet, once it is in the cache.
    lab.read(json!({ "file": "docs/part.pdf" }), page(1, ROW));
    lab.look_up(json!({ "text": ROW }))?;
    let other = lab.quoting(json!({ "text": ROW, "datasheet": OTHER }));
    refused(
        look_up(&[other], &lab.cache, &lab.receipts),
        "datasheet_import",
    );
    drop(lab.dir);
    Ok(())
}

#[test]
fn a_pass_rests_on_checked_quotes_from_every_datasheet() -> Result<()> {
    refused(backing(&input(json!({}))), "must quote it");
    let lab = Lab::new();
    lab.read_sheet(page(1, ROW));
    let mut one = lab.quoting(json!({ "text": ROW, "page": 1 }));
    refused(backing(&one), "has not been looked up");
    one.found.quotes = look_up(std::slice::from_ref(&one), &lab.cache, &lab.receipts)?;
    let backed = backing(&one)?;
    assert_eq!(backed, one.found.quotes);
    // A check of other words, or of another page, does not count.
    let mut other = one.clone();
    other.quotes[0].text = "VDD 1.08 3.3 5.5 V".into();
    refused(backing(&other), "has not been looked up");
    let mut other = one.clone();
    other.quotes[0].page = Some(2);
    refused(backing(&other), "has not been looked up");
    // Two datasheets, one quoted.
    let mut two = one.clone();
    two.quotes[0].datasheet = Some(lab.sheet.sha256.clone());
    two.depends_on.push(format!("datasheet:{OTHER}"));
    refused(backing(&two), "no quote is from it");
    two.verdict = "unverified".into();
    assert_eq!(backing(&two)?.len(), 1);
    // Bad news needs none; other sources take none.
    assert_eq!(backing(&input(json!({ "verdict": "fail" })))?, []);
    one.source = EvidenceSource::Tool;
    refused(backing(&one), "leave them out");
    Ok(())
}

#[test]
fn a_quoted_datasheet_is_depended_on() {
    let quote = EvidenceQuote {
        datasheet: OTHER.into(),
        url: None,
        page: Some(1),
        text: "VDD".into(),
        run: String::new(),
        receipt_sha256: String::new(),
    };
    let key = format!("datasheet:{OTHER}");
    let own = ["part:U1".to_owned()];
    let twice = [quote.clone(), quote.clone()];
    assert_eq!(with_sheets(&own, &twice), ["part:U1", key.as_str()]);
    assert_eq!(with_sheets(&own, &[]), own);
    assert_eq!(with_sheets(std::slice::from_ref(&key), &[quote]), [key]);
}

#[test]
fn only_well_formed_datasheet_keys_are_looked_for() {
    let upper = format!("datasheet:{}", OTHER.to_uppercase());
    let keys = [
        format!("datasheet:{OTHER}"),
        "part:U1".into(),
        "datasheet:part.pdf".into(),
        upper,
    ];
    let all = [input(json!({ "dependsOn": keys }))];
    assert_eq!(sheets_named(&all), BTreeSet::from([OTHER.to_owned()]));
}
