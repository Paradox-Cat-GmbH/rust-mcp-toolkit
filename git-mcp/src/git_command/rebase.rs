use super::{
    RebaseBackend, RebaseRequest, RebaseStateSnapshot, RemoteDirection,
    checked_preflight_git_stdout, git_state_path_metadata, is_full_object_id, parse_rebase_request,
    require_allowed_remote, require_attached_non_default_branch, require_clean_working_tree,
    require_fetch_authorized_repository, resolve_remote_default_branch,
};
use git_support::RepoIdentity;
use std::io::Read;
use std::path::Path;
use std::time::Duration;

const MAX_REBASE_HEAD_NAME_BYTES: u64 = 4096;
const MAX_REBASE_STATE_FILE_BYTES: u64 = 1024 * 1024;

fn original_rebase_branch(state_dir: &Path) -> Result<Option<String>, String> {
    let head_name_path = state_dir.join("head-name");
    let file = std::fs::File::open(&head_name_path).map_err(|error| {
        format!("Failed to inspect original branch for git rebase control: {error}")
    })?;
    let mut bytes = Vec::new();
    file.take(MAX_REBASE_HEAD_NAME_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| {
            format!("Failed to inspect original branch for git rebase control: {error}")
        })?;
    if bytes.len() as u64 > MAX_REBASE_HEAD_NAME_BYTES {
        return Err(
            "Original rebase branch metadata exceeded the bounded preflight limit".to_string(),
        );
    }
    let head_name = std::str::from_utf8(&bytes)
        .map_err(|_| "Original rebase branch metadata is not valid UTF-8".to_string())?
        .trim();
    if head_name.is_empty() {
        return Err("Original rebase branch metadata is empty".to_string());
    }
    Ok(head_name
        .strip_prefix("refs/heads/")
        .filter(|branch| !branch.is_empty())
        .map(str::to_string))
}

fn require_non_default_original_rebase_branch(state_dir: &Path) -> Result<(), String> {
    let Some(branch) = original_rebase_branch(state_dir)? else {
        return Err(
            "Blocked git rebase --continue: the original rebase HEAD must be an attached non-main/master branch"
                .to_string(),
        );
    };
    if matches!(branch.as_str(), "main" | "master") {
        return Err(
            "Blocked git rebase --continue: main and master are protected default branches"
                .to_string(),
        );
    }
    Ok(())
}

async fn require_no_unmerged_paths(cwd: Option<&Path>, timeout: Duration) -> Result<(), String> {
    let output = checked_preflight_git_stdout(
        cwd,
        &["ls-files", "--unmerged"],
        "inspect unmerged paths",
        timeout,
    )
    .await?;
    if !output.trim().is_empty() {
        return Err(
            "Blocked git rebase --continue: unmerged paths remain; resolve and stage them first"
                .to_string(),
        );
    }
    Ok(())
}

fn read_bounded_rebase_state_file(
    state_dir: &Path,
    file_name: &str,
    required: bool,
) -> Result<Option<String>, String> {
    let path = state_dir.join(file_name);
    let metadata = match git_state_path_metadata(&path) {
        Ok(Some(metadata)) => metadata,
        Ok(None) if required => {
            return Err(format!(
                "Blocked git rebase --continue: required merge-backend state file {file_name} is missing"
            ));
        }
        Ok(None) => return Ok(None),
        Err(error) => {
            return Err(format!(
                "Failed to inspect merge-backend rebase state file {file_name}: {error}"
            ));
        }
    };
    if !metadata.file_type().is_file() {
        return Err(format!(
            "Blocked git rebase --continue: merge-backend state file {file_name} is not a regular file"
        ));
    }

    let file = std::fs::File::open(&path).map_err(|error| {
        format!("Failed to read merge-backend rebase state file {file_name}: {error}")
    })?;
    let mut bytes = Vec::new();
    file.take(MAX_REBASE_STATE_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| {
            format!("Failed to read merge-backend rebase state file {file_name}: {error}")
        })?;
    if bytes.len() as u64 > MAX_REBASE_STATE_FILE_BYTES {
        return Err(format!(
            "Blocked git rebase --continue: merge-backend state file {file_name} exceeded the bounded preflight limit"
        ));
    }
    let contents = String::from_utf8(bytes).map_err(|_| {
        format!(
            "Blocked git rebase --continue: merge-backend state file {file_name} is not valid UTF-8"
        )
    })?;
    Ok(Some(contents))
}

fn is_replay_object_id(value: &str) -> bool {
    (4..=64).contains(&value.len()) && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn validate_pick_only_rebase_todo(contents: &str, file_name: &str) -> Result<(), String> {
    for (line_index, line) in contents.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }

        let mut fields = line.split_whitespace();
        let instruction = fields.next().unwrap_or_default();
        if !matches!(instruction, "pick" | "p") {
            return Err(format!(
                "Blocked git rebase --continue: unsupported sequencer instruction `{instruction}` in {file_name} at line {}",
                line_index + 1
            ));
        }
        let Some(object_id) = fields.next() else {
            return Err(format!(
                "Blocked git rebase --continue: malformed `pick` instruction in {file_name} at line {}",
                line_index + 1
            ));
        };
        if !is_replay_object_id(object_id) {
            return Err(format!(
                "Blocked git rebase --continue: malformed commit ID in {file_name} at line {}",
                line_index + 1
            ));
        }
    }
    Ok(())
}

