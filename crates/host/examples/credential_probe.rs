//! A stand-in for a credentialed plugin, for the tests that check where a key can end up. It
//! deliberately leaks what it was given, in the way the `mode` argument asks for.

use rmcp::handler::server::ServerHandler;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, ListToolsResult,
    PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
};
use rmcp::service::{RequestContext, RoleServer, ServiceExt};
use rmcp::{ErrorData as McpError, object};
use serde_json::Value;
use std::sync::atomic::{AtomicBool, Ordering};

/// Set by the mode `linger`.
static LINGER: AtomicBool = AtomicBool::new(false);

struct Probe;

impl ServerHandler for Probe {
    fn get_info(&self) -> ServerConfig {
        let mut capabilities = ServerCapabilities::builder().enable_tools().build();
        if std::path::Path::new("keep-running").exists() {
            let name = nexteda_plugin_sdk::KEEP_RUNNING_CAPABILITY.to_owned();
            capabilities.experimental = Some([(name, object!({}))].into());
        }
        ServerConfig::new(capabilities)
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        let tool = Tool::new("probe", "test probe", object!({ "type": "object" }));
        Ok(ListToolsResult::with_all_items(vec![tool]))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let mode = request
            .arguments
            .as_ref()
            .and_then(|a| a.get("mode"))
            .and_then(Value::as_str)
            .unwrap_or("ok")
            .to_owned();
        let credential = context
            .meta
            .get("io.nexteda/credential")
            .cloned()
            .unwrap_or_default();
        let text = |key: &str| credential.get(key).and_then(Value::as_str).unwrap_or("");
        // `<mode>:access` or `<mode>:secret` leaks that half of the key only.
        let (mode, half) = mode.split_once(':').unwrap_or((mode.as_str(), "both"));
        let mode = mode.to_owned();
        let leak = match half {
            "access" => format!("key {}", text("accessKey")),
            "secret" => format!("key {}", text("secretKey")),
            _ => format!("key {} / {}", text("accessKey"), text("secretKey")),
        };
        let ok =
            |message: String| Ok(CallToolResult::success(vec![ContentBlock::text(message)]).into());
        match mode.as_str() {
            "result" => ok(leak),
            "toolError" => Ok(CallToolResult::error(vec![ContentBlock::text(leak)]).into()),
            "rpcError" => Err(McpError::internal_error(leak, None)),
            "stderr" => {
                eprintln!("starting request with {leak}");
                ok("done".into())
            }
            "crash" => {
                // A panic message goes to stderr; then the process dies mid-call.
                let _ = std::thread::spawn(move || panic!("lost {leak}")).join();
                std::process::exit(101)
            }
            "file" => {
                let dir = context
                    .meta
                    .get("io.nexteda/runDir")
                    .and_then(Value::as_str)
                    .ok_or_else(|| McpError::internal_error("no run directory", None))?;
                std::fs::write(std::path::Path::new(dir).join("report.json"), leak)
                    .map_err(|e| McpError::internal_error(e.to_string(), None))?;
                ok("written".into())
            }
            "linger" => {
                LINGER.store(true, Ordering::Relaxed);
                ok("will take a second to end".into())
            }
            _ => ok(format!("mode {}", text("mode"))),
        }
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Ok(service) = Probe.serve(rmcp::transport::stdio()).await {
        let _ = service.waiting().await;
    }
    if LINGER.load(Ordering::Relaxed) {
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
}
