use super::authorization::require_allowed_remote_with_config;
use super::authorization::sanitize_git_environment;
use super::config::GitConfig;
use super::{
    LeasedPush, PreparedCherryPick, PreparedRebase, RemoteDirection,
    check_configured_push_refspecs, check_git_safety, effective_transfer_remote,
    git_command_is_write, load_rebase_state_snapshot, parse_branch_delete_request,
    prepare_branch_delete, prepare_branch_switch, prepare_cherry_pick, prepare_rebase,
    prepare_reset, prepare_restore, reject_conflicting_operation_during_cherry_pick,
    reject_conflicting_operation_during_rebase, require_attached_non_default_branch,
    require_clean_default_branch_for_pull, require_fetch_authorized_repository,
};
use cmd_mcp::{
    CallTimer, CmdResult, canonicalize_cwd, progress_reporter, run_cmd,
    serialize_execution_for_mode,
};
use git_support::RepoIdentity;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::service::RequestContext;
use rmcp::{RoleServer, tool};
use std::path::PathBuf;
use std::time::Duration;
use tokio::process::Command;

const PREFIX: &str = "git-mcp";

#[derive(Clone)]
pub(crate) struct GitServer {
    write: bool,
    allowed_repos: Vec<RepoIdentity>,
    timeout: Duration,
    tool_mode: cmd_mcp::ToolMode,
}

impl GitServer {
    pub(crate) fn new(
        write: bool,
        allowed_repos: Vec<RepoIdentity>,
        timeout: Duration,
        tool_mode: cmd_mcp::ToolMode,
    ) -> Self {
        Self {
            write,
            allowed_repos,
            timeout,
            tool_mode,
        }
    }
}

fn push_remote_mirror_override(remote: &str) -> String {
    format!("--config-env=remote.{remote}.mirror=GIT_MCP_REMOTE_MIRROR")
}

/// Request for running git commands.
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct GitCommandRequest {
    /// The canonical git subcommand to run. Defaults to read-only; `--write` enables only the documented constrained write operations. Configured Git aliases and shorthand write aliases are rejected.
    #[schemars(
        description = "Canonical Git subcommand. Defaults to read-only operations such as log, blame, diff, show, status, rev-parse, describe, ls-files, grep, and cat-file. Configured Git aliases and shorthand write aliases are rejected. With --write, clean switching to existing local branches (`switch <branch>`, `checkout <branch>`), clean pull --ff-only on main or master, constrained rebase to one allowlisted configured-remote/main or configured-remote/master plus rebase --continue/--abort, constrained single-commit cherry-pick ([-x] [--no-commit|-n] <commit>, --continue, --abort), constrained `restore --staged --worktree [--] <path...>` on an attached non-default branch, safe non-force `branch -d <local-branch>`, exact reset --mixed to an allowlisted remote main/master from a clean attached non-default branch when that cached base is a strict ancestor, an explicit full-SHA same-branch force-with-lease push, branch creation, add, commit, allowlisted fetch/push, and constrained stash push/apply are allowed. Local add, commit, switch/checkout to existing local branches, restore, branch -d, cherry-pick, and rebase controls require a configured Fetch-authorized remote. Rebase continue accepts only bounded valid merge-backend pick/p-only state, and never an original main/master branch. Destructive commands and arguments remain blocked."
    )]
    pub(crate) command: String,

    /// Additional arguments to pass to the git subcommand. Rebase accepts only a configured-remote/main or configured-remote/master target, --continue, or --abort. Cherry-pick accepts only [-x] [--no-commit|-n] <commit>, --continue, or --abort. Restore accepts only --staged --worktree [--] <path...> on an attached non-default branch. Branch delete accepts only -d <local-branch> on a non-default non-current local branch. Reset accepts only --mixed with a configured remote main/master target. Forced push accepts only an explicit full expected SHA lease to the current branch; push/fetch targets must be configured remote names authorized by --allow-repo.
    #[schemars(
        description = "Additional arguments to pass to the git subcommand, e.g. ['--oneline', '--all', 'HEAD~5..main']. In write mode, switch/checkout accept branch creation (`checkout -b`, `switch -c`/`--create`) or switching to an existing local branch (`switch <branch>`, `checkout <branch>`) when the working tree and index are clean and no Git operation is active. Restore accepts only `--staged --worktree [--] <path...>` (including `.`) on an attached non-default branch with no `--source` flag, no active Git operation, and repository-relative paths without `..` traversal or pathspec magic. Branch accepts read-only listing forms or, in write mode, exact `branch -d <local-branch>` (non-force only, never main/master, never current HEAD, no active Git operation). Rebase accepts exactly one configured-remote/main or configured-remote/master target, --continue, or --abort. Cherry-pick accepts only single non-merge commits as [-x] [--no-commit|-n] <commit> on a clean attached non-default branch, or --continue/--abort for an active single-commit cherry-pick. Reset accepts exactly --mixed and one configured remote main/master target; the branch must be clean, attached, non-default, and the cached base a strict ancestor of HEAD. Reset, restore, branch -d, local branch switch, and cherry-pick start are refused during rebase, merge, cherry-pick, revert, bisect, sequencer, or Git-am operations. Push/fetch authorize their configured remote URLs against --allow-repo; raw URL and multi-remote fetch targets are blocked. Fetch accepts no arguments or one configured remote name; fetch options and refspecs are blocked. Ordinary push options are limited to -u/--set-upstream, --no-verify, and --; the first positional value after -- is still the authorized remote. Every push disables config-driven follow-tags, selected-remote mirror, and recursive-submodule updates; ordinary pushes reject configured remote.<remote>.push force/delete refspec defaults. Forced push additionally permits only --force-with-lease=refs/heads/<current-branch>:<full-40-or-64-hex> <remote> HEAD:refs/heads/<same-branch>; all other force forms are blocked."
    )]
    pub(crate) args: Option<Vec<String>>,

    /// Repository directory to run git in (optional, defaults to current directory)
    #[schemars(
        description = "Optional directory to run git in. If omitted, runs in the current working directory."
    )]
    pub(crate) cwd: Option<String>,
}

