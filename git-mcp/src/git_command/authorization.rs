use super::{LeasedPush, is_safe_configured_remote_name};
use cmd_mcp::{BoundedCommandOutput, run_cmd_bounded};
use git_support::{RepoIdentity, parse_origin};
use std::path::Path;
use std::time::Duration;
use tokio::process::Command;

const MAX_CONFIGURED_REMOTES: usize = 128;
const MAX_PREFLIGHT_OUTPUT_BYTES: usize = 64 * 1024;

pub(crate) fn sanitize_git_environment(command: &mut Command) {
    for (name, _) in std::env::vars_os() {
        if name
            .as_encoded_bytes()
            .get(..4)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"GIT_"))
        {
            command.env_remove(name);
        }
    }
}

pub(crate) async fn run_preflight_git(
    cwd: Option<&Path>,
    args: &[&str],
    description: &str,
    timeout: Duration,
) -> Result<BoundedCommandOutput, String> {
    let command_name = format!("git {}", args.join(" "));
    let mut cmd = Command::new("git");
    sanitize_git_environment(&mut cmd);
    if let Some(cwd) = cwd {
        cmd.current_dir(cwd);
    }
    cmd.args(args);
    let output = run_cmd_bounded(&mut cmd, &command_name, timeout, MAX_PREFLIGHT_OUTPUT_BYTES)
        .await
        .map_err(|error| format!("{error}; failed to {description}"))?;
    if output.stdout_overflow || output.stderr_overflow {
        return Err(format!(
            "{description} output exceeded the bounded preflight limit"
        ));
    }
    Ok(output)
}

fn failed_preflight_git_output(output: &BoundedCommandOutput, description: &str) -> String {
    let stderr = output.stderr.trim();
    if stderr.is_empty() {
        format!("Failed to {description}")
    } else {
        format!("Failed to {description}: {stderr}")
    }
}

pub(crate) async fn checked_preflight_git_stdout(
    cwd: Option<&Path>,
    args: &[&str],
    description: &str,
    timeout: Duration,
) -> Result<String, String> {
    let output = run_preflight_git(cwd, args, description, timeout).await?;
    if !output.success {
        return Err(failed_preflight_git_output(&output, description));
    }
    Ok(output.stdout)
}

async fn read_optional_git_config_values(
    cwd: Option<&Path>,
    key: &str,
    description: &str,
    timeout: Duration,
) -> Result<Option<Vec<String>>, String> {
    let resolve_description = format!("resolve {description}");
    let output = run_preflight_git(
        cwd,
        &["config", "--null", "--get-all", key],
        &resolve_description,
        timeout,
    )
    .await?;
    if !output.success {
        // A missing key is an empty native failure; diagnostics or any output
        // mean Git failed for another reason and must not be treated as absent.
        if output.stdout.is_empty() && output.stderr.is_empty() {
            return Ok(None);
        }
        return Err(failed_preflight_git_output(&output, &resolve_description));
    }

    let values = output.stdout.strip_suffix('\0').ok_or_else(|| {
        format!("Failed to resolve {description}: malformed NUL-delimited config output")
    })?;
    Ok(Some(values.split('\0').map(str::to_string).collect()))
}

pub(crate) async fn check_configured_push_refspecs(
    cwd: Option<&Path>,
    remote: &str,
    timeout: Duration,
) -> Result<(), String> {
    let key = format!("remote.{remote}.push");
    let description = format!("configured push refspecs for remote {remote}");
    let Some(refspecs) = read_optional_git_config_values(cwd, &key, &description, timeout).await?
    else {
        return Ok(());
    };

    for refspec in refspecs {
        if refspec.starts_with('+') || refspec.starts_with(':') {
            return Err(format!(
                "Blocked configured push refspec for remote {remote}: {refspec}. Remove the force/delete refspec; use an explicit full-SHA same-branch --force-with-lease push for a task-branch rewrite"
            ));
        }
    }
    Ok(())
}

