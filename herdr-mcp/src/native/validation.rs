use crate::cli::{
    NativeCommand, PaneArgs, PaneOperation, WorkspaceArgs, WorkspaceOperation, WorktreeArgs,
    WorktreeOperation, non_option_value,
};

const MAX_ARGUMENTS: usize = 256;
const MAX_ARGUMENT_BYTES: usize = 64 * 1024;

pub(crate) fn validate_operation(command: &NativeCommand) -> Result<bool, String> {
    match command {
        NativeCommand::Workspace(WorkspaceArgs {
            command: WorkspaceOperation::List,
        }) => Ok(false),
        NativeCommand::Worktree(WorktreeArgs { command }) => match command {
            WorktreeOperation::List(args) => {
                validate_context(&args.workspace, &args.cwd, "worktree list")?;
                Ok(false)
            }
            WorktreeOperation::Create(args) => {
                validate_context(
                    &args.context.workspace,
                    &args.context.cwd,
                    "worktree create",
                )?;
                validate_values(&[
                    args.branch.as_ref(),
                    args.base.as_ref(),
                    args.path.as_ref(),
                    args.label.as_ref(),
                ])?;
                validate_focus(args.focus, args.no_focus)?;
                if args.path.is_none() && args.branch.is_none() {
                    return Err(
                        "worktree create without --path requires an explicit --branch".into(),
                    );
                }
                Ok(true)
            }
            WorktreeOperation::Open(args) => {
                validate_context(&args.context.workspace, &args.context.cwd, "worktree open")?;
                validate_values(&[
                    args.path.as_ref(),
                    args.branch.as_ref(),
                    args.label.as_ref(),
                ])?;
                if args.path.is_some() == args.branch.is_some() {
                    return Err(
                        "worktree open requires exactly one --path or --branch selector".into(),
                    );
                }
                validate_focus(args.focus, args.no_focus)?;
                Ok(true)
            }
            WorktreeOperation::Remove(args) => {
                validate_values(&[Some(&args.workspace)])?;
                Ok(true)
            }
        },
        NativeCommand::Pane(PaneArgs { command }) => {
            match command {
                PaneOperation::List(args) => {
                    validate_values(&[Some(&args.workspace)])?;
                    Ok(false)
                }
                PaneOperation::Split(args) => {
                    validate_values(&[
                        Some(&args.pane),
                        Some(&args.direction),
                        args.ratio.as_ref(),
                        args.cwd.as_ref(),
                    ])?;
                    if !matches!(args.direction.as_str(), "right" | "down") {
                        return Err("pane split --direction must be right or down".into());
                    }
                    if let Some(ratio) = &args.ratio {
                        let value = ratio.parse::<f64>().map_err(|_| "pane split --ratio must be finite and strictly between zero and one".to_owned())?;
                        if !(value.is_finite() && 0.0 < value && value < 1.0) {
                            return Err("pane split --ratio must be finite and strictly between zero and one".into());
                        }
                    }
                    validate_focus(args.focus, args.no_focus)?;
                    Ok(true)
                }
                PaneOperation::Close(args) => {
                    validate_values(&[Some(&args.pane_id)])?;
                    Ok(true)
                }
                PaneOperation::Opencode(_) => Ok(true),
            }
        }
    }
}

fn validate_context(
    workspace: &Option<String>,
    cwd: &Option<String>,
    command: &str,
) -> Result<(), String> {
    if workspace.is_some() == cwd.is_some() {
        Err(format!(
            "{command} requires exactly one explicit --workspace ID or --cwd ABSOLUTE_HOST_PATH"
        ))
    } else {
        Ok(())
    }
}

fn validate_values(values: &[Option<&String>]) -> Result<(), String> {
    for value in values.iter().flatten() {
        non_option_value(value)?;
    }
    Ok(())
}

fn validate_focus(focus: bool, no_focus: bool) -> Result<(), String> {
    if focus && no_focus {
        Err("--focus and --no-focus are mutually exclusive".into())
    } else {
        Ok(())
    }
}

pub(crate) fn validate_arguments(args: &[String]) -> Result<(), String> {
    if args.len() > MAX_ARGUMENTS {
        return Err(format!("args exceeds the {MAX_ARGUMENTS}-argument limit"));
    }
    if args.iter().map(String::len).sum::<usize>() > MAX_ARGUMENT_BYTES {
        return Err(format!("args exceeds the {MAX_ARGUMENT_BYTES}-byte limit"));
    }
    if args.iter().any(|arg| arg.chars().any(char::is_control)) {
        return Err("args must not contain NUL or control characters".into());
    }
    Ok(())
}
