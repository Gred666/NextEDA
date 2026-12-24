use super::*;

const SHEET: &str = "aa00000000000000000000000000000000000000000000000000000000000001";
const OTHER: &str = "bb00000000000000000000000000000000000000000000000000000000000002";

fn input(value: Value) -> EvidenceInput {
    let mut all = json!({ "subject": "VDD limit", "verdict": "pass", "source": "datasheet", "reference": "part.pdf p.1" });
    all.as_object_mut()
        .expect("object")
        .extend(value.as_object().expect("object").clone());
    serde_json::from_value(all).expect("evidence")
}

fn quoting(text: &str) -> EvidenceInput {
    input(
        json!({ "dependsOn": [format!("datasheet:{SHEET}")], "quotes": [{ "page": 1, "text": text }] }),
    )
}

fn read(answer: Value) -> BTreeMap<String, ReadPages> {
    let pages = ReadPages {
        url: Some("https://example.com/part.pdf".into()),
        run: "nexteda://run/nexteda_datasheet_extract/1765843200000-1a2b3c4d/".into(),
        receipt_sha256: "cc".repeat(32),
        answer,
    };
    BTreeMap::from([(SHEET.to_owned(), pages)])
}

fn page(layer: &str, text: &str) -> Value {
    json!({ "sha256": SHEET, "pages": [{ "page": 1, "textLayer": layer, "truncated": false, "text": text }] })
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
    let wanted = pages_to_read(&[quoting("VDD 1.08 3.3 3.6 V")])?;
    assert_eq!(
        wanted,
        BTreeMap::from([(SHEET.to_owned(), BTreeSet::from([1]))])
    );
    for (text, says) in [
        ("3.6 V", "too little"),
        ("1.08 3.3 3.6", "too little"),
        ("  V D  ", "too little"),
        (&"long ".repeat(200), "at most 600"),
    ] {
        refused(pages_to_read(&[quoting(text)]), says);
    }
    let of = |depends_on: Value, quote: Value| {
        let mut quote = quote;
        quote["text"] = json!("VDD 3.6 V max");
        pages_to_read(&[input(json!({ "dependsOn": depends_on, "quotes": [quote] }))])
    };
    let (sheet, other) = (format!("datasheet:{SHEET}"), format!("datasheet:{OTHER}"));
    refused(of(json!([]), json!({ "page": 1 })), "names 0");
    refused(of(json!([sheet, other]), json!({ "page": 1 })), "names 2");
    refused(of(json!([sheet]), json!({ "page": 0 })), "from 1");
    refused(
        of(json!([]), json!({ "page": 1, "datasheet": "part.pdf" })),
        "64 hex",
    );
    for given in [OTHER.to_owned(), OTHER.to_uppercase(), other.clone()] {
        let wanted = of(json!([sheet]), json!({ "page": 7, "datasheet": given }))?;
        assert_eq!(
            wanted,
            BTreeMap::from([(OTHER.to_owned(), BTreeSet::from([7]))])
        );
    }
    let many: Vec<EvidenceInput> = (0..101).map(|_| quoting("VDD 3.6 V max")).collect();
    refused(pages_to_read(&many), "at most 100");
    Ok(())
}

