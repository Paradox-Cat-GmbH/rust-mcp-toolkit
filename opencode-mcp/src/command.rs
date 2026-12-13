use serde::Deserialize;
use serde_json::{Value, json};
use std::time::Duration;
use tokio::process::Command;

const MAX_ARGUMENTS: usize = 128;
const MAX_ARGUMENT_BYTES: usize = 16 * 1024;

const ROOT_HELP: &str = "OpenCode command tool (read-only native CLI session wrapper)\n\nAllowed arguments:\n  --help\n  session list [--format json] [--max-count POSITIVE_INTEGER]\n  session export ID [--sanitize]\n\n`session list` and `session export` are the only native commands; both are read-only.\n\nWorkers are launched through herdr-mcp, not this server: herdr_command `worktree create` (omit --path) returns the worktree directory and root pane ID; `pane opencode --pane ROOT_PANE_ID --prompt TASK` optionally accepts `--launcher LAUNCHER` (default `opencode`, or `opencode-` plus a nonempty ASCII suffix matching `[A-Za-z0-9_-]+`) and `--agent NAME` (`[A-Za-z0-9_-]+`, including a leading `-`; use `--agent=-NAME`). The options may be combined; without `--agent`, OpenCode uses its default agent. The name restriction is not executable trust: trust the target host pane's PATH executable. The worker starts and returns immediately. Inspect it here with `session list` or `session export`, using cwd set to the returned worktree directory.\n\nEach args item is passed literally to the native `opencode` executable from PATH; no shell is used. The native CLI inherits the server environment and its own default OpenCode service/config context. The deployment must make `opencode` available with the intended environment and backend context.\n\nNative output is returned as a complete bounded command result. Session export is not filtered to a tail. The wrapper never retries a failed or timed-out command.";
const SESSION_HELP: &str = "Allowed session commands:\n  session list [--format json] [--max-count POSITIVE_INTEGER]\n  session export ID [--sanitize]\n\nListing and export use the native OpenCode CLI in its default service context. Export returns the native full export, subject only to the shared bounded command-output response.";
const SESSION_LIST_HELP: &str = "Usage: session list [--format json] [--max-count POSITIVE_INTEGER]\n\nAllowed options (separate full flags only):\n  --format json\n  --max-count POSITIVE_INTEGER\n\nNo list filters, cursors, or implicit options are added.";
const SESSION_EXPORT_HELP: &str = "Usage: session export ID [--sanitize]\n\nID is one nonempty, non-option native session ID. `--sanitize` is the only supported export option. The native full export is returned; this wrapper does not render a filtered tail.";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CommandRequest {
    args: Vec<String>,
    #[serde(default)]
    cwd: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SessionListRequest {
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    format: Option<String>,
    #[serde(default)]
    max_count: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SessionExportRequest {
    id: String,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    sanitize: Option<bool>,
}

pub(super) enum CommandResponse {
    Help(&'static str),
    Executed(cmd_mcp::CmdResult),
}

pub(super) struct OpenCodeCommands {
    timeout: Duration,
}

impl OpenCodeCommands {
    pub(super) fn new(timeout: Duration) -> Self {
        Self { timeout }
    }

    pub(super) fn tool_definition() -> Value {
        json!({
            "name": "opencode_command",
            "description": "Read-only native OpenCode session inspection: --help; session list [--format json] [--max-count N]; session export ID [--sanitize]. Launch workers through herdr-mcp: worktree create (omit --path), then `pane opencode --pane ROOT_PANE_ID --prompt TASK [--launcher LAUNCHER] [--agent NAME]`. Launcher defaults to `opencode` or is `opencode-` plus a nonempty ASCII suffix matching `[A-Za-z0-9_-]+`; this name restriction is not executable trust, so trust the target host pane's PATH executable. NAME matches `[A-Za-z0-9_-]+` (use `--agent=-NAME` for a leading hyphen); omitted NAME uses OpenCode's default agent. Pass the returned directory as cwd; never calculate it. Uses native `opencode` from PATH. Use args=[\"--help\"] for the full workflow.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "args": {
                        "type": "array",
                        "items": {"type": "string", "maxLength": MAX_ARGUMENT_BYTES},
                        "minItems": 1,
                        "maxItems": MAX_ARGUMENTS,
                        "description": "Literal native CLI argv items; no shell evaluation."
                    },
                    "cwd": {
                        "type": "string",
                        "maxLength": MAX_ARGUMENT_BYTES,
                        "description": "Pass the exact worktree directory returned by herdr_command; never calculate it. The wrapper canonicalizes this local directory and sets both child current_dir and PWD to it."
                    }
                },
                "required": ["args"],
                "additionalProperties": false
            }
        })
    }

    pub(super) fn codemode_tool_definitions() -> Vec<Value> {
        vec![
            json!({
                "name": "opencode_session_list",
                "description": "List native OpenCode sessions (read-only). Pass the exact worktree directory returned by herdr-mcp as cwd when inspecting a worker.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "cwd": {
                            "type": "string",
                            "maxLength": MAX_ARGUMENT_BYTES,
                            "description": "Exact worktree directory returned by herdr-mcp; canonicalized and used for child current_dir and PWD."
                        },
                        "format": {
                            "type": "string",
                            "enum": ["json"],
                            "description": "Optional output format (only \"json\" is supported)."
                        },
                        "max_count": {
                            "type": "integer",
                            "minimum": 1,
                            "description": "Optional positive maximum number of sessions to list."
                        }
                    },
                    "additionalProperties": false
                }
            }),
            json!({
                "name": "opencode_session_export",
                "description": "Export a full native OpenCode session by ID (read-only). Returns the native full export within the bounded command response.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "id": {
                            "type": "string",
                            "maxLength": MAX_ARGUMENT_BYTES,
                            "description": "Nonempty, non-option native OpenCode session ID."
                        },
                        "cwd": {
                            "type": "string",
                            "maxLength": MAX_ARGUMENT_BYTES,
                            "description": "Exact worktree directory returned by herdr-mcp; canonicalized and used for child current_dir and PWD."
                        },
                        "sanitize": {
                            "type": "boolean",
                            "description": "Pass --sanitize to the native export command when true."
                        }
                    },
                    "required": ["id"],
                    "additionalProperties": false
                }
            }),
        ]
    }

    pub(super) async fn call_codemode(
        &self,
        tool_name: &str,
        arguments: Value,
    ) -> Result<CommandResponse, String> {
        let (args, cwd) = match tool_name {
            "opencode_session_list" => {
                let request: SessionListRequest = serde_json::from_value(arguments)
                    .map_err(|error| format!("Invalid tool arguments: {error}"))?;
                let mut args = vec!["session".to_owned(), "list".to_owned()];
                if let Some(format) = request.format {
                    args.push("--format".to_owned());
                    args.push(format);
                }
                if let Some(max_count) = request.max_count {
                    args.push("--max-count".to_owned());
                    args.push(max_count.to_string());
                }
                (args, request.cwd)
            }
            "opencode_session_export" => {
                let request: SessionExportRequest = serde_json::from_value(arguments)
                    .map_err(|error| format!("Invalid tool arguments: {error}"))?;
                let mut args = vec!["session".to_owned(), "export".to_owned(), request.id];
                if request.sanitize.unwrap_or(false) {
                    args.push("--sanitize".to_owned());
                }
                (args, request.cwd)
            }
            _ => return Err(format!("Unknown OpenCode tool {tool_name}")),
        };
        let mut payload = serde_json::Map::new();
        payload.insert("args".into(), json!(args));
        if let Some(cwd) = cwd {
            payload.insert("cwd".into(), Value::String(cwd));
        }
        self.call_with_help(Value::Object(payload), false).await
    }

    pub(super) async fn call(&self, arguments: Value) -> Result<CommandResponse, String> {
        self.call_with_help(arguments, true).await
    }

    async fn call_with_help(
        &self,
        arguments: Value,
        allow_help: bool,
    ) -> Result<CommandResponse, String> {
        let request = decode_request(arguments)?;
        if allow_help && let Some(help) = help_page(&request.args) {
            return Ok(CommandResponse::Help(help));
        }
        validate_read_command(&request.args)?;

        let cwd = cmd_mcp::resolve_effective_directory(request.cwd.as_deref())?;
        let mut native = Command::new("opencode");
        native
            .args(&request.args)
            .current_dir(&cwd)
            .env("PWD", cwd.as_os_str());

        let result = cmd_mcp::run_cmd(
            &mut native,
            "opencode_mcp",
            "opencode command",
            self.timeout,
            None,
        )
        .await;
        Ok(CommandResponse::Executed(result))
    }
}

