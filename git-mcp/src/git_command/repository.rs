use super::{
    RemoteDirection, checked_preflight_git_stdout, current_branch_name, is_full_object_id,
    parse_reset_request, read_git_config, require_allowed_remote, run_preflight_git,
};
use git_support::RepoIdentity;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub(crate) async fn require_clean_working_tree(
    cwd: Option<&Path>,
    operation: &str,
    timeout: Duration,
) -> Result<(), String> {
    let status_output = checked_preflight_git_stdout(
        cwd,
        &["status", "--porcelain=v1", "--untracked-files=all"],
        &format!("inspect working directory before {operation}"),
        timeout,
    )
    .await?;
    if !status_output.trim().is_empty() {
        return Err(format!(
            "Blocked git {operation}: the working directory must be clean with no tracked or untracked changes"
        ));
    }

    Ok(())
}

pub(crate) async fn require_clean_default_branch_for_pull(
    cwd: Option<&Path>,
    allowed_repos: &[RepoIdentity],
    timeout: Duration,
) -> Result<(), String> {
    require_clean_working_tree(cwd, "pull", timeout).await?;

    let branch = current_branch_name(cwd, timeout).await?;
    if !matches!(branch.as_str(), "main" | "master") {
        return Err(format!(
            "Blocked git pull: branch setup may pull only while the current branch is main or master, found {}",
            if branch.is_empty() {
                "detached HEAD"
            } else {
                branch.as_str()
            }
        ));
    }

    let remote_key = format!("branch.{branch}.remote");
    let remote_description = format!("{branch} branch remote");
    let remote = read_git_config(cwd, &remote_key, &remote_description, timeout).await?;
    // An argument-free `git pull` follows branch.<actual>.remote. Authorize
    // that exact configured remote rather than reusing the origin check.
    require_allowed_remote(
        cwd,
        &remote,
        allowed_repos,
        RemoteDirection::Fetch,
        timeout,
        "git pull",
    )
    .await
}

pub(crate) async fn require_attached_non_default_branch(
    cwd: Option<&Path>,
    operation: &str,
    timeout: Duration,
) -> Result<String, String> {
    let branch = current_branch_name(cwd, timeout).await?;
    if branch.is_empty() {
        return Err(format!(
            "Blocked git {operation}: an attached non-main/master branch is required; HEAD is detached"
        ));
    }
    if matches!(branch.as_str(), "main" | "master") {
        return Err(format!(
            "Blocked git {operation}: main and master are protected default branches"
        ));
    }
    Ok(branch)
}

async fn worktree_git_dir(cwd: Option<&Path>, timeout: Duration) -> Result<PathBuf, String> {
    let output = checked_preflight_git_stdout(
        cwd,
        &["rev-parse", "--absolute-git-dir"],
        "inspect rebase state",
        timeout,
    )
    .await?;

    let git_dir = PathBuf::from(output.trim());
    if !git_dir.is_absolute() {
        return Err("Git did not provide an absolute worktree git directory".to_string());
    }
    Ok(git_dir)
}

#[derive(Clone, Copy)]
pub(crate) enum RebaseBackend {
    Merge,
    Apply,
}

pub(crate) struct RebaseStateSnapshot {
    git_dir: PathBuf,
    pub(crate) state: Option<(PathBuf, RebaseBackend)>,
}

pub(crate) fn git_state_path_metadata(
    path: &Path,
) -> Result<Option<std::fs::Metadata>, std::io::Error> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn is_rebase_state_directory(path: &Path, backend: &str) -> Result<bool, String> {
    match git_state_path_metadata(path) {
        Ok(Some(metadata)) if metadata.file_type().is_dir() => Ok(true),
        Ok(Some(_)) => Err(format!(
            "Invalid {backend} rebase state: expected a worktree state directory"
        )),
        Ok(None) => Ok(false),
        Err(error) => Err(format!(
            "Failed to inspect {backend} rebase state for this worktree: {error}"
        )),
    }
}

pub(crate) async fn load_rebase_state_snapshot(
    cwd: Option<&Path>,
    timeout: Duration,
) -> Result<RebaseStateSnapshot, String> {
    // --absolute-git-dir is worktree-specific for linked worktrees; the common
    // git directory would miss or misattribute their rebase state.
    let git_dir = worktree_git_dir(cwd, timeout).await?;
    let merge_state = git_dir.join("rebase-merge");
    let apply_state = git_dir.join("rebase-apply");
    let has_merge_state = is_rebase_state_directory(&merge_state, "merge-backend")?;
    let has_apply_state = is_rebase_state_directory(&apply_state, "apply-backend")?;

    let state = match (has_merge_state, has_apply_state) {
        (true, true) => return Err("Multiple Git rebase state directories are present".to_string()),
        (true, false) => Some((merge_state, RebaseBackend::Merge)),
        (false, true) => Some((apply_state, RebaseBackend::Apply)),
        (false, false) => None,
    };
    Ok(RebaseStateSnapshot { git_dir, state })
}

