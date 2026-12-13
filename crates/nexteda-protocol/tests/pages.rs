use base64::{Engine, engine::general_purpose::STANDARD};
use nexteda_protocol::{
    DesktopRequest, GateVerdict, Object, REPORT_RESPONSE_LIMIT, ReportPageRequest,
    ReportPageResult, ReportPublication, ReportSummaryResult, VerificationReport, error_code,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

fn report(reason: &str) -> VerificationReport {
    serde_json::from_value(json!({
        "projectId":"p", "snapshotHash":"s", "revision":"r", "engineVersion":"1",
        "standing":{"kind":"current"}, "packs":{"p":"1"}, "derivers":{},
        "gate":{"verdict":"insufficient", "unwaivedFailures":[], "gatingInsufficient":[],
                "coverageGaps":[{"scope":"report"}], "requiredPacksDisabled":[]},
        "coverage":[{"ref":{"scope":"report"}, "required":true, "status":"blind", "reason":reason}],
        "findings": (["new", "absent"].map(|state| json!({
            "id":state,"packId":"p","ruleId":"r","ruleVersion":"1", "severity":"warning",
            "state":"fail","reason":"test","objects":[],"ruleSources":[],"factSources":[],
            "blocksGate":false,"waivable":false,"baselineState":state
        })))
    }))
    .unwrap()
}

fn request(publication: &ReportPublication, cursor: u32) -> ReportPageRequest {
    let summary = publication.summary();
    ReportPageRequest {
        project_id: summary.project_id.clone(),
        report_id: summary.report_id.clone(),
        cursor,
    }
}

#[test]
fn giant_single_record_round_trips_as_the_exact_published_bytes() {
    let report = report(&"板\"\\".repeat(2_500_000));
    let bytes = serde_json::to_vec(&report).unwrap();
    assert!(bytes.len() > 16 * 1024 * 1024);
    let published = ReportPublication::new(report).unwrap();
    let summary = published.summary();
    assert_eq!(summary.gate.verdict, GateVerdict::Insufficient);
    assert_eq!(
        (
            summary.fail,
            summary.incomplete_coverage,
            summary.gate.coverage_gaps
        ),
        (1, 1, 1)
    );
    let mut wire = json!(ReportSummaryResult::Ready(Box::new(Object(
        summary.clone()
    ))));
    assert_eq!(wire["reportId"], format!("{:x}", Sha256::digest(&bytes)));
    serde_json::from_value::<ReportSummaryResult>(wire.clone()).unwrap();
    wire["gate"]["verdict"] = json!("pass");
    assert!(serde_json::from_value::<ReportSummaryResult>(wire).is_err());
    let mut joined = vec![];
    for i in 0..summary.page_count.get() {
        let page = published.page(request(&published, i)).unwrap();
        let result = json!(page);
        assert_eq!(result["cursor"], i);
        assert_eq!(result["reportId"], json!(summary.report_id));
        let reply = json!({"jsonrpc":"2.0", "id":"请求", "result":result});
        assert!(serde_json::to_vec(&reply).unwrap().len() <= REPORT_RESPONSE_LIMIT);
        joined.extend(
            STANDARD
                .decode(result["dataBase64"].as_str().unwrap())
                .unwrap(),
        );
        serde_json::from_value::<ReportPageResult>(result).unwrap();
    }
    assert_eq!(joined, bytes);
}

#[test]
fn same_snapshot_does_not_let_an_old_cursor_read_replacement_bytes() {
    let old = ReportPublication::new(report(&"a".repeat(800_000))).unwrap();
    let next = ReportPublication::new(report("changed")).unwrap();
    let first = old.page(request(&old, 0)).unwrap();
    assert_eq!(json!(first), json!(old.page(request(&old, 0)).unwrap()));
    let replaced = next.page(request(&old, 1)).unwrap();
    assert_eq!(
        json!(replaced),
        json!({"status":"superseded", "reportId":old.summary().report_id})
    );
    let mut wrong = request(&next, 0);
    wrong.project_id = "other".to_owned().try_into().unwrap();
    assert_eq!(
        next.page(wrong).unwrap_err().code,
        error_code::TARGET_NOT_FOUND
    );
    assert_eq!(
        next.page(request(&next, 1)).unwrap_err().code,
        error_code::INVALID_PARAMS
    );
}

#[test]
fn summary_limits_metadata_even_if_the_report_itself_can_be_split() {
    let mut large = report("short");
    large.revision = "板".repeat(400_000);
    assert_eq!(
        ReportPublication::new(large).err().unwrap().code,
        error_code::EXECUTION_FAILED
    );
}

#[test]
fn paging_methods_have_distinct_strict_parameters() {
    let call = |method: &str, params: Value| {
        serde_json::from_value::<DesktopRequest>(
            json!({"jsonrpc":"2.0", "id":"i", "method":method, "params":params}),
        )
    };
    let id = "f".repeat(64);
    let mut page = json!({"projectId":"p","reportId":id,"cursor":0});
    call("verification/report/summary", json!({"projectId":"p"})).unwrap();
    call("verification/report/page", page.clone()).unwrap();
    assert!(call("verification/report", page.clone()).is_err());
    for cursor in [json!(-1), json!(1.5), Value::Null] {
        page["cursor"] = cursor;
        assert!(call("verification/report/page", page.clone()).is_err());
    }
    page["cursor"] = json!(0);
    page["reportId"] = json!("s");
    assert!(call("verification/report/page", page).is_err());
    for data in ["", "?!", "YQ"] {
        let reply = json!({"status":"page", "reportId":id, "cursor":0, "dataBase64":data});
        assert!(serde_json::from_value::<ReportPageResult>(reply).is_err());
    }
}
