use clap::{Args, Parser, Subcommand};
use std::path::Path;

#[derive(Debug, Parser)]
#[command(
    name = "herdr",
    about = "Only allowlisted commands. Lists are read-only; mutations require server startup with --write.",
    disable_version_flag = true
)]
pub(crate) struct NativeCli {
    #[command(subcommand)]
    pub(crate) command: NativeCommand,
}

#[derive(Debug, Subcommand)]
pub(crate) enum NativeCommand {
    #[command(about = "List workspaces without mutation.")]
    Workspace(WorkspaceArgs),
    #[command(about = "List, create, open, or remove worktrees in explicit contexts.")]
    Worktree(WorktreeArgs),
    #[command(
        about = "List, split, close, or launch the installed opencode executable in panes using explicit IDs."
    )]
    Pane(PaneArgs),
}

#[derive(Debug, Args)]
pub(crate) struct WorkspaceArgs {
    #[command(subcommand)]
    pub(crate) command: WorkspaceOperation,
}

#[derive(Debug, Subcommand)]
pub(crate) enum WorkspaceOperation {
    #[command(about = "List workspaces. Read-only.")]
    List,
}

#[derive(Debug, Args)]
pub(crate) struct WorktreeArgs {
    #[command(subcommand)]
    pub(crate) command: WorktreeOperation,
}

#[derive(Debug, Subcommand)]
pub(crate) enum WorktreeOperation {
    #[command(
        about = "List worktrees in exactly one explicit workspace or absolute host path. Read-only."
    )]
    List(ContextArgs),
    #[command(
        about = "Create in exactly one explicit context; --branch is required unless an absolute --path is supplied. Without --path, the wrapper selects the managed sibling .worktrees layout; use the returned directory/workspace/root-pane IDs rather than calculating a path. Creation opens the root pane; no extra split is issued."
    )]
    Create(CreateArgs),
    #[command(
        about = "Open in exactly one explicit context, selecting exactly one absolute --path or --branch."
    )]
    Open(OpenArgs),
    #[command(about = "Remove a child workspace by ID; no force mode is available.")]
    Remove(RemoveArgs),
}

#[derive(Debug, Args)]
pub(crate) struct ContextArgs {
    #[arg(
        long,
        value_name = "ID",
        value_parser = non_option_value,
        help = "Explicit workspace ID; exactly one of --workspace or --cwd is required"
    )]
    pub(crate) workspace: Option<String>,
    #[arg(
        long,
        value_name = "PATH",
        value_parser = absolute_host_path,
        help = "Absolute host path; exactly one of --workspace or --cwd is required"
    )]
    pub(crate) cwd: Option<String>,
}

#[derive(Debug, Args)]
pub(crate) struct CreateArgs {
    #[command(flatten)]
    pub(crate) context: ContextArgs,
    #[arg(
        long,
        value_name = "NAME",
        value_parser = non_option_value,
        help = "Required unless an absolute --path is supplied; omitted --path uses the managed sibling .worktrees layout"
    )]
    pub(crate) branch: Option<String>,
    #[arg(
        long,
        value_name = "REF",
        value_parser = non_option_value,
        help = "Optional native base selector"
    )]
    pub(crate) base: Option<String>,
    #[arg(
        long,
        value_name = "PATH",
        value_parser = absolute_host_path,
        help = "Optional absolute native worktree path override; omit to use the managed sibling .worktrees layout"
    )]
    pub(crate) path: Option<String>,
    #[arg(
        long,
        value_name = "LABEL",
        value_parser = non_option_value,
        help = "Optional native worktree label"
    )]
    pub(crate) label: Option<String>,
    #[arg(
        long,
        help = "Focus the opened worktree; mutually exclusive with --no-focus"
    )]
    pub(crate) focus: bool,
    #[arg(
        long = "no-focus",
        help = "Do not focus the opened worktree; mutually exclusive with --focus"
    )]
    pub(crate) no_focus: bool,
}

#[derive(Debug, Args)]
pub(crate) struct OpenArgs {
    #[command(flatten)]
    pub(crate) context: ContextArgs,
    #[arg(
        long,
        value_name = "ABSOLUTE_PATH",
        value_parser = absolute_host_path,
        help = "Select by absolute host path; mutually exclusive with --branch"
    )]
    pub(crate) path: Option<String>,
    #[arg(
        long,
        value_name = "NAME",
        value_parser = non_option_value,
        help = "Select by branch name; mutually exclusive with --path"
    )]
    pub(crate) branch: Option<String>,
    #[arg(
        long,
        value_name = "LABEL",
        value_parser = non_option_value,
        help = "Optional native worktree label"
    )]
    pub(crate) label: Option<String>,
    #[arg(
        long,
        help = "Focus the opened worktree; mutually exclusive with --no-focus"
    )]
    pub(crate) focus: bool,
    #[arg(
        long = "no-focus",
        help = "Do not focus the opened worktree; mutually exclusive with --focus"
    )]
    pub(crate) no_focus: bool,
}

#[derive(Debug, Args)]
pub(crate) struct RemoveArgs {
    #[arg(
        long,
        value_name = "CHILD_ID",
        value_parser = non_option_value,
        help = "Exact child workspace ID to remove"
    )]
    pub(crate) workspace: String,
}

