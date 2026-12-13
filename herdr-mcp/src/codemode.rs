use rmcp::model::Tool;
use serde_json::{Map, Value, json};

fn build_tool(value: Value) -> Tool {
    serde_json::from_value(value).expect("static Herdr codemode tool schema is valid")
}

fn read_only_tools() -> Vec<Tool> {
    vec![
        build_tool(json!({
            "name": "herdr_workspace_list",
            "description": "List Herdr workspaces (read-only).",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        })),
        build_tool(json!({
            "name": "herdr_worktree_list",
            "description": "List worktrees in an explicit workspace or absolute host directory (read-only). Supply exactly one of workspace or cwd.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "workspace": {
                        "type": "string",
                        "description": "Explicit workspace ID (mutually exclusive with cwd)."
                    },
                    "cwd": {
                        "type": "string",
                        "description": "Absolute host path (mutually exclusive with workspace)."
                    }
                },
                "additionalProperties": false
            }
        })),
        build_tool(json!({
            "name": "herdr_pane_list",
            "description": "List panes in an explicit Herdr workspace (read-only).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "workspace": {
                        "type": "string",
                        "description": "Explicit workspace ID."
                    }
                },
                "required": ["workspace"],
                "additionalProperties": false
            }
        })),
    ]
}

fn worktree_write_tools() -> [Tool; 3] {
    [
        build_tool(json!({
            "name": "herdr_worktree_create",
            "description": "Create a worktree in an explicit workspace or cwd. Omit path for the managed sibling .worktrees layout (requires branch); creation opens the root pane so no extra split is needed.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "workspace": { "type": "string", "description": "Explicit workspace ID (mutually exclusive with cwd)." },
                    "cwd": { "type": "string", "description": "Absolute host path (mutually exclusive with workspace)." },
                    "branch": { "type": "string", "description": "Branch name (required when path is omitted)." },
                    "base": { "type": "string", "description": "Optional base Git ref." },
                    "path": { "type": "string", "description": "Optional absolute host path override." },
                    "label": { "type": "string", "description": "Optional workspace label." },
                    "focus": { "type": "boolean", "description": "Focus the created workspace (true passes --focus, false passes --no-focus)." }
                },
                "additionalProperties": false
            }
        })),
        build_tool(json!({
            "name": "herdr_worktree_open",
            "description": "Open an existing worktree in an explicit workspace or cwd, selecting exactly one of path or branch.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "workspace": { "type": "string", "description": "Explicit workspace ID (mutually exclusive with cwd)." },
                    "cwd": { "type": "string", "description": "Absolute host path (mutually exclusive with workspace)." },
                    "path": { "type": "string", "description": "Absolute worktree path (mutually exclusive with branch)." },
                    "branch": { "type": "string", "description": "Worktree branch name (mutually exclusive with path)." },
                    "label": { "type": "string", "description": "Optional workspace label." },
                    "focus": { "type": "boolean", "description": "Focus the opened workspace (true passes --focus, false passes --no-focus)." }
                },
                "additionalProperties": false
            }
        })),
        build_tool(json!({
            "name": "herdr_worktree_remove",
            "description": "Remove a child worktree workspace by exact workspace ID (no force mode).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "workspace": { "type": "string", "description": "Exact child workspace ID to remove." }
                },
                "required": ["workspace"],
                "additionalProperties": false
            }
        })),
    ]
}

fn pane_write_tools() -> [Tool; 3] {
    [
        build_tool(json!({
            "name": "herdr_pane_split",
            "description": "Split an existing pane right or down.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "pane": { "type": "string", "description": "Explicit pane ID to split." },
                    "direction": { "type": "string", "enum": ["right", "down"], "description": "Split direction." },
                    "ratio": { "type": "number", "description": "Optional finite split ratio strictly between 0 and 1." },
                    "cwd": { "type": "string", "description": "Optional absolute host directory for the new pane." },
                    "focus": { "type": "boolean", "description": "Focus the new pane (true passes --focus, false passes --no-focus)." }
                },
                "required": ["pane", "direction"],
                "additionalProperties": false
            }
        })),
        build_tool(json!({
            "name": "herdr_pane_close",
            "description": "Close an existing pane by explicit pane ID.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "pane": { "type": "string", "description": "Explicit pane ID to close." }
                },
                "required": ["pane"],
                "additionalProperties": false
            }
        })),
        build_tool(json!({
            "name": "herdr_pane_opencode",
            "description": "Launch OpenCode in an existing pane with a short single-line prompt (no backslashes). Launcher defaults to opencode or opencode-<suffix>.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "pane": { "type": "string", "description": "Explicit target pane ID." },
                    "prompt": { "type": "string", "description": "Single-line task prompt without backslashes (keep under ~1 KB)." },
                    "launcher": { "type": "string", "description": "Optional launcher: exact \"opencode\" or \"opencode-\" followed by ASCII [A-Za-z0-9_-]+." },
                    "agent": { "type": "string", "description": "Optional agent name matching ASCII [A-Za-z0-9_-]+." }
                },
                "required": ["pane", "prompt"],
                "additionalProperties": false
            }
        })),
    ]
}

pub(crate) fn tool_definitions(write_enabled: bool) -> Vec<Tool> {
    let mut tools = read_only_tools();
    if write_enabled {
        tools.extend(worktree_write_tools());
        tools.extend(pane_write_tools());
    }
    tools
}