fn reject_present_rebase_state_files(
    state_dir: &Path,
    file_names: &[&str],
    operation: &str,
    state_kind: &str,
    inspection_context: &str,
) -> Result<(), String> {
    for file_name in file_names {
        match git_state_path_metadata(&state_dir.join(file_name)) {
            Ok(Some(_)) => {
                return Err(format!(
                    "Blocked git rebase {operation}: unsupported persisted {state_kind} state {file_name}"
                ));
            }
            Ok(None) => {}
            Err(error) => {
                return Err(format!(
                    "Failed to inspect {inspection_context} state file {file_name}: {error}"
                ));
            }
        }
    }
    Ok(())
}

fn reject_unsupported_rebase_state_files(state_dir: &Path) -> Result<(), String> {
    reject_present_rebase_state_files(
        state_dir,
        &[
            "autostash",
            "update-refs",
            "refs-to-delete",
            "gpg_sign_opt",
            "strategy",
            "strategy_opts",
            "amend",
            "current-fixups",
            "message-squash",
            "message-fixup",
            "squash-onto",
            "reschedule-failed-exec",
        ],
        "--continue",
        "merge-backend",
        "merge-backend rebase",
    )
}

fn reject_unsafe_rebase_abort_state(state_dir: &Path) -> Result<(), String> {
    reject_present_rebase_state_files(
        state_dir,
        &["autostash", "refs-to-delete"],
        "--abort",
        "rollback",
        "rebase rollback",
    )
}

fn require_supported_rebase_continue_state(
    state_dir: &Path,
    backend: RebaseBackend,
) -> Result<(), String> {
    match backend {
        RebaseBackend::Apply => {
            return Err(
                "Blocked git rebase --continue: apply-backend continuation is unsupported; use --abort"
                    .to_string(),
            );
        }
        RebaseBackend::Merge => {}
    }

    reject_unsupported_rebase_state_files(state_dir)?;
    for file_name in ["orig-head", "onto"] {
        let contents = read_bounded_rebase_state_file(state_dir, file_name, true)?.ok_or_else(|| {
            format!(
                "Blocked git rebase --continue: required merge-backend state file {file_name} is missing"
            )
        })?;
        let object_id = contents
            .strip_suffix("\r\n")
            .or_else(|| contents.strip_suffix('\n'))
            .unwrap_or(&contents);
        if !is_full_object_id(object_id) {
            return Err(format!(
                "Blocked git rebase --continue: merge-backend state file {file_name} is not a full object ID"
            ));
        }
    }
    let todo =
        read_bounded_rebase_state_file(state_dir, "git-rebase-todo", true)?.ok_or_else(|| {
            "Blocked git rebase --continue: merge-backend todo state is missing".to_string()
        })?;
    validate_pick_only_rebase_todo(&todo, "git-rebase-todo")?;

    for file_name in ["done", "git-rebase-todo.backup"] {
        if let Some(contents) = read_bounded_rebase_state_file(state_dir, file_name, false)? {
            validate_pick_only_rebase_todo(&contents, file_name)?;
        }
    }
    Ok(())
}

pub(crate) enum PreparedRebase {
    Start { base: String },
    Continue,
    Abort,
}

pub(crate) async fn prepare_rebase(
    snapshot: &RebaseStateSnapshot,
    cwd: Option<&Path>,
    args: &[String],
    allowed_repos: &[RepoIdentity],
    timeout: Duration,
) -> Result<PreparedRebase, String> {
    match parse_rebase_request(args)? {
        RebaseRequest::Start { remote, branch } => {
            if snapshot.state.is_some() {
                return Err(
                    "Blocked git rebase: a rebase is in progress in this worktree; use --continue or --abort instead of starting another"
                        .to_string(),
                );
            }
            require_clean_working_tree(cwd, "rebase", timeout).await?;
            require_attached_non_default_branch(cwd, "rebase", timeout).await?;
            require_allowed_remote(
                cwd,
                remote,
                allowed_repos,
                RemoteDirection::Fetch,
                timeout,
                "git rebase",
            )
            .await?;
            let base =
                resolve_remote_default_branch(cwd, remote, branch, "rebase", timeout).await?;
            Ok(PreparedRebase::Start { base })
        }
        control @ (RebaseRequest::Continue | RebaseRequest::Abort) => {
            let (state_dir, backend) = snapshot.state.as_ref().ok_or_else(|| {
                "Blocked git rebase control: no rebase is in progress in this worktree".to_string()
            })?;
            let is_continue = matches!(control, RebaseRequest::Continue);
            require_fetch_authorized_repository(
                cwd,
                allowed_repos,
                timeout,
                if is_continue {
                    "git rebase --continue"
                } else {
                    "git rebase --abort"
                },
            )
            .await?;
            if is_continue {
                require_supported_rebase_continue_state(state_dir, *backend)?;
                require_non_default_original_rebase_branch(state_dir)?;
                require_no_unmerged_paths(cwd, timeout).await?;
                Ok(PreparedRebase::Continue)
            } else {
                // Abort may recover unsupported todo instructions, but not
                // persisted rollback effects that Git would execute.
                reject_unsafe_rebase_abort_state(state_dir)?;
                let _ = original_rebase_branch(state_dir)?;
                Ok(PreparedRebase::Abort)
            }
        }
    }
}
