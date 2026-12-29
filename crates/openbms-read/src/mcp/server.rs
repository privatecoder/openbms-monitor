//! The MCP server (rmcp, stdio). Tools only, no resources or prompts; the data guide is in the instructions and the
//! `guide` tool. Expected failures are tool results with `isError` and `{ code, message }`; protocol errors are only for
//! malformed requests. The expert tools are listed only while allowed, and a change of that sends `list_changed`.

use crate::mcp::run::{self, tokio_util_lite::CancelFlag, Env, Gate};
use crate::mcp::tools;
use rmcp::model::{CallToolRequestParams, CallToolResponse, CallToolResult, ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig};
use rmcp::service::RequestContext;
use rmcp::{ErrorData as McpError, RoleServer, ServerHandler};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;

pub const INSTRUCTIONS: &str = "Read-only access to what OpenBMS Monitor stored about Seplos BMS V2.0 battery banks and what the running app shows. \
Call `guide` first; then `list_installations` and pass an installation id to the other tools. Labels are neutral; serial numbers are masked unless the user enabled full serials.";

pub struct Server {
    pub env: Env,
    pub gate: Arc<Gate>,
    /// whether the expert tools were listed last time (0 unknown, 1 no, 2 yes)
    listed_expert: AtomicU8,
}

impl Server {
    pub fn new(env: Env) -> Self {
        Server { env, gate: Arc::new(Gate::default()), listed_expert: AtomicU8::new(0) }
    }

    fn expert_allowed(&self) -> bool {
        self.env.policy().is_ok_and(|p| p.sql_allowed())
    }

    /// The tool list now, as JSON.
    pub fn tool_list(&self) -> Value {
        let expert = self.expert_allowed();
        let list: Vec<Value> = tools::all()
            .iter()
            .filter(|t| expert || !t.expert)
            .map(|t| {
                json!({ "name": t.name, "description": t.description, "inputSchema": tools::input_schema(t), "outputSchema": tools::output_schema(),
                    "annotations": { "readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false } })
            })
            .collect();
        json!({ "tools": list })
    }

    /// `list_changed` when the expert switch (or the scope that allows it) changed since the last listing.
    async fn notice_policy(&self, context: &RequestContext<RoleServer>) {
        let now = if self.expert_allowed() { 2 } else { 1 };
        let before = self.listed_expert.swap(now, Ordering::SeqCst);
        if before != 0 && before != now {
            let _ = context.peer.notify_tool_list_changed().await;
        }
    }
}

/// A tool result: the compact JSON as text and the same object as structured content.
pub fn result(v: &Value, error: bool) -> CallToolResult {
    let text = serde_json::to_string(v).unwrap_or_default();
    serde_json::from_value(json!({ "content": [{ "type": "text", "text": text }], "structuredContent": v, "isError": error })).expect("a valid tool result")
}

impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().enable_tool_list_changed().build())
            .with_server_info(rmcp::model::Implementation::new("openbms-monitor", crate::live::APP_VERSION))
            .with_instructions(INSTRUCTIONS)
    }

    async fn list_tools(&self, request: Option<PaginatedRequestParams>, context: RequestContext<RoleServer>) -> Result<ListToolsResult, McpError> {
        if request.as_ref().is_some_and(|r| r.cursor.is_some()) {
            return Err(McpError::invalid_params("this server returns all tools on one page", None));
        }
        self.notice_policy(&context).await;
        serde_json::from_value(self.tool_list()).map_err(|_| McpError::internal_error("tool list", None))
    }

    async fn call_tool(&self, request: CallToolRequestParams, context: RequestContext<RoleServer>) -> Result<CallToolResponse, McpError> {
        self.notice_policy(&context).await;
        let Some(tool) = tools::find(&request.name) else {
            return Err(McpError::invalid_params("unknown tool", None));
        };
        let args = Value::Object(request.arguments.unwrap_or_default());
        let cancel = CancelFlag::default();
        let ct = context.ct.clone();
        let flag = cancel.clone();
        let watch = tokio::spawn(async move {
            ct.cancelled().await;
            flag.cancel();
        });
        let r = run::call(&self.gate, &self.env, tool, args, cancel).await;
        watch.abort();
        let out = match r {
            Ok(v) => result(&v, false),
            Err(f) => {
                crate::mcp::report(&f);
                result(&tools::error_value(&f), true)
            }
        };
        Ok(out.into())
    }
}
