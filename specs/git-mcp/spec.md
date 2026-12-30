# git-mcp Specification

[← All specifications](../README.md)

## Purpose

The `git-mcp` capability is the MCP server that wraps the `git` CLI for AI
assistant use. It exposes one tool, `git_command`, which is read-only by
default and gains a constrained write/network subset when the server is started
with `--write` and a non-empty `--allow-repo` list: clean switching to existing
local branches, branch creation, constrained `restore --staged --worktree` on
non-default branches, safe non-force `branch -d`, allowlisted remote rebase,
constrained single-commit `cherry-pick`, exact mixed reset to an ancestor remote
default branch for rebuilding a task branch, explicit same-branch full-SHA
leased push, `add`, `commit`, allowlisted `fetch`/`push` to configured remotes,
and constrained `stash push`/`apply`. Local `add`, `commit`, existing-branch
`switch`/`checkout`, `restore`, `branch -d`, `cherry-pick`, rebase controls, and
conflict staging require a Fetch-authorized configured remote for the
repository. Continuation accepts only supported merge-backend pick/replay state.
Destructive commands and arguments remain blocked in every mode.

Read-only branch inspection rejects branch-mutation options, output-file
redirection, and external pager selection. Allowed `diff`, `log`, and `show`
commands disable configured external diff and text-conversion helpers. Native
fetch and pull also disable config-driven submodule recursion for that command
without changing repository configuration.

<!-- SPEC-MCP:CAPABILITY-OVERVIEW:START -->

## Capability overview