pub(crate) async fn resolve_remote_default_branch(
    cwd: Option<&Path>,
    remote: &str,
    branch: &str,
    operation: &str,
    timeout: Duration,
) -> Result<String, String> {
    let remote_ref = format!("refs/remotes/{remote}/{branch}");
    let ref_output = run_preflight_git(
        cwd,
        &["check-ref-format", &remote_ref],
        &format!("validate {operation} target"),
        timeout,
    )
    .await?;
    if !ref_output.success {
        return Err(format!(
            "Blocked git {operation}: target does not form a valid remote-tracking ref: {remote_ref}"
        ));
    }

    let revision = format!("{remote_ref}^{{commit}}");
    let output = run_preflight_git(
        cwd,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            "--end-of-options",
            &revision,
        ],
        &format!("resolve {operation} target"),
        timeout,
    )
    .await?;
    if !output.success {
        return Err(format!(
            "Blocked git {operation}: remote-tracking target is not an available commit: {remote_ref}"
        ));
    }
    let object_id = output.stdout.trim();
    if !is_full_object_id(object_id) {
        return Err(format!(
            "Git returned an invalid object ID for the {operation} target"
        ));
    }
    Ok(object_id.to_string())
}

pub(crate) fn reject_conflicting_operation_during_rebase(
    snapshot: &RebaseStateSnapshot,
    command: &str,
) -> Result<(), String> {
    if snapshot.state.is_some() {
        return Err(format!(
            "Blocked git {command}: a rebase is in progress in this worktree; use rebase --continue or --abort"
        ));
    }
    Ok(())
}

fn reject_active_git_operation(snapshot: &RebaseStateSnapshot) -> Result<(), String> {
    if snapshot.state.is_some() {
        return Err(
            "Blocked git reset: an active rebase is in progress in this worktree".to_string(),
        );
    }

    for marker in [
        "MERGE_HEAD",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "BISECT_START",
        "BISECT_LOG",
        "BISECT_NAMES",
        "BISECT_EXPECTED_REV",
        "BISECT_TERMS",
        "sequencer",
        "rebase-apply/applying",
    ] {
        let is_present = git_state_path_metadata(&snapshot.git_dir.join(marker))
            .map_err(|error| {
                format!("Failed to inspect Git operation state before reset: {error}")
            })?
            .is_some();
        if is_present {
            return Err(format!(
                "Blocked git reset: an active Git operation is in progress in this worktree ({marker})"
            ));
        }
    }
    Ok(())
}

async fn require_strict_reset_ancestor(
    cwd: Option<&Path>,
    base: &str,
    timeout: Duration,
) -> Result<(), String> {
    let head_output = checked_preflight_git_stdout(
        cwd,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            "--end-of-options",
            "HEAD^{commit}",
        ],
        "resolve current HEAD before reset",
        timeout,
    )
    .await?;
    let head = head_output.trim();
    if !is_full_object_id(head) {
        return Err("Git returned an invalid object ID for reset HEAD".to_string());
    }
    if base == head {
        return Err(
            "Blocked git reset: the cached remote-tracking base must be a strict ancestor of HEAD"
                .to_string(),
        );
    }

    let ancestry = run_preflight_git(
        cwd,
        &["merge-base", "--is-ancestor", base, head],
        "verify reset base ancestry",
        timeout,
    )
    .await?;
    if !ancestry.success {
        return Err(
            "Blocked git reset: the cached remote-tracking base must be a strict ancestor of HEAD"
                .to_string(),
        );
    }
    Ok(())
}

pub(crate) async fn prepare_reset(
    snapshot: &RebaseStateSnapshot,
    cwd: Option<&Path>,
    args: &[String],
    allowed_repos: &[RepoIdentity],
    timeout: Duration,
) -> Result<String, String> {
    reject_active_git_operation(snapshot)?;
    require_clean_working_tree(cwd, "reset", timeout).await?;
    require_attached_non_default_branch(cwd, "reset", timeout).await?;

    let target = parse_reset_request(args)?;
    require_allowed_remote(
        cwd,
        target.remote,
        allowed_repos,
        RemoteDirection::Fetch,
        timeout,
        "git reset",
    )
    .await?;
    let base =
        resolve_remote_default_branch(cwd, target.remote, target.branch, "reset", timeout).await?;
    require_strict_reset_ancestor(cwd, &base, timeout).await?;
    Ok(base)
}
