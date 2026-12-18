use super::{parse_branch_delete_request, parse_branch_switch_target, parse_restore_request};

#[path = "option_safety.rs"]
mod option_safety;

const WRITE_COMMANDS: &[&str] = &[
    "push",
    "fetch",
    "commit",
    "add",
    "checkout",
    "switch",
    "pull",
    "stash",
    "rebase",
    "reset",
    "cherry-pick",
    "restore",
];

pub(crate) fn git_command_is_write(command: &str) -> bool {
    WRITE_COMMANDS.contains(&command)
}

fn is_allowed_stash_reference(arg: &str) -> bool {
    if (arg.len() == 40 || arg.len() == 64) && arg.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return true;
    }

    let Some(index) = arg
        .strip_prefix("stash@{")
        .and_then(|reference| reference.strip_suffix('}'))
    else {
        return false;
    };
    !index.is_empty() && index.bytes().all(|byte| byte.is_ascii_digit())
}

fn check_stash_safety(args: &[String]) -> Result<(), String> {
    let Some(subcommand) = args.first() else {
        return Err(
            "Blocked git stash invocation: only constrained `stash push` and `stash apply` are allowed"
                .to_string(),
        );
    };

    if subcommand == "push" {
        if args
            != [
                "push",
                "--include-untracked",
                "--message",
                "opencode-branch-setup",
            ]
        {
            return Err(
                "Blocked git stash push invocation: branch setup requires exactly `stash push --include-untracked --message opencode-branch-setup`"
                    .to_string(),
            );
        }
        return Ok(());
    }

    if subcommand != "apply" {
        return Err(format!(
            "Blocked git stash subcommand: {}. Only constrained `stash push` and `stash apply` are allowed",
            subcommand
        ));
    }

    let mut stash_reference = false;
    for arg in &args[1..] {
        if matches!(arg.as_str(), "--index" | "-q" | "--quiet") {
            continue;
        }
        if is_allowed_stash_reference(arg) {
            if stash_reference {
                return Err(
                    "Blocked git stash apply invocation: at most one stash reference is allowed"
                        .to_string(),
                );
            }
            stash_reference = true;
            continue;
        }
        return Err(format!(
            "Blocked git stash apply argument: {}. Allowed arguments are --index, -q, --quiet, and at most one full stash object ID or stash@{{<digits>}} reference",
            arg
        ));
    }

    // No reference intentionally means the latest stash, matching `git stash apply`.
    Ok(())
}

fn check_push_safety(args: &[String]) -> Result<Option<LeasedPush<'_>>, String> {
    if args.iter().any(|arg| arg.starts_with("--force-with-lease")) {
        return parse_leased_push(args);
    }

    let mut separator_seen = false;

    for arg in args {
        if arg == "--" {
            if separator_seen {
                return Err(
                    "Blocked git push invocation: only one `--` separator is allowed".to_string(),
                );
            }
            separator_seen = true;
            continue;
        }

        if arg.starts_with('+') || arg.starts_with(':') {
            return Err(format!("Blocked dangerous push refspec: {}", arg));
        }

        if arg.starts_with('-') && !matches!(arg.as_str(), "-u" | "--set-upstream" | "--no-verify")
        {
            return Err(format!(
                "Blocked unsupported or dangerous git push argument: {}",
                arg
            ));
        }
    }

    Ok(None)
}

#[derive(Clone, Copy)]
pub(crate) struct LeasedPush<'a> {
    pub(crate) remote: &'a str,
    pub(crate) branch: &'a str,
}