fn require_nonempty_remote_urls(
    values: Vec<String>,
    description: &str,
) -> Result<Vec<String>, String> {
    if values.iter().any(String::is_empty) {
        return Err(format!(
            "Failed to resolve {description}: URL value is empty"
        ));
    }
    Ok(values)
}

pub(crate) async fn read_git_config(
    cwd: Option<&Path>,
    key: &str,
    description: &str,
    timeout: Duration,
) -> Result<String, String> {
    read_optional_git_config(cwd, key, description, timeout)
        .await?
        .ok_or_else(|| format!("Failed to resolve {description}"))
}

pub(crate) async fn read_optional_git_config(
    cwd: Option<&Path>,
    key: &str,
    description: &str,
    timeout: Duration,
) -> Result<Option<String>, String> {
    let value = read_optional_git_config_values(cwd, key, description, timeout)
        .await?
        .and_then(|mut values| values.pop());
    if value.as_ref().is_some_and(String::is_empty) {
        return Err(format!(
            "Failed to resolve {description}: configured value is empty"
        ));
    }
    Ok(value)
}

fn transfer_remote_argument<'a>(
    command: &str,
    args: &'a [String],
    leased_push: Option<LeasedPush<'a>>,
) -> Result<Option<&'a str>, String> {
    if let Some(push) = leased_push {
        return Ok(Some(push.remote));
    }

    let mut remote = None;
    let mut index = 0;
    let mut end_of_options = false;
    while index < args.len() {
        let arg = &args[index];

        if !end_of_options && command == "push" && (arg == "--repo" || arg.starts_with("--repo=")) {
            return Err(
                "Blocked git push invocation: --repo target selection is not allowed; use a configured remote name"
                    .to_string(),
            );
        }
        if !end_of_options
            && command == "fetch"
            && (arg == "--all"
                || arg == "--multiple"
                || arg.starts_with("--all=")
                || arg.starts_with("--multiple="))
        {
            return Err(
                "Blocked git fetch invocation: multi-remote fetches are not allowed; use one configured remote name"
                    .to_string(),
            );
        }

        if arg == "--" {
            if command == "push" {
                // `--` ends option parsing; Git still treats the first
                // following positional value as the repository target.
                end_of_options = true;
                index += 1;
                continue;
            }
            break;
        }

        if remote.is_some() {
            index += 1;
            continue;
        }

        if end_of_options || !arg.starts_with('-') {
            remote = Some(arg.as_str());
            index += 1;
            continue;
        }

        if command == "push" && matches!(arg.as_str(), "-u" | "--set-upstream") {
            let target = args.get(index + 1).ok_or_else(|| {
                "Blocked git push invocation: -u/--set-upstream requires a configured remote name"
                    .to_string()
            })?;
            if target == "--" || target.starts_with('-') {
                return Err(
                    "Blocked git push invocation: -u/--set-upstream requires a configured remote name"
                        .to_string(),
                );
            }
            remote = Some(target.as_str());
            index += 2;
            continue;
        }

        // The server supplies --no-verify itself, but keep accepting it when a
        // caller supplied it before the remote. Other option-leading forms
        // are rejected here because their separate values could be mistaken
        // for a repository target.
        if command == "push" && arg == "--no-verify" {
            index += 1;
            continue;
        }

        return Err(format!(
            "Blocked git {command} invocation: the target must be one configured remote name, before refspecs and after any supported options"
        ));
    }

    Ok(remote)
}

pub(crate) async fn current_branch_name(
    cwd: Option<&Path>,
    timeout: Duration,
) -> Result<String, String> {
    let output = checked_preflight_git_stdout(
        cwd,
        &["branch", "--show-current"],
        "inspect current branch",
        timeout,
    )
    .await?;
    Ok(output.trim().to_string())
}

