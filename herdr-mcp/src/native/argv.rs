use crate::cli::{ContextArgs, CreateArgs, PaneOpencode};
use serde_json::Value;
use std::path::{Component, Path, PathBuf};

pub(crate) fn worktree_list_args(context: &ContextArgs) -> Vec<String> {
    let mut args = vec!["worktree".into(), "list".into()];
    if let Some(workspace) = &context.workspace {
        args.extend(["--workspace".into(), workspace.clone()]);
    } else if let Some(cwd) = &context.cwd {
        args.extend(["--cwd".into(), cwd.clone()]);
    } else {
        unreachable!("worktree create context is validated before execution");
    }
    args
}

pub(crate) fn default_worktree_destination(
    native_output: &str,
    branch: &str,
) -> Result<(String, PathBuf), String> {
    let native: Value = serde_json::from_str(native_output)
        .map_err(|error| format!("native worktree list returned invalid JSON: {error}"))?;
    let repo_root = native
        .pointer("/result/source/repo_root")
        .and_then(Value::as_str)
        .ok_or_else(|| "native worktree list omitted result.source.repo_root".to_owned())?;
    let repo_name = native
        .pointer("/result/source/repo_name")
        .and_then(Value::as_str)
        .ok_or_else(|| "native worktree list omitted result.source.repo_name".to_owned())?;

    let root = Path::new(repo_root);
    if !root.is_absolute()
        || root.parent().is_none()
        || repo_root.chars().any(char::is_control)
        || root
            .components()
            .any(|component| matches!(component, Component::CurDir | Component::ParentDir))
    {
        return Err(
            "native worktree list returned an invalid absolute main repository root".into(),
        );
    }
    if !single_normal_component(repo_name) {
        return Err("native worktree list returned an invalid main repository name".into());
    }

    let parent = root
        .parent()
        .expect("absolute main repository root has a parent");
    let slug = branch_slug(branch)?;
    let path = parent.join(".worktrees").join(repo_name).join(slug);
    Ok((repo_root.to_owned(), path))
}

fn single_normal_component(value: &str) -> bool {
    if value.is_empty() || value.chars().any(char::is_control) {
        return false;
    }
    let mut components = Path::new(value).components();
    matches!(components.next(), Some(Component::Normal(_))) && components.next().is_none()
}

fn branch_slug(branch: &str) -> Result<String, String> {
    let slug: String = branch
        .chars()
        .map(|character| {
            if character.is_alphanumeric() || matches!(character, '_' | '-') {
                character
            } else {
                '-'
            }
        })
        .collect();
    if !single_normal_component(&slug) || matches!(slug.as_str(), "." | "..") {
        return Err("branch does not produce a safe default worktree path component".into());
    }
    Ok(slug)
}

pub(crate) fn default_worktree_create_args(
    create: &CreateArgs,
    repo_root: &str,
    path: &Path,
) -> Vec<String> {
    let mut args = vec![
        "worktree".into(),
        "create".into(),
        "--cwd".into(),
        repo_root.to_owned(),
        "--branch".into(),
        create
            .branch
            .clone()
            .expect("default worktree destinations require a validated branch"),
    ];
    if let Some(base) = &create.base {
        args.extend(["--base".into(), base.clone()]);
    }
    args.extend(["--path".into(), path.to_string_lossy().into_owned()]);
    if let Some(label) = &create.label {
        args.extend(["--label".into(), label.clone()]);
    }
    if create.focus {
        args.push("--focus".into());
    } else if create.no_focus {
        args.push("--no-focus".into());
    }
    args
}

pub(crate) fn pane_opencode_args(launch: &PaneOpencode) -> Vec<String> {
    vec![
        "pane".into(),
        "run".into(),
        launch.pane.clone(),
        opencode_tui_command(launch),
    ]
}

// Launcher and agent names are shell-word-safe; only the prompt needs POSIX single-quote escaping.
fn opencode_tui_command(launch: &PaneOpencode) -> String {
    let mut command = launch.launcher.clone();
    command.push_str(" mini");
    if let Some(agent) = &launch.agent {
        if agent.starts_with('-') {
            command.push_str(" --agent=");
        } else {
            command.push_str(" --agent ");
        }
        command.push_str(agent);
    }
    command.push_str(" --prompt ");
    command.push_str(&posix_single_quote(&launch.prompt));
    command.push_str(" ; ");
    command.push_str(&launch.launcher);
    command.push_str(" -c");
    command
}

fn posix_single_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', r"'\''"))
}
