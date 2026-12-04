use cmd_mcp::run_cmd_bounded;
use git_support::{RepoIdentity, parse_allow_list};
use std::path::Path;
use std::time::Duration;
use tokio::process::Command;

pub(super) async fn current_github_repo_identity(
    cwd: Option<&Path>,
    timeout: Duration,
) -> Result<RepoIdentity, String> {
    let mut cmd = Command::new("git");
    if let Some(cwd) = cwd {
        cmd.current_dir(cwd);
    }
    cmd.args(["remote", "get-url", "origin"]);
    let output = run_cmd_bounded(&mut cmd, "git remote get-url", timeout, 64 * 1024).await?;
    if !output.success || output.stdout_overflow || output.stderr_overflow {
        return Err("Failed to resolve current git remote within the bounded protocol".into());
    }
    parse_allow_list(output.stdout.trim())
        .ok_or_else(|| "Current git remote is not a valid GitHub repository identity".into())
}

pub(super) async fn require_allowed_write_repo(
    repo: Option<&str>,
    cwd: Option<&Path>,
    allowed: &[RepoIdentity],
    timeout: Duration,
) -> Result<RepoIdentity, String> {
    if allowed.is_empty() {
        return Err(
            "Blocked GitHub write operation because no repositories were allowed with --allow-repo"
                .into(),
        );
    }
    let repo = match repo {
        Some(repo) => {
            parse_allow_list(repo).ok_or_else(|| format!("Invalid GitHub repository: {repo}"))?
        }
        None => current_github_repo_identity(cwd, timeout).await?,
    };
    require_allowed_write_identity(repo, allowed)
}

pub(super) fn require_allowed_write_identity(
    repo: RepoIdentity,
    allowed: &[RepoIdentity],
) -> Result<RepoIdentity, String> {
    if allowed.is_empty() {
        return Err(
            "Blocked GitHub write operation because no repositories were allowed with --allow-repo"
                .into(),
        );
    }
    if allowed.contains(&repo) {
        Ok(repo)
    } else {
        Err(format!(
            "Blocked GitHub write operation outside allowed repositories: {repo}"
        ))
    }
}

pub(super) fn require_allowed_read_host(
    repo: &RepoIdentity,
    allowed: &[RepoIdentity],
) -> Result<(), String> {
    if repo.host == "github.com" || allowed.iter().any(|allowed| allowed.host == repo.host) {
        Ok(())
    } else {
        Err(
            "Blocked GitHub read or watch because the Enterprise host is not authorized by startup --allow-repo"
                .into(),
        )
    }
}

pub(super) fn normalize_fixed_repo(repo: Option<String>) -> Result<Option<RepoIdentity>, String> {
    repo.map(|repo| {
        parse_allow_list(&repo).ok_or_else(|| format!("invalid --fixed-repo value: {repo}"))
    })
    .transpose()
}
