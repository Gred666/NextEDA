//! With a stand-in for `nexteda-pkg web-call`; what that lets through is tested there, and the two
//! together in `tests/mcp_stdio.rs`.

use super::*;
use crate::plugin_process::{HANDSHAKE_TIMEOUT, PluginProcess, plugin_env};
use rmcp::model::{CallToolRequestParams, RequestMetaObject};
use std::path::Path;
use std::time::Instant;

fn node() -> Option<PathBuf> {
    let out = std::process::Command::new("node")
        .args(["-p", "process.execPath"])
        .output()
        .ok()?;
    Some(PathBuf::from(String::from_utf8(out.stdout).ok()?.trim()))
}

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/web-plugin")
        .join(name)
}

fn through(program: PathBuf, args: Vec<OsString>) -> PluginAsks {
    PluginAsks {
        method: HTTP_METHOD,
        meta_key: NETWORK_META_KEY,
        program,
        args: Box::new(move |_| Ok(Some(args.clone()))),
        bare: false,
        calls: Mutex::default(),
    }
}

fn web(node: &Path) -> Arc<PluginAsks> {
    let args = vec![fixture("helper.mjs").into(), "for-a-call".into()];
    Arc::new(through(node.to_path_buf(), args))
}

fn ask(call: &AskCall, url: &str) -> Option<Value> {
    Some(json!({ "call": call.meta().1["call"], "url": url }))
}

#[tokio::test(flavor = "multi_thread")]
async fn pages_come_only_while_the_call_lasts() {
    let Some(node) = node() else {
        return eprintln!("skipped: no node");
    };
    let web = web(&node);
    let call = web.open(None, None).unwrap().unwrap();
    let page = web.answer(ask(&call, "https://a.example/")).await.unwrap();
    assert_eq!(page["body"], "for-a-call");
    let why = web.answer(ask(&call, "https://a.example/no")).await;
    assert_eq!(why.unwrap_err(), "said no");

    let late = ask(&call, "https://a.example/late");
    let waiting = tokio::spawn({
        let (web, ask) = (web.clone(), ask(&call, "https://a.example/silent"));
        async move { web.answer(ask).await }
    });
    while lock(&call.traffic.done).len() < 3 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let started = Instant::now();
    let (_, requests) = call.finish().await;
    assert!(waiting.await.unwrap().unwrap_err().contains("已经结束"));
    assert!(started.elapsed() < Duration::from_secs(1));
    let seen: Vec<_> = (requests.iter())
        .map(|r| (r["url"].as_str().unwrap(), r["status"].as_u64()))
        .collect();
    // The last was sent, so it is on record even though nobody waited for the answer.
    assert_eq!(
        seen,
        [
            ("https://a.example/", Some(200)),
            ("https://a.example/no", Some(200)),
            ("https://a.example/silent", None)
        ]
    );

    for ask in [late, Some(json!({ "call": "", "url": "x" })), None] {
        web.answer(ask).await.unwrap_err();
    }
    assert!(lock(&web.calls).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_helper_that_is_gone_leaves_nobody_waiting() {
    let Some(node) = node() else {
        return eprintln!("skipped: no node");
    };
    let web = web(&node);
    // After the second the helper still runs and takes what it is asked, but nobody listens to it.
    for end in ["https://a.example/quit", "https://a.example/babble"] {
        let call = web.open(None, None).unwrap().unwrap();
        for _ in 0..2 {
            let answer = tokio::time::timeout(Duration::from_secs(10), web.answer(ask(&call, end)));
            assert!(answer.await.expect(end).unwrap_err().contains("停了"));
        }
    }
    let missing = Arc::new(through("no-such-program".into(), Vec::new()));
    let call = missing.open(None, None).unwrap().unwrap();
    let answer = missing.answer(ask(&call, "https://a.example/")).await;
    assert!(answer.unwrap_err().contains("no-such-program"));
}

/// What starts the connection is told the address of the instrument the call names; a call that
/// names none gets no token, so nothing can be asked for in it.
#[test]
fn only_a_call_that_names_an_instrument_may_speak_with_one() {
    let devices = Arc::new(PluginAsks::devices("nexteda-device".into()));
    let dir = Path::new("run");
    assert!(devices.open(Some(dir), None).unwrap().is_none());
    let named = InstrumentCall {
        device: "tcp:10.0.0.9:5025".to_owned(),
        ..InstrumentCall::default()
    };
    let call = devices.open(Some(dir), Some(&named)).unwrap().unwrap();
    let starts = (vec!["tcp:10.0.0.9:5025".into()], Some(dir.to_path_buf()));
    assert_eq!(call.traffic.starts, starts);
    assert_eq!(call.meta().0, "io.nexteda/device");
}

async fn call(
    plugin: &PluginProcess,
    tool: &'static str,
    args: Value,
    web: Option<&AskCall>,
) -> Value {
    let mut params = CallToolRequestParams::new(tool);
    params.arguments = args.as_object().cloned();
    if let Some(web) = web {
        let mut meta = RequestMetaObject::default();
        let (key, value) = web.meta();
        meta.0.0.insert(key.to_owned(), value);
        params.meta = Some(meta);
    }
    let result = plugin.peer().call_tool(params).await.unwrap();
    serde_json::from_str(&result.content[0].as_text().unwrap().text).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plugin_asks_over_the_connection_it_has() {
    let Some(node) = node() else {
        return eprintln!("skipped: no node");
    };
    let start = async |web: Option<Arc<PluginAsks>>| {
        let env = plugin_env(|key| std::env::var_os(key));
        PluginProcess::start_asking(
            "web",
            &node,
            &[fixture("web.mjs").into()],
            &fixture(""),
            &env,
            HANDSHAKE_TIMEOUT,
            None,
            web.into_iter().collect(),
            #[cfg(windows)]
            None,
        )
        .await
        .unwrap()
    };
    let web = web(&node);
    let plugin = start(Some(web.clone())).await;
    let host = call(&plugin, "host", json!({}), None).await;
    let offered = &host["capabilities"]["experimental"];
    assert_eq!(offered[nexteda_plugin_sdk::web::HTTP_METHOD], json!({}));
    // Later versions of MCP let no server send its client a request.
    assert_eq!(host["protocolVersion"], "2025-11-25");

    let during = web.open(None, None).unwrap().unwrap();
    let urls = json!({ "urls": ["https://a.example/", "https://a.example/no"] });
    let pages = call(&plugin, "pages", urls.clone(), Some(&during)).await;
    assert_eq!(pages[0]["body"], "for-a-call");
    assert_eq!(pages[1]["error"], "said no");
    assert_eq!(during.finish().await.1.len(), 2);
    let late = json!({ "url": "https://a.example/" });
    let late = call(&plugin, "late", late, None).await;
    let why = late["error"].as_str().unwrap();
    assert!(why.contains("只有工具被调用的时候"), "{why}");
    plugin.shutdown().await;

    // A plugin that names no site has nobody to ask.
    let offline = start(None).await;
    let pages = call(&offline, "pages", urls, None).await;
    assert!(pages[0]["error"].is_string(), "{pages}");
    offline.shutdown().await;
}