struct GitCommandInput<'a> {
    command: &'a str,
    args: Option<&'a [String]>,
    cwd: Option<&'a str>,
    allowed_repos: &'a [RepoIdentity],
    timeout: Duration,
    leased_push: Option<LeasedPush<'a>>,
}

enum PreparedArgs {
    None,
    Rebase(PreparedRebase),
    Reset(String),
    CherryPick(PreparedCherryPick),
    BranchSwitch(String),
    Restore(Vec<String>),
    BranchDelete(String),
}

struct PreparedOperation {
    cwd: Option<PathBuf>,
    prepared_args: PreparedArgs,
}

async fn prepare_command_args(
    input: &GitCommandInput<'_>,
    validated_cwd: Option<&std::path::Path>,
    rebase_state: Option<&super::RebaseStateSnapshot>,
    is_branch_delete: bool,
) -> Result<PreparedArgs, String> {
    let args = input.args.unwrap_or(&[]);
    let Some(state) = rebase_state else {
        return Ok(PreparedArgs::None);
    };

    match input.command {
        "rebase" => Ok(PreparedArgs::Rebase(
            prepare_rebase(
                state,
                validated_cwd,
                args,
                input.allowed_repos,
                input.timeout,
            )
            .await?,
        )),
        "reset" => Ok(PreparedArgs::Reset(
            prepare_reset(
                state,
                validated_cwd,
                args,
                input.allowed_repos,
                input.timeout,
            )
            .await?,
        )),
        "cherry-pick" => Ok(PreparedArgs::CherryPick(
            prepare_cherry_pick(
                state,
                validated_cwd,
                args,
                input.allowed_repos,
                input.timeout,
            )
            .await?,
        )),
        "checkout" | "switch" => Ok(
            match prepare_branch_switch(
                state,
                validated_cwd,
                input.command,
                args,
                input.allowed_repos,
                input.timeout,
            )
            .await?
            {
                Some(branch) => PreparedArgs::BranchSwitch(branch),
                None => PreparedArgs::None,
            },
        ),
        "restore" => Ok(PreparedArgs::Restore(
            prepare_restore(
                state,
                validated_cwd,
                args,
                input.allowed_repos,
                input.timeout,
            )
            .await?,
        )),
        "branch" if is_branch_delete => Ok(
            match prepare_branch_delete(
                state,
                validated_cwd,
                args,
                input.allowed_repos,
                input.timeout,
            )
            .await?
            {
                Some(branch) => PreparedArgs::BranchDelete(branch),
                None => PreparedArgs::None,
            },
        ),
        _ => Ok(PreparedArgs::None),
    }
}