pub(crate) fn is_full_object_id(value: &str) -> bool {
    (value.len() == 40 || value.len() == 64) && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn parse_leased_push(args: &[String]) -> Result<Option<LeasedPush<'_>>, String> {
    if !args.iter().any(|arg| arg.starts_with("--force-with-lease")) {
        return Ok(None);
    }

    let mut no_verify_seen = false;
    let mut command_args = Vec::with_capacity(args.len());
    for arg in args {
        if arg == "--no-verify" {
            if no_verify_seen {
                return Err(
                    "Blocked git push invocation: the exact leased push allows at most one --no-verify"
                        .to_string(),
                );
            }
            no_verify_seen = true;
        } else {
            command_args.push(arg.as_str());
        }
    }

    let [lease, remote, refspec] = command_args.as_slice() else {
        return Err(
            "Blocked git push invocation: a leased push requires exactly --force-with-lease=refs/heads/<branch>:<full-sha> <remote> HEAD:refs/heads/<branch>"
                .to_string(),
        );
    };
    let lease = lease
        .strip_prefix("--force-with-lease=refs/heads/")
        .ok_or_else(|| {
            "Blocked git push invocation: --force-with-lease requires an explicit full expected SHA for refs/heads/<branch>"
                .to_string()
        })?;
    let (branch, expected) = lease.split_once(':').ok_or_else(|| {
        "Blocked git push invocation: --force-with-lease requires an explicit full expected SHA for refs/heads/<branch>"
            .to_string()
    })?;
    if branch.is_empty() || !is_full_object_id(expected) {
        return Err(
            "Blocked git push invocation: --force-with-lease requires a full 40- or 64-character hexadecimal expected SHA"
                .to_string(),
        );
    }
    if refspec != &format!("HEAD:refs/heads/{branch}") {
        return Err(
            "Blocked git push invocation: a leased push must target HEAD:refs/heads/<same-branch>"
                .to_string(),
        );
    }
    if !is_safe_configured_remote_name(remote) {
        return Err(
            "Blocked git push invocation: a leased push requires one configured remote name"
                .to_string(),
        );
    }

    Ok(Some(LeasedPush { remote, branch }))
}

#[derive(Clone, Copy)]
pub(crate) enum RebaseRequest<'a> {
    Start {
        remote: &'a str,
        branch: &'static str,
    },
    Continue,
    Abort,
}

#[derive(Clone, Copy)]
pub(crate) struct RemoteDefaultBranch<'a> {
    pub(crate) remote: &'a str,
    pub(crate) branch: &'static str,
}

fn parse_remote_default_branch_target<'a>(
    target: &'a str,
    operation: &str,
) -> Result<RemoteDefaultBranch<'a>, String> {
    let (remote, branch) = if let Some(remote) = target.strip_suffix("/main") {
        (remote, "main")
    } else if let Some(remote) = target.strip_suffix("/master") {
        (remote, "master")
    } else {
        return Err(format!(
            "Blocked git {operation} invocation: only one configured-remote/main or configured-remote/master target is allowed"
        ));
    };
    if !is_safe_configured_remote_name(remote) {
        return Err(format!(
            "Blocked git {operation} invocation: target must be a configured remote name followed by /main or /master"
        ));
    }
    Ok(RemoteDefaultBranch { remote, branch })
}

pub(crate) fn parse_reset_request(args: &[String]) -> Result<RemoteDefaultBranch<'_>, String> {
    if args.len() != 2 || args[0] != "--mixed" {
        return Err(
            "Blocked git reset invocation: only exactly `reset --mixed <configured-remote>/main` or `reset --mixed <configured-remote>/master` is allowed"
                .to_string(),
        );
    }
    parse_remote_default_branch_target(&args[1], "reset")
}

#[derive(Clone, Copy)]
pub(crate) enum CherryPickRequest<'a> {
    Start {
        commit: &'a str,
        append_source_sha: bool,
        no_commit: bool,
    },
    Continue,
    Abort,
}

pub(crate) fn parse_cherry_pick_request(args: &[String]) -> Result<CherryPickRequest<'_>, String> {
    const USAGE: &str = "Blocked git cherry-pick invocation: use `cherry-pick [-x] [--no-commit|-n] <commit>`, `cherry-pick --continue`, or `cherry-pick --abort`";

    match args {
        [arg] if arg == "--continue" => return Ok(CherryPickRequest::Continue),
        [arg] if arg == "--abort" => return Ok(CherryPickRequest::Abort),
        [] => return Err(USAGE.to_string()),
        _ => {}
    }

    let mut append_source_sha = false;
    let mut no_commit = false;
    let mut commit: Option<&str> = None;

    for arg in args {
        match arg.as_str() {
            "-x" => {
                if append_source_sha {
                    return Err(USAGE.to_string());
                }
                append_source_sha = true;
            }
            "-n" | "--no-commit" => {
                if no_commit {
                    return Err(USAGE.to_string());
                }
                no_commit = true;
            }
            value if value.starts_with('-') => {
                return Err(USAGE.to_string());
            }
            value => {
                if commit.is_some()
                    || value.is_empty()
                    || value.chars().any(char::is_control)
                    || value.contains("..")
                {
                    return Err(USAGE.to_string());
                }
                commit = Some(value);
            }
        }
    }

    let Some(commit) = commit else {
        return Err(USAGE.to_string());
    };

    Ok(CherryPickRequest::Start {
        commit,
        append_source_sha,
        no_commit,
    })
}