#[derive(Debug, Args)]
pub(crate) struct PaneArgs {
    #[command(subcommand)]
    pub(crate) command: PaneOperation,
}

#[derive(Debug, Subcommand)]
pub(crate) enum PaneOperation {
    #[command(about = "List panes in an explicitly selected workspace. Read-only.")]
    List(PaneList),
    #[command(about = "Split an explicitly selected pane to the right or down.")]
    Split(PaneSplit),
    #[command(about = "Close one explicitly identified pane.")]
    Close(PaneClose),
    #[command(
        about = "Run OpenCode mini then -c using the selected launcher in one explicit pane; the semicolon continues even if mini exits nonzero. Mutating; returns when Herdr accepts the command, not when OpenCode finishes."
    )]
    Opencode(PaneOpencode),
}

#[derive(Debug, Args)]
pub(crate) struct PaneList {
    #[arg(
        long,
        value_name = "ID",
        value_parser = non_option_value,
        help = "Explicit workspace ID whose panes are listed"
    )]
    pub(crate) workspace: String,
}

#[derive(Debug, Args)]
pub(crate) struct PaneSplit {
    #[arg(
        long,
        value_name = "ID",
        value_parser = non_option_value,
        help = "Explicit pane ID to split"
    )]
    pub(crate) pane: String,
    #[arg(
        long,
        value_name = "DIRECTION",
        value_parser = non_option_value,
        help = "Split direction: right or down"
    )]
    pub(crate) direction: String,
    #[arg(
        long,
        value_name = "RATIO",
        value_parser = non_option_value,
        help = "Optional finite fraction strictly between zero and one"
    )]
    pub(crate) ratio: Option<String>,
    #[arg(
        long,
        value_name = "PATH",
        value_parser = absolute_host_path,
        help = "Optional absolute host working directory for the new pane"
    )]
    pub(crate) cwd: Option<String>,
    #[arg(long, help = "Focus the new pane; mutually exclusive with --no-focus")]
    pub(crate) focus: bool,
    #[arg(
        long = "no-focus",
        help = "Do not focus the new pane; mutually exclusive with --focus"
    )]
    pub(crate) no_focus: bool,
}

#[derive(Debug, Args)]
pub(crate) struct PaneClose {
    #[arg(
        value_name = "PANE_ID",
        value_parser = non_option_value,
        help = "Explicit pane ID to close"
    )]
    pub(crate) pane_id: String,
}

#[derive(Debug, Args)]
pub(crate) struct PaneOpencode {
    #[arg(
        long,
        value_name = "ID",
        value_parser = non_option_value,
        help = "Explicit pane ID that receives the OpenCode command"
    )]
    pub(crate) pane: String,
    #[arg(
        long,
        value_name = "LAUNCHER",
        default_value = "opencode",
        value_parser = opencode_launcher,
        help = "opencode (default) or opencode-<SUFFIX> with nonempty ASCII [A-Za-z0-9_-]+; name syntax is not executable trust, so trust the target host pane's PATH executable"
    )]
    pub(crate) launcher: String,
    #[arg(
        long,
        value_name = "NAME",
        value_parser = opencode_agent,
        allow_hyphen_values = true,
        help = "Optional agent for mini: nonempty ASCII [A-Za-z0-9_-]+; leading '-' accepts --agent=-NAME or --agent -NAME"
    )]
    pub(crate) agent: Option<String>,
    #[arg(
        long,
        value_name = "TASK",
        value_parser = opencode_prompt,
        help = "Single-line task brief without backslashes; keep it short because Herdr rejects lines over about 1 KB on macOS"
    )]
    pub(crate) prompt: String,
}

pub fn validate_session(value: &str) -> Result<String, String> {
    let value = non_option_value(value)?;
    if value.len() > 256 {
        return Err("session must be at most 256 bytes".into());
    }
    Ok(value)
}

pub(crate) fn non_option_value(value: &str) -> Result<String, String> {
    if value.trim().is_empty() || value.starts_with('-') || value.chars().any(char::is_control) {
        Err("value must be nonempty, free of control characters, and not option-like".into())
    } else {
        Ok(value.to_owned())
    }
}

fn absolute_host_path(value: &str) -> Result<String, String> {
    let value = non_option_value(value)?;
    if Path::new(&value).is_absolute() {
        Ok(value)
    } else {
        Err("path must be an absolute host path".into())
    }
}

// Backslashes are refused to keep prompt transport conservative across pane shells.
fn opencode_prompt(value: &str) -> Result<String, String> {
    let value = non_option_value(value)?;
    if value.contains('\\') {
        Err("pane opencode --prompt must not contain backslashes".into())
    } else {
        Ok(value)
    }
}

fn opencode_launcher(value: &str) -> Result<String, String> {
    let supported = value == "opencode"
        || value
            .strip_prefix("opencode-")
            .is_some_and(ascii_shell_word);
    if supported {
        Ok(value.to_owned())
    } else {
        Err("pane opencode --launcher must be opencode or opencode- followed by nonempty ASCII matching [A-Za-z0-9_-]+".into())
    }
}

fn ascii_shell_word(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

fn opencode_agent(value: &str) -> Result<String, String> {
    if ascii_shell_word(value) {
        Ok(value.to_owned())
    } else {
        Err("pane opencode --agent must be nonempty ASCII matching [A-Za-z0-9_-]+".into())
    }
}