async fn prepare_operation_state(input: &GitCommandInput<'_>) -> Result<PreparedOperation, String> {
    let validated_cwd = canonicalize_cwd(input.cwd)?;
    let args = input.args.unwrap_or(&[]);
    let is_branch_delete = input.command == "branch" && parse_branch_delete_request(args).is_some();

    let conflicts_with_rebase = matches!(
        input.command,
        "push" | "commit" | "checkout" | "switch" | "pull"
    );
    let conflicts_with_cherry_pick = conflicts_with_rebase || input.command == "rebase";
    let needs_rebase_state = is_branch_delete
        || conflicts_with_cherry_pick
        || matches!(input.command, "reset" | "cherry-pick" | "restore");
    let rebase_state = if needs_rebase_state {
        Some(load_rebase_state_snapshot(validated_cwd.as_deref(), input.timeout).await?)
    } else {
        None
    };

    if conflicts_with_cherry_pick && let Some(state) = rebase_state.as_ref() {
        reject_conflicting_operation_during_cherry_pick(state, input.command)?;
    }

    if conflicts_with_rebase && let Some(state) = rebase_state.as_ref() {
        reject_conflicting_operation_during_rebase(state, input.command)?;
    }

    let prepared_args = prepare_command_args(
        input,
        validated_cwd.as_deref(),
        rebase_state.as_ref(),
        is_branch_delete,
    )
    .await?;

    if input.command == "push"
        && let Some(leased_push) = input.leased_push
    {
        let branch = require_attached_non_default_branch(
            validated_cwd.as_deref(),
            "leased push",
            input.timeout,
        )
        .await?;
        if branch != leased_push.branch {
            return Err(format!(
                "Blocked git push: leased destination must match the current branch {branch}"
            ));
        }
    }

    Ok(PreparedOperation {
        cwd: validated_cwd,
        prepared_args,
    })
}

async fn authorize_and_preflight_transfer(
    input: &GitCommandInput<'_>,
    prepared: &PreparedOperation,
) -> Result<Option<String>, String> {
    let config = GitConfig::new(prepared.cwd.as_deref(), input.timeout);
    let transfer_remote = if matches!(input.command, "push" | "fetch") {
        Some(
            effective_transfer_remote(
                &config,
                prepared.cwd.as_deref(),
                input.command,
                input.args.unwrap_or(&[]),
                input.leased_push,
                input.timeout,
            )
            .await?,
        )
    } else {
        None
    };

    let already_authorized = !matches!(prepared.prepared_args, PreparedArgs::None);

    if matches!(input.command, "add" | "commit") {
        let operation_name = format!("git {}", input.command);
        require_fetch_authorized_repository(
            prepared.cwd.as_deref(),
            input.allowed_repos,
            input.timeout,
            &operation_name,
        )
        .await?;
    } else if !already_authorized && input.command != "pull" && git_command_is_write(input.command)
    {
        let remote = transfer_remote.as_deref().unwrap_or("origin");
        let operation_name = if matches!(input.command, "push" | "fetch") {
            format!("git {}", input.command)
        } else {
            "git write command".to_string()
        };
        require_allowed_remote_with_config(
            &config,
            prepared.cwd.as_deref(),
            remote,
            input.allowed_repos,
            if input.command == "push" {
                RemoteDirection::Push
            } else {
                RemoteDirection::Fetch
            },
            input.timeout,
            &operation_name,
        )
        .await?;
    }

    if input.command == "push"
        && input.leased_push.is_none()
        && let Some(remote) = transfer_remote.as_deref()
    {
        check_configured_push_refspecs(&config, remote).await?;
    }

    if input.command == "pull" {
        require_clean_default_branch_for_pull(
            prepared.cwd.as_deref(),
            input.allowed_repos,
            input.timeout,
        )
        .await?;
    }

    Ok(transfer_remote)
}

