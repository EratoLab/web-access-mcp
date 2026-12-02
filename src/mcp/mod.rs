//! MCP (Model Context Protocol) server implementation for browser automation
//!
//! This module provides rmcp-compatible tools by wrapping the existing tool implementations.

mod browser_proxy;
pub mod handler;
mod outbound;
#[cfg(all(test, feature = "mcp-server"))]
mod policy_integration;
mod retrieve_file;
pub use handler::BrowserServer;
pub use outbound::OutboundPolicy;

use crate::tools::{self, Tool, ToolContext, ToolResult as InternalToolResult};
use rmcp::{
    ErrorData as McpError,
    handler::server::wrapper::Parameters,
    model::{CallToolResult, Content},
    tool, tool_router,
};

/// Convert internal ToolResult to MCP CallToolResult
fn convert_result(result: InternalToolResult) -> Result<CallToolResult, McpError> {
    if result.success {
        let text = if let Some(data) = result.data {
            serde_json::to_string_pretty(&data).unwrap_or_else(|_| data.to_string())
        } else {
            "Success".to_string()
        };
        Ok(CallToolResult::success(vec![Content::text(text)]))
    } else {
        let error_msg = result.error.unwrap_or_else(|| "Unknown error".to_string());
        Err(McpError::internal_error(error_msg, None))
    }
}

#[tool_router]
impl BrowserServer {
    #[tool(
        description = "Navigate to a URL and get the page content as markdown. This combines navigation and markdown extraction in a single tool."
    )]
    fn browser_get_page_as_markdown(
        &self,
        Parameters(mut params): Parameters<tools::get_page_as_markdown::GetPageAsMarkdownParams>,
    ) -> Result<CallToolResult, McpError> {
        let url = url::Url::parse(&tools::utils::normalize_url(&params.url))
            .map_err(|_| McpError::invalid_params("Invalid destination URL", None))?;
        outbound::validate_url(&url).map_err(|e| McpError::invalid_params(e.to_string(), None))?;
        self.policy
            .resolve_url(&url)
            .map_err(|e| McpError::invalid_params(e.to_string(), None))?;
        params.url = url.into();
        let result = self
            .with_session(|session| {
                let mut context = ToolContext::new(session);
                tools::get_page_as_markdown::GetPageAsMarkdownTool
                    .execute_typed(params, &mut context)
                    .map_err(|e| e.to_string())
            })
            .map_err(|e| McpError::internal_error(e, None))?;
        convert_result(result)
    }
}