pub(crate) async fn effective_transfer_remote(
    cwd: Option<&Path>,
    command: &str,
    args: &[String],
    leased_push: Option<LeasedPush<'_>>,
    timeout: Duration,
) -> Result<String, String> {
    if let Some(remote) = transfer_remote_argument(command, args, leased_push)? {
        return Ok(remote.to_string());
    }

    let branch = current_branch_name(cwd, timeout).await?;
    let branch_remote = if branch.is_empty() {
        None
    } else {
        Some(format!("branch.{branch}.remote"))
    };

    let remote = if command == "fetch" {
        match branch_remote {
            Some(key) => {
                read_optional_git_config(cwd, &key, "current branch remote", timeout).await?
            }
            None => None,
        }
    } else {
        let push_remote = if branch.is_empty() {
            None
        } else {
            Some(format!("branch.{branch}.pushRemote"))
        };
        let push_remote = match push_remote {
            Some(key) => read_optional_git_config(cwd, &key, "branch push remote", timeout).await?,
            None => None,
        };
        if push_remote.is_some() {
            push_remote
        } else if let Some(remote) =
            read_optional_git_config(cwd, "remote.pushDefault", "default push remote", timeout)
                .await?
        {
            Some(remote)
        } else {
            match branch_remote {
                Some(key) => {
                    read_optional_git_config(cwd, &key, "current branch remote", timeout).await?
                }
                None => None,
            }
        }
    };

    Ok(remote.unwrap_or_else(|| "origin".to_string()))
}

#[derive(Clone, Copy)]
pub(crate) enum RemoteDirection {
    Fetch,
    Push,
}

struct RemoteRepositoryIdentities {
    configured: Vec<RepoIdentity>,
    effective: Vec<RepoIdentity>,
}

async fn github_repositories_for_remote(
    cwd: Option<&Path>,
    remote: &str,
    direction: RemoteDirection,
    timeout: Duration,
) -> Result<RemoteRepositoryIdentities, String> {
    let url_key = format!("remote.{remote}.url");
    let urls = require_nonempty_remote_urls(
        read_optional_git_config_values(cwd, &url_key, "configured git remote", timeout)
            .await?
            .ok_or_else(|| {
                "Failed to resolve configured git remote: no configured value".to_string()
            })?,
        "configured git remote",
    )?;

    let configured_urls = if matches!(direction, RemoteDirection::Push) {
        let pushurl_key = format!("remote.{remote}.pushurl");
        match read_optional_git_config_values(
            cwd,
            &pushurl_key,
            "configured git push remote",
            timeout,
        )
        .await?
        {
            Some(pushurls) => require_nonempty_remote_urls(pushurls, "configured git push remote")?,
            None => urls,
        }
    } else {
        // A remote with multiple fetch URLs is ambiguous for a constrained
        // operation, so validate every configured URL rather than silently
        // authorizing only the first one Git would use for fetch.
        urls
    };

    let configured_repositories =
        repository_identities_for_urls(configured_urls, remote, "configured")?;
    let effective_urls = effective_remote_urls(cwd, remote, direction, timeout).await?;
    let effective_repositories =
        repository_identities_for_urls(effective_urls, remote, "effective")?;

    Ok(RemoteRepositoryIdentities {
        configured: configured_repositories,
        effective: effective_repositories,
    })
}

fn repository_identities_for_urls(
    urls: Vec<String>,
    remote: &str,
    kind: &str,
) -> Result<Vec<RepoIdentity>, String> {
    require_nonempty_remote_urls(urls, "configured git remote")?
        .into_iter()
        .map(|remote_url| {
            parse_origin(&remote_url).ok_or_else(|| {
                format!(
                    "Configured git remote {remote} has no explicit host identity in a supported {kind} URL form"
                )
            })
        })
        .collect()
}

async fn effective_remote_urls(
    cwd: Option<&Path>,
    remote: &str,
    direction: RemoteDirection,
    timeout: Duration,
) -> Result<Vec<String>, String> {
    let args = match direction {
        RemoteDirection::Fetch => vec!["remote", "get-url", "--all", remote],
        RemoteDirection::Push => vec!["remote", "get-url", "--all", "--push", remote],
    };
    let output = run_preflight_git(
        cwd,
        &args,
        "resolve effective configured git remote URLs",
        timeout,
    )
    .await?;
    if !output.success {
        return Err("Failed to resolve effective configured git remote URLs".to_string());
    }
    let output = output.stdout.strip_suffix('\n').unwrap_or(&output.stdout);
    if output.is_empty() {
        return Err(
            "Failed to resolve effective configured git remote URLs: no URL was returned"
                .to_string(),
        );
    }

    require_nonempty_remote_urls(
        output.split('\n').map(str::to_string).collect(),
        "effective configured git remote",
    )
}