fn apply_prepared_operation_args(
    cmd: &mut Command,
    prepared_args: PreparedArgs,
    additional_args: Option<&[String]>,
) {
    match prepared_args {
        PreparedArgs::Rebase(rebase) => {
            cmd.env("GIT_EDITOR", "true")
                .env("GIT_SEQUENCE_EDITOR", "true");
            match rebase {
                PreparedRebase::Start { base } => {
                    cmd.arg("--merge")
                        .arg("--no-autostash")
                        .arg("--no-update-refs")
                        .arg("--no-rebase-merges")
                        .arg("--no-fork-point")
                        .arg("--no-gpg-sign")
                        .arg("--no-verify")
                        .arg(base);
                }
                PreparedRebase::Continue => {
                    cmd.arg("--continue");
                }
                PreparedRebase::Abort => {
                    cmd.arg("--abort");
                }
            }
        }
        PreparedArgs::Reset(base) => {
            cmd.arg("--mixed").arg(base);
        }
        PreparedArgs::CherryPick(cherry_pick) => {
            cmd.env("GIT_EDITOR", "true");
            match cherry_pick {
                PreparedCherryPick::Start {
                    commit,
                    append_source_sha,
                    no_commit,
                } => {
                    cmd.arg("--strategy=ort").arg("--no-gpg-sign");
                    if append_source_sha {
                        cmd.arg("-x");
                    }
                    if no_commit {
                        cmd.arg("--no-commit");
                    }
                    cmd.arg(commit);
                }
                PreparedCherryPick::Continue => {
                    cmd.arg("--continue");
                }
                PreparedCherryPick::Abort => {
                    cmd.arg("--abort");
                }
            }
        }
        PreparedArgs::BranchSwitch(branch) => {
            cmd.arg("--no-guess").arg(branch);
        }
        PreparedArgs::Restore(paths) => {
            cmd.arg("--staged").arg("--worktree").arg("--");
            for path in paths {
                cmd.arg(path);
            }
        }
        PreparedArgs::BranchDelete(branch) => {
            cmd.arg("-d").arg("--").arg(branch);
        }
        PreparedArgs::None => {
            if let Some(additional_args) = additional_args {
                for arg in additional_args {
                    cmd.arg(arg);
                }
            }
        }
    }
}

fn build_git_command(
    input: &GitCommandInput<'_>,
    operation: PreparedOperation,
    transfer_remote: Option<&str>,
) -> Command {
    let mut cmd = Command::new("git");
    sanitize_git_environment(&mut cmd);

    if let Some(ref working_dir) = operation.cwd {
        cmd.arg("-C");
        cmd.arg(working_dir);
    }

    if input.command == "rebase" {
        cmd.arg("-c")
            .arg("core.hooksPath=/dev/null")
            .arg("-c")
            .arg("notes.rewrite.rebase=false")
            .arg("-c")
            .arg("rebase.defaultStrategy=ort")
            .arg("-c")
            .arg("rebase.autoStash=false")
            .arg("-c")
            .arg("rebase.updateRefs=false")
            .arg("-c")
            .arg("rebase.rebaseMerges=false")
            .arg("-c")
            .arg("rebase.forkPoint=false")
            .arg("-c")
            .arg("rebase.autoSquash=false")
            .arg("-c")
            .arg("rebase.rescheduleFailedExec=false")
            .arg("-c")
            .arg("commit.gpgSign=false");
    }
    if input.command == "cherry-pick" {
        cmd.arg("-c")
            .arg("core.hooksPath=/dev/null")
            .arg("-c")
            .arg("commit.gpgSign=false");
    }
    if input.command == "push" {
        let remote = transfer_remote.unwrap_or("origin");
        cmd.arg("-c")
            .arg("push.followTags=false")
            .arg(push_remote_mirror_override(remote))
            .arg("-c")
            .arg("push.recurseSubmodules=no")
            .env("GIT_MCP_REMOTE_MIRROR", "false");
    }
    if matches!(input.command, "fetch" | "pull") {
        cmd.env("GIT_CONFIG_COUNT", "2")
            .env("GIT_CONFIG_KEY_0", "fetch.recurseSubmodules")
            .env("GIT_CONFIG_VALUE_0", "false")
            .env("GIT_CONFIG_KEY_1", "submodule.recurse")
            .env("GIT_CONFIG_VALUE_1", "false");
    }
    cmd.arg(input.command);

    if matches!(input.command, "diff" | "log" | "show") {
        cmd.arg("--no-ext-diff").arg("--no-textconv");
    }

    let caller_supplied_push_no_verify = input
        .args
        .unwrap_or(&[])
        .iter()
        .take_while(|arg| arg.as_str() != "--")
        .any(|arg| arg == "--no-verify");
    if input.command == "commit" {
        // Keep hook suppression independent of Git's option parsing: an
        // abbreviated value-taking option can consume a caller token that the
        // safety scanner does not recognize as an option.
        cmd.arg("--no-verify");
    }
    if input.command == "push" && !caller_supplied_push_no_verify {
        cmd.arg("--no-verify");
    }

    apply_prepared_operation_args(&mut cmd, operation.prepared_args, input.args);
    cmd
}

