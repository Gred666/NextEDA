//! With a stand-in for `nexteda-pkg web-call`; what that lets through is tested there, and the two
//! together in `tests/mcp_stdio.rs`.

use super::*;
use crate::plugin_process::{HANDSHAKE_TIMEOUT, PluginProcess, plugin_env};
use nexteda_plugin_sdk::web::NETWORK_META_KEY;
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

fn web(node: &Path) -> Arc<PluginWeb> {
    let args = vec![fixture("helper.mjs").into(), "for-a-call".into()];
    Arc::new(PluginWeb::through(node.to_path_buf(), args))
}

fn ask(call: &WebCall, url: &str) -> Option<Value> {
    Some(json!({ "call": call.meta()["call"], "url": url }))
}

#[tokio::test(flavor = "multi_thread")]
async fn pages_come_only_while_the_call_lasts() {
    let Some(node) = node() else {
        return eprintln!("skipped: no node");
    };
    let web = web(&node);
    let call = web.open().unwrap();
    // Told, not left out: the plugin would think that it was sent along.
    let mut extra = ask(&call, "https://a.example/").unwrap();
    extra["headers"] = json!({ "Accept": "text/csv" });
    let why = web.answer(Some(extra)).await.unwrap_err();
    assert!(why.contains("headers"), "{why}");
    let page = web.answer(ask(&call, "https://a.example/")).await.unwrap();
    assert_eq!(page["body"], "for-a-call");
    let why = web.answer(ask(&call, "https://a.example/no")).await;
    assert_eq!(why.unwrap_err(), "said no");

    let late = ask(&call, "https://a.example/late");
    let waiting = tokio::spawn({
        let (web, ask) = (web.clone(), ask(&call, "https://a.example/silent"));
        async move { web.answer(ask).await }
    });
    while lock(&call.traffic.requests).len() < 3 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let started = Instant::now();
    let requests = call.finish().await;
    assert!(waiting.await.unwrap().unwrap_err().contains("已经结束"));
    assert!(started.elapsed() < Duration::from_secs(1));
    let seen: Vec<_> = requests.iter().map(|r| (&*r.url, r.status)).collect();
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
        let call = web.open().unwrap();
        for _ in 0..2 {
            let answer = tokio::time::timeout(Duration::from_secs(10), web.answer(ask(&call, end)));
            assert!(answer.await.expect(end).unwrap_err().contains("停了"));
        }
    }
    let missing = Arc::new(PluginWeb::through("no-such-program".into(), Vec::new()));
    let call = missing.open().unwrap();
    let answer = missing.answer(ask(&call, "https://a.example/")).await;
    assert!(answer.unwrap_err().contains("no-such-program"));
}

async fn call(
    plugin: &PluginProcess,
    tool: &'static str,
    args: Value,
    web: Option<&WebCall>,
) -> Value {
    let mut params = CallToolRequestParams::new(tool);
    params.arguments = args.as_object().cloned();
    if let Some(web) = web {
        let mut meta = RequestMetaObject::default();
        meta.0.0.insert(NETWORK_META_KEY.to_owned(), web.meta());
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
    let start = async |web| {
        let env = plugin_env(|key| std::env::var_os(key));
        PluginProcess::start_redacted(
            "web",
            &node,
            &[fixture("web.mjs").into()],
            &fixture(""),
            &env,
            HANDSHAKE_TIMEOUT,
            None,
            None,
            web,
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

    let during = web.open().unwrap();
    let urls = json!({ "urls": ["https://a.example/", "https://a.example/no"] });
    let pages = call(&plugin, "pages", urls.clone(), Some(&during)).await;
    assert_eq!(pages[0]["body"], "for-a-call");
    assert_eq!(pages[1]["error"], "said no");
    assert_eq!(during.finish().await.len(), 2);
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