fn has_multiple_repository_identities(repositories: &[RepoIdentity]) -> bool {
    let Some(first) = repositories.first() else {
        return false;
    };
    repositories
        .iter()
        .skip(1)
        .any(|repository| repository != first)
}

pub(crate) async fn require_allowed_remote(
    cwd: Option<&Path>,
    remote: &str,
    allowed_repos: &[RepoIdentity],
    direction: RemoteDirection,
    timeout: Duration,
    operation: &str,
) -> Result<(), String> {
    if allowed_repos.is_empty() {
        return Err(
            "Blocked git write command because no repositories were allowed with --allow-repo"
                .to_string(),
        );
    }

    if remote.contains("://") || remote.starts_with("git@") || remote.contains(':') {
        return Err(format!(
            "Blocked {operation}: target must be a configured remote name, not a URL"
        ));
    }
    if !is_safe_configured_remote_name(remote) {
        return Err(format!(
            "Blocked {operation}: target is not a supported configured remote name"
        ));
    }

    let repositories = github_repositories_for_remote(cwd, remote, direction, timeout).await?;
    let mut distinct_repos = Vec::new();
    for repo in repositories
        .configured
        .iter()
        .chain(&repositories.effective)
    {
        if !allowed_repos.iter().any(|allowed| allowed == repo) {
            return Err(format!(
                "Blocked {operation} outside allowed repository: {repo} (configured remote {remote})"
            ));
        }
        if !distinct_repos.iter().any(|known| known == repo) {
            distinct_repos.push(repo.clone());
        }
    }

    let configured_is_ambiguous = has_multiple_repository_identities(&repositories.configured);
    let effective_is_ambiguous = has_multiple_repository_identities(&repositories.effective);
    if configured_is_ambiguous || effective_is_ambiguous {
        let destinations: Vec<String> = distinct_repos.iter().map(ToString::to_string).collect();
        return Err(format!(
            "Blocked {operation}: configured remote {remote} has ambiguous destinations: {}",
            destinations.join(", ")
        ));
    }

    Ok(())
}

async fn configured_remote_names(
    cwd: Option<&Path>,
    timeout: Duration,
) -> Result<Vec<String>, String> {
    let output =
        checked_preflight_git_stdout(cwd, &["remote"], "enumerate configured remotes", timeout)
            .await?;

    let mut remotes = Vec::new();
    for (remote_count, remote) in output.lines().enumerate() {
        if remote_count == MAX_CONFIGURED_REMOTES {
            return Err("Configured remote count exceeded the bounded preflight limit".to_string());
        }
        if !is_safe_configured_remote_name(remote) {
            continue;
        }
        remotes.push(remote.to_string());
    }
    Ok(remotes)
}

pub(crate) async fn require_fetch_authorized_repository(
    cwd: Option<&Path>,
    allowed_repos: &[RepoIdentity],
    timeout: Duration,
    operation: &str,
) -> Result<(), String> {
    if allowed_repos.is_empty() {
        return Err(
            "Blocked git write command because no repositories were allowed with --allow-repo"
                .to_string(),
        );
    }

    let remotes = configured_remote_names(cwd, timeout).await?;
    if remotes.is_empty() {
        return Err(format!(
            "Blocked {operation}: no configured remote is available for repository authorization"
        ));
    }

    let mut last_error = None;
    for remote in remotes {
        match require_allowed_remote(
            cwd,
            &remote,
            allowed_repos,
            RemoteDirection::Fetch,
            timeout,
            operation,
        )
        .await
        {
            Ok(()) => return Ok(()),
            Err(error) => last_error = Some(error),
        }
    }

    Err(format!(
        "Blocked {operation}: no configured Fetch-authorized remote was found; {}",
        last_error.unwrap_or_else(|| "no configured remote could be authorized".to_string())
    ))
}
