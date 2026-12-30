//! A plugin for the tests of how the host runs one. With `keep-running` in its folder it asks not
//! to be stopped when idle; after the mode `linger` it takes a second to end.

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
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let arguments = request.arguments.unwrap_or_default();
        if arguments.get("mode").and_then(Value::as_str) == Some("linger") {
            LINGER.store(true, Ordering::Relaxed);
        }
        Ok(CallToolResult::success(vec![ContentBlock::text("done")]).into())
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