fn push_context(args: &mut Vec<String>, workspace: Option<String>, cwd: Option<String>) {
    if let Some(workspace) = workspace {
        args.extend(["--workspace".into(), workspace]);
    }
    if let Some(cwd) = cwd {
        args.extend(["--cwd".into(), cwd]);
    }
}

fn push_focus(args: &mut Vec<String>, focus: Option<bool>) {
    match focus {
        Some(true) => args.push("--focus".into()),
        Some(false) => args.push("--no-focus".into()),
        None => {}
    }
}

fn take_opt_str(map: &mut Map<String, Value>, key: &str) -> Result<Option<String>, String> {
    match map.remove(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value)),
        Some(_) => Err(format!("{key} must be a string")),
    }
}

fn take_req_str(map: &mut Map<String, Value>, key: &str) -> Result<String, String> {
    take_opt_str(map, key)?.ok_or_else(|| format!("missing required parameter: {key}"))
}

fn take_opt_bool(map: &mut Map<String, Value>, key: &str) -> Result<Option<bool>, String> {
    match map.remove(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(value)) => Ok(Some(value)),
        Some(_) => Err(format!("{key} must be a boolean")),
    }
}

fn take_opt_f64(map: &mut Map<String, Value>, key: &str) -> Result<Option<f64>, String> {
    match map.remove(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => n
            .as_f64()
            .filter(|v| v.is_finite())
            .map(Some)
            .ok_or_else(|| format!("{key} must be a finite number")),
        Some(_) => Err(format!("{key} must be a number")),
    }
}

fn worktree_argv(
    action: &str,
    arguments: &mut Map<String, Value>,
    flags: &[(&str, &str)],
    allow_focus: bool,
) -> Result<Vec<String>, String> {
    let mut args = vec!["worktree".into(), action.into()];
    push_context(
        &mut args,
        take_opt_str(arguments, "workspace")?,
        take_opt_str(arguments, "cwd")?,
    );
    for &(key, flag) in flags {
        if let Some(val) = take_opt_str(arguments, key)? {
            args.extend([flag.into(), val]);
        }
    }
    if allow_focus {
        push_focus(&mut args, take_opt_bool(arguments, "focus")?);
    }
    Ok(args)
}

fn pane_opencode_argv(arguments: &mut Map<String, Value>) -> Result<Vec<String>, String> {
    let mut args = vec![
        "pane".into(),
        "opencode".into(),
        "--pane".into(),
        take_req_str(arguments, "pane")?,
        "--prompt".into(),
        take_req_str(arguments, "prompt")?,
    ];
    if let Some(launcher) = take_opt_str(arguments, "launcher")? {
        args.extend(["--launcher".into(), launcher]);
    }
    if let Some(agent) = take_opt_str(arguments, "agent")? {
        if agent.starts_with('-') {
            args.push(format!("--agent={agent}"));
        } else {
            args.extend(["--agent".into(), agent]);
        }
    }
    Ok(args)
}

pub(crate) fn to_argv(
    tool_name: &str,
    mut arguments: Map<String, Value>,
) -> Result<Vec<String>, String> {
    let args = match tool_name {
        "herdr_workspace_list" => vec!["workspace".into(), "list".into()],
        "herdr_worktree_list" => worktree_argv("list", &mut arguments, &[], false)?,
        "herdr_pane_list" => vec![
            "pane".into(),
            "list".into(),
            "--workspace".into(),
            take_req_str(&mut arguments, "workspace")?,
        ],
        "herdr_worktree_create" => worktree_argv(
            "create",
            &mut arguments,
            &[
                ("branch", "--branch"),
                ("base", "--base"),
                ("path", "--path"),
                ("label", "--label"),
            ],
            true,
        )?,
        "herdr_worktree_open" => worktree_argv(
            "open",
            &mut arguments,
            &[
                ("path", "--path"),
                ("branch", "--branch"),
                ("label", "--label"),
            ],
            true,
        )?,
        "herdr_worktree_remove" => vec![
            "worktree".into(),
            "remove".into(),
            "--workspace".into(),
            take_req_str(&mut arguments, "workspace")?,
        ],
        "herdr_pane_split" => {
            let mut args = vec![
                "pane".into(),
                "split".into(),
                "--pane".into(),
                take_req_str(&mut arguments, "pane")?,
                "--direction".into(),
                take_req_str(&mut arguments, "direction")?,
            ];
            if let Some(ratio) = take_opt_f64(&mut arguments, "ratio")? {
                args.extend(["--ratio".into(), ratio.to_string()]);
            }
            if let Some(cwd) = take_opt_str(&mut arguments, "cwd")? {
                args.extend(["--cwd".into(), cwd]);
            }
            push_focus(&mut args, take_opt_bool(&mut arguments, "focus")?);
            args
        }
        "herdr_pane_close" => vec![
            "pane".into(),
            "close".into(),
            take_req_str(&mut arguments, "pane")?,
        ],
        "herdr_pane_opencode" => pane_opencode_argv(&mut arguments)?,
        _ => return Err(format!("Unknown Herdr tool {tool_name}")),
    };
    if let Some(key) = arguments.keys().next() {
        return Err(format!("unknown parameter: {key}"));
    }
    Ok(args)
}
