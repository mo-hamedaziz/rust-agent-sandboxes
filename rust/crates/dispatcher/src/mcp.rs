//! The sandbox tools as an MCP server (rmcp, Streamable HTTP, stateless). Each session has its own
//! endpoint, `/v1/sessions/{id}/mcp`; the HTTP layer attaches the session to the request and the
//! handler reads it back from the request parts.

use std::sync::Arc;

use axum::http::request::Parts;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
    ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool as McpTool,
};
use rmcp::service::{RequestContext, RoleServer};
use rmcp::{ErrorData, ServerHandler};
use sandbox_protocol::{Tool, tool_definitions};
use serde_json::Value;

use crate::sessions::Sessions;

/// The session an MCP request is for, attached by the HTTP layer after it checked the owner.
#[derive(Debug, Clone)]
pub struct SessionRef {
    pub id: String,
    pub who: crate::sessions::Principal,
}

#[derive(Clone)]
pub struct SandboxTools {
    sessions: Sessions,
}

impl SandboxTools {
    pub fn new(sessions: Sessions) -> Self {
        Self { sessions }
    }
}

fn session_of(ctx: &RequestContext<RoleServer>) -> Result<SessionRef, ErrorData> {
    ctx.extensions
        .get::<Parts>()
        .and_then(|parts| parts.extensions.get::<SessionRef>())
        .cloned()
        .ok_or_else(|| ErrorData::internal_error("request has no session", None))
}

/// The sandbox tools in MCP form, from the shared definitions.
pub fn mcp_tools() -> Vec<McpTool> {
    tool_definitions()
        .into_iter()
        .map(|def| {
            let schema = match def.input_schema {
                Value::Object(map) => map,
                _ => unreachable!("tool schemas are objects"),
            };
            McpTool::new(def.name, def.description, Arc::new(schema))
        })
        .collect()
}

impl ServerHandler for SandboxTools {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("rust-agent-sandboxes-dispatcher", env!("CARGO_PKG_VERSION")))
            .with_instructions(
                "Tools run in this session's gVisor sandbox, in /workspace. The sandbox has no network access, except the hosts of the egress profile the session was created with (https_proxy is set for every command).",
            )
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _ctx: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(mcp_tools()))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let session = session_of(&ctx)?;
        let args = Value::Object(request.arguments.unwrap_or_default());
        let tool = match Tool::from_name_and_input(&request.name, args) {
            Ok(tool) => tool,
            // Bad arguments are reported to the model as a tool error it can correct.
            Err(e) => {
                return Ok(CallToolResult::error(vec![ContentBlock::text(format!(
                    "invalid call to {}: {e}",
                    request.name
                ))])
                .into());
            }
        };
        let result = self
            .sessions
            .call(&session.id, &session.who, tool)
            .await
            .map_err(|e| ErrorData::invalid_params(e.to_string(), None))?;
        let content = vec![ContentBlock::text(result.content)];
        Ok(if result.is_error {
            CallToolResult::error(content)
        } else {
            CallToolResult::success(content)
        }
        .into())
    }
}
