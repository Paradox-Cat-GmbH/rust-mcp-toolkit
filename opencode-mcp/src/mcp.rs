//! RMCP stdio adapter for the native OpenCode CLI wrapper.

use crate::command::{CommandResponse, OpenCodeCommands};
use anyhow::Context;
use rmcp::{
    ErrorData, ServerHandler, ServiceExt,
    model::{
        CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, ErrorCode,
        Implementation, ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig,
        Tool,
    },
    service::{RequestContext, RoleServer},
    transport::stdio,
};
use serde_json::json;
use std::time::Duration;

pub(super) async fn serve(timeout: Duration, tool_mode: cmd_mcp::ToolMode) -> anyhow::Result<()> {
    McpServer::new(timeout, tool_mode)?
        .serve(stdio())
        .await?
        .waiting()
        .await?;
    Ok(())
}

struct McpServer {
    commands: OpenCodeCommands,
    tools: Vec<Tool>,
    tool_mode: cmd_mcp::ToolMode,
}

impl McpServer {
    fn new(timeout: Duration, tool_mode: cmd_mcp::ToolMode) -> anyhow::Result<Self> {
        let raw_tools = match tool_mode {
            cmd_mcp::ToolMode::Direct => vec![OpenCodeCommands::tool_definition()],
            cmd_mcp::ToolMode::Codemode => OpenCodeCommands::codemode_tool_definitions(),
        };
        let tools = raw_tools
            .into_iter()
            .map(|value| serde_json::from_value(value).context("Invalid OpenCode MCP tool schema"))
            .collect::<anyhow::Result<Vec<Tool>>>()?;
        Ok(Self {
            commands: OpenCodeCommands::new(timeout),
            tools,
            tool_mode,
        })
    }
}

impl ServerHandler for McpServer {
    fn get_info(&self) -> ServerConfig {
        let capabilities = ServerCapabilities::builder().enable_tools().build();
        let mut server_info = Implementation::from_build_env();
        server_info.name = "opencode-mcp".into();
        server_info.version = env!("CARGO_PKG_VERSION").into();

        ServerConfig::new(capabilities).with_server_info(server_info)
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        self.tools
            .iter()
            .find(|tool| tool.name.as_ref() == name)
            .cloned()
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(self.tools.clone()))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let name = request.name.into_owned();
        if !self.tools.iter().any(|tool| tool.name.as_ref() == name) {
            return Err(ErrorData::new(
                ErrorCode(-32601),
                format!("Unknown OpenCode tool {name}"),
                None,
            ));
        }
        let arguments = match request.arguments {
            Some(arguments) => serde_json::to_value(arguments).map_err(|error| {
                ErrorData::invalid_params(format!("Invalid tool arguments: {error}"), None)
            })?,
            None => json!({}),
        };
        if !arguments.is_object() {
            return Err(ErrorData::invalid_params(
                "Tool arguments must be a JSON object",
                None,
            ));
        }

        let response = match self.tool_mode {
            cmd_mcp::ToolMode::Direct => self.commands.call(arguments).await,
            cmd_mcp::ToolMode::Codemode => self.commands.call_codemode(&name, arguments).await,
        };
        let result = match response {
            Ok(CommandResponse::Help(help)) => {
                tool_success(if self.tool_mode == cmd_mcp::ToolMode::Direct {
                    help.to_owned()
                } else {
                    cmd_mcp::serialize_execution_for_mode(
                        cmd_mcp::CmdResult {
                            output: vec![help.to_owned()],
                            ..Default::default()
                        },
                        self.tool_mode,
                    )
                })
            }
            Ok(CommandResponse::Executed(output)) => {
                let success = output.is_success();
                let text = cmd_mcp::serialize_execution_for_mode(output, self.tool_mode);
                if success {
                    tool_success(text)
                } else {
                    tool_error(text)
                }
            }
            Err(error) => tool_error(if self.tool_mode == cmd_mcp::ToolMode::Direct {
                error
            } else {
                cmd_mcp::serialize_execution_for_mode(
                    cmd_mcp::CmdResult::err(error),
                    self.tool_mode,
                )
            }),
        };
        Ok(result.into())
    }
}

fn tool_success(text: impl Into<String>) -> CallToolResult {
    CallToolResult::success(vec![ContentBlock::text(text)])
}

fn tool_error(text: impl Into<String>) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(text)])
}