pub(crate) fn parse_rebase_request(args: &[String]) -> Result<RebaseRequest<'_>, String> {
    match args {
        [arg] if arg == "--continue" => Ok(RebaseRequest::Continue),
        [arg] if arg == "--abort" => Ok(RebaseRequest::Abort),
        [target] => {
            let target = parse_remote_default_branch_target(target, "rebase")?;
            Ok(RebaseRequest::Start {
                remote: target.remote,
                branch: target.branch,
            })
        }
        _ => Err(
            "Blocked git rebase invocation: use exactly `rebase <configured-remote>/main`, `rebase <configured-remote>/master`, `rebase --continue`, or `rebase --abort`"
                .to_string(),
        ),
    }
}

fn check_fetch_safety(args: &[String]) -> Result<(), String> {
    if args.is_empty() {
        return Ok(());
    }

    if args.len() != 1 {
        return Err(
            "Blocked git fetch invocation: only one configured remote name is allowed; fetch options and refspecs are blocked"
                .to_string(),
        );
    }

    let remote = &args[0];
    if remote.starts_with('-')
        || remote.starts_with('+')
        || remote.starts_with(':')
        || remote.contains(':')
    {
        return Err(format!(
            "Blocked git fetch argument: {}. Fetch accepts only one configured remote name",
            remote
        ));
    }

    Ok(())
}

fn is_allowed_branch_listing_argument(arg: &str) -> bool {
    if arg.starts_with("--") {
        if let Some((option, value)) = arg.split_once('=') {
            return !value.is_empty()
                && matches!(
                    option,
                    "--abbrev"
                        | "--color"
                        | "--column"
                        | "--contains"
                        | "--format"
                        | "--merged"
                        | "--no-contains"
                        | "--no-merged"
                        | "--points-at"
                        | "--sort"
                );
        }

        return matches!(
            arg,
            "--abbrev"
                | "--all"
                | "--color"
                | "--column"
                | "--ignore-case"
                | "--list"
                | "--no-abbrev"
                | "--no-color"
                | "--no-column"
                | "--remotes"
                | "--show-current"
                | "--verbose"
        );
    }

    let Some(short_options) = arg.strip_prefix('-') else {
        return false;
    };
    !short_options.is_empty()
        && short_options
            .bytes()
            .all(|option| matches!(option, b'a' | b'i' | b'l' | b'r' | b'v'))
}

pub(crate) fn check_git_safety<'a>(
    command: &str,
    args: &'a [String],
    write: bool,
) -> Result<Option<LeasedPush<'a>>, String> {
    validate_git_command(command, write)?;
    let (leased_push, branch_delete) = validate_git_command_args(command, args, write)?;
    option_safety::validate_global_git_args(command, args, leased_push.is_some(), branch_delete)?;
    Ok(leased_push)
}

fn validate_git_command(command: &str, write: bool) -> Result<(), String> {
    if command.starts_with('-') {
        return Err(format!(
            "Blocked git option used as subcommand: {}",
            command
        ));
    }

    let read_only_commands = [
        "help",
        "log",
        "blame",
        "diff",
        "show",
        "status",
        "rev-parse",
        "describe",
        "ls-files",
        "grep",
        "cat-file",
        "branch",
        "tag",
        "ls-tree",
        "for-each-ref",
        "shortlog",
        "name-rev",
        "merge-base",
    ];
    if read_only_commands.contains(&command) {
        // Continue into argument checks below.
    } else if git_command_is_write(command) {
        if !write {
            return Err(format!(
                "Blocked non-read-only git command because the server was not started with --write: {}",
                command
            ));
        }
    } else {
        return Err(format!(
            "Blocked unsupported git command: {}. Use one of the advertised read-only commands, or the constrained write commands when the server is started with --write.",
            command
        ));
    }
    Ok(())
}

