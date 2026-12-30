use rmcp::{
    ErrorData, ServerHandler,
    model::{
        CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, ErrorCode,
        Implementation, ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig,
        Tool,
    },
    service::{RequestContext, RoleServer},
};
use serde_json::{Map, Value, json};
use std::time::Duration;
use tokio::process::Command;

use crate::{
    cli::CreateArgs,
    native::{
        Request, default_worktree_create_args, default_worktree_destination, prepare_request,
        validate_arguments, worktree_list_args,
    },
};

const TOOL_DESCRIPTION: &str = concat!(
    "Run only `workspace list`; `worktree list/create/open/remove`; `pane list/split/close`; and `pane opencode`. ",
    "Start with `args=[\"--help\"]`; nested help is offline. ",
    "Mutations require startup `--write`; targets require explicit workspace/cwd/pane IDs. ",
    "No force removal, `agent start`, or raw pane input. Omit `worktree create --path` for the managed sibling `.worktrees` layout. ",
    "Creation opens the root pane; no extra split is needed. Use returned cwd/IDs. ",
    "Flow: `worktree create`, then `pane opencode --pane ROOT_PANE_ID [--launcher LAUNCHER] [--agent NAME] --prompt TASK` runs `LAUNCHER mini [--agent NAME] --prompt TASK ; LAUNCHER -c`; inspect via opencode-mcp `session list/export`. ",
    "LAUNCHER defaults to `opencode`; otherwise it is `opencode-` plus nonempty ASCII `[A-Za-z0-9_-]+`. ",
    "The name rule is not executable trust; trust the target host pane's `PATH` executable."
);
const ARGS_DESCRIPTION: &str = concat!(
    "Pass one native command as `args: string[]`. `args=[\"--help\"]` returns static offline help without invoking Herdr. ",
    "Only `workspace list`, `worktree list/create/open/remove`, `pane list/split/close`, and `pane opencode` are supported. ",
    "Worktree list/create/open require exactly one `--workspace ID` or absolute `--cwd PATH`; ",
    "open requires exactly one absolute `--path PATH` or `--branch NAME`; create requires `--branch` ",
    "unless an absolute `--path` override is supplied. Remove targets a child `--workspace ID` and has no force mode. ",
    "Pane list requires `--workspace ID`; split requires `--pane ID --direction right|down` and may take finite ",
    "`--ratio RATIO` strictly between zero and one, absolute `--cwd PATH`, and mutually exclusive `--focus` / `--no-focus`; ",
    "close takes positional `PANE_ID`. `pane opencode` requires exactly one `--pane ID` and `--prompt TASK`; optional `--launcher LAUNCHER` accepts exact `opencode` (default) or `opencode-` followed by nonempty ASCII `[A-Za-z0-9_-]+`, and optional `--agent NAME` is nonempty ASCII `[A-Za-z0-9_-]+`. ",
    "The name check does not establish executable trust; trust the target host pane's `PATH` executable. ",
    "A leading-hyphen agent is accepted as `--agent=-NAME` or `--agent -NAME`. It emits `LAUNCHER mini [--agent NAME] --prompt POSIX_QUOTED_TASK ; LAUNCHER -c`; the selected launcher is used for both commands, only the first command receives the optional agent, and the default agent is used when `--agent` is omitted. Prompts are one nonempty line without backslashes. ",
    "The POSIX single-quote form is verified with `/bin/sh`; fish compatibility is not claimed. ",
    "Native Herdr rejects lines longer than the terminal line-input limit (about 1 KB on macOS), so keep TASK a short brief. ",
    "Lists are read-only; mutations require startup `--write`. ",
    "When `--path` is omitted, create selects the managed sibling `.worktrees` layout; use returned ",
    "directory/workspace/root-pane IDs rather than calculating a path. Create already opens the root pane; do not split again. ",
    "Unsupported operations and implicit targets are rejected."
);

#[derive(Clone)]
pub struct HerdrServer {
    write_enabled: bool,
    session: Option<String>,
    timeout: Duration,
    tool_mode: cmd_mcp::ToolMode,
    tools: Vec<Tool>,
}

enum CreateError {
    Native(cmd_mcp::CmdResult),
    Validation(String),
}

impl HerdrServer {
    pub fn new(write_enabled: bool, session: Option<String>, timeout: Duration) -> Self {
        Self::new_with_mode(write_enabled, session, timeout, cmd_mcp::ToolMode::Direct)
    }