#[test]
fn the_words_must_be_on_that_page() -> Result<()> {
    let text = "Supply voltage VDD 1.08 3.3 3.6 V";
    let ask = [quoting("VDD 1.08 3.3 3.6 V")];
    let checked = check(&ask, &read(page("ok", text)))?;
    let url = checked[0].url.as_deref();
    assert_eq!(
        (checked[0].page, url),
        (1, Some("https://example.com/part.pdf"))
    );
    assert_eq!(checked[0].datasheet, SHEET);
    refused(
        check(&ask, &read(page("ok", "VDD 1.08 3.3 5.5 V"))),
        "does not say",
    );
    refused(
        check(&[quoting("VDD 1.08 3.3 3.")], &read(page("ok", text))),
        "longer word",
    );
    refused(check(&ask, &read(page("none", ""))), "\"user\"");
    // A page with a few unreadable characters still has the words that came through.
    let broken = "Supply voltage VDD 1.08 3.3 3.6 V\nTolerance \u{e001}5 %";
    assert_eq!(check(&ask, &read(page("garbled", broken)))?.len(), 1);
    let tolerance = [quoting("Tolerance ±5 %")];
    refused(
        check(&tolerance, &read(page("garbled", broken))),
        "do not come through",
    );
    refused(
        check(
            &[quoting("Tolerance \u{e001}5 %")],
            &read(page("garbled", broken)),
        ),
        "not known",
    );
    let mut elsewhere = page("ok", text);
    elsewhere["pages"][0]["page"] = json!(2);
    refused(check(&ask, &read(elsewhere)), "no readable page 1");
    let mut replaced = page("ok", text);
    replaced["sha256"] = json!(OTHER);
    refused(check(&ask, &read(replaced)), "another file");
    refused(check(&ask, &read(json!(null))), "another file");
    refused(check(&ask, &BTreeMap::new()), "was not read");
    Ok(())
}

#[test]
fn a_pass_rests_on_checked_quotes_from_every_datasheet() -> Result<()> {
    refused(backing(&input(json!({}))), "must quote it");
    let mut one = quoting("VDD 1.08 3.3 3.6 V");
    refused(backing(&one), "has not been looked up");
    let text = page("ok", "Supply voltage VDD 1.08 3.3 3.6 V");
    one.found.quotes = check(std::slice::from_ref(&one), &read(text))?;
    let backed = backing(&one)?;
    assert_eq!(backed, one.found.quotes);
    // A check of other words, or of another page, does not count.
    let mut other = one.clone();
    other.quotes[0].text = "VDD 1.08 3.3 5.5 V".into();
    refused(backing(&other), "has not been looked up");
    let mut other = one.clone();
    other.quotes[0].page = 2;
    refused(backing(&other), "has not been looked up");
    // Two datasheets, one quoted.
    let mut two = one.clone();
    two.quotes[0].datasheet = Some(SHEET.into());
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
        datasheet: SHEET.into(),
        url: None,
        page: 1,
        text: "VDD".into(),
        run: String::new(),
        receipt_sha256: String::new(),
    };
    let key = format!("datasheet:{SHEET}");
    let own = ["part:U1".to_owned()];
    let twice = [quote.clone(), quote.clone()];
    assert_eq!(with_sheets(&own, &twice), ["part:U1", key.as_str()]);
    assert_eq!(with_sheets(&own, &[]), own);
    assert_eq!(with_sheets(std::slice::from_ref(&key), &[quote]), [key]);
}

#[test]
fn a_datasheet_is_read_from_the_cache_only() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let cache = DatasheetCache::new(dir.path());
    refused(
        sheets_to_read(&[quoting("VDD 1.08 3.3 3.6 V")], &cache),
        "datasheet_import",
    );
    let pdf = dir.path().join("part.pdf");
    std::fs::write(&pdf, "%PDF-1.4 part")?;
    let kept = cache.import(&pdf, None)?;
    let mut ask = quoting("VDD 1.08 3.3 3.6 V");
    ask.quotes[0].datasheet = Some(kept.sha256.clone());
    let sheets = sheets_to_read(&[ask], &cache)?;
    assert_eq!((sheets.len(), &sheets[0].path), (1, &kept.path));
    assert_eq!(sheets[0].pages, BTreeSet::from([1]));
    Ok(())
}

#[test]
fn only_well_formed_datasheet_keys_are_looked_for() {
    let upper = format!("datasheet:{}", SHEET.to_uppercase());
    let keys = [
        format!("datasheet:{SHEET}"),
        "part:U1".into(),
        "datasheet:part.pdf".into(),
        upper,
    ];
    let all = [input(json!({ "dependsOn": keys }))];
    assert_eq!(sheets_named(&all), BTreeSet::from([SHEET.to_owned()]));
}