fn decode_request(arguments: Value) -> Result<CommandRequest, String> {
    if !arguments.is_object() {
        return Err("Tool arguments must be an object containing args and optional cwd".into());
    }
    let encoded = serde_json::to_vec(&arguments)
        .map_err(|error| format!("Invalid opencode_command arguments: {error}"))?;
    if encoded.len() > MAX_ARGUMENT_BYTES {
        return Err("Tool arguments exceed 16 KiB".into());
    }

    let request: CommandRequest = serde_json::from_value(arguments)
        .map_err(|error| format!("Invalid opencode_command arguments: {error}"))?;
    if request.args.is_empty() {
        return Err("args must not be empty; use --help to inspect the allowed commands".into());
    }
    if request.args.len() > MAX_ARGUMENTS {
        return Err(format!("args exceeds the {MAX_ARGUMENTS}-argument limit"));
    }
    if request.args.iter().map(String::len).sum::<usize>() > MAX_ARGUMENT_BYTES {
        return Err("args exceeds the 16384-byte limit".into());
    }
    if request.args.iter().any(|argument| argument.contains('\0'))
        || request.cwd.as_deref().is_some_and(|cwd| cwd.contains('\0'))
    {
        return Err("args and cwd must not contain NUL bytes".into());
    }
    if request
        .cwd
        .as_deref()
        .is_some_and(|cwd| cwd.len() > MAX_ARGUMENT_BYTES)
    {
        return Err("cwd exceeds the 16384-byte limit".into());
    }
    Ok(request)
}