    pub fn new_with_mode(
        write_enabled: bool,
        session: Option<String>,
        timeout: Duration,
        tool_mode: cmd_mcp::ToolMode,
    ) -> Self {
        let tools = match tool_mode {
            cmd_mcp::ToolMode::Direct => vec![
                serde_json::from_value(json!({
                    "name": "herdr_command",
                    "description": TOOL_DESCRIPTION,
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "args": {
                                "type": "array",
                                "description": ARGS_DESCRIPTION,
                                "items": {"type": "string"}
                            }
                        },
                        "required": ["args"],
                        "additionalProperties": false
                    }
                }))
                .expect("static Herdr MCP tool schema is valid"),
            ],
            cmd_mcp::ToolMode::Codemode => crate::codemode::tool_definitions(write_enabled),
        };
        Self {
            write_enabled,
            session,
            timeout,
            tool_mode,
            tools,
        }
    }

    async fn call(&self, args: Vec<String>, allow_help: bool) -> CallToolResult {
        if let Err(error) = validate_arguments(&args) {
            return self.error(error);
        }
        let output = match prepare_request(&args, self.write_enabled) {
            Ok(Request::Help(help)) if allow_help => return tool_success(self.help(help)),
            Ok(Request::Help(_)) => {
                return self.error(
                    "Invalid argument: help flags are not allowed as typed parameter values".into(),
                );
            }
            Ok(Request::Execute(args)) => self.run_native(&args).await,
            Ok(Request::CreateDefaultWorktree(args)) => {
                match self.create_default_worktree(args).await {
                    Ok(output) => output,
                    Err(CreateError::Native(output)) => return self.result(output, true),
                    Err(CreateError::Validation(error)) => return self.error(error),
                }
            }
            Err(error) => return self.error(error),
        };
        let failed = !output.is_success();
        self.result(output, failed)
    }

    fn result(&self, output: cmd_mcp::CmdResult, failed: bool) -> CallToolResult {
        let output =
            cmd_mcp::bound_mcp_execution_for_mode(output, self.tool_mode, cmd_mcp::MCP_TEXT_LIMIT);
        let failed = failed || !output.is_success();
        let text = cmd_mcp::serialize_execution_for_mode(output, self.tool_mode);
        if failed {
            tool_error(text)
        } else {
            tool_success(text)
        }
    }

    fn error(&self, error: String) -> CallToolResult {
        if self.tool_mode == cmd_mcp::ToolMode::Direct {
            tool_error(error)
        } else {
            self.result(cmd_mcp::CmdResult::err(error), true)
        }
    }

    fn help(&self, help: String) -> String {
        if self.tool_mode == cmd_mcp::ToolMode::Direct {
            help
        } else {
            cmd_mcp::serialize_execution_for_mode(
                cmd_mcp::CmdResult {
                    output: vec![help],
                    ..Default::default()
                },
                self.tool_mode,
            )
        }
    }

    fn native_command(&self, args: &[String]) -> Command {
        let mut native = Command::new("herdr");
        if let Some(session) = &self.session {
            native.arg("--session").arg(session);
        }
        native.args(args);
        native
    }

    async fn run_native(&self, args: &[String]) -> cmd_mcp::CmdResult {
        let mut native = self.native_command(args);
        cmd_mcp::run_cmd(&mut native, "herdr_mcp", "herdr", self.timeout, None).await
    }

    fn find_tool(&self, name: &str) -> Option<&Tool> {
        self.tools.iter().find(|tool| tool.name.as_ref() == name)
    }

    async fn create_default_worktree(
        &self,
        create: CreateArgs,
    ) -> Result<cmd_mcp::CmdResult, CreateError> {
        let query = worktree_list_args(&create.context);
        let output = self.run_native(&query).await;
        if !output.is_success() || output.exit_code != Some(0) {
            return Err(CreateError::Native(output));
        }

        let branch = create
            .branch
            .as_deref()
            .expect("default worktree destinations require a validated branch");
        let (repo_root, path) = default_worktree_destination(&output.output.concat(), branch)
            .map_err(CreateError::Validation)?;
        let args = default_worktree_create_args(&create, &repo_root, &path);
        Ok(self.run_native(&args).await)
    }
}

impl ServerHandler for HerdrServer {
    fn get_info(&self) -> ServerConfig {
        let capabilities = ServerCapabilities::builder().enable_tools().build();
        let mut server_info = Implementation::from_build_env();
        server_info.name = "herdr-mcp".into();
        server_info.version = env!("CARGO_PKG_VERSION").into();
        ServerConfig::new(capabilities).with_server_info(server_info)
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        self.find_tool(name).cloned()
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
        if self.find_tool(&name).is_none() {
            return Err(ErrorData::new(
                ErrorCode(-32601),
                format!("Unknown Herdr tool {name}"),
                None,
            ));
        }
        let arguments = request.arguments.unwrap_or_default();
        let (args, allow_help) = match self.tool_mode {
            cmd_mcp::ToolMode::Direct => (parse_tool_arguments(arguments), true),
            cmd_mcp::ToolMode::Codemode => (crate::codemode::to_argv(&name, arguments), false),
        };
        let args = args.map_err(|error| ErrorData::invalid_params(error, None))?;
        Ok(self.call(args, allow_help).await.into())
    }
}

fn tool_success(text: impl Into<String>) -> CallToolResult {
    CallToolResult::success(vec![ContentBlock::text(text)])
}

fn tool_error(text: impl Into<String>) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(text)])
}

fn parse_tool_arguments(arguments: Map<String, Value>) -> Result<Vec<String>, String> {
    if arguments.len() != 1 || !arguments.contains_key("args") {
        return Err("Tool arguments must contain only args: string[]".into());
    }
    arguments["args"]
        .as_array()
        .ok_or_else(|| "args must be an array of strings".to_owned())?
        .iter()
        .map(|value| {
            value
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| "each args item must be a string".to_owned())
        })
        .collect()
}
