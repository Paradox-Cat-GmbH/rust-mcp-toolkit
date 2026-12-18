use super::{
    RebaseStateSnapshot, current_branch_name, is_full_object_id, reject_active_git_operation,
    require_attached_non_default_branch, require_clean_working_tree,
    require_fetch_authorized_repository, run_preflight_git,
};
use git_support::RepoIdentity;
use std::path::{Component, Path};
use std::time::Duration;

fn is_valid_local_branch_argument(arg: &str) -> bool {
    !arg.is_empty()
        && !arg.starts_with('-')
        && !arg.starts_with('@')
        && !arg.starts_with("refs/")
        && arg != "HEAD"
        && !arg.contains("..")
        && !arg.chars().any(char::is_control)
}

pub(crate) fn parse_branch_switch_target(args: &[String]) -> Option<&str> {
    match args {
        [branch] if is_valid_local_branch_argument(branch) => Some(branch.as_str()),
        _ => None,
    }
}

pub(crate) fn parse_branch_delete_request(args: &[String]) -> Option<&str> {
    match args {
        [flag, branch] if flag == "-d" && is_valid_local_branch_argument(branch) => {
            Some(branch.as_str())
        }
        _ => None,
    }
}

fn is_safe_restore_path(path: &str) -> bool {
    if path.is_empty()
        || path.starts_with('-')
        || path.starts_with(':')
        || path.starts_with('/')
        || path.chars().any(char::is_control)
    {
        return false;
    }

    let parsed = Path::new(path);
    !parsed.is_absolute()
        && parsed
            .components()
            .all(|component| matches!(component, Component::CurDir | Component::Normal(_)))
}

pub(crate) fn parse_restore_request(args: &[String]) -> Result<Vec<String>, String> {
    const USAGE: &str = "Blocked git restore invocation: use `restore --staged --worktree [--] <path...>` with repository-relative paths and no --source or extra options";

    let mut staged = false;
    let mut worktree = false;
    let mut paths: Vec<String> = Vec::new();
    let mut in_paths = false;

    for arg in args {
        if !in_paths {
            match arg.as_str() {
                "--staged" => {
                    if staged {
                        return Err(USAGE.to_string());
                    }
                    staged = true;
                    continue;
                }
                "--worktree" => {
                    if worktree {
                        return Err(USAGE.to_string());
                    }
                    worktree = true;
                    continue;
                }
                "--" => {
                    in_paths = true;
                    continue;
                }
                value if value.starts_with('-') => {
                    return Err(USAGE.to_string());
                }
                _ => {
                    in_paths = true;
                }
            }
        }

        if !is_safe_restore_path(arg) {
            return Err(format!(
                "Blocked git restore path: {arg}. Paths must stay inside the repository root without `..` traversal, absolute paths, option prefixes, or pathspec magic"
            ));
        }
        paths.push(arg.clone());
    }

    if !staged || !worktree || paths.is_empty() {
        return Err(USAGE.to_string());
    }

    Ok(paths)
}

async fn resolve_existing_local_branch(
    cwd: Option<&Path>,
    branch: &str,
    operation: &str,
    timeout: Duration,
) -> Result<(), String> {
    let local_ref = format!("refs/heads/{branch}");
    let ref_output = run_preflight_git(
        cwd,
        &["check-ref-format", &local_ref],
        &format!("validate {operation} local branch"),
        timeout,
    )
    .await?;
    if !ref_output.success {
        return Err(format!(
            "Blocked git {operation}: target is not a valid local branch name: {branch}"
        ));
    }

    let revision = format!("{local_ref}^{{commit}}");
    let output = run_preflight_git(
        cwd,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            "--end-of-options",
            &revision,
        ],
        &format!("resolve {operation} local branch"),
        timeout,
    )
    .await?;
    if !output.success {
        return Err(format!(
            "Blocked git {operation}: target does not resolve to an existing local branch: {local_ref}"
        ));
    }
    let object_id = output.stdout.trim();
    if !is_full_object_id(object_id) {
        return Err(format!(
            "Git returned an invalid object ID for the {operation} local branch"
        ));
    }
    Ok(())
}

pub(crate) async fn prepare_branch_switch(
    snapshot: &RebaseStateSnapshot,
    cwd: Option<&Path>,
    command: &str,
    args: &[String],
    allowed_repos: &[RepoIdentity],
    timeout: Duration,
) -> Result<Option<String>, String> {
    let Some(target) = parse_branch_switch_target(args) else {
        return Ok(None);
    };

    reject_active_git_operation(snapshot, command)?;
    require_clean_working_tree(cwd, command, timeout).await?;
    let operation_name = format!("git {command}");
    require_fetch_authorized_repository(cwd, allowed_repos, timeout, &operation_name).await?;
    resolve_existing_local_branch(cwd, target, command, timeout).await?;
    Ok(Some(target.to_string()))
}

pub(crate) async fn prepare_restore(
    snapshot: &RebaseStateSnapshot,
    cwd: Option<&Path>,
    args: &[String],
    allowed_repos: &[RepoIdentity],
    timeout: Duration,
) -> Result<Vec<String>, String> {
    let paths = parse_restore_request(args)?;
    reject_active_git_operation(snapshot, "restore")?;
    require_attached_non_default_branch(cwd, "restore", timeout).await?;
    require_fetch_authorized_repository(cwd, allowed_repos, timeout, "git restore").await?;
    Ok(paths)
}

pub(crate) async fn prepare_branch_delete(
    snapshot: &RebaseStateSnapshot,
    cwd: Option<&Path>,
    args: &[String],
    allowed_repos: &[RepoIdentity],
    timeout: Duration,
) -> Result<Option<String>, String> {
    let Some(target) = parse_branch_delete_request(args) else {
        return Ok(None);
    };
    if matches!(target, "main" | "master") {
        return Err(
            "Blocked git branch -d: main and master are protected default branches".to_string(),
        );
    }

    reject_active_git_operation(snapshot, "branch -d")?;
    require_fetch_authorized_repository(cwd, allowed_repos, timeout, "git branch -d").await?;
    let current = current_branch_name(cwd, timeout).await?;
    if current == target {
        return Err(format!(
            "Blocked git branch -d: cannot delete the currently checked out branch {target}"
        ));
    }
    resolve_existing_local_branch(cwd, target, "branch -d", timeout).await?;
    Ok(Some(target.to_string()))
}