fn validate_read_command(args: &[String]) -> Result<(), String> {
    match args.first().map(String::as_str) {
        Some("session") => match args.get(1).map(String::as_str) {
            Some("list") => validate_session_list(&args[2..]),
            Some("export") => validate_session_export(&args[2..]),
            _ => Err("Unsupported session action; use --help for the allowed commands".into()),
        },
        _ => Err("Unsupported OpenCode command; use --help for the allowed commands".into()),
    }
}

fn help_page(args: &[String]) -> Option<&'static str> {
    match args {
        [help] if help == "--help" => Some(ROOT_HELP),
        [session, help] if session == "session" && help == "--help" => Some(SESSION_HELP),
        [session, list, help] if session == "session" && list == "list" && help == "--help" => {
            Some(SESSION_LIST_HELP)
        }
        [session, export, help]
            if session == "session" && export == "export" && help == "--help" =>
        {
            Some(SESSION_EXPORT_HELP)
        }
        _ => None,
    }
}

fn validate_session_list(args: &[String]) -> Result<(), String> {
    let mut format_seen = false;
    let mut max_count_seen = false;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--format" => {
                if format_seen {
                    return Err("--format may be specified only once".into());
                }
                let value = option_value(args, &mut index, "--format")?;
                if value != "json" {
                    return Err("--format accepts only json".into());
                }
                format_seen = true;
            }
            "--max-count" => {
                if max_count_seen {
                    return Err("--max-count may be specified only once".into());
                }
                let value = option_value(args, &mut index, "--max-count")?;
                if value.is_empty()
                    || !value.bytes().all(|byte| byte.is_ascii_digit())
                    || !value.parse::<u64>().is_ok_and(|count| count > 0)
                {
                    return Err("--max-count must be a positive integer".into());
                }
                max_count_seen = true;
            }
            _ => return Err("Unknown option or extra positional argument for session list".into()),
        }
        index += 1;
    }
    Ok(())
}

fn validate_session_export(args: &[String]) -> Result<(), String> {
    let mut session_id = None;
    let mut sanitize_seen = false;
    for argument in args {
        match argument.as_str() {
            "--sanitize" if !sanitize_seen => sanitize_seen = true,
            "--sanitize" => return Err("--sanitize may be specified only once".into()),
            value if value.starts_with('-') => {
                return Err("Unknown option for session export".into());
            }
            value if session_id.is_none() && !value.is_empty() => session_id = Some(value),
            _ => return Err("session export requires exactly one nonempty ID".into()),
        }
    }
    if session_id.is_none() {
        return Err("session export requires exactly one nonempty, non-option ID".into());
    }
    Ok(())
}

fn option_value<'a>(
    args: &'a [String],
    index: &mut usize,
    option: &str,
) -> Result<&'a str, String> {
    let value = args
        .get(*index + 1)
        .filter(|value| !value.is_empty() && !value.starts_with('-'))
        .map(String::as_str)
        .ok_or_else(|| {
            format!("{option} requires a nonempty value that does not start with '-'")
        })?;
    *index += 1;
    Ok(value)
}