| Requirement | Scenarios |
| --- | ---: |
| [GITMCP-001 Read-only command allowlist and alias rejection](#requirement-gitmcp-001-read-only-command-allowlist-and-alias-rejection) | 12 |
| [GITMCP-002 Write operations and the allow-repo transfer gate](#requirement-gitmcp-002-write-operations-and-the-allow-repo-transfer-gate) | 18 |
| [GITMCP-003 Constrained branch setup and clean-main fast-forward pull](#requirement-gitmcp-003-constrained-branch-setup-and-clean-main-fast-forward-pull) | 13 |
| [GITMCP-004 Constrained stash operations](#requirement-gitmcp-004-constrained-stash-operations) | 5 |
| [GITMCP-005 Globally blocked arguments](#requirement-gitmcp-005-globally-blocked-arguments) | 5 |
| [GITMCP-006 commit and push run with --no-verify](#requirement-gitmcp-006-commit-and-push-run-with-no-verify) | 4 |
| [GITMCP-007 Write-mode HTTP is loopback-only](#requirement-gitmcp-007-write-mode-http-is-loopback-only) | 3 |
| [GITMCP-008 Constrained remote rebase](#requirement-gitmcp-008-constrained-remote-rebase) | 17 |
| [GITMCP-009 Explicit expected-lease push](#requirement-gitmcp-009-explicit-expected-lease-push) | 5 |
| [GITMCP-010 Safe task-branch rebuild](#requirement-gitmcp-010-safe-task-branch-rebuild) | 2 |
| [GITMCP-011 Constrained single-commit cherry-pick](#requirement-gitmcp-011-constrained-single-commit-cherry-pick) | 5 |
| [GITMCP-012 Constrained worktree restore and safe local branch deletion](#requirement-gitmcp-012-constrained-worktree-restore-and-safe-local-branch-deletion) | 4 |

<!-- SPEC-MCP:CAPABILITY-OVERVIEW:END -->

## Requirements

### Requirement: GITMCP-001 Read-only command allowlist and alias rejection
Only canonical git subcommand names are accepted. Read-only mode allows
`help`, `log`, `blame`, `diff`, `show`, `status`, `rev-parse`, `describe`,
`ls-files`, `grep`, `cat-file`, `branch`, `tag`, `ls-tree`, `for-each-ref`,
`shortlog`, `name-rev`, and `merge-base`. Configured Git aliases (for example
`ps`, `fh`, `ci`, `co`, `sw`, `ad`) MUST be rejected rather than forwarded, and the
`command` field may not start with `-` (preventing global-option bypasses such
as `git -c alias.x=!... x`). Any other command is rejected with an error naming
the supported sets.

`status --branch`, including `status --short --branch`, SHALL be accepted in
read-only mode without a write or repository allow-list gate.

The `branch` command is read-only for listing in every mode and MUST accept only
known listing arguments, except for the constrained write-mode `branch -d
<local-branch>` deletion form specified in GITMCP-012. Short-option clusters may
contain only `a`, `i`, `l`, `r`, and `v`; supported long listing flags are
`--all`, `--remotes`, `--list`, `--show-current`, `--verbose`, `--ignore-case`,
color, abbreviation, and column display flags. `--contains`, `--no-contains`,
`--merged`, `--no-merged`, `--points-at`, `--sort`, and `--format` require a
single `--option=value` argument.
Positional names/patterns, unknown flags, mutation options (other than exact
write-mode `branch -d <local-branch>`), and mixed short clusters MUST be blocked
before Git runs. This rejects upstream set/unset, description editing,
force-delete/move/copy, and attached or combined short forms. Normal terminal `help` output
remains available, but `help -w`/`--web`, `--html`, and info-viewer `-i`/`--info`
forms MUST be blocked before Git or a viewer helper runs. Read commands MUST
also reject `--output`/`-o` file redirection and
`--open-files-in-pager`/`-O` pager forms before Git runs. Allowed `diff`, `log`,
and `show` invocations MUST pass command-local `--no-ext-diff` and
`--no-textconv`, so repository-configured diff helpers cannot execute.
Long-option checks MUST use the canonical option base before `=`, blocking
Git-accepted abbreviations and attached values that select a denied helper or
output option. A genuinely safe canonical option such as `grep --text` MUST
remain available even when its spelling prefixes a blocked name. Grep MUST also
reject `-O` anywhere in a short-option cluster before `--`; its reader MUST
honor pattern/count options that consume the rest of the cluster or next
argument (`-e`, `-f`, `-A`, `-B`, `-C`, and `-m`).

#### Scenario: (GITMCP-001-a) Read-only command runs without a gate
- **WHEN** a server started without `--write` receives `git_command(command="log", args=["--oneline", "--all"], cwd="/repo")`
- **THEN** `git -C /repo log --oneline --all` runs and the captured `CmdResult` is returned
- **Implementation:** [`GitServer::git_command`](../../git-mcp/src/git_command/handler.rs)
- **Tests:** [`real_git_mcp_allows_status_branch_reporting`](../../git-mcp/tests/integration/e2e_stash_apply.rs)

#### Scenario: (GITMCP-001-b) Configured aliases are rejected
- **WHEN** a request names an alias such as `co` or `ci` even on a `--write` server
- **THEN** the invocation is blocked with the unsupported-command error and git never runs
- **Implementation:** [`check_git_safety`](../../git-mcp/src/git_command/safety.rs)
- **Tests:** none

#### Scenario: (GITMCP-001-c) Option-as-subcommand is rejected
- **WHEN** the `command` field starts with `-`
- **THEN** the invocation is blocked with `Blocked git option used as subcommand`
- **Implementation:** [`check_git_safety`](../../git-mcp/src/git_command/safety.rs)
- **Tests:** none

#### Scenario: (GITMCP-001-d) Unsupported commands are rejected
- **WHEN** a request names a command outside both allowlists, such as `merge`, `rm`, `clean`, `remote`, or `config`
- **THEN** the invocation is blocked with the unsupported-command error
- **Implementation:** [`check_git_safety`](../../git-mcp/src/git_command/safety.rs)
- **Tests:** none

#### Scenario: (GITMCP-001-e) Status branch reporting is read-only
- **WHEN** a read-only server receives `status` with `--short --branch` in a repository with an untracked file
- **THEN** Git returns short status with branch information and the untracked file without requiring write permission
- **Implementation:** [`check_git_safety`](../../git-mcp/src/git_command/safety.rs)
- **Tests:** [`real_git_mcp_allows_status_branch_reporting`](../../git-mcp/tests/integration/e2e_stash_apply.rs)

#### Scenario: (GITMCP-001-f) Branch mutation flags are blocked in every mode
- **WHEN** a request uses `branch --unset-upstream`, `--set-upstream-to=<ref>`, an attached `-u<ref>`, `--edit-description`, or mixed `-vu<ref>` with or without `--write`
- **THEN** each mutation or mixed option is rejected before spawning Git or changing config, while a safe listing cluster such as `-avv` still runs
- **Implementation:** [`check_git_safety`](../../git-mcp/src/git_command/safety.rs)
- **Tests:** [`real_git_mcp_blocks_branch_mutation_options_in_every_mode`](../../git-mcp/tests/e2e_rebase_lease.rs)

#### Scenario: (GITMCP-001-g) Read output redirection is blocked before file creation
- **WHEN** `log`, `diff`, or `show` receives `--output=<path>`, an attached `-o<path>`, or `-o <path>`
- **THEN** the invocation is blocked before Git creates the caller-selected file
- **Implementation:** [`check_git_safety`](../../git-mcp/src/git_command/safety.rs)
- **Tests:** [`real_git_mcp_blocks_read_output_and_pager_side_effects`](../../git-mcp/tests/e2e_rebase_lease.rs)

#### Scenario: (GITMCP-001-h) Short pager aliases are blocked before helper execution
- **WHEN** an allowed read command supplies the attached `-O<pager>` alias for `--open-files-in-pager`
- **THEN** the invocation is blocked before the configured pager helper runs
- **Implementation:** [`check_git_safety`](../../git-mcp/src/git_command/safety.rs)
- **Tests:** [`real_git_mcp_blocks_read_output_and_pager_side_effects`](../../git-mcp/tests/e2e_rebase_lease.rs)

#### Scenario: (GITMCP-001-i) Configured diff helpers are disabled on allowed reads
- **WHEN** a repository configures a textconv helper and the caller requests allowed `diff`, `log`, or `show`
- **THEN** Git receives command-local `--no-ext-diff` and `--no-textconv`, and the configured textconv helper is not spawned
- **Implementation:** [`GitServer::git_command`](../../git-mcp/src/git_command/handler.rs)
- **Tests:** [`real_git_mcp_disables_configured_read_diff_helpers`](../../git-mcp/tests/e2e_rebase_lease.rs)

#### Scenario: (GITMCP-001-j) Help viewer options are blocked before helper execution
- **WHEN** `help` receives `-w`, `--web`, `--html`, `-i`, `--info`, or a combined short form containing `w` or `i`
- **THEN** the request is blocked before native Git or a configured browser/info viewer runs, while terminal `help -a` remains available
- **Implementation:** [`check_git_safety`](../../git-mcp/src/git_command/safety.rs)
- **Tests:** [`real_git_mcp_blocks_read_output_and_pager_side_effects`](../../git-mcp/tests/e2e_rebase_lease.rs)

#### Scenario: (GITMCP-001-k) Long-option aliases cannot enable read helpers
- **WHEN** a read request uses a Git-accepted abbreviation or double-negation form for the help browser, grep text conversion/open-files pager, or output redirection
- **THEN** it is rejected before native Git, helper execution, or output-file creation, while exact safe `grep --text` remains usable
- **Implementation:** [`check_git_safety`](../../git-mcp/src/git_command/safety.rs)
- **Tests:** [`real_git_mcp_blocks_noncanonical_long_option_aliases`](../../git-mcp/tests/e2e_rebase_lease.rs)

#### Scenario: (GITMCP-001-l) Combined grep pager options are blocked
- **WHEN** grep receives `-nO<helper>` or `-nO` before `--`, or a pattern is supplied with `-eFOO`
- **THEN** the pager forms are rejected before Git/helper execution and the legitimate `-eFOO` pattern request still runs
- **Implementation:** [`check_git_safety`](../../git-mcp/src/git_command/safety.rs)
- **Tests:** [`real_git_mcp_blocks_combined_grep_pager_options`](../../git-mcp/tests/e2e_rebase_lease.rs)

### Requirement: GITMCP-002 Write operations and the allow-repo transfer gate
Write commands (`push`, `fetch`, `commit`, `add`, `checkout`, `switch`, `pull`,
`stash`, `rebase`, `reset`, `cherry-pick`, `restore`, plus write-mode
`branch -d`) are blocked unless the server was started with `--write`,
and every write additionally requires a non-empty `--allow-repo` list. For `push` and
`fetch`, the target MUST be one configured remote name — raw URL targets and
`git@`-style targets are blocked, `push --repo` is blocked, multi-remote
`fetch --all`/`--multiple` is blocked, and push option syntax is limited to
`-u`/`--set-upstream`, `--no-verify`, and `--`. For push, the server places its
`--no-verify` before caller arguments and `--` when the caller has not supplied
that option before the separator (GITMCP-006); a post-separator token is a
refspec rather than an option. The `--` separator ends push option parsing but does not
select a default remote: its first following positional value remains the
repository target and MUST be authorized as a configured remote; later values
are refspecs. Fetch accepts only no arguments or one configured remote name;
caller-supplied fetch options and refspecs are blocked. For an ordinary
non-leased push, every configured `remote.<selected>.push` refspec beginning
with `+` or `:` MUST be rejected, even when explicit refspecs are supplied.
The selected configured destination is resolved from repository config (`remote.<name>.pushurl`
values when present, otherwise `remote.<name>.url` values for push; all
`remote.<name>.url` values for fetch; for a bare transfer the branch push remote,
`remote.pushDefault`, branch remote, or `origin`). The corresponding Git-effective
transfer URLs are also resolved using native URL rewrite rules (`url.<base>.insteadOf`
for fetch and push, and `url.<base>.pushInsteadOf` for push). Every configured and
effective URL MUST parse with explicit host identity and exactly match an
allow-listed identity. Multiple distinct repository identities among the
configured destinations or among the effective destinations are blocked as
ambiguous. URL identity parsing MUST separate the authority from the path before
interpreting optional userinfo; path `@`, query/fragment syntax, percent escapes,
backslashes, dot segments, and empty path segments are rejected rather than
normalized into a different identity. Thus a host-shaped path suffix cannot
authorize a configured or rewritten transfer. The server SHALL remove inherited Git environment overrides whose
names begin with an ASCII case-insensitive `GIT_` prefix before repository
preflight and native execution, so variables such as `GIT_DIR`,
`GIT_WORK_TREE`, and `GIT_CONFIG_*` cannot redirect repository selection or
inject remote configuration; authorization and execution MUST use the same
request-selected working directory under the sanitized Git environment. A
remote URL that cannot be parsed into an explicit host identity SHALL be
rejected with a generic identity error that does not echo the raw URL or
embedded credentials. Ordinary non-transfer writes other than `add`,
`commit`, existing-branch `switch`/`checkout`, `restore`, `branch -d`, and
`cherry-pick` are authorized against the configured `origin` remote. Local `add`
and `commit`, existing-branch `switch`/`checkout`, `restore`, `branch -d`,
`cherry-pick` start and `--continue`/`--abort`, rebase `--continue`/`--abort`,
and `add` during an active rebase or cherry-pick require repository-scoped
identity authorization: at least one configured remote's Fetch identity MUST
match `--allow-repo`, but the remote need not be `origin`.
A rebase or reset start instead authorizes its explicitly selected remote. A
  non-empty allow-list alone is insufficient; no configured or authorized remote
  blocks the local write, cherry-pick, or rebase control. A `pull --ff-only` validates the
  actual default branch's configured remote. Without a non-empty allow-list,
  every write is blocked before git runs.

Every native `fetch` and `pull` MUST add command-local
`fetch.recurseSubmodules=false` and `submodule.recurse=false` settings. This
prevents repository configuration from starting additional submodule fetches
or updates; the overrides MUST NOT persistently modify repository config.

#### Scenario: (GITMCP-002-a) Write command without --write is blocked
- **WHEN** a server started without `--write` receives `git_command(command="add", args=["file"])`
- **THEN** the invocation is blocked with `Blocked non-read-only git command because the server was not started with --write`
- **Implementation:** [`check_git_safety`](../../git-mcp/src/git_command/safety.rs)
- **Tests:** [`real_git_mcp_protects_defaults_and_blocks_unsafe_rewrites`](../../git-mcp/tests/e2e_rebase_lease.rs)

#### Scenario: (GITMCP-002-b) Allowlisted fetch to a configured remote runs
- **WHEN** a `--write` server with `--allow-repo owner/repo` receives `git_command(command="fetch", args=["origin"])` in a repository whose configured origin URLs all resolve to `github.com/owner/repo`
- **THEN** the fetch runs after the gate validates every effective URL
- **Implementation:** [`require_allowed_remote`](../../git-mcp/src/git_command/authorization.rs)
- **Tests:** [`real_git_mcp_blocks_effective_url_rewrites_before_transfer`](../../git-mcp/tests/e2e_rebase_lease.rs)

#### Scenario: (GITMCP-002-c) Unallowlisted remote is blocked
- **WHEN** a `--write` server with `--allow-repo owner/repo` receives `git_command(command="push", args=["--", "blocked"])` and `blocked` resolves to a different repository
- **THEN** the invocation is blocked with `Blocked git push outside allowed repository: <identity> (configured remote blocked)` and git never runs
- **Implementation:** [`require_allowed_remote`](../../git-mcp/src/git_command/authorization.rs)
- **Tests:** [`real_git_mcp_leases_only_published_task_refs`](../../git-mcp/tests/e2e_rebase_lease.rs)

#### Scenario: (GITMCP-002-d) Raw URL push targets are blocked
- **WHEN** a push names a URL such as `https://github.com/owner/repo.git` instead of a configured remote
- **THEN** the invocation is blocked because the target must be a configured remote name
- **Implementation:** [`require_allowed_remote`](../../git-mcp/src/git_command/authorization.rs)
- **Tests:** [`real_git_mcp_pulls_clean_main_before_branch_setup`](../../git-mcp/tests/integration/e2e_stash_apply.rs)

#### Scenario: (GITMCP-002-e) Unallowlisted push URLs are blocked
- **WHEN** a push names a configured remote whose `remote.<name>.pushurl` resolves to a repository outside the allow-list
- **THEN** the invocation is blocked with the outside-allowed-repository error before Git runs
- **Implementation:** [`require_allowed_remote`](../../git-mcp/src/git_command/authorization.rs), [`github_repositories_for_remote`](../../git-mcp/src/git_command/authorization.rs)
- **Tests:** [`real_git_mcp_pulls_clean_main_before_branch_setup`](../../git-mcp/tests/integration/e2e_stash_apply.rs)

#### Scenario: (GITMCP-002-f) Configured remote outside allow-list URL is blocked
- **WHEN** a push names a configured remote with an additional `remote.<name>.url` that resolves to a repository outside the allow-list
- **THEN** the invocation is blocked with the outside-allowed-repository error before Git runs
- **Implementation:** [`require_allowed_remote`](../../git-mcp/src/git_command/authorization.rs), [`github_repositories_for_remote`](../../git-mcp/src/git_command/authorization.rs)
- **Tests:** [`real_git_mcp_pulls_clean_main_before_branch_setup`](../../git-mcp/tests/integration/e2e_stash_apply.rs)

#### Scenario: (GITMCP-002-g) Ambiguous destinations are blocked
- **WHEN** a configured remote has more than one distinct effective destination and every destination is allow-listed
- **THEN** the invocation is blocked with an ambiguous-destinations error
- **Implementation:** [`require_allowed_remote`](../../git-mcp/src/git_command/authorization.rs)
- **Tests:** [`real_git_mcp_pulls_clean_main_before_branch_setup`](../../git-mcp/tests/integration/e2e_stash_apply.rs)

#### Scenario: (GITMCP-002-h) Selected fetch options and refspecs are blocked
- **WHEN** a fetch supplies the tested `-p`/`-pt`, `--prune-tags` (with or without `=`), or `+main:topic` forms
- **THEN** each invocation is blocked with `Blocked git fetch` wording
- **Implementation:** [`check_fetch_safety`](../../git-mcp/src/git_command/safety.rs)
- **Tests:** [`real_git_mcp_pulls_clean_main_before_branch_setup`](../../git-mcp/tests/integration/e2e_stash_apply.rs)

#### Scenario: (GITMCP-002-i) Push flags beyond the allowlist are blocked
- **WHEN** a push supplies a bare or incomplete lease, a malformed lease/refspec, `-f`, `-d`, `-fd`, `--receive-pack=...`, or a configured `remote.<selected>.push` refspec beginning with `+` or `:`
- **THEN** each unsafe form is blocked unless a task-branch rewrite uses the separate GITMCP-009 full-SHA same-branch leased-push grammar
- **Implementation:** [`check_push_safety`](../../git-mcp/src/git_command/safety.rs), [`check_configured_push_refspecs`](../../git-mcp/src/git_command/authorization.rs)
- **Tests:** [`real_git_mcp_leases_only_published_task_refs`](../../git-mcp/tests/e2e_rebase_lease.rs)

#### Scenario: (GITMCP-002-j) No --allow-repo blocks every write
- **WHEN** a `--write` server has an empty `--allow-repo` list and receives any write command
- **THEN** the invocation is blocked with `Blocked git write command because no repositories were allowed with --allow-repo`
- **Implementation:** [`require_allowed_remote`](../../git-mcp/src/git_command/authorization.rs)
- **Tests:** none

#### Scenario: (GITMCP-002-k) Local add and commit use any Fetch-authorized remote
- **WHEN** `origin` is outside the allow-list but another configured remote's Fetch identity matches it
- **THEN** local `add` and `commit` may run through that remote without requiring `origin` authorization
- **Implementation:** [`require_fetch_authorized_repository`](../../git-mcp/src/git_command/authorization.rs)
- **Tests:** [`real_git_mcp_rebuilds_published_task_branches`](../../git-mcp/tests/e2e_rebase_lease.rs)

#### Scenario: (GITMCP-002-l) Ordinary push configuration cannot widen updates
- **WHEN** an ordinary push has mirror/follow-tags settings enabled while local default refs are stale and the bare remote has advanced main/master and a sibling ref
- **THEN** only the selected task ref may advance, with default/sibling refs and repository config unchanged
- **Implementation:** [`GitServer::git_command`](../../git-mcp/src/git_command/handler.rs), [`effective_transfer_remote`](../../git-mcp/src/git_command/authorization.rs)
- **Tests:** [`real_git_mcp_leases_only_published_task_refs`](../../git-mcp/tests/e2e_rebase_lease.rs)

#### Scenario: (GITMCP-002-m) Unallowlisted fetch remote is blocked
- **WHEN** a `--write` server receives `git_command(command="fetch", args=["upstream"])` while the configured upstream fetch URL resolves outside the allow-list and the origin is allowed
- **THEN** the request is rejected with the outside-allowed-repository error before Git fetches from upstream
- **Implementation:** [`require_allowed_remote`](../../git-mcp/src/git_command/authorization.rs), [`github_repositories_for_remote`](../../git-mcp/src/git_command/authorization.rs)
- **Tests:** [`real_git_mcp_pulls_clean_main_before_branch_setup`](../../git-mcp/tests/integration/e2e_stash_apply.rs)

#### Scenario: (GITMCP-002-n) Effective fetch and push URL rewrites are denied
- **WHEN** a configured remote's native `insteadOf` rewrite redirects fetch or push outside the allow-list, or its `pushInsteadOf` rewrite redirects push outside the allow-list
- **THEN** the affected unauthorized transfer is blocked before its native transfer command runs, while fetch remains allowed when only a push URL is rewritten
- **Implementation:** [`require_allowed_remote`](../../git-mcp/src/git_command/authorization.rs), [`effective_remote_urls`](../../git-mcp/src/git_command/authorization.rs)
- **Tests:** [`real_git_mcp_blocks_effective_url_rewrites_before_transfer`](../../git-mcp/tests/e2e_rebase_lease.rs)

#### Scenario: (GITMCP-002-o) Inherited Git environment cannot select or authorize another repository
- **WHEN** inherited `GIT_DIR`/`GIT_WORK_TREE` variables point to a decoy repository with an allowed remote, a lower-case `git_dir` prefix variant is set, or `GIT_CONFIG_*` variables inject an allowed remote, while a request selects a different working directory with no configured remote
- **THEN** status reports the selected repository rather than the decoy, and a local write is blocked because that repository has no configured Fetch-authorized remote, with both repositories unchanged
- **Implementation:** [`sanitize_git_environment`](../../git-mcp/src/git_command/authorization.rs), [`require_fetch_authorized_repository`](../../git-mcp/src/git_command/authorization.rs)
- **Tests:** [`real_git_mcp_sanitizes_inherited_git_environment_overrides`](../../git-mcp/tests/e2e_rebase_lease.rs)

#### Scenario: (GITMCP-002-p) Malformed remote diagnostics hide URLs and credentials
- **WHEN** a fetch targets a configured remote URL with credential-shaped content but no explicit host identity
- **THEN** authorization rejects the transfer with a generic host-identity error that omits the raw URL and credential values before any transfer runs
- **Implementation:** [`repository_identities_for_urls`](../../git-mcp/src/git_command/authorization.rs), [`require_allowed_remote`](../../git-mcp/src/git_command/authorization.rs)
- **Tests:** [`real_git_mcp_does_not_echo_malformed_remote_credentials`](../../git-mcp/tests/e2e_rebase_lease.rs)

#### Scenario: (GITMCP-002-q) Fetch and pull do not recurse into submodules
- **WHEN** an authorized fetch or exact clean-main pull runs with `fetch.recurseSubmodules` and `submodule.recurse` enabled and the superproject advances a submodule gitlink
- **THEN** the parent transfer succeeds with command-local recursion disabled, no submodule fetch or checkout occurs, and repository config remains unchanged
- **Implementation:** [`GitServer::git_command`](../../git-mcp/src/git_command/handler.rs)
- **Tests:** [`real_git_mcp_disables_fetch_and_pull_submodule_recursion`](../../git-mcp/tests/e2e_rebase_lease.rs)

#### Scenario: (GITMCP-002-r) Ambiguous remote URL syntax is blocked before transfer
- **WHEN** a configured or Git-effective fetch/push URL contains path `@`, query/fragment syntax, a percent escape, backslash, dot segment, or empty path segment, including a URL whose path suffix resembles an allowed identity
- **THEN** the write gate rejects it before native fetch or push, and the repository refs, index, and worktree remain unchanged
- **Implementation:** [`repository_identities_for_urls`](../../git-mcp/src/git_command/authorization.rs), [`require_allowed_remote`](../../git-mcp/src/git_command/authorization.rs)
- **Tests:** [`real_git_mcp_rejects_url_authority_spoofs_before_transfer`](../../git-mcp/tests/e2e_rebase_lease.rs)

### Requirement: GITMCP-003 Constrained branch setup and clean-main fast-forward pull
`checkout` and `switch` MUST be allowed only with one of these exact branch
creation forms: `checkout -b <branch> [<start-point>]`,
`switch -c <branch> [<start-point>]`, or
`switch --create <branch> [<start-point>]`, or with a single-argument existing
local branch switch (`switch <branch>` or `checkout <branch>`). The branch name
and optional start-point MUST each be nonempty, MUST NOT begin with `-`, and
MUST contain no control characters; native Git validates ref syntax and
existence. No other creation flags, positional arguments, separators, or
short-option clusters are accepted. Existing-branch switches MUST reject
`HEAD`, `@`-prefixed expressions, `refs/`-prefixed names, `..` ranges, force or
extra flags, and pathspecs; preflight MUST require a completely clean working
tree and index (no tracked or untracked changes), no active Git operation
(`rebase`, `merge`, `cherry-pick`, `revert`, `bisect`, `sequencer`, or `am`),
repository-scoped Fetch authorization, and an existing local
`refs/heads/<branch>` commit, and MUST invoke native Git with `--no-guess` so
remote-tracking branches are never created implicitly. These operations require
a `--write` server; force/reset/orphan/merge options, unknown flags, and forms
such as `checkout main --` are blocked. The exact `switch -c` creation option is
not treated as the globally blocked `-c` spelling after this grammar has
validated its position and branch arguments. `pull` is allowed only as the exact
argument vector `pull --ff-only`, and the preflight requires a completely clean
working directory (no tracked or untracked changes), the current branch to be
`main` or `master`, and the configured `branch.<actual-branch>.remote` to
resolve to an allow-listed repository; callers cannot select a different pull
remote. Bare `branch <name>` and `tag <name>` forms are blocked as mutations.

#### Scenario: (GITMCP-003-a) Branch creation with --write runs
- **WHEN** a `--write` server with a matching allow-list receives `git_command(command="switch", args=["--create", "feature"])`
- **THEN** the switch runs after the remote gate authorizes `origin`
- **Implementation:** [`check_git_safety`](../../git-mcp/src/git_command/safety.rs)
- **Tests:** [`real_git_mcp_pushes_and_applies_stash_in_allowed_repository`](../../git-mcp/tests/integration/e2e_stash_apply.rs)

#### Scenario: (GITMCP-003-b) Exact main switch runs
- **WHEN** a `--write` server receives `git_command(command="checkout", args=["main"])`
- **THEN** the checkout runs
- **Implementation:** [`check_git_safety`](../../git-mcp/src/git_command/safety.rs)
- **Tests:** [`real_git_mcp_protects_defaults_and_blocks_unsafe_rewrites`](../../git-mcp/tests/e2e_rebase_lease.rs)

#### Scenario: (GITMCP-003-c) Unsafe or dirty branch switches are blocked
- **WHEN** a request switches to an existing branch while the working tree or index is dirty, while an active Git operation is in progress, when the target does not exist as a local `refs/heads/<branch>` (including remote-only branches or commit SHAs), or when unsupported flags/separators such as `checkout main --` are supplied
- **THEN** the invocation is blocked before native `switch`/`checkout` runs and all repository state remains unchanged
- **Implementation:** [`check_git_safety`](../../git-mcp/src/git_command/safety.rs), [`prepare_branch_switch`](../../git-mcp/src/git_command/local_ops.rs)
- **Tests:** [`real_git_mcp_uses_narrow_branch_creation_grammar`](../../git-mcp/tests/e2e_rebase_lease.rs)

#### Scenario: (GITMCP-003-d) Pull requires exact flags, clean state, main branch, and an allowed remote
- **WHEN** a `--write` server receives `git_command(command="pull", args=["--ff-only"])` and the working directory is clean, the current branch is `main` or `master`, and its `branch.<actual-branch>.remote` resolves to an allow-listed repository
- **THEN** the pull runs
- **Implementation:** [`require_clean_default_branch_for_pull`](../../git-mcp/src/git_command/repository.rs), [`check_git_safety`](../../git-mcp/src/git_command/safety.rs)
- **Tests:** [`real_git_mcp_pulls_clean_main_before_branch_setup`](../../git-mcp/tests/integration/e2e_stash_apply.rs) (asserts the positive clean `main` pull path; `master` is covered separately by GITMCP-003-k)

#### Scenario: (GITMCP-003-e) Pull with other arguments is blocked
- **WHEN** a pull supplies no arguments, `--rebase`, or a remote selection such as `--ff-only origin main`
- **THEN** the invocation is blocked with `Blocked git pull invocation: branch setup requires exactly pull --ff-only`
- **Implementation:** [`check_git_safety`](../../git-mcp/src/git_command/safety.rs)
- **Tests:** none

#### Scenario: (GITMCP-003-f) Untracked working directory blocks pull
- **WHEN** the working directory has an untracked change
- **THEN** the pull is blocked with `Blocked git pull: the working directory must be clean`
- **Implementation:** [`require_clean_default_branch_for_pull`](../../git-mcp/src/git_command/repository.rs)
- **Tests:** [`real_git_mcp_pulls_clean_main_before_branch_setup`](../../git-mcp/tests/integration/e2e_stash_apply.rs)

#### Scenario: (GITMCP-003-g) Non-main branch blocks pull
- **WHEN** the current branch is neither `main` nor `master` (or HEAD is detached)
- **THEN** the pull is blocked with an error naming the found branch or detached HEAD
- **Implementation:** [`require_clean_default_branch_for_pull`](../../git-mcp/src/git_command/repository.rs)
- **Tests:** none

#### Scenario: (GITMCP-003-h) Unallowlisted main remote blocks pull
- **WHEN** `branch.main.remote` resolves to a repository outside the allow list
- **THEN** the pull is blocked with `Blocked git pull outside allowed repository`
- **Implementation:** [`require_clean_default_branch_for_pull`](../../git-mcp/src/git_command/repository.rs)
- **Tests:** [`real_git_mcp_pulls_clean_main_before_branch_setup`](../../git-mcp/tests/integration/e2e_stash_apply.rs)

#### Scenario: (GITMCP-003-i) Branch and tag mutations are blocked
- **WHEN** `branch` or `tag` is called with a name argument
- **THEN** the invocation is blocked (`Blocked branch mutation` / `Blocked tag creation`)
- **Implementation:** [`check_git_safety`](../../git-mcp/src/git_command/safety.rs)
- **Tests:** none

#### Scenario: (GITMCP-003-j) Exact master switch runs
- **WHEN** a `--write` server receives `switch master` or `checkout master` with exactly one branch argument
- **THEN** Git switches to the default branch and other existing-branch switches remain blocked
- **Implementation:** [`check_git_safety`](../../git-mcp/src/git_command/safety.rs)
- **Tests:** [`real_git_mcp_protects_defaults_and_blocks_unsafe_rewrites`](../../git-mcp/tests/e2e_rebase_lease.rs)

#### Scenario: (GITMCP-003-k) Clean master pull uses the master remote
- **WHEN** a clean `master` checkout receives `pull --ff-only` and `branch.master.remote` resolves to an allow-listed repository
- **THEN** the fast-forward pull runs from that remote even when `origin` is not allowlisted
- **Implementation:** [`require_clean_default_branch_for_pull`](../../git-mcp/src/git_command/repository.rs)
- **Tests:** [`real_git_mcp_protects_defaults_and_blocks_unsafe_rewrites`](../../git-mcp/tests/e2e_rebase_lease.rs)

#### Scenario: (GITMCP-003-l) Branch creation uses only canonical forms
- **WHEN** branch creation includes any extra flag/argument, an empty or option-like branch/start-point, or a branch/start-point containing a control character
- **THEN** that request is blocked before Git, while exact `checkout -b`, `switch -c`, and `switch --create` forms run and preserve compatible staged and worktree changes
- **Implementation:** [`check_git_safety`](../../git-mcp/src/git_command/safety.rs)
- **Tests:** [`real_git_mcp_uses_narrow_branch_creation_grammar`](../../git-mcp/tests/e2e_rebase_lease.rs)

#### Scenario: (GITMCP-003-m) Clean existing local branch switch runs
- **WHEN** a `--write` server with a Fetch-authorized repository receives `switch <existing-local-branch>` or `checkout <existing-local-branch>` while the working tree and index are clean, no Git operation is active, and `refs/heads/<existing-local-branch>` exists
- **THEN** Git switches to that local branch with `--no-guess` and `HEAD` points at that branch's commit
- **Implementation:** [`parse_branch_switch_target`](../../git-mcp/src/git_command/local_ops.rs), [`prepare_branch_switch`](../../git-mcp/src/git_command/local_ops.rs), [`GitServer::git_command`](../../git-mcp/src/git_command/handler.rs)
- **Tests:** none

### Requirement: GITMCP-004 Constrained stash operations
`stash` is a write command: it MUST require `--write` and a matching `--allow-repo`.
`stash push` is allowed only with the exact vector `push --include-untracked
--message opencode-branch-setup`, which captures the complete tracked, staged,
and untracked state without path-scoped or caller-defined variants. `stash
apply` allows optional `--index`, `-q`/`--quiet`, and at most one full 40- or
64-character hexadecimal stash object ID or `stash@{<digits>}` reference;
omitting the reference applies the latest stash. Every other stash subcommand,
argument, or a second reference is blocked before git runs.

#### Scenario: (GITMCP-004-a) The exact branch-setup stash push runs
- **WHEN** a `--write` server with a matching allow-list receives `git_command(command="stash", args=["push", "--include-untracked", "--message", "opencode-branch-setup"])`
- **THEN** the stash push runs after the remote gate authorizes `origin`
- **Implementation:** [`check_stash_safety`](../../git-mcp/src/git_command/safety.rs)
- **Tests:** [`real_git_mcp_pushes_and_applies_stash_in_allowed_repository`](../../git-mcp/tests/integration/e2e_stash_apply.rs)

#### Scenario: (GITMCP-004-b) Stash push variants are blocked
- **WHEN** a stash push omits a flag, changes the message, or adds a path
- **THEN** the invocation is blocked with the exact-vector requirement error
- **Implementation:** [`check_stash_safety`](../../git-mcp/src/git_command/safety.rs)
- **Tests:** none

#### Scenario: (GITMCP-004-c) Latest stash apply with index runs
- **WHEN** the exact `stash apply --index` command is called without a stash reference
- **THEN** the latest stash is applied, including its index and untracked state
- **Implementation:** [`check_stash_safety`](../../git-mcp/src/git_command/safety.rs)
- **Tests:** [`real_git_mcp_pushes_and_applies_stash_in_allowed_repository`](../../git-mcp/tests/integration/e2e_stash_apply.rs)

#### Scenario: (GITMCP-004-d) Other stash operations are blocked
- **WHEN** a request names `stash pop`, a second reference, `stash apply -p`, or a malformed reference such as `stash@{abc}`
- **THEN** the invocation is blocked with the stash-constraint error
- **Implementation:** [`check_stash_safety`](../../git-mcp/src/git_command/safety.rs)
- **Tests:** none

#### Scenario: (GITMCP-004-e) Stash without --write is blocked
- **WHEN** a server without `--write` receives any stash invocation
- **THEN** the invocation is blocked by the write gate
- **Implementation:** [`check_git_safety`](../../git-mcp/src/git_command/safety.rs)
- **Tests:** none

### Requirement: GITMCP-005 Globally blocked arguments
These arguments MUST be blocked on every git command, including when the server
was started with `--write`: `--force`, the bare `--force-with-lease` form,
`--force-if-includes`, `--discard-changes`, `--delete`, `--mirror`, `--prune`,
`--amend`, `--hard`, `--soft`, `-D`, `-d`, `-f`, `-B`, `--orphan`, `--branch`,
`--ext-diff`, `--external-diff`, `--textconv`, `--filters`, `--output`/`-o`,
`--open-files-in-pager`/`-O` (including attached pager/output forms), `-c`,
`--config`, and `--config-env` (including `=` forms). The sole exception is the exact
`--branch` argument on `status`, which only reports branch information.
The block otherwise applies in any argument position and cannot be bypassed in
write mode. For long options, the gate compares the canonical option base
before the first `=` against these names and the relevant command-specific
blocked names. It rejects exact spellings, attached-value forms, and
noncanonical prefixes that could select a blocked option, including ambiguous
prefixes. Boolean `--no-<name>` disables that option; repeated `no-` prefixes
are checked by effective parity so forms such as `--no-no-textconv` cannot
re-enable a blocked helper. Safe canonical flags remain distinct: `grep
--text` is not treated as an abbreviation of `--textconv`, and the exact
`status --branch` reporting exception remains. On flexible write commands,
`add` and `commit`, the globally blocked short-option letters are also rejected
inside combined short clusters. Commit parsing stops at its argument-taking
short options (`-m`, `-F`, `-C`, `-c`, and `-t`) and at the optional attached
`-S` key ID; consumed values are not reinterpreted as flags. Long commit
value-taking options are recognized only by their canonical names; noncanonical
prefixes such as `--mess` or `--auth` are blocked with canonical-spelling
guidance so Git cannot consume a token that the safety reader treated as a
separate option. The validated
`switch -c` creation option and the validated write-mode `branch -d <local-branch>`
deletion option (GITMCP-012) are the only short-option exceptions. Commit and push
may use the canonical `--no-verify` hook-suppression form, but not `--verify` or
a double-negation form that re-enables hooks (GITMCP-006). Other constrained
write commands use their exact command-specific grammars; grep retains its
dedicated pager-cluster check. Combined short forms such as `-fd` and
`-nO<helper>`, and value-taking options such as `--receive-pack=<value>`, remain
subject to the relevant command-specific checks (GITMCP-001, GITMCP-002,
GITMCP-003). An explicit
`--force-with-lease=<ref>:<full-sha>` form is accepted only when the complete
push request satisfies the exact GITMCP-009 grammar; malformed, abbreviated,
or partial lease forms remain blocked.

#### Scenario: (GITMCP-005-a) Branch discard-changes forms are blocked
- **WHEN** branch creation uses `switch -b ... --discard-changes` or `checkout -b ... --discard-changes`
- **THEN** each invocation is blocked with a discard-changes safety error
- **Implementation:** [`check_git_safety`](../../git-mcp/src/git_command/safety.rs)
- **Tests:** [`real_git_mcp_pushes_and_applies_stash_in_allowed_repository`](../../git-mcp/tests/integration/e2e_stash_apply.rs)

`push`, `fetch`, `stash`, and `pull` run their command-specific checks before
the global gate, so those commands may reject these forms earlier with their
own errors (GITMCP-002, GITMCP-003, GITMCP-004) instead of the global one.

#### Scenario: (GITMCP-005-b) Config injection forms are blocked
- **WHEN** a request includes `-c`, `--config`, `--config-env`, or their `=` forms
- **THEN** the invocation is blocked
- **Implementation:** [`check_git_safety`](../../git-mcp/src/git_command/safety.rs)
- **Tests:** none

#### Scenario: (GITMCP-005-c) Status branch exception is command-specific
- **WHEN** a read-only client supplies `--branch` to `log` or `branch`, or supplies `--force` or `--discard-changes` alongside `status --branch`
- **THEN** each invocation is blocked before execution and the repository branch remains unchanged
- **Implementation:** [`check_git_safety`](../../git-mcp/src/git_command/safety.rs)
- **Tests:** [`real_git_mcp_allows_status_branch_reporting`](../../git-mcp/tests/integration/e2e_stash_apply.rs)

#### Scenario: (GITMCP-005-d) Global blocked options reject prefixes and attached values
- **WHEN** a request supplies a Git-accepted noncanonical long-option prefix, an attached value for a blocked option, or a repeated-negation form that enables a blocked feature
- **THEN** the request is rejected before native Git or its helper runs, except for the exact parsed GITMCP-009 leased-push grammar and the exact safe `status --branch` exception
- **Implementation:** [`check_git_safety`](../../git-mcp/src/git_command/safety.rs), [`parse_leased_push`](../../git-mcp/src/git_command/safety.rs)
- **Tests:** [`real_git_mcp_blocks_noncanonical_long_option_aliases`](../../git-mcp/tests/e2e_rebase_lease.rs), [`real_git_mcp_leases_only_published_task_refs`](../../git-mcp/tests/e2e_rebase_lease.rs)

#### Scenario: (GITMCP-005-e) Mutation short clusters reject blocked letters without scanning values
- **WHEN** `add` or `commit` supplies a globally blocked short option inside a cluster, or a commit message value contains blocked option spellings
- **THEN** the unsafe cluster is rejected before Git, while the message is treated as a value and a safe commit still runs with hook suppression
- **Implementation:** [`validate_global_git_args`](../../git-mcp/src/git_command/option_safety.rs), [`GitServer::git_command`](../../git-mcp/src/git_command/handler.rs)
- **Tests:** [`real_git_mcp_blocks_mutation_short_option_clusters`](../../git-mcp/tests/e2e_rebase_lease.rs)

### Requirement: GITMCP-006 commit and push run with --no-verify
`commit` and `push` MUST run with `--no-verify` so the commit's `pre-commit` and
`commit-msg` hooks and the push's `pre-push` hook do not execute through MCP.
For commit, the server MUST always place its own canonical `--no-verify` before
caller arguments, even when the caller supplied
the same option; duplicate canonical flags are permitted. Suppression MUST NOT
depend on parsing caller arguments, because an option value or pathspec may
contain `--no-verify`. Caller arguments MUST NOT override suppression with
`--verify` or a repeated negation such as `--no-no-verify`. For push, only a
caller `--no-verify` before `--` counts; otherwise the server-owned option MUST
precede caller arguments and any separator. A post-separator `--no-verify` is a
refspec, not the option.

#### Scenario: (GITMCP-006-a) Push --no-verify precedes the option separator
- **WHEN** a `--write` server receives `git_command(command="push", args=["--", "origin", "topic"])` without a caller `--no-verify` before the separator
- **THEN** the server-owned option precedes `--`, the push succeeds, and the configured pre-push hook does not run
- **Implementation:** [`GitServer::git_command`](../../git-mcp/src/git_command/handler.rs)
- **Tests:** [`real_git_mcp_leases_only_published_task_refs`](../../git-mcp/tests/e2e_rebase_lease.rs)

#### Scenario: (GITMCP-006-b) Commit always receives server-owned hook suppression
- **WHEN** a commit request already includes canonical `--no-verify`
- **THEN** the server-owned option still appears before caller arguments, the caller option may remain as a duplicate, and the commit's verification hooks do not run
- **Implementation:** [`GitServer::git_command`](../../git-mcp/src/git_command/handler.rs)
- **Tests:** [`real_git_mcp_blocks_commit_hook_reenable_options`](../../git-mcp/tests/e2e_rebase_lease.rs), [`real_git_mcp_suppresses_hooks_independently_of_commit_option_values`](../../git-mcp/tests/e2e_rebase_lease.rs)

#### Scenario: (GITMCP-006-c) Commit hook re-enable options are blocked
- **WHEN** a commit includes `--verify`, an abbreviated prefix such as `--ver`, or a double-negation form such as `--no-no-verify`
- **THEN** it is rejected before Git, leaving staged state and refs unchanged, while an exact `--no-verify` commit remains available without running the configured pre-commit hook
- **Implementation:** [`check_git_safety`](../../git-mcp/src/git_command/safety.rs), [`GitServer::git_command`](../../git-mcp/src/git_command/handler.rs)
- **Tests:** [`real_git_mcp_blocks_commit_hook_reenable_options`](../../git-mcp/tests/e2e_rebase_lease.rs)

#### Scenario: (GITMCP-006-d) Commit values are not hook-suppression flags
- **WHEN** a canonical commit message option receives `--no-verify` as its value, a post-separator pathspec is `--no-verify`, or a noncanonical prefix of a value-taking long option is supplied
- **THEN** canonical option values remain exact data, post-separator pathspecs remain pathspecs, noncanonical prefixes are rejected with canonical-spelling guidance, and commit verification hooks do not run
- **Implementation:** [`validate_global_git_args`](../../git-mcp/src/git_command/option_safety.rs), [`GitServer::git_command`](../../git-mcp/src/git_command/handler.rs)
- **Tests:** [`real_git_mcp_blocks_mutation_short_option_clusters`](../../git-mcp/tests/e2e_rebase_lease.rs), [`real_git_mcp_suppresses_hooks_independently_of_commit_option_values`](../../git-mcp/tests/e2e_rebase_lease.rs)

### Requirement: GITMCP-007 Write-mode HTTP is loopback-only
When `--write` is enabled, a `--bind` address MUST be a loopback IP address
(IPv4 or IPv6). Non-loopback write-mode HTTP binds are refused at startup
because the MCP HTTP endpoint is not authenticated. Read-only HTTP binds are
unrestricted.

#### Scenario: (GITMCP-007-a) Loopback write-mode bind is accepted
- **WHEN** `git-mcp --write --bind 127.0.0.1:8080` (or `[::1]:8080`) is started
- **THEN** startup succeeds and the server serves on the loopback address
- **Implementation:** [`validate_bind_for_write`](../../git-mcp/src/main.rs)
- **Tests:** none

#### Scenario: (GITMCP-007-b) Non-loopback write-mode bind is refused
- **WHEN** `git-mcp --write --bind 0.0.0.0:9090` is started
- **THEN** startup fails with `refusing to expose git-mcp --write over non-loopback HTTP bind address`
- **Implementation:** [`validate_bind_for_write`](../../git-mcp/src/main.rs)
- **Tests:** none

#### Scenario: (GITMCP-007-c) Read-only binds are unrestricted
- **WHEN** `git-mcp --bind 0.0.0.0:9090` is started without `--write`
- **THEN** startup succeeds
- **Implementation:** [`validate_bind_for_write`](../../git-mcp/src/main.rs)
- **Tests:** none

### Requirement: GITMCP-008 Constrained remote rebase
In write mode, `rebase` MUST accept only exactly one configured remote's
`/main` or `/master` target, `--continue`, or `--abort`; options such as
`--skip`, interactive mode, extra arguments, and raw URLs are blocked. Starting
a rebase requires a completely clean working directory, an attached branch
other than `main` or `master`, and an allowlisted selected remote. The requested
cached remote-tracking ref MUST resolve to a commit; a published task branch is
not excluded. Rebase start MUST force the merge backend and built-in `ort`
strategy and MUST NOT autostash, update other refs, rewrite notes, run hooks, or
invoke an editor.

Continuation and abort MUST require active rebase state in the requested
worktree and at least one configured remote whose Fetch identity matches
`--allow-repo`; the remote need not be `origin`. A non-empty allow-list alone
MUST NOT authorize controls in an unrelated repository. `add` during an active
rebase follows the same repository-identity gate. Local `add` and `commit`
outside a rebase use that same gate rather than requiring `origin`.

Continuation MUST fail closed if both rebase state directories are present,
if the active backend is `rebase-apply`, or if supported merge-backend state is
malformed or oversized. The bounded UTF-8 `git-rebase-todo` MUST contain only
`pick` or `p` replay instructions, ignoring blank lines and comments. Present
`done` and `git-rebase-todo.backup` files MUST satisfy the same instruction
policy. The `orig-head` and `onto` files MUST contain full 40- or 64-hex object
IDs. Continuation MUST reject persisted `autostash`, `update-refs`,
`refs-to-delete`, `gpg_sign_opt`, `strategy`, `strategy_opts`, `amend`,
`current-fixups`, `message-squash`, `message-fixup`, `squash-onto`, or
`reschedule-failed-exec` state, and MUST reject every todo instruction other
than `pick`/`p` (including `exec`, `update-ref`, `merge`, `label`, and `reset`).
The presence of normal `rewritten-list` or `rewritten-pending` bookkeeping
created while replaying commits MUST NOT by itself block continuation. It MUST
reject unmerged paths and an original branch recorded as `main` or `master`,
and MUST run noninteractively without Git hooks.

Authorized abort MUST remain available for unsupported todo and `update-refs`
continuation state, but MUST refuse persisted `autostash` or `refs-to-delete`
rollback metadata rather than executing those effects. Abort MUST otherwise
restore the pre-rebase branch and tracked worktree state. While a rebase is
active, `push`, `commit`, `checkout`, `switch`, `pull`, and another rebase MUST
be blocked, and reset is blocked as well; `add` remains available for conflict
resolution only after repository-identity authorization.

#### Scenario: (GITMCP-008-a) Remote main and master rebase targets run
- **WHEN** a clean attached task branch rebases to an allowlisted configured remote's `main` and `master` targets
- **THEN** each supported target runs and the resulting branch includes that exact remote-tracking commit
- **Implementation:** [`prepare_rebase`](../../git-mcp/src/git_command/rebase.rs), [`resolve_remote_default_branch`](../../git-mcp/src/git_command/repository.rs)
- **Tests:** [`real_git_mcp_rebases_main_master_and_pins_safe_state`](../../git-mcp/tests/e2e_rebase_lease.rs)

#### Scenario: (GITMCP-008-b) Rebase selects the fully qualified remote-tracking ref
- **WHEN** a same-named local branch could shadow an allowlisted configured remote's requested default branch
- **THEN** rebase uses the remote-tracking ref rather than the local branch
- **Implementation:** [`resolve_remote_default_branch`](../../git-mcp/src/git_command/repository.rs)
- **Tests:** [`real_git_mcp_rebases_main_master_and_pins_safe_state`](../../git-mcp/tests/e2e_rebase_lease.rs)

#### Scenario: (GITMCP-008-c) Unsafe rebase targets and unallowlisted remotes are blocked
- **WHEN** a rebase supplies `--skip`, interactive mode, extra arguments, a non-default target, a URL, or an unallowlisted configured remote
- **THEN** the request is blocked before an unsafe rebase runs
- **Implementation:** [`parse_rebase_request`](../../git-mcp/src/git_command/safety.rs), [`require_allowed_remote`](../../git-mcp/src/git_command/authorization.rs)
- **Tests:** [`real_git_mcp_rebases_main_master_and_pins_safe_state`](../../git-mcp/tests/e2e_rebase_lease.rs)

#### Scenario: (GITMCP-008-d) Rebase start requires a clean attached non-default branch
- **WHEN** a rebase starts from a dirty tree, detached HEAD, `main`, `master`, or a read-only server
- **THEN** the start is blocked without changing branch history
- **Implementation:** [`prepare_rebase`](../../git-mcp/src/git_command/rebase.rs), [`require_clean_working_tree`](../../git-mcp/src/git_command/repository.rs), [`require_attached_non_default_branch`](../../git-mcp/src/git_command/repository.rs)
- **Tests:** [`real_git_mcp_protects_defaults_and_blocks_unsafe_rewrites`](../../git-mcp/tests/e2e_rebase_lease.rs)

#### Scenario: (GITMCP-008-e) Conflicts remain available for staging and continue
- **WHEN** a rebase conflicts on a task branch and at least one configured remote has an allowlisted Fetch identity, including a slash/Unicode-named selected upstream while `origin` is disallowed or an unrelated slash-named remote alongside an allowed `origin`
- **THEN** unresolved continue is rejected, while `add` and noninteractive continue use an allowlisted remote identity and complete a clean pick followed by a conflict or successive separately resolved conflicts
- **Implementation:** [`prepare_rebase`](../../git-mcp/src/git_command/rebase.rs), [`require_fetch_authorized_repository`](../../git-mcp/src/git_command/authorization.rs)
- **Tests:** [`real_git_mcp_replays_clean_pick_and_successive_conflicts`](../../git-mcp/tests/e2e_rebase_lease.rs)

#### Scenario: (GITMCP-008-f) Rebase controls require active worktree state
- **WHEN** `rebase --continue` or `rebase --abort` is called without an active rebase in the requested worktree
- **THEN** the control request is blocked
- **Implementation:** [`load_rebase_state_snapshot`](../../git-mcp/src/git_command/repository.rs)
- **Tests:** [`real_git_mcp_rebases_main_master_and_pins_safe_state`](../../git-mcp/tests/e2e_rebase_lease.rs), [`real_git_mcp_isolates_rebase_state_between_linked_worktrees`](../../git-mcp/tests/e2e_rebase_lease.rs)

#### Scenario: (GITMCP-008-g) Operations are limited during an active rebase
- **WHEN** push, commit, checkout, switch, pull, or a new rebase is requested while a rebase is active
- **THEN** the operation is blocked, while conflict staging with `add` remains available only through a Fetch-authorized configured remote
- **Implementation:** [`reject_conflicting_operation_during_rebase`](../../git-mcp/src/git_command/repository.rs)
- **Tests:** [`real_git_mcp_replays_clean_pick_and_successive_conflicts`](../../git-mcp/tests/e2e_rebase_lease.rs)

#### Scenario: (GITMCP-008-h) Abort restores the original branch and worktree
- **WHEN** an active merge-backend or apply-backend rebase is aborted
- **THEN** the original commit and tracked content are restored and rebase state is removed when the repository has a Fetch-authorized configured remote
- **Implementation:** [`prepare_rebase`](../../git-mcp/src/git_command/rebase.rs)
- **Tests:** [`real_git_mcp_rejects_unsafe_external_rebase_state`](../../git-mcp/tests/e2e_rebase_lease.rs)

#### Scenario: (GITMCP-008-i) Linked worktree rebase state is isolated
- **WHEN** one linked worktree has an active rebase and another does not
- **THEN** control commands are accepted or rejected based on the requested worktree's state
- **Implementation:** [`worktree_git_dir`](../../git-mcp/src/git_command/repository.rs), [`load_rebase_state_snapshot`](../../git-mcp/src/git_command/repository.rs)
- **Tests:** [`real_git_mcp_isolates_rebase_state_between_linked_worktrees`](../../git-mcp/tests/e2e_rebase_lease.rs)

#### Scenario: (GITMCP-008-j) Published task branches can be rebased
- **WHEN** an attached non-default task branch already exists on an allowlisted remote
- **THEN** it can rebase onto that remote's allowed default branch
- **Implementation:** [`prepare_rebase`](../../git-mcp/src/git_command/rebase.rs)
- **Tests:** [`real_git_mcp_leases_only_published_task_refs`](../../git-mcp/tests/e2e_rebase_lease.rs)

#### Scenario: (GITMCP-008-k) Continue protects original main and master branches
- **WHEN** a conflicting rebase was started externally from `main` or `master`
- **THEN** MCP continue is blocked using the original branch recorded in rebase state, while local abort remains available
- **Implementation:** [`original_rebase_branch`](../../git-mcp/src/git_command/rebase.rs), [`require_non_default_original_rebase_branch`](../../git-mcp/src/git_command/rebase.rs)
- **Tests:** none

#### Scenario: (GITMCP-008-l) Rebase continue runs without editor or hooks
- **WHEN** an active conflict is resolved while Git has a failing editor, signing, and custom hooks configured
- **THEN** noninteractive continue succeeds without invoking those hooks
- **Implementation:** [`GitServer::git_command`](../../git-mcp/src/git_command/handler.rs)
- **Tests:** [`real_git_mcp_replays_clean_pick_and_successive_conflicts`](../../git-mcp/tests/e2e_rebase_lease.rs)

#### Scenario: (GITMCP-008-m) Active rebase controls require a Fetch-authorized repository
- **WHEN** `add`, `rebase --continue`, or `rebase --abort` is requested in an active external rebase whose repository has no configured Fetch-authorized remote
- **THEN** every request is blocked before changing HEAD, refs, index, worktree, or rebase state, even when the server allow-list is non-empty
- **Implementation:** [`require_fetch_authorized_repository`](../../git-mcp/src/git_command/authorization.rs), [`configured_remote_names`](../../git-mcp/src/git_command/authorization.rs)
- **Tests:** [`real_git_mcp_rejects_unsafe_external_rebase_state`](../../git-mcp/tests/e2e_rebase_lease.rs)

#### Scenario: (GITMCP-008-n) Continue rejects unsupported sequencer state
- **WHEN** external merge-backend state contains non-pick todo instructions, unsafe persisted state, malformed metadata, or oversized files
- **THEN** continue is blocked without executing commands or changing HEAD, refs, index, worktree, or sequencer state; pick abbreviations remain supported
- **Implementation:** [`require_supported_rebase_continue_state`](../../git-mcp/src/git_command/rebase.rs), [`validate_pick_only_rebase_todo`](../../git-mcp/src/git_command/rebase.rs)
- **Tests:** [`real_git_mcp_rejects_unsafe_external_rebase_state`](../../git-mcp/tests/e2e_rebase_lease.rs) (asserts rejection of `exec`, `update-ref`, malformed original-HEAD state, and oversized todo input; persisted done/backup and pick-only matrix cases are not exercised)

#### Scenario: (GITMCP-008-o) Abort refuses unsafe persisted rollback state
- **WHEN** an active rebase has persisted `autostash` or `refs-to-delete` rollback metadata
- **THEN** abort is blocked before Git can apply the stash or delete refs; otherwise an authorized abort may recover unsupported continuation state
- **Implementation:** [`reject_unsafe_rebase_abort_state`](../../git-mcp/src/git_command/rebase.rs)
- **Tests:** [`real_git_mcp_rejects_unsafe_external_rebase_state`](../../git-mcp/tests/e2e_rebase_lease.rs)

#### Scenario: (GITMCP-008-p) Apply-backend continuation is unsupported
- **WHEN** `rebase --continue` is requested for active `rebase-apply` state
- **THEN** continuation is refused and an authorized `rebase --abort` remains available
- **Implementation:** [`require_supported_rebase_continue_state`](../../git-mcp/src/git_command/rebase.rs)
- **Tests:** none

#### Scenario: (GITMCP-008-q) Rebase start pins the safe backend and ref effects
- **WHEN** repository config selects the apply backend, a non-built-in default strategy, notes rewriting, and other ref-widening rebase options
- **THEN** the constrained start uses merge/`ort` behavior and leaves notes and unrelated refs unchanged
- **Implementation:** [`GitServer::git_command`](../../git-mcp/src/git_command/handler.rs)
- **Tests:** [`real_git_mcp_replays_clean_pick_and_successive_conflicts`](../../git-mcp/tests/e2e_rebase_lease.rs)

### Requirement: GITMCP-009 Explicit expected-lease push
The forced-push exception MUST accept only the closed argument grammar
`--force-with-lease=refs/heads/<branch>:<full-sha> <configured-remote>
HEAD:refs/heads/<same-branch>`, with an optional single `--no-verify`. The
expected object ID MUST be a full 40- or 64-character hexadecimal SHA, the
leased branch and refspec MUST match the attached current branch, and `main`,
`master`, and detached HEAD MUST remain protected. The configured push
destination MUST match `--allow-repo`. All other force forms, partial leases,
alternate refspecs, and mismatched branches are blocked. Git itself enforces
the expected lease so a stale expected tip cannot overwrite the newer remote
branch. Every push path MUST use per-command config to disable automatic
follow-tags, selected-remote mirror behavior, and recursive submodule pushes;
these overrides MUST NOT persistently modify repository config. Ordinary
non-leased pushes MUST reject configured `remote.<selected>.push` refspecs
beginning with `+` or `:`; the explicit leased path ignores those configured
push defaults and remains limited to its same-branch ref.

#### Scenario: (GITMCP-009-a) Explicit expected-lease pushes only the current branch
- **WHEN** a published attached task branch is rebased and pushed with its full expected SHA, allowlisted remote, and exact same-branch refspec
- **THEN** only that remote branch is updated to the local `HEAD`
- **Implementation:** [`parse_leased_push`](../../git-mcp/src/git_command/safety.rs), [`GitServer::git_command`](../../git-mcp/src/git_command/handler.rs)
- **Tests:** [`real_git_mcp_rebuilds_published_task_branches`](../../git-mcp/tests/e2e_rebase_lease.rs), [`real_git_mcp_leases_only_published_task_refs`](../../git-mcp/tests/e2e_rebase_lease.rs)

#### Scenario: (GITMCP-009-b) Stale lease is rejected by Git
- **WHEN** the remote branch advances after the caller reads the expected tip
- **THEN** Git rejects the stale leased push and the newer remote tip remains unchanged
- **Implementation:** [`GitServer::git_command`](../../git-mcp/src/git_command/handler.rs)
- **Tests:** [`real_git_mcp_leases_only_published_task_refs`](../../git-mcp/tests/e2e_rebase_lease.rs)

#### Scenario: (GITMCP-009-c) Unsafe forced-push variants are blocked
- **WHEN** a push uses a bare/partial lease, wrong SHA form, alternate refspec, mismatched branch, or unallowlisted remote
- **THEN** the request is blocked before it can widen the update
- **Implementation:** [`parse_leased_push`](../../git-mcp/src/git_command/safety.rs), [`require_allowed_remote`](../../git-mcp/src/git_command/authorization.rs)
- **Tests:** [`real_git_mcp_leases_only_published_task_refs`](../../git-mcp/tests/e2e_rebase_lease.rs), [`real_git_mcp_protects_defaults_and_blocks_unsafe_rewrites`](../../git-mcp/tests/e2e_rebase_lease.rs)

#### Scenario: (GITMCP-009-d) Forced push protects default and detached branches
- **WHEN** a leased push is requested from `main`, `master`, or detached HEAD
- **THEN** the request is blocked
- **Implementation:** [`require_attached_non_default_branch`](../../git-mcp/src/git_command/repository.rs)
- **Tests:** [`real_git_mcp_protects_defaults_and_blocks_unsafe_rewrites`](../../git-mcp/tests/e2e_rebase_lease.rs) (asserts lease rejection from detached HEAD; local `main`/`master` lease negatives are not exercised)

#### Scenario: (GITMCP-009-e) Leased push config cannot update extra refs
- **WHEN** `push.followTags`, `remote.<remote>.mirror`, `push.recurseSubmodules`, or a configured forced `remote.<remote>.push` default would otherwise widen a leased push
- **THEN** the operation updates only the requested branch and leaves those repository settings unchanged
- **Implementation:** [`push_remote_mirror_override`](../../git-mcp/src/git_command/handler.rs), [`GitServer::git_command`](../../git-mcp/src/git_command/handler.rs)
- **Tests:** [`real_git_mcp_leases_only_published_task_refs`](../../git-mcp/tests/e2e_rebase_lease.rs)

### Requirement: GITMCP-010 Safe task-branch rebuild
In write mode, `reset` MUST accept only exactly `reset --mixed
<configured-remote>/main` or `reset --mixed <configured-remote>/master`. The
selected remote MUST match `--allow-repo`, the working directory MUST be clean
(including untracked files), and the current branch MUST be attached and other
than `main` or `master`. The fully qualified cached remote-tracking ref MUST
resolve to a commit with a full object ID that is a strict ancestor of `HEAD`.
The server MUST invoke native `git reset --mixed` with that resolved object ID,
preserving worktree files while moving the task branch and resetting its index
to the base. Reset MUST be refused during any active rebase, merge,
cherry-pick, revert, bisect, sequencer, or Git-am operation. Denied reset
requests MUST leave local and remote refs, index, and worktree contents
unchanged. Local `main` and `master` remain protected regardless of remote
branch-protection settings; leased pushes from a task branch remain restricted
to that same branch as required by GITMCP-009.

#### Scenario: (GITMCP-010-a) Published task branches can be rebuilt from a cached default base
- **WHEN** a published attached task branch resets to an allowlisted cached default-branch ancestor and is reconstructed as either one or three local commits
- **THEN** the working tree is preserved, the index is cleared to the base, and a full-SHA lease updates only the same remote task branch with a genuinely non-fast-forward history
- **Implementation:** [`prepare_reset`](../../git-mcp/src/git_command/repository.rs), [`resolve_remote_default_branch`](../../git-mcp/src/git_command/repository.rs), [`require_strict_reset_ancestor`](../../git-mcp/src/git_command/repository.rs)
- **Tests:** [`real_git_mcp_rebuilds_published_task_branches`](../../git-mcp/tests/e2e_rebase_lease.rs)

#### Scenario: (GITMCP-010-b) Default-branch rewrites are refused without mutation
- **WHEN** reset has missing write permission, dirt, detached/default-branch state, an equal/nonancestor or disallowed base, malformed arguments, or active Git operation state, or rebase requests originate from local `main`/`master`, or task-branch leased pushes target remote `main`/`master`
- **THEN** each request is blocked before native Git changes local/remote refs, index, or tracked/untracked files
- **Implementation:** [`check_git_safety`](../../git-mcp/src/git_command/safety.rs), [`prepare_reset`](../../git-mcp/src/git_command/repository.rs), [`reject_active_git_operation`](../../git-mcp/src/git_command/repository.rs)
- **Tests:** [`real_git_mcp_protects_defaults_and_blocks_unsafe_rewrites`](../../git-mcp/tests/e2e_rebase_lease.rs)

### Requirement: GITMCP-011 Constrained single-commit cherry-pick
In write mode, `cherry-pick` MUST accept only:
- Start: `cherry-pick [-x] [--no-commit|-n] <commit>` with at most one `-x`, at
  most one `-n`/`--no-commit`, and exactly one non-option `<commit>` revision
  containing no control characters and no `..` range syntax.
- Controls: exact `cherry-pick --continue` or `cherry-pick --abort`.

Every other flag or argument form (including multiple commits, ranges, `--`,
`-m`/`--mainline`, `--edit`, `--gpg-sign`/`-S`, `--strategy*`/`-X`, `--ff`,
`--allow-empty*`, `--skip`, and `--quit`) MUST be rejected before Git runs.
Starting a cherry-pick requires a clean working directory (including untracked
files), an attached branch other than `main` or `master`, no active Git
operation (`rebase`, `merge`, `cherry-pick`, `revert`, `bisect`, `sequencer`,
or `rebase-apply/applying`), and repository-scoped Fetch authorization. The
target `<commit>` MUST resolve via `rev-parse --verify --quiet --end-of-options
<rev>^{commit}` to a full 40- or 64-hex commit ID with at most one parent
(merge commits MUST be rejected). Native `git cherry-pick` MUST run under the
sanitized `GIT_*` environment with `-c core.hooksPath=/dev/null`,
`-c commit.gpgSign=false`, and `GIT_EDITOR=true`; starts MUST pass
`--strategy=ort`, `--no-gpg-sign`, optional `-x`/`--no-commit`, and the
resolved full commit ID.

`cherry-pick --continue` and `cherry-pick --abort` require repository-scoped
Fetch authorization, no active rebase, an active `CHERRY_PICK_HEAD`, and no
multi-commit `sequencer` directory. `--continue` additionally requires an
attached non-`main`/`master` branch and zero unmerged index paths. While
`CHERRY_PICK_HEAD` is present, `add` and `cherry-pick --continue`/`--abort`
remain available, while conflicting write commands (`push`, `commit`,
`checkout`, `switch`, `pull`, `rebase`, `reset`, and starting another
`cherry-pick`) MUST be blocked.

#### Scenario: (GITMCP-011-a) Clean single-commit cherry-pick applies with optional -x and --no-commit
- **WHEN** an authorized `--write` server receives `cherry-pick <commit>`, `cherry-pick -x <commit>`, or `cherry-pick --no-commit <commit>` on a clean attached non-default branch
- **THEN** the single non-merge commit is applied via `--strategy=ort` without running hooks or an editor, `-x` appends the source commit provenance line, and `--no-commit` stages the changes without creating a commit
- **Implementation:** [`parse_cherry_pick_request`](../../git-mcp/src/git_command/safety.rs), [`prepare_cherry_pick`](../../git-mcp/src/git_command/repository.rs), [`GitServer::git_command`](../../git-mcp/src/git_command/handler.rs)
- **Tests:** none

#### Scenario: (GITMCP-011-b) Conflicting cherry-pick resolves via add and cherry-pick --continue
- **WHEN** a single-commit cherry-pick stops on a conflict, the caller resolves the file, stages it with `add`, and invokes `cherry-pick --continue`
- **THEN** `--continue` is blocked while unmerged paths remain, and after staging it completes the cherry-pick non-interactively without invoking configured Git hooks
- **Implementation:** [`prepare_cherry_pick`](../../git-mcp/src/git_command/repository.rs), [`require_no_unmerged_paths`](../../git-mcp/src/git_command/repository.rs), [`GitServer::git_command`](../../git-mcp/src/git_command/handler.rs)
- **Tests:** none

#### Scenario: (GITMCP-011-c) Active cherry-pick can be aborted cleanly
- **WHEN** a single-commit cherry-pick stops on a conflict and the caller invokes `cherry-pick --abort`
- **THEN** `CHERRY_PICK_HEAD` is cleared and the branch, index, and working tree are restored to their pre-pick state
- **Implementation:** [`prepare_cherry_pick`](../../git-mcp/src/git_command/repository.rs), [`GitServer::git_command`](../../git-mcp/src/git_command/handler.rs)
- **Tests:** none

#### Scenario: (GITMCP-011-d) Active cherry-pick blocks conflicting commands
- **WHEN** `CHERRY_PICK_HEAD` is active in the worktree and the caller invokes `push`, `commit`, `checkout`, `switch`, `pull`, `rebase`, `reset`, or another `cherry-pick <commit>`
- **THEN** every conflicting command is rejected before mutating the repository while `add` and `cherry-pick --continue`/`--abort` remain allowed
- **Implementation:** [`reject_conflicting_operation_during_cherry_pick`](../../git-mcp/src/git_command/repository.rs), [`prepare_cherry_pick`](../../git-mcp/src/git_command/repository.rs), [`prepare_reset`](../../git-mcp/src/git_command/repository.rs)
- **Tests:** none

#### Scenario: (GITMCP-011-e) Unsafe cherry-pick arguments, targets, and states are rejected
- **WHEN** a cherry-pick request lacks `--write` or Fetch authorization, uses unsupported flags, multiple commits, ranges, or a merge commit, runs from `main`/`master`, detached HEAD, a dirty tree, or another active operation, or invokes `--continue`/`--abort` without `CHERRY_PICK_HEAD` or with `sequencer` state present
- **THEN** the invocation is blocked before native Git mutates refs, index, or working tree
- **Implementation:** [`parse_cherry_pick_request`](../../git-mcp/src/git_command/safety.rs), [`prepare_cherry_pick`](../../git-mcp/src/git_command/repository.rs), [`reject_active_git_operation`](../../git-mcp/src/git_command/repository.rs)
- **Tests:** none

### Requirement: GITMCP-012 Constrained worktree restore and safe local branch deletion
In write mode, `restore` MUST accept only `--staged` and `--worktree` (both
required, each at most once, in either order), an optional `--` separator, and
one or more repository-relative path arguments (including `.`). Every other flag
(including `--source`/`-s`, `--ours`, `--theirs`, `--merge`, `--patch`, and
`--overlay`) MUST be rejected before Git runs so `restore` always restores from
`HEAD`. Every path argument MUST be nonempty, MUST NOT begin with `-`, `:`, or
`/`, MUST contain no control characters, and MUST contain only normal or `.`
path components (blocking `..` parent traversal, absolute paths, and Git
pathspec magic). Preflight MUST require repository-scoped Fetch authorization,
an attached branch other than `main` or `master` (detached `HEAD`, `main`, and
`master` MUST be blocked), and no active Git operation (`rebase`, `merge`,
`cherry-pick`, `revert`, `bisect`, `sequencer`, or `am`). Native `git restore`
MUST run with canonical `--staged --worktree -- <paths...>`.

In write mode, `branch` additionally accepts exact `branch -d <local-branch>`
for non-force deletion of one existing local branch. `<local-branch>` MUST be
nonempty, MUST NOT start with `-`, `@`, or `refs/`, MUST NOT be `HEAD`, `main`,
or `master`, and MUST contain no `..` or control characters. Preflight MUST
require repository-scoped Fetch authorization, no active Git operation, a
currently checked-out branch other than `<local-branch>`, and an existing local
`refs/heads/<local-branch>` commit. Native `git branch` MUST run as
`branch -d -- <local-branch>`. Read-only mode MUST reject `branch -d`, and
`-D`, `--delete`, `-f`/`--force`, multiple branch targets, and all other
non-listing `branch` mutations remain blocked in every mode.

#### Scenario: (GITMCP-012-a) Constrained restore discards staged and worktree changes on a non-default branch
- **WHEN** an authorized `--write` server on an attached non-default branch receives `restore --staged --worktree .` or `restore --staged --worktree -- <path...>` with no active Git operation
- **THEN** native `git restore --staged --worktree -- <paths...>` discards the staged and unstaged changes from `HEAD` without creating a commit
- **Implementation:** [`parse_restore_request`](../../git-mcp/src/git_command/local_ops.rs), [`prepare_restore`](../../git-mcp/src/git_command/local_ops.rs), [`GitServer::git_command`](../../git-mcp/src/git_command/handler.rs)
- **Tests:** none

#### Scenario: (GITMCP-012-b) Unsafe restore forms, paths, protected branches, and active operations are blocked
- **WHEN** `restore` lacks `--write` or Fetch authorization, runs on `main`, `master`, or detached `HEAD`, runs during an active rebase/cherry-pick/merge/sequencer, omits `--staged` or `--worktree`, supplies `--source` or any extra flag, or supplies `..`, an absolute path, or pathspec magic
- **THEN** the request is blocked before native `git restore` mutates the index or working tree
- **Implementation:** [`parse_restore_request`](../../git-mcp/src/git_command/local_ops.rs), [`prepare_restore`](../../git-mcp/src/git_command/local_ops.rs), [`reject_active_git_operation`](../../git-mcp/src/git_command/repository.rs)
- **Tests:** none

#### Scenario: (GITMCP-012-c) Safe non-force branch deletion removes a merged temporary local branch
- **WHEN** an authorized `--write` server receives `branch -d <local-branch>` for an existing merged non-default local branch that is not the current `HEAD` and no Git operation is active
- **THEN** native `git branch -d -- <local-branch>` deletes the temporary local branch
- **Implementation:** [`parse_branch_delete_request`](../../git-mcp/src/git_command/local_ops.rs), [`prepare_branch_delete`](../../git-mcp/src/git_command/local_ops.rs), [`GitServer::git_command`](../../git-mcp/src/git_command/handler.rs)
- **Tests:** none

#### Scenario: (GITMCP-012-d) Unsafe branch deletion forms and protected targets are blocked
- **WHEN** `branch -d` runs without `--write` or Fetch authorization, targets `main`, `master`, the current branch, or a nonexistent/remote-only branch, runs during an active Git operation, or uses `-D`, `--delete`, `-f`, or multiple targets
- **THEN** the request is blocked before native Git deletes any ref, and read-only branch listing remains available
- **Implementation:** [`parse_branch_delete_request`](../../git-mcp/src/git_command/local_ops.rs), [`prepare_branch_delete`](../../git-mcp/src/git_command/local_ops.rs), [`check_git_safety`](../../git-mcp/src/git_command/safety.rs)
- **Tests:** none
