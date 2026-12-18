# git-mcp

`git-mcp` is an MCP server for running native Git commands.

For accepted commands and repository preflight, a native `git` executable must
be on the MCP server process's host `PATH`.

Built with [`rmcp`](https://github.com/modelcontextprotocol/rust-sdk), the official Rust MCP SDK.

## Server arguments

| Argument | Default | Purpose / restrictions |
| --- | --- | --- |
| `--bind [HOST:PORT]` | unset (stdio); bare `--bind` selects `127.0.0.1:8080` | Serve Streamable HTTP instead of stdio. With `--write`, the bind must be loopback; read-only HTTP binds are not restricted to loopback. HTTP is unauthenticated; see [HTTP write mode](#http-write-mode) and the [workspace HTTP trust model](../cmd-mcp/README.md#http-trust-model). |
| `--write` | `false` | Enable only the constrained write/transfer commands below. Every write also requires a non-empty `--allow-repo` list. Non-loopback HTTP binds are refused in write mode; see [blocked commands](#blocked-commands). |
| `--allow-repo OWNER/REPO\|HOST/OWNER/REPO` | empty list | Repeatable host-aware allow-list for writes and configured transfer destinations. `OWNER/REPO` defaults to `github.com`; explicit host identities and supported Git URL forms preserve the host, configured destinations must carry an explicit host, and invalid identities fail startup. See [repository and transfer authorization](#repository-and-transfer-authorization) and [repository identity parsing](../git-support/README.md). |
| `--timeout-seconds SECONDS` | `300` seconds; `1..=1800` | Hard wall-clock deadline for each external Git command, including authorization preflight and output draining; the child is killed on timeout or cancellation, and progress does not extend the deadline. |
| `-h, --help` | not requested | Print CLI usage and exit. |

## Available commands

| Interface | Command/tool | Purpose / restrictions |
| --- | --- | --- |
| MCP tool | `git_command` | Runs one canonical Git subcommand with literal arguments and optional `cwd`. Configured Git aliases and a `command` value beginning with `-` are rejected; the latter prevents global-option bypasses such as `git -c alias.x=!... x`. |
| `git_command.command` (read-only) | `help`, `log`, `blame`, `diff`, `show`, `status`, `rev-parse`, `describe`, `ls-files`, `grep`, `cat-file`, `branch`, `tag`, `ls-tree`, `for-each-ref`, `shortlog`, `name-rev`, `merge-base` | These exact canonical commands are read-only; `branch` accepts listing forms only and `tag` cannot create tags. See [blocked commands and argument policy](#blocked-commands). |
| `git_command.command` (`branch`, read-only) | Short listing clusters containing only `a`, `i`, `l`, `r`, and `v` (for example `-avv`); no-value flags `--abbrev`, `--all`, `--color`, `--column`, `--ignore-case`, `--list`, `--no-abbrev`, `--no-color`, `--no-column`, `--remotes`, `--show-current`, `--verbose` | Listing only in read-only mode. Positional names/patterns, unknown flags, mixed short clusters, and mutation options (other than exact `--write` `branch -d <local-branch>`) are blocked. |
| `git_command.command` (`branch`, read-only) | `--option=value` for `--abbrev`, `--color`, `--column`, `--contains`, `--format`, `--merged`, `--no-contains`, `--no-merged`, `--points-at`, `--sort` | Branch selectors and formatting/sort values must use a single `--option=value` argument with a nonempty value. |
| `git_command.command` (`--write`) | `push`, `fetch`, `commit`, `add`, `checkout`, `switch`, `pull`, `stash`, `rebase`, `reset`, `cherry-pick`, `restore`, `branch -d` | Each write needs `--write` and an allowed repository. Branch changes, restore, branch deletion, pull, rebase, cherry-pick, reset, transfer, and stash arguments have narrow command-specific grammars; `push`/`fetch` require authorized configured remotes, and the only forced push is an exact full-SHA same-branch expected lease. Local `add`/`commit`, existing-branch `switch`/`checkout`, `restore`, `branch -d`, `cherry-pick`, and rebase controls require a Fetch-authorized remote. See [blocked commands](#blocked-commands), [repository and transfer authorization](#repository-and-transfer-authorization), [constrained rebases and leased pushes](#constrained-rebases-and-leased-pushes), and [task-branch rebuilds](#rebuilding-a-published-task-branch). |
| `git_command.command` (`--write`, `checkout`) | `checkout -b <branch> [<start-point>]`; `checkout <existing-local-branch>` | These are the only accepted checkout forms. Creation branch and optional start-point values must be nonempty, must not start with `-`, and must contain no control characters. Existing-branch switches require a clean working tree and index, no active Git operation, Fetch authorization, and an existing local `refs/heads/<branch>` (invoked with `--no-guess`; no remote-tracking DWIM, force flags, or pathspecs). |
| `git_command.command` (`--write`, `switch`) | `switch -c <branch> [<start-point>]`; `switch --create <branch> [<start-point>]`; `switch <existing-local-branch>` | These are the only accepted switch forms. Creation branch and optional start-point values must be nonempty, must not start with `-`, and must contain no control characters. Existing-branch switches require a clean working tree and index, no active Git operation, Fetch authorization, and an existing local `refs/heads/<branch>` (invoked with `--no-guess`; no remote-tracking DWIM, force flags, or pathspecs). `switch -c` is allowed only for this exact branch-creation grammar. |
| `git_command.command` (`--write`, `restore`) | `restore --staged --worktree [--] <path...>` (including `.`) | Discards staged and worktree changes from `HEAD` on an attached non-default branch (`main`, `master`, and detached `HEAD` are blocked) when no Git operation is active and the repository is Fetch-authorized. `--source` and all other flags are blocked; paths must stay inside the repository root without `..` traversal, absolute paths, leading `-`, or `:` pathspec magic. |
| `git_command.command` (`--write`, `branch -d`) | `branch -d <local-branch>` | Safe non-force deletion of one existing local branch (`refs/heads/<local-branch>`) when no Git operation is active and the repository is Fetch-authorized. Never deletes `main`, `master`, or the current `HEAD` branch. `-D`, `--delete`, `-f`/`--force`, multiple targets, and read-only `branch -d` remain blocked. |
| `git_command.command` (`--write`, `rebase`) | `rebase <configured-remote>/main`; `rebase <configured-remote>/master`; `rebase --continue`; `rebase --abort` | Exactly one form is accepted; no other options or arguments. Start and continuation constraints are described under [constrained rebases and leased pushes](#constrained-rebases-and-leased-pushes). |
| `git_command.command` (`--write`, `cherry-pick`) | `cherry-pick [-x] [--no-commit|-n] <commit>`; `cherry-pick --continue`; `cherry-pick --abort` | Single non-merge commit only on a clean attached non-default branch when no other Git operation is active. Runs non-interactively (`GIT_EDITOR=true`) with hooks and GPG signing disabled (`core.hooksPath=/dev/null`, `commit.gpgSign=false`, `--strategy=ort`, `--no-gpg-sign`). Controls require active `CHERRY_PICK_HEAD` without multi-commit `sequencer` state; while active, `add` and `--continue`/`--abort` are allowed while conflicting commands (`push`, `commit`, `checkout`, `switch`, `pull`, `rebase`, `reset`, and another `cherry-pick`) are blocked. |
| `git_command.command` (`--write`, `stash push`) | `stash push --include-untracked --message opencode-branch-setup` | This exact form captures tracked, staged, and untracked state for branch-setup recovery; path-scoped or caller-defined variants are blocked. |
| `git_command.command` (`--write`, `stash apply`) | `stash apply` with any number of `--index`, `-q`, or `--quiet` arguments and at most one optional full 40- or 64-character hexadecimal object ID or `stash@{<digits>}` reference | Applying without a reference uses the latest stash. All other stash operations and arguments are blocked. |

## Usage

Example:
```
git_command(command="log", args=["--oneline", "--all"], cwd="/path/to/repo")
```

### Stdio (default)

The MCP client spawns the binary and communicates over stdin/stdout. This uses
RMCP's `transport-io` feature; see the [version-pinned rmcp 3.12.0 documentation](https://docs.rs/rmcp/3.12.0/rmcp/).

```bash
git-mcp

git-mcp --timeout-seconds 900
```

Example write-enabled launch:

```bash
git-mcp --write --allow-repo owner/repo
```

### Repository and transfer authorization

The optional `cwd` parameter can point at any local repository the process can access. Read-only commands are allowed regardless of `--allow-repo`. Write commands require both `--write` and a non-empty `--allow-repo` list. Transfer operations require a configured remote whose repository matches one of the repeatable entries. Push and fetch validate every configured URL value and every effective destination returned by native `git remote get-url --all` (with `--push` for push): push checks all `remote.<name>.pushurl` values when present, otherwise all `remote.<name>.url` values; fetch checks all `remote.<name>.url` values. This includes Git's `url.*.insteadOf` and `pushInsteadOf` expansions, so a configured URL that rewrites to an unallowlisted host or repository is blocked before transfer. Unallowlisted or ambiguous destinations, raw URL targets, and multi-remote fetches are blocked; raw configured URL values are not included in authorization diagnostics. Git subprocesses remove inherited `GIT_*` environment overrides before both preflight and execution, preventing environment-driven repository/config redirection while retaining non-Git environment such as `SSH_AUTH_SOCK`. Fetch accepts only no arguments or one configured remote name; caller-supplied fetch options and refspecs are blocked. A push `--` ends option parsing but not remote selection: its first following positional value is still authorized as the configured repository, and later values are refspecs. Ordinary pushes reject configured `remote.<name>.push` refspecs beginning with `+` or `:` even when explicit refspecs are supplied. For the exact `pull --ff-only` path on `main` or `master`, the configured remote selected by `branch.<actual-branch>.remote` is validated against that allowlist before Git runs; callers cannot select a different pull remote. Rebase and reset starts authorize their explicitly selected configured remote. Local `add` and `commit`, existing-branch `switch`/`checkout`, `restore`, `branch -d`, `cherry-pick` start/`--continue`/`--abort`, plus `add`/continue/abort during an active rebase or cherry-pick, require at least one configured remote whose Fetch identity matches `--allow-repo`. This repository-identity gate accepts any remote name (including `upstream`) and fails when none can be authorized; a non-empty allow-list alone does not authorize local writes or controls in an unrelated repository. Other ordinary local writes retain their existing `origin` gate.

Every native fetch and pull also receives command-local
`fetch.recurseSubmodules=false` and `submodule.recurse=false` settings, so
repository config cannot start recursive submodule transfers or updates. These
overrides do not persistently change repository config.

### Constrained rebases and leased pushes

Starting a rebase requires a clean working directory and an attached branch
other than `main` or `master`; the
selected remote must be allowlisted and its cached remote-tracking ref must
resolve to a commit. The server forces the merge backend and built-in `ort`
strategy, disables autostash, update-refs, notes rewriting, hooks, and editors.
Published task branches are allowed. During an active rebase, conflict staging
with `add`, `--continue`, and `--abort` require at least one configured remote
whose Fetch identity matches `--allow-repo`; the remote need not be `origin`.
The gate fails closed when there is no configured or authorized remote.

Continuation is deliberately narrow: apply-backend state and simultaneous
`rebase-merge`/`rebase-apply` state are refused. For merge-backend state, the
bounded UTF-8 `git-rebase-todo` must contain only `pick`/`p` replay instructions
(blank lines and comments are ignored); `done` and the optional todo backup are
validated the same way. The `orig-head` and `onto` state files must be full
40- or 64-hex object IDs. Persisted autostash, extra-ref update/deletion,
custom-strategy, signing, fixup/squash, and rescheduled-exec state is rejected;
the presence of normal `rewritten-list`/`rewritten-pending` bookkeeping produced
while replaying commits does not block continuation. Malformed or oversized
state files and every todo command other than `pick`/`p` (including `exec`,
`update-ref`, `merge`, `label`, and `reset`) are rejected. All conflicts must
be staged, and continue is blocked when the
original branch recorded in rebase state is `main` or `master`. Authorized
abort skips the todo/continuation policy and can recover a pending unsupported
todo or `update-refs` state, but it refuses persisted `autostash` or
`refs-to-delete` metadata rather than executing those rollback effects. While a
rebase is active, `push`, `commit`, `checkout`, `switch`, `pull`, and another
rebase are blocked.

Forced push is accepted only as the exact
`--force-with-lease=refs/heads/<current-branch>:<full-40-or-64-hex-sha> <remote>
HEAD:refs/heads/<same-branch>` form (with at most one `--no-verify`). The branch
must be attached and non-default, and the configured push destination must be
allowlisted. Git enforces the expected lease and rejects a stale expected tip.
Every push uses per-command Git config to disable `push.followTags`, the selected
`remote.<remote>.mirror`, and recursive submodule pushes; these overrides do not
persistently change repository config. Ordinary non-leased pushes also reject
configured force/delete refspec defaults; leased pushes use their exact explicit
refspec instead of configured defaults. Other forced push forms remain blocked.

### Rebuilding a published task branch

The only allowed reset is exact `reset --mixed <configured-remote>/main` or
`reset --mixed <configured-remote>/master`. It requires a clean tracked and
untracked tree, an attached non-main/master branch, an allowlisted selected
remote, and a cached remote-tracking commit that is a strict ancestor of `HEAD`.
The server resolves that full commit ID before invoking native Git. Mixed reset
preserves the working tree while moving the task branch and clearing its index
to the base. Reset is refused during a rebase, merge, cherry-pick, revert,
bisect, sequencer, or Git-am operation. `main` and `master` are protected
locally even when the remote has no branch protection; leased pushes from a
task branch remain restricted to that same branch.

For example, with the server started using `--write --allow-repo owner/repo`,
save the published tip before rebuilding, then use it as the expected lease:

```text
git_command(command="fetch", args=["upstream"])
git_command(command="rev-parse", args=["refs/remotes/upstream/topic"])  # save full SHA
git_command(command="reset", args=["--mixed", "upstream/main"])
git_command(command="add", args=["-A"])
git_command(command="commit", args=["-m", "rebuild task"])
git_command(command="push", args=["--force-with-lease=refs/heads/topic:<saved-full-sha>", "upstream", "HEAD:refs/heads/topic"])
```

OpenCode V2 local-server configuration (adapt the schema for other harnesses):
```json
{
  "$schema": "https://opencode.ai/config.json",
  "mcp": {
    "servers": {
      "git": {
        "type": "local",
        "command": ["git-mcp"],
        "codemode": false
      }
    }
  }
}
```

### Streamable HTTP (`--bind`)

Serves the MCP protocol over [Streamable HTTP](https://modelcontextprotocol.io/specification/2025-03-26/basic/transports#streamable-http)
for network-accessible setups (e.g., container-to-host).
Uses RMCP's `transport-streamable-http-server` feature with
[axum](https://github.com/tokio-rs/axum); see the [version-pinned rmcp 3.12.0 documentation](https://docs.rs/rmcp/3.12.0/rmcp/).

```bash
git-mcp --bind

git-mcp --bind 0.0.0.0:9090
```

OpenCode V2 remote-server configuration (same-host URL; adapt the schema for other harnesses):
```json
{
  "$schema": "https://opencode.ai/config.json",
  "mcp": {
    "servers": {
      "git": {
        "type": "remote",
        "url": "http://127.0.0.1:9090/mcp",
        "codemode": false
      }
    }
  }
}
```

The HTTP endpoint is unauthenticated and should be exposed only to trusted
clients. The `127.0.0.1` client URL above is for a client on the same host. A
container client can use `host.docker.internal` directly in its URL; Docker
Desktop provides it, while Linux clients can map it with
`--add-host=host.docker.internal:host-gateway`. A numeric host-gateway address
also works, subject to the server's bind policy. `--write` remains loopback-only,
so direct bridge access is unavailable in write mode. The shared HTTP policy
accepts only `localhost`, the exact case-insensitive
`host.docker.internal` alias, or numeric-IP Host authorities with an optional
valid port; other DNS authorities and every request carrying `Origin` are
rejected before MCP dispatch. These checks are not authentication; see the
[workspace HTTP trust model](../cmd-mcp/README.md#http-trust-model).

## Safety

### Direct command execution

Commands are spawned via `Command::new("git").arg(...)` which does **not** invoke a shell. Arguments are passed directly to the OS via `execve`, so shell metacharacters (`;`, `&&`, `|`, `$()`) are treated as literal characters.

Git subprocess startup removes inherited environment variables whose names
begin with the ASCII case-insensitive `GIT_` prefix; unrelated environment
variables are retained.

### Output size limit

Results contain complete stdout/stderr. Combined capture and serialized results
have 16 MiB ceilings; overflow returns an explicit incomplete error with output
tails. No inspection tools or completed-output storage remain. Never repeat a
Git write merely to recover output.
See [shared output safety limits](../cmd-mcp/README.md#complete-tool-output).

### Blocked commands

Git subcommands are allowlisted; see [Available commands](#available-commands)
for the exact canonical command sets.

The exact branch, rebase, and stash argument forms appear in the [Available
commands](#available-commands) table. Pull remains limited to `--ff-only` on a
clean `main`/`master`; reset requires the constrained remote-default form and
cached strict ancestor described in [task-branch rebuilds](#rebuilding-a-published-task-branch).
Push/fetch require authorized configured remotes, and the only forced-push
exception is a full-SHA expected lease to the same branch.
Raw push/fetch URL targets, unallowlisted or ambiguous configured destinations,
and multi-remote fetches are blocked. Fetch accepts only no arguments or one
configured remote name; options and refspecs, including force/delete forms and
short, combined, or value-taking options, are blocked. Pull accepts no
remote-selection arguments. Ordinary push accepts
only `-u`/`--set-upstream`, `--no-verify`, and `--` as option syntax; other
value-taking or combined push flags remain blocked. The sole forced-push
exception is the exact full-SHA same-branch expected lease; that leased path
disables config-driven follow-tags, mirror, and recursive-submodule updates for
that invocation. Raw rebase options including `--skip` are blocked, and an
active rebase blocks push, commit, checkout, switch, pull, reset, restore,
branch -d, and another rebase. Reset, restore, branch -d, and local branch
switches are also blocked during other active Git operations. `main` and
`master` cannot be reset, restored, deleted, or used as a leased destination.

`branch` is read-only for listing (the accepted listing arguments are enumerated
in [Available commands](#available-commands)), with exact write-mode
`branch -d <local-branch>` as the sole permitted branch-deletion mutation. Normal terminal help remains
available; viewer-selection arguments in the blocked-arguments table are
rejected before native Git or a viewer helper runs. Long-option safety checks compare the canonical name
before `=` rather than relying on a finite sample of spellings. A single
`--no-` that disables a blocked Boolean feature remains distinct from an
enabling spelling, but a repeated negation such as `--no-no-textconv` is
blocked. Canonical safe flags are preserved: `grep --text` is not treated as an
abbreviation of `--textconv`, and `status --branch` remains a reporting-only
exception. Grep also blocks `-O` inside a short-option cluster (such as
`-nO<helper>`/`-nO`) before `--`; its option reader accounts for argument-taking
`-e`, `-f`, `-A`, `-B`, `-C`, and `-m` so a pattern such as `-eFOO` is not
misread as a pager request. On flexible write commands, `add` and `commit`,
globally blocked short-option letters are also rejected inside clusters.
Commit's argument-taking short options (`-m`, `-F`, `-C`, `-c`, and `-t`) and
optional attached `-S` key ID are parsed so consumed values are not mistaken
for flags. Canonical long value-taking options are recognized as well;
noncanonical prefixes such as `--mess` or `--auth` are rejected with guidance
to use the canonical spelling. The server always inserts its own canonical
commit `--no-verify` before caller arguments, even when the caller also supplies
it, so no value or pathspec can consume the only hook-suppression option.
Commit and push block `--verify`, its prefixes, and repeated negations that
could re-enable verification hooks.
`diff`, `log`, and `show` use command-local `--no-ext-diff` and `--no-textconv` flags so
repository-configured diff helpers cannot execute.

These are targeted option guards, not a sandbox for arbitrary native Git
configuration. Use a trusted Git executable and trusted repository/user
configuration.

### Blocked arguments

The following canonical spellings and Git-accepted long abbreviations/value
forms are blocked on every applicable Git command, including in `--write` mode:

| Scope | Blocked arguments | Exception / note |
| --- | --- | --- |
| Destructive or force options | `--force`, `--force-with-lease`, `--force-if-includes`, `--delete`, `--mirror`, `--prune`, `--amend`, `--discard-changes`, `--hard`, `--soft`, `-D`, `-d`, `-f` | The only leased-push exception is the exact full-SHA same-branch form described under [constrained rebases and leased pushes](#constrained-rebases-and-leased-pushes); the exact write-mode `branch -d <local-branch>` form is the only allowed short `-d` form. |
| Branch and config controls | `-B`, `--orphan`, `--branch`, `-c`, `--config`, `--config-env` | `status --branch` (including `status --short --branch`) is reporting-only; the exact `switch -c` branch-creation form is the only allowed short `-c` form. |
| External helpers and transforms | `--ext-diff`, `--external-diff`, `--textconv`, `--filters`, `--open-files-in-pager`, `-O` | These options, including accepted long abbreviations and attached-value forms, are blocked. |
| Output redirection | `--output`, `--output=<path>`, `-o`, attached `-o<path>` | File-output forms are blocked on allowed read commands. |
| Help viewers | On `help`: `-w`/`--web`, `--html`, `-i`/`--info` | Terminal help remains available. |

Push validation rejects malformed lease values and
combined short flags such as `-fd`, regardless of argument position. Fetch
validation rejects caller-supplied options and refspecs such as `+main:topic`,
`-p`, `-pt`, and `--prune-tags=<value>`.

`commit` always receives a server-owned `--no-verify` before caller arguments;
if the caller also supplies the canonical option, the harmless duplicate is
retained. This suppresses the commit's `pre-commit` and `commit-msg` hooks even
when a caller value contains `--no-verify`. `push` receives server-owned
`--no-verify` unless the caller supplies it before `--`, suppressing the
`pre-push` hook. Caller `--verify`, its prefixes, and repeated negations such
as `--no-no-verify` are rejected so they cannot reverse the suppression. A
post-separator push token is a refspec, not the hook option.

### Verification

Run the representative production-boundary black-box/integration E2E tests from
the workspace root:

```bash
cargo test -p git-mcp --test e2e_stash_apply
cargo test -p git-mcp --test e2e_rebase_lease
```

These tests launch the real git-mcp stdio server and exercise selected
branch-setup, stash, pull, rebase/conflict, and expected-lease push flows; they
do not claim direct coverage for every scenario.

### HTTP write mode

When `--write` is enabled, `--bind` must use a loopback IP address such as `127.0.0.1:8080` or `[::1]:8080`. Non-loopback write-mode HTTP binds are refused because the MCP HTTP endpoint is not authenticated.

### Logged-in user risks

When run with an authenticated user:
- Read operations can expose private repository contents
- `git log`/`git show` can reveal credentials or secrets committed to history
- The process can read any files the user has access to

**Recommendation**: Use in trusted environments only.