fn validate_git_command_args<'a>(
    command: &str,
    args: &'a [String],
    write: bool,
) -> Result<(Option<LeasedPush<'a>>, bool), String> {
    let creates_or_switches_branch = matches!(command, "checkout" | "switch");
    if creates_or_switches_branch {
        let creates_branch = accepts_branch_creation_arguments(command, args);
        let switches_to_existing_branch = parse_branch_switch_target(args).is_some();
        if !write || (!creates_branch && !switches_to_existing_branch) {
            return Err(format!(
                "Blocked git {command} invocation: only {} or switching to an existing local branch (`{command} <branch>`) is allowed with --write; received arguments {args:?}",
                branch_creation_usage(command)
            ));
        }
    }

    if command == "pull" && args != ["--ff-only"] {
        return Err(
            "Blocked git pull invocation: branch setup requires exactly `pull --ff-only`"
                .to_string(),
        );
    }

    let mut branch_delete = false;
    if command == "branch" {
        if let Some(target) = parse_branch_delete_request(args) {
            if !write {
                return Err(
                    "Blocked non-read-only git command because the server was not started with --write: branch -d"
                        .to_string(),
                );
            }
            if matches!(target, "main" | "master") {
                return Err(
                    "Blocked git branch -d: main and master are protected default branches"
                        .to_string(),
                );
            }
            branch_delete = true;
        } else if args
            .iter()
            .any(|arg| !is_allowed_branch_listing_argument(arg))
        {
            return Err(
                "Blocked branch mutation or unsupported branch listing argument".to_string(),
            );
        }
    }

    if command == "tag" && args.iter().any(|arg| !arg.starts_with('-')) {
        return Err("Blocked tag creation".to_string());
    }

    let leased_push = if command == "push" {
        check_push_safety(args)?
    } else {
        None
    };

    if command == "rebase" {
        parse_rebase_request(args)?;
    }

    if command == "reset" {
        parse_reset_request(args)?;
    }

    if command == "cherry-pick" {
        parse_cherry_pick_request(args)?;
    }

    if command == "restore" {
        parse_restore_request(args)?;
    }

    if command == "fetch" {
        check_fetch_safety(args)?;
    }

    if command == "stash" {
        check_stash_safety(args)?;
    }

    Ok((leased_push, branch_delete))
}

fn branch_creation_usage(command: &str) -> &'static str {
    match command {
        "checkout" => "`checkout -b <branch> [<start-point>]`",
        "switch" => {
            "`switch -c <branch> [<start-point>]` or `switch --create <branch> [<start-point>]`"
        }
        _ => unreachable!("branch creation is checked only for checkout and switch"),
    }
}

fn accepts_branch_creation_arguments(command: &str, args: &[String]) -> bool {
    let Some(creation_flag) = args.first().map(String::as_str) else {
        return false;
    };
    let accepted_flag = match command {
        "checkout" => creation_flag == "-b",
        "switch" => matches!(creation_flag, "-c" | "--create"),
        _ => false,
    };
    if !accepted_flag || !matches!(args.len(), 2 | 3) {
        return false;
    }

    args[1..].iter().all(|argument| {
        !argument.is_empty()
            && !argument.starts_with('-')
            && !argument.chars().any(char::is_control)
    })
}

pub(crate) fn is_safe_configured_remote_name(remote: &str) -> bool {
    // Keep names within the ref-like subset used by generated Git config keys
    // and command arguments. Slash, dots, UTF-8, and `=` are safe here; other
    // option/config punctuation is excluded before any Git command is built.
    !remote.is_empty()
        && remote.len() <= 1024
        && !remote.starts_with(['-', '.'])
        && !remote.ends_with(['.', '/'])
        && !remote.contains("..")
        && !remote.contains("//")
        && remote.split('/').all(|component| {
            !component.is_empty() && !component.starts_with('.') && !component.ends_with(".lock")
        })
        && remote.chars().all(|character| {
            character.is_ascii_alphanumeric()
                || matches!(character, '.' | '_' | '-' | '/' | '=')
                || (!character.is_ascii() && !character.is_control() && !character.is_whitespace())
        })
}