#[rmcp::tool_router(server_handler)]
impl GitServer {
    /// Runs canonical Git subcommands. Defaults to read-only. Starting with --write enables clean existing local branch switching, constrained restore on non-default branches, safe non-force branch -d, clean default-branch fast-forward pull, constrained remote rebase/reset and explicit leased push, plus the existing limited branch setup, stash, and allowlisted transfer operations.
    #[tool(
        description = "Canonical Git commands; configured aliases are rejected. Read-only by default. With --write, allow clean switching to existing local branches (`switch <branch>`, `checkout <branch>`), constrained `restore --staged --worktree [--] <path...>` on an attached non-default branch, safe non-force `branch -d <local-branch>`, clean default-branch pull --ff-only, branch creation, local add/commit through any configured Fetch-authorized remote, authorized fetch/push, and constrained stash operations. Rebase accepts exactly <configured-remote>/main or /master on a clean attached non-default branch, or --continue/--abort for an active rebase. Cherry-pick accepts only single non-merge commits as [-x] [--no-commit|-n] <commit> on a clean attached non-default branch, or --continue/--abort for an active single-commit cherry-pick. Reset accepts only --mixed <configured-remote>/main|master from a clean attached task branch when the cached remote-tracking base is a strict ancestor; main/master cannot be reset. Reset, restore, branch -d, local branch switch, and cherry-pick start are blocked during any rebase, merge, cherry-pick, revert, bisect, sequencer, or am operation. Rebase starts authorize their selected remote; local branch switch, restore, branch -d, cherry-pick, and rebase controls use repository Fetch authorization. Continue supports only validated merge-backend pick replay, never unresolved conflicts or unsafe sequencer state. Active rebase or cherry-pick blocks push, commit, checkout, switch, pull, restore, branch -d, and conflicting rebase/cherry-pick starts. Forced push accepts only --force-with-lease=refs/heads/<current-branch>:<full-40-or-64-hex> <remote> HEAD:refs/heads/<same-branch> from an attached non-main/master branch; stale leases and other force forms are rejected. Push/fetch authorize their configured remote URLs against --allow-repo. Fetch accepts no arguments or one remote; push options are limited to -u/--set-upstream, --no-verify, and --, whose first positional value is still an authorized remote. Every push disables config-driven follow-tags, selected-remote mirror, and recursive-submodule updates; ordinary pushes reject configured force/delete refspec defaults. Stash push accepts exactly push --include-untracked --message opencode-branch-setup; stash apply accepts --index, -q/--quiet, and at most one full stash object ID or stash@{<digits>}. Other destructive operations remain blocked. Use help or help <subcommand> for discovery."
    )]
    async fn git_command(
        &self,
        Parameters(GitCommandRequest { command, args, cwd }): Parameters<GitCommandRequest>,
        ctx: RequestContext<RoleServer>,
    ) -> String {
        let _timer = CallTimer::new_with_args(
            PREFIX,
            "git_command",
            format_args!(
                "command={}, args={:?}, cwd={:?}, server_write={}",
                command, args, cwd, self.write
            ),
        );
        let error_response =
            |error: String| serialize_execution_for_mode(CmdResult::err(error), self.tool_mode);
        let args_vec = args.as_deref().unwrap_or(&[]);
        let leased_push = match check_git_safety(&command, args_vec, self.write) {
            Ok(leased_push) => leased_push,
            Err(error) => return error_response(error),
        };
        let input = GitCommandInput {
            command: &command,
            args: args.as_deref(),
            cwd: cwd.as_deref(),
            allowed_repos: &self.allowed_repos,
            timeout: self.timeout,
            leased_push,
        };
        let operation = match prepare_operation_state(&input).await {
            Ok(operation) => operation,
            Err(error) => return error_response(error),
        };
        let transfer_remote = match authorize_and_preflight_transfer(&input, &operation).await {
            Ok(remote) => remote,
            Err(error) => return error_response(error),
        };
        let mut cmd = build_git_command(&input, operation, transfer_remote.as_deref());
        let progress = progress_reporter(ctx.peer.clone(), ctx.meta.get_progress_token());
        serialize_execution_for_mode(
            run_cmd(
                &mut cmd,
                PREFIX,
                &format!("git {}", command),
                self.timeout,
                progress,
            )
            .await,
            self.tool_mode,
        )
    }
}
