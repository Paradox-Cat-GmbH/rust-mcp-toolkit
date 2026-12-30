# github-mcp Specification

[← All specifications](../README.md)

## Purpose

The `github-mcp` capability exposes the authenticated GitHub CLI through
`gh_command` and read-only explicit-PR/repository-wide `pr_merge_watch` scopes.
Native arguments select command behavior; the server enforces security
boundaries, not issue lifecycle conventions. Credentials stay in the CLI
environment, never in process arguments. Confined attachments use native
`gh --attach` (2.99.0+) and report partial-write uncertainty.

<!-- SPEC-MCP:CAPABILITY-OVERVIEW:START -->

## Capability overview

| Requirement | Scenarios |
| --- | ---: |
| [GHMCP-016 Local PR diff links](#requirement-ghmcp-016-local-pr-diff-links) | 3 |
| [GHMCP-001 Read-only issue and PR listing](#requirement-ghmcp-001-read-only-issue-and-pr-listing) | 3 |
| [GHMCP-002 Write operations require --write and an exact allow-listed repository](#requirement-ghmcp-002-write-operations-require-write-and-an-exact-allow-listed-repository) | 7 |
| [GHMCP-003 Literal PR create and description-update arguments](#requirement-ghmcp-003-literal-pr-create-and-description-update-arguments) | 5 |
| [GHMCP-006 Attachment confinement, limits, and upload validation](#requirement-ghmcp-006-attachment-confinement-limits-and-upload-validation) | 6 |
| [GHMCP-008 Loopback-only HTTP in all modes](#requirement-ghmcp-008-loopback-only-http-in-all-modes) | 3 |
| [GHMCP-009 Command and argument safety](#requirement-ghmcp-009-command-and-argument-safety) | 4 |
| [GHMCP-010 Workflow-free native writes](#requirement-ghmcp-010-workflow-free-native-writes) | 2 |
| [GHMCP-011 Startup fixed repository targeting](#requirement-ghmcp-011-startup-fixed-repository-targeting) | 4 |
| [GHMCP-012 Read-only release inspection](#requirement-ghmcp-012-read-only-release-inspection) | 6 |
| [GHMCP-013 PR merge watches and MCP Events](#requirement-ghmcp-013-pr-merge-watches-and-mcp-events) | 21 |
| [GHMCP-014 Continuous repository merge watches](#requirement-ghmcp-014-continuous-repository-merge-watches) | 6 |
| [GHMCP-015 Read and watch host authorization](#requirement-ghmcp-015-read-and-watch-host-authorization) | 5 |
| [GHMCP-017 Read-only PR inline review comments](#requirement-ghmcp-017-read-only-pr-inline-review-comments) | 4 |

<!-- SPEC-MCP:CAPABILITY-OVERVIEW:END -->

## Requirements

### Requirement: GHMCP-016 Local PR diff links
`gh_command` with command `pr-diff-link` SHALL construct a GitHub changes URL
locally as `https://HOST/OWNER/REPO/pull/PR/changes#diff-HASH`, where HASH is
the SHA-256 of the exact UTF-8 repository-relative path. An optional positive
line suffix uses R for the new side or L for the old side. PR and line numbers
SHALL be rendered without leading zeroes. Unlike native commands, which may
resolve an omitted repository from cwd origin, this command requires an explicit
repository or startup fixed repository and SHALL NOT accept cwd or resolve origin.
Read host authorization and fixed-repository override restrictions apply.
Invalid selectors, noncanonical paths and nonempty attachments SHALL be rejected.
No gh or network request is made.

#### Scenario: (GHMCP-016-a) Exact public diff link
- **WHEN** a client supplies a PR number, a synthetic file path and a right-side line
- **THEN** the exact GitHub URL and file and line anchor are returned without invoking gh
- **Implementation:** [`GitHubServer::gh_command`](../../github-mcp/src/github/handler.rs)
- **Tests:** [`local_pr_diff_links`](../../github-mcp/tests/integration/e2e_stdio.rs)

#### Scenario: (GHMCP-016-b) Enterprise and anchor modes
- **WHEN** an authorized enterprise repository is targeted with no line or an L line
- **THEN** the URL uses its host and the requested anchor mode
- **Implementation:** [`GitHubServer::gh_command`](../../github-mcp/src/github/handler.rs)
- **Tests:** [`local_pr_diff_links`](../../github-mcp/tests/integration/e2e_stdio.rs)

#### Scenario: (GHMCP-016-c) Invalid link requests
- **WHEN** a client supplies invalid arguments, attachments, or fixed-repository overrides
- **THEN** the request fails without invoking gh
- **Implementation:** [`GitHubServer::gh_command`](../../github-mcp/src/github/handler.rs)
- **Tests:** [`local_pr_diff_links`](../../github-mcp/tests/integration/e2e_stdio.rs)

### Requirement: GHMCP-001 Read-only issue and PR listing
`gh_command(command="issue"|"pr", args=[action, ...]) SHALL execute supported
native read actions with caller-selected literal options and canonicalized cwd.
Supported reads are issue list/view and pr list/view/diff/checks/status. They
require neither write mode nor write-repository authorization. `github.com` reads
need no `--allow-repo`; reads to other hosts require host authorization under
GHMCP-015 unless `--fixed-repo` pins the target. Host authorization does not
restrict reads to the exact repository listed. No state, limit, JSON fields, label
filters, or draft/progress exclusions are injected. The explicit repo or cwd
origin is resolved to a canonical identity and passed as `--repo`. Missing or
unauthenticated gh returns a failed command result.

#### Scenario: (GHMCP-001-a) Open issues are listed with caller-selected filters
- **WHEN** a read-only request lists issues with state, search, limit, JSON and jq options
- **THEN** the supplied options and canonical repository are passed literally, with no injected filters or defaults
- **Implementation:** [`GitHubServer::gh_command`](../../github-mcp/src/github/handler.rs)
- **Tests:** [`native_read_commands_and_discovery`](../../github-mcp/tests/integration/e2e_stdio.rs)

#### Scenario: (GHMCP-001-b) PR inspection uses native options
- **WHEN** a client requests supported issue/PR inspection actions and options
- **THEN** each requested native read action runs without write access
- **Implementation:** [`check_gh_safety`](../../github-mcp/src/github/command_policy.rs)
- **Tests:** [`native_read_commands_and_discovery`](../../github-mcp/tests/integration/e2e_stdio.rs)

#### Scenario: (GHMCP-001-c) Listing works without write mode
- **WHEN** a server without --write or --allow-repo receives a supported listing request targeting `github.com`
- **THEN** the listing runs normally
- **Implementation:** [`GitHubServer::gh_command`](../../github-mcp/src/github/handler.rs)
- **Tests:** [`native_read_commands_and_discovery`](../../github-mcp/tests/integration/e2e_stdio.rs), [`complete_output`](../../github-mcp/tests/integration/complete_output.rs), [`legacy_client_receives_progress_before_gh_command_result`](../../github-mcp/tests/integration/e2e_progress.rs), [`legacy_http_clients_keep_independent_sessions_in_both_modes`](../../github-mcp/tests/integration/e2e_http.rs)

### Requirement: GHMCP-002 Write operations require --write and an exact allow-listed repository
Every supported create/edit SHALL require --write and a nonempty --allow-repo
list. The explicit repo or cwd origin (`git remote get-url origin`) is parsed
with the shared host-aware identity parser; OWNER/REPO defaults to github.com.
Only an exact allowed identity authorizes execution. The canonical authorized
identity SHALL be passed explicitly as --repo so GH_REPO/GH_HOST cannot redirect
the write, and appear in the command label on failure. Invalid cwd never falls
back. Private origin lookup is bounded and not retained as public output.

#### Scenario: (GHMCP-002-a) Write without --write is blocked
- **WHEN** a read-only server receives a supported create/edit request
- **THEN** it returns a --write error and no gh command runs
- **Implementation:** [`GitHubServer::gh_command`](../../github-mcp/src/github/handler.rs)
- **Tests:** [`write_authorization_and_origin`](../../github-mcp/tests/integration/e2e_stdio.rs), [`rejects_unsafe_attachments_before_write`](../../github-mcp/tests/integration/native_attachments.rs)

#### Scenario: (GHMCP-002-b) Write to a matching repository runs with an explicit --repo
- **WHEN** an authorized write names owner/repo
- **THEN** gh receives --repo github.com/owner/repo despite ambient GH_REPO/GH_HOST
- **Implementation:** [`require_allowed_write_repo`](../../github-mcp/src/github/repository.rs)
- **Tests:** [`native_attachments_on_all_writes_and_agent_discovery`](../../github-mcp/tests/integration/native_attachments.rs)

#### Scenario: (GHMCP-002-c) Write outside the allow list is blocked
- **WHEN** an explicit repo or inferred origin does not exactly match an allowed identity
- **THEN** the write is rejected before gh execution
- **Implementation:** [`require_allowed_write_repo`](../../github-mcp/src/github/repository.rs)
- **Tests:** [`write_authorization_and_origin`](../../github-mcp/tests/integration/e2e_stdio.rs), [`rejects_unsafe_attachments_before_write`](../../github-mcp/tests/integration/native_attachments.rs)

#### Scenario: (GHMCP-002-d) Hostless request repos default to github.com
- **WHEN** a write names owner/repo and that hostless identity is allowed
- **THEN** it authorizes against github.com/owner/repo
- **Implementation:** [`require_allowed_write_repo`](../../github-mcp/src/github/repository.rs)
- **Tests:** [`native_attachments_on_all_writes_and_agent_discovery`](../../github-mcp/tests/integration/native_attachments.rs)

#### Scenario: (GHMCP-002-e) No allow list blocks every write
- **WHEN** a --write server has no allowed repositories
- **THEN** all supported mutations return the no-repositories-allowed error without gh execution
- **Implementation:** [`require_allowed_write_repo`](../../github-mcp/src/github/repository.rs)
- **Tests:** [`write_authorization_and_origin`](../../github-mcp/tests/integration/e2e_stdio.rs)

#### Scenario: (GHMCP-002-f) Failed write commands surface the resolved repository identity
- **WHEN** an authorized enterprise write exits nonzero
- **THEN** its error label contains the canonical host/owner/repo even if stderr is hostless
- **Implementation:** [`GitHubServer::gh_command`](../../github-mcp/src/github/handler.rs)
- **Tests:** [`write_authorization_and_origin`](../../github-mcp/tests/integration/e2e_stdio.rs)

#### Scenario: (GHMCP-002-g) Omitted repository is resolved from origin
- **WHEN** a write omits repo and cwd origin is an allowed identity
- **THEN** that origin identity is passed explicitly to gh instead of ambient CLI repository defaults
- **Implementation:** [`current_github_repo_identity`](../../github-mcp/src/github/repository.rs)
- **Tests:** [`write_authorization_and_origin`](../../github-mcp/tests/integration/e2e_stdio.rs)

### Requirement: GHMCP-003 Literal PR create and description-update arguments
Native create/edit options SHALL be passed as separate literal arguments, never
a shell string. Create requires explicit --title and --body to avoid implicit
input; edit requires a positive numeric selector and at least one change flag.
Bodies may start with hyphens, contain shell characters/newlines, or be empty.
PR create supports explicit base/head/draft; PR edit supports the documented
native change options rather than being restricted to description updates.
PR create SHALL require a nonempty explicit --head (using the final value if
repeated), disabling gh's implicit Git pushing/forking. Git pushes must be
performed separately through an independently authorized tool.

#### Scenario: (GHMCP-003-a) PR creation passes title and body literally
- **WHEN** an authorized PR create supplies a title, multiline shell-like body, base and head
- **THEN** each value remains a single literal argument
- **Implementation:** [`GitHubServer::gh_command`](../../github-mcp/src/github/handler.rs)
- **Tests:** [`native_attachments_on_all_writes_and_agent_discovery`](../../github-mcp/tests/integration/native_attachments.rs)

#### Scenario: (GHMCP-003-b) Draft flag is passed when requested
- **WHEN** a PR create explicitly includes --draft
- **THEN** the native invocation includes --draft
- **Implementation:** [`GitHubServer::gh_command`](../../github-mcp/src/github/handler.rs)
- **Tests:** [`native_attachments_on_all_writes_and_agent_discovery`](../../github-mcp/tests/integration/native_attachments.rs)

#### Scenario: (GHMCP-003-c) Description update uses the literal body form
- **WHEN** a PR edit supplies a positive number and --body with leading hyphens and newlines
- **THEN** the body remains one literal replacement argument on gh pr edit
- **Implementation:** [`GitHubServer::gh_command`](../../github-mcp/src/github/handler.rs)
- **Tests:** [`native_attachments_on_all_writes_and_agent_discovery`](../../github-mcp/tests/integration/native_attachments.rs)

#### Scenario: (GHMCP-003-d) Empty body clears the description
- **WHEN** a PR edit supplies --body with an empty string
- **THEN** gh receives an empty body argument
- **Implementation:** [`GitHubServer::gh_command`](../../github-mcp/src/github/handler.rs)
- **Tests:** [`workflow_free_writes_preserve_literal_values`](../../github-mcp/tests/integration/e2e_stdio.rs)

#### Scenario: (GHMCP-003-e) PR number zero is rejected
- **WHEN** a PR edit selects number zero
- **THEN** the command is rejected before gh runs
- **Implementation:** [`check_gh_safety`](../../github-mcp/src/github/command_policy.rs)
- **Tests:** [`rejects_command_and_argument_bypasses`](../../github-mcp/tests/integration/e2e_stdio.rs)

### Requirement: GHMCP-006 Attachment confinement, limits, and upload validation
Attachments SHALL be relative paths below startup --upload-root (default startup
directory), canonicalized and opened at startup; an invalid root fails startup.
Only issue create and pr create/edit with an actual --body option accept files.
Absolute paths, traversal, symlink components and nonregular files are rejected
through no-follow descriptor opens. Allowed extensions are png/jpg/jpeg/gif/webp/
mp4/mov/webm (case insensitive), with 5 files, 25 MiB per file and 50 MiB aggregate
limits on both declared and actual bytes. Private staged copies remain alive
through execution and are deleted afterward. Only staged paths are passed to
native --attach, preserving literal filename # characters. Raw flags, URLs and
PATH#alt-text syntax are not an attachment API. Enterprise uploads are rejected.
Native gh 2.99.0+ owns uploads and body rendering with normal gh authentication
and repository write access; no extension, reference parsing or asset probe runs.

Attachment output SHALL remain private, bounded to 64 KiB per stream during
execution and sanitized to single-line 1024-byte UTF-8 beginning previews. Known
staged paths/parents and GH_SESSION_TOKEN, GH_TOKEN, GITHUB_TOKEN,
GH_ENTERPRISE_TOKEN, and GITHUB_ENTERPRISE_TOKEN values are redacted in raw,
JSON-escaped, and percent-encoded forms.
Nonzero exits, timeouts and output overflow report uncertain mutation and advise
inspection before retrying, without automatic retries. Failure detail prefers
stderr, falls back to stdout, then no diagnostic output; sanitized stdout remains
available even with stderr. Successful output is sanitized identically.

#### Scenario: (GHMCP-006-a) Valid attachments are staged and uploaded
- **WHEN** an authorized supported write supplies confined image/video paths and --body
- **THEN** native gh receives staged bytes and the authorized repo, cleanup follows execution, and discovery explains the API
- **Implementation:** [`prepare_attachment_upload`](../../github-mcp/src/attachments.rs), [`run_attachment_write`](../../github-mcp/src/attachments.rs)
- **Tests:** [`native_attachments_on_all_writes_and_agent_discovery`](../../github-mcp/tests/integration/native_attachments.rs)

#### Scenario: (GHMCP-006-b) Traversal, absolute, and symlinked paths are rejected
- **WHEN** an attachment is absolute, traverses parents, or includes a symlink component
- **THEN** it fails confinement before a write runs
- **Implementation:** [`open_attachment_nofollow`](../../github-mcp/src/attachments.rs)
- **Tests:** [`rejects_unsafe_attachments_before_write`](../../github-mcp/tests/integration/native_attachments.rs)

#### Scenario: (GHMCP-006-c) Unsupported or oversized attachments are rejected
- **WHEN** an attachment is nonregular, unsupported, or exceeds the count/per-file/aggregate bounds
- **THEN** the write is blocked with a validation error
- **Implementation:** [`prepare_attachment_upload`](../../github-mcp/src/attachments.rs)
- **Tests:** [`rejects_unsafe_attachments_before_write`](../../github-mcp/tests/integration/native_attachments.rs)

#### Scenario: (GHMCP-006-d) Enterprise repositories cannot use attachments
- **WHEN** a supported write supplies attachments to an enterprise repo
- **THEN** it fails before gh with the enterprise attachment error
- **Implementation:** [`prepare_attachment_upload`](../../github-mcp/src/attachments.rs)
- **Tests:** [`rejects_unsafe_attachments_before_write`](../../github-mcp/tests/integration/native_attachments.rs)

#### Scenario: (GHMCP-006-e) Native command timeouts and output overflow report uncertain writes
- **WHEN** an attachment write times out or overflows the output bound
- **THEN** it fails, cleans staging, warns to inspect GitHub and does not retry automatically
- **Implementation:** [`run_attachment_write`](../../github-mcp/src/attachments.rs)
- **Tests:** [`uncertain_execution_is_bounded`](../../github-mcp/tests/integration/native_attachments.rs)

#### Scenario: (GHMCP-006-f) Native attachment failures surface sanitized diagnostics and partial-write guidance
- **WHEN** native gh fails with stderr, stdout only, or no output
- **THEN** the result includes bounded redacted detail, sanitized stdout, resolved repository and partial-write/retry guidance
- **Implementation:** [`run_attachment_write`](../../github-mcp/src/attachments.rs)
- **Tests:** [`reports_partial_writes_and_sanitizes_native_failures`](../../github-mcp/tests/integration/native_attachments.rs)

### Requirement: GHMCP-008 Loopback-only HTTP in all modes
HTTP binds SHALL use loopback IPv4/IPv6 in both modes because the endpoint is
unauthenticated. Non-loopback addresses fail at startup. Before MCP dispatch,
every request SHALL pass the shared Host/Origin policy: exactly one well-formed
authority for `localhost`, the exact case-insensitive `host.docker.internal`
alias, numeric IPv4, or bracketed numeric IPv6, optionally with a port from 1
through 65535. Missing, duplicate, malformed, URI-mismatched, invalid-port, or
other DNS authorities and every request carrying an `Origin` header SHALL
receive a 4xx response before the MCP handler. These checks are
defense-in-depth, not authentication, and do not change the loopback-only bind
restriction.

#### Scenario: (GHMCP-008-a) Loopback binds are accepted in both modes
- **WHEN** github-mcp starts on a loopback bind with or without --write
- **THEN** startup accepts the bind
- **Implementation:** [`validate_bind_loopback`](../../github-mcp/src/github/startup.rs)
- **Tests:** [`legacy_http_clients_keep_independent_sessions_in_both_modes`](../../github-mcp/tests/integration/e2e_http.rs)

#### Scenario: (GHMCP-008-b) Non-loopback binds are refused in both modes
- **WHEN** github-mcp starts with --bind 0.0.0.0:8081 in either mode
- **THEN** startup fails with the unauthenticated non-loopback error
- **Implementation:** [`validate_bind_loopback`](../../github-mcp/src/github/startup.rs)
- **Tests:** [`non_loopback_binds_are_refused_in_both_modes`](../../github-mcp/tests/integration/e2e_http.rs)

#### Scenario: (GHMCP-008-c) Host and Origin checks reject requests before gh
- **WHEN** HTTP clients initialize sessions with localhost, numeric and exact
  case-insensitive `host.docker.internal` Host authorities, then send tool calls
  with a missing, duplicate, malformed, invalid-port or other DNS Host authority
  or any Origin header
- **THEN** hostile requests receive 4xx before native gh runs, while tool calls
  through the valid localhost, numeric and Docker-alias sessions execute normally
- **Implementation:** [Shared request policy](../../cmd-mcp/src/http.rs), [`serve_http`](../../github-mcp/src/transport.rs)
- **Tests:** [`http_host_and_origin_policy_rejects_before_gh_execution`](../../github-mcp/tests/integration/e2e_http.rs)

### Requirement: GHMCP-009 Command and argument safety
Exactly `gh_command` and `pr_merge_watch` SHALL be exposed, in that order.
`gh_command` command=help returns the documented native command policy without
running gh. The command grammar SHALL
allow only documented action-specific full flags with separate values and
literal argument vectors. Issue/PR view and edit, plus PR diff, checks, and
review-comments, SHALL require a positive numeric single-item selector. `release view` SHALL instead
accept no selector (latest) or one documented literal release tag. Unknown
commands/options, aliases, api, auth/config, extensions, URL/branch selectors,
repository/host overrides, short/combined/equals flags, file input, template,
browser/editor modes and raw --attach SHALL fail closed before gh. Prompting is
disabled and the gh pager is fixed to cat. Attachments cannot expand permitted
commands.

#### Scenario: (GHMCP-009-b) Unsafe commands and arguments are blocked
- **WHEN** a request uses an unsupported command/action/flag, target override, URL/branch selector, implicit input or malformed argument form
- **THEN** it returns an error without gh execution
- **Implementation:** [`check_gh_safety`](../../github-mcp/src/github/command_policy.rs)
- **Tests:** [`rejects_command_and_argument_bypasses`](../../github-mcp/tests/integration/e2e_stdio.rs)

#### Scenario: (GHMCP-009-c) Attachments cannot bypass command policy
- **WHEN** a request supplies raw --attach or attachments on unsupported actions or without an actual --body option
- **THEN** it fails before gh execution
- **Implementation:** [`GitHubServer::gh_command`](../../github-mcp/src/github/handler.rs)
- **Tests:** [`rejects_command_and_argument_bypasses`](../../github-mcp/tests/integration/e2e_stdio.rs)

#### Scenario: (GHMCP-009-d) PR creation cannot implicitly push or fork
- **WHEN** PR create omits --head or its final value is empty or whitespace
- **THEN** the request is rejected before gh execution; only explicit nonempty heads reach gh, disabling implicit Git pushing/forking
- **Implementation:** [`check_gh_safety`](../../github-mcp/src/github/command_policy.rs)
- **Tests:** [`pr_creation_requires_explicit_head`](../../github-mcp/tests/integration/e2e_stdio.rs)

#### Scenario: (GHMCP-009-e) Exactly two tools are exposed
- **WHEN** a client lists tools and calls gh_command command=help
- **THEN** gh_command is the first tool, pr_merge_watch is the only other tool, and help returns the native flag policy without gh execution
- **Implementation:** [`GitHubServer`](../../github-mcp/src/github/handler.rs)
- **Tests:** [`native_read_commands_and_discovery`](../../github-mcp/tests/integration/e2e_stdio.rs)

### Requirement: GHMCP-010 Workflow-free native writes
Issue creation SHALL not force labels or impose a session quota. Label edits
SHALL be ordinary explicit native mutations without draft/progress preflights.
Removed workflow startup flags and bespoke tools are not compatibility APIs.

#### Scenario: (GHMCP-010-a) Issue creation has no forced label or session quota
- **WHEN** a client creates more than ten issues in one authorized session with a chosen label
- **THEN** every request runs with the chosen label and no injected draft label
- **Implementation:** [`GitHubServer::gh_command`](../../github-mcp/src/github/handler.rs)
- **Tests:** [`workflow_free_writes_preserve_literal_values`](../../github-mcp/tests/integration/e2e_stdio.rs)

#### Scenario: (GHMCP-010-b) Label edits have no pickup preflight
- **WHEN** an authorized client edits an issue with --add-label progress
- **THEN** one gh issue edit runs with no prior label inspection
- **Implementation:** [`GitHubServer::gh_command`](../../github-mcp/src/github/handler.rs)
- **Tests:** [`workflow_free_writes_preserve_literal_values`](../../github-mcp/tests/integration/e2e_stdio.rs)

### Requirement: GHMCP-011 Startup fixed repository targeting
When started with `--fixed-repo OWNER/REPO|HOST/OWNER/REPO`, github-mcp SHALL
canonicalize that repository and pass it explicitly as `--repo` to every native
gh command. In this mode, non-null per-call `repo` and `cwd` values SHALL be
rejected, including values equal to the fixed repository. Fixed targeting SHALL
not grant mutation permission: supported writes still require `--write` and an
exact matching `--allow-repo`. Without `--fixed-repo`, existing request repo and
cwd-origin resolution remains unchanged. `--fixed-repo` authorizes read/watch
targeting only for its pinned repository, including on a non-`github.com` host;
without fixed targeting, `github.com` reads/watches remain available by default
and additional hosts require host authorization under GHMCP-015. Writes retain
their exact-repository authorization in either mode.

#### Scenario: (GHMCP-011-a) Fixed repository pins native calls despite ambient environment
- **WHEN** a fixed-repo server receives a supported read without per-call repo/cwd while GH_REPO/GH_HOST target another repository
- **THEN** gh receives the canonical pinned identity explicitly as `--repo` without write mode, a separate host allow-list entry, or cwd-origin lookup; this authorization applies only to the pinned target
- **Implementation:** [`GitHubServer::gh_command`](../../github-mcp/src/github/handler.rs)
- **Tests:** [`fixed_repository_pins_reads_and_rejects_overrides`](../../github-mcp/tests/integration/e2e_stdio.rs)

#### Scenario: (GHMCP-011-b) Fixed repository rejects request target overrides
- **WHEN** a fixed-repo server receives a non-null repo or cwd value, whether matching or different
- **THEN** the request fails before gh or git execution
- **Implementation:** [`GitHubServer::gh_command`](../../github-mcp/src/github/handler.rs)
- **Tests:** [`fixed_repository_pins_reads_and_rejects_overrides`](../../github-mcp/tests/integration/e2e_stdio.rs), [`linked_worktree_targeting_and_cwd_fail_closed`](../../github-mcp/tests/integration/e2e_stdio.rs)

#### Scenario: (GHMCP-011-c) Fixed repository does not authorize writes
- **WHEN** a fixed-repo server receives a supported mutation without --write or without an exact matching --allow-repo
- **THEN** it blocks the mutation before gh; with both write gates satisfied, gh receives the same canonical fixed identity
- **Implementation:** [`require_allowed_write_identity`](../../github-mcp/src/github/repository.rs)
- **Tests:** [`fixed_repository_preserves_write_authorization`](../../github-mcp/tests/integration/e2e_stdio.rs)

#### Scenario: (GHMCP-011-d) Default repository resolution is unchanged
- **WHEN** a server starts without --fixed-repo and receives an explicit repo, omits repo with a valid cwd origin (including a linked worktree whose `.git` entry is a file), or receives an invalid cwd while its process cwd has an origin
- **THEN** an explicit identity or valid cwd's canonical origin is passed to gh subject to GHMCP-015 host authorization, while invalid cwd fails without falling back to process cwd or invoking gh
- **Implementation:** [`GitHubServer::gh_command`](../../github-mcp/src/github/handler.rs)
- **Tests:** [`native_read_commands_and_discovery`](../../github-mcp/tests/integration/e2e_stdio.rs), [`linked_worktree_targeting_and_cwd_fail_closed`](../../github-mcp/tests/integration/e2e_stdio.rs)

### Requirement: GHMCP-012 Read-only release inspection
`gh_command` SHALL expose only native `release list` and `release view` actions,
and both remain read-only even when started with `--write`. Release list SHALL
accept only `--limit`, `--order`, `--json`, `--jq`, `--exclude-drafts`, and
`--exclude-pre-releases`, with values passed literally and no default filters or
exclusions injected. Release view SHALL accept `--json` and `--jq`, plus at most
one optional literal tag selector; omitting it selects the latest release. Tags
must be nonempty, not start with `-`, contain no NUL, and not be URL-like;
slash-bearing tags are valid. Extra positionals, `--comments`, release writes,
downloads, raw API, overrides, file/browser/template flags, and attachments SHALL
be rejected before gh. Reads SHALL use the existing explicit/origin/fixed repo
targeting and authenticated native gh environment without requiring write access
or changing credentials. `github.com` reads need no allow-list; other hosts
require startup host authorization under GHMCP-015 unless pinned by
`--fixed-repo`. Native failures SHALL surface their diagnostics and canonical
command label.

#### Scenario: (GHMCP-012-a) Release listing preserves caller-selected filters
- **WHEN** a read-only client lists releases with no filters or explicitly supplies allowed filters
- **THEN** gh receives exactly the selected release options and canonical repo, without injected exclusions or other defaults
- **Implementation:** [`check_gh_safety`](../../github-mcp/src/github/command_policy.rs), [`GitHubServer::gh_command`](../../github-mcp/src/github/handler.rs)
- **Tests:** [`release_listing_and_discovery`](../../github-mcp/tests/integration/e2e_stdio.rs)

#### Scenario: (GHMCP-012-b) Latest and tagged releases use JSON view options
- **WHEN** a client views a release with JSON/JQ options and omits the tag or supplies one literal tag
- **THEN** the omitted selector reaches gh as latest, while ordinary and slash-bearing tags remain one literal selector
- **Implementation:** [`check_gh_safety`](../../github-mcp/src/github/command_policy.rs), [`GitHubServer::gh_command`](../../github-mcp/src/github/handler.rs)
- **Tests:** [`release_view_latest_tags_and_targeting`](../../github-mcp/tests/integration/e2e_stdio.rs)

#### Scenario: (GHMCP-012-c) Release reads preserve canonical repository targeting
- **WHEN** a read-only release request uses a hostless or host-authorized Enterprise explicit repo, omits repo to resolve an authorized origin, or relies on startup --fixed-repo
- **THEN** canonical `--repo` targeting is preserved without write authorization; github.com is permitted by default, while additional hosts need a matching host authorization or the pinned fixed target, and explicit/fixed targets do not trigger origin lookup
- **Implementation:** [`GitHubServer::gh_command`](../../github-mcp/src/github/handler.rs)
- **Tests:** [`enterprise_reads_require_host_authorization`](../../github-mcp/tests/integration/e2e_stdio.rs), [`release_view_latest_tags_and_targeting`](../../github-mcp/tests/integration/e2e_stdio.rs)

#### Scenario: (GHMCP-012-d) Unsafe release requests are blocked before gh
- **WHEN** a client requests a release mutation/download, raw API, override, unsupported flag/position, unsafe tag or attachment, including on a --write server
- **THEN** the request fails without invoking gh
- **Implementation:** [`check_gh_safety`](../../github-mcp/src/github/command_policy.rs), [`GitHubServer::gh_command`](../../github-mcp/src/github/handler.rs)
- **Tests:** [`unsafe_release_requests_are_blocked`](../../github-mcp/tests/integration/e2e_stdio.rs)

#### Scenario: (GHMCP-012-e) Release actions are discoverable in schema and help
- **WHEN** a client lists tools, inspects the gh_command schema, or requests command=help
- **THEN** release list flags and the latest-versus-literal-tag view distinction are documented without executing gh
- **Implementation:** [`GhCommandRequest`](../../github-mcp/src/github/handler.rs), [`GitHubServer::gh_command`](../../github-mcp/src/github/handler.rs), [`command-policy.md`](../../github-mcp/command-policy.md)
- **Tests:** [`release_listing_and_discovery`](../../github-mcp/tests/integration/e2e_stdio.rs)

#### Scenario: (GHMCP-012-f) Native release failures preserve command diagnostics and repository label
- **WHEN** an authorized-by-targeting but read-only native release request exits nonzero
- **THEN** the MCP result remains failed and includes the native diagnostic plus canonical gh release/repository label
- **Implementation:** [`GitHubServer::gh_command`](../../github-mcp/src/github/handler.rs)
- **Tests:** [`release_view_latest_tags_and_targeting`](../../github-mcp/tests/integration/e2e_stdio.rs)

### Requirement: GHMCP-013 PR merge watches and MCP Events
`pr_merge_watch` SHALL expose only strict `create`, `status`, and `cancel`
actions. This requirement covers the compatible explicit-PR scope: create SHALL
require a positive integer `pr` and, unless startup `--fixed-repo` is configured,
a `repo` accepted by the shared canonical repository parser. In fixed mode every
request `repo` field SHALL be rejected, including a value equal to the fixed
repository. Explicit-PR create MAY accept `ttl_seconds`, defaulting to 86400 and
limited to 1..=604800. If `pr` is omitted, create selects the separate continuous
repository scope defined by GHMCP-014; repository mode SHALL reject
`ttl_seconds`. Status and cancel SHALL accept only a UUID `watch_id`. Unknown
fields, invalid action-specific combinations, inferred cwd/origin targets, and
command/argument/executable selectors SHALL fail as MCP tool errors before native
execution. For create, `github.com` is permitted by default; a non-`github.com`
repo host SHALL be authorized under GHMCP-015 before registry or poller
registration, unless `--fixed-repo` pins the target. This read-only host
authorization does not require `--write` or change write authorization.

Both create scopes SHALL return a bounded JSON snapshot immediately after
registering an in-memory background watch; create SHALL NOT wait for a native
query. Each response SHALL include `event: "github.pr.merged"` and
`event_args: {"watch_id": ...}`. Create, status, and cancel records SHALL include
`events_stream_active`, a boolean that is true exactly while an Events request
owns the watch's single stream lease. The reported value SHALL reflect current
lease ownership, even when a watch-state notification snapshot is stale.
Explicit-PR create SHALL reuse a nonexpired watching or merged record for the
same canonical repository and PR, return that record's actual expiry, and avoid a
duplicate poller.

The process-wide registry SHALL be shared by stdio handlers, HTTP factory clones,
and internal event receivers. It SHALL retain at most 32 records. Nonexpired
watching and merged records SHALL both count as live and SHALL NOT be evicted,
because a merge payload may still be awaiting delivery. At capacity, only
cancelled or expired records are eligible for oldest-record eviction; a new watch
SHALL be refused when every retained record is live. A watch id SHALL not survive
process restart; no custom persistent state is written.

The native poller SHALL inherit gh authentication and execute only
`gh pr view NUMBER --repo CANONICAL --json
number,state,mergedAt,mergeCommit,url,baseRefName,headRefName` through direct
argv. It SHALL disable prompts, set the pager to `cat`, use the shared command
timeout and 64 KiB bounded private capture, and perform no GitHub write. Polling
starts immediately and continues at the configured 1..=3600 second interval
without overlapping queries or tight catch-up. OPEN and CLOSED results continue
to be watched. A matching MERGED response counts on the first or any later poll
only when `number` matches and `mergedAt` is valid RFC3339; `mergeCommit` may be
null or absent. The cached merge payload SHALL contain the watch id, canonical
repo, PR number, merged timestamp, URL, base/head branch, and optional merge
commit in the `merged_payload` field. Timestamps SHALL be UTC RFC3339.

The PR-specific native failures and malformed responses SHALL never be treated as
merges.
`last_error` SHALL contain only a bounded safe category, never raw stdout,
stderr, or credentials, and failed reads SHALL retry at the next interval. TTL
expiry SHALL stop an explicit-PR poll and cancel an in-flight child, transition
the snapshot to expired, and discard any cached merge payload after its expiry.
Cancellation of a watching or merged ID SHALL stop and join its poll or TTL job,
transition the snapshot to cancelled, and clear any cached merge payload so a
later event subscriber cannot deliver it. Repeated cancellation of cancelled or
expired IDs SHALL be safe; a late query SHALL not overwrite a cancelled or
expired snapshot. An explicit-PR merge payload remains cached until TTL unless
explicitly cancelled, even without subscribers.

The server SHALL advertise the static `io.modelcontextprotocol/events`
capability extension without claiming catalog-change notifications. Standard
`server/discover` SHALL return the complete capability record. `events/list` and
`events/stream` SHALL be available only to an opted-in Events client using
protocol metadata `io.modelcontextprotocol/protocolVersion: "2026-07-28"`, a
nonempty client name/version, and
`io.modelcontextprotocol/clientCapabilities.extensions["io.modelcontextprotocol/events"]`.
Legacy or unsupported custom methods SHALL fail with method-not-found rather
than silently downgrading to progress, resource, task, or tool-call behavior.

`events/list` SHALL expose one non-paginated `github.pr.merged` push descriptor
with a closed UUID `watch_id` input and a schema matching the flat merge payload.
`events/stream` SHALL follow [SEP-3415](https://modelcontextprotocol.io/seps/3415-events-extension) using its own request peer and correlation
ID, including named HTTP POST/SSE delivery. Unsupported names, unknown fields,
malformed arguments and unavailable watches SHALL fail before the active
handshake; no shared GET or progress-notification fallback is permitted.

At most one stream SHALL hold a bounded lease on a watch and reuse its cached
snapshot/receiver without starting another poller. The active handshake SHALL
precede the event and heartbeats; the heartbeat grant defaults to 15000 ms and
clamps requests to 1000..=60000 ms. Notifications and the complete terminal result
SHALL correlate to the exact stream request ID. The event SHALL retain its
stable canonical repo/PR/merged-time ID, UTC timestamp and flat merge payload.

The explicit-PR source is one-shot and non-replayable. It SHALL retain its
unpublished match for the first valid subscription, then suppress repeated
publication rather than emit on every poll. Repository delivery SHALL use the
bounded FIFO and seen-ID limits specified in GHMCP-014. Stream cursors SHALL be
absent or null, non-null cursors SHALL fail as unsupported, and valid `maxAgeMs`
SHALL be ignored for a null start. Active, event and heartbeat messages SHALL use
null cursors with no historical replay ledger. Disconnect recovery remains
best-effort.

Disconnecting or cancelling one Events request SHALL release only its stream
lease and SHALL NOT cancel the process-wide watch or another subscriber. An
explicit watch cancellation or legacy explicit-PR TTL expiry SHALL clear its
cached/pending payload and publication state and stop the stream with a safe
terminal error. If active, event, or heartbeat delivery is backpressured when the
watch is cancelled or expires, the watch lifecycle SHALL interrupt that pending
send. The terminal notification is best-effort with a bounded wait, so the stream
lease is released even when its receiver remains unread; an already-queued
notification cannot be recalled. Global stdio exit and HTTP graceful shutdown
SHALL cancel stream handlers and watch jobs before the transport finishes
draining, then await all poller jobs. Delivery is best-effort: neither network
receipt nor downstream action is acknowledged, and the server makes no
exactly-once or durable-replay claim.

#### Scenario: (GHMCP-013-a) Immediate idempotent watch registration
- **WHEN** a client creates an explicit-PR watch while native gh is still blocked, then creates the same canonical repo and PR again with another TTL
- **THEN** the first response returns before the query completes with a UUID, actual legacy expiry, and merge event descriptor, while the duplicate reuses the same watch and starts no second poller
- **Implementation:** [`MergeWatchRegistry::create`](../../github-mcp/src/merge_watch/registry.rs), [`GitHubServer::pr_merge_watch`](../../github-mcp/src/github/handler.rs)
- **Tests:** [`control_registration_is_immediate_idempotent_and_cancellable`](../../github-mcp/tests/integration/e2e_merge_watch.rs)

#### Scenario: (GHMCP-013-b) Native polling confirms merged pull requests
- **WHEN** native `gh pr view` returns the matching explicit-PR watch in MERGED state with valid mergedAt, including on the first poll
- **THEN** its one-shot UTC timestamped payload is cached, a missing/null mergeCommit is accepted, and no further PR-view poll runs
- **Implementation:** [`query_pull_request`](../../github-mcp/src/merge_watch/poll.rs), [`parse_pull_request_response`](../../github-mcp/src/merge_watch/poll.rs)
- **Tests:** [`native_errors_retry_then_valid_merge_is_private_and_bounded`](../../github-mcp/tests/integration/e2e_merge_watch.rs), [`catalog_and_cached_stdio_stream_use_the_standard_wire`](../../github-mcp/tests/integration/e2e_merge_events.rs)

#### Scenario: (GHMCP-013-c) Native query errors remain private and retry
- **WHEN** native `gh pr view` exits unsuccessfully or returns a mismatched explicit-PR number before a later valid merge response
- **THEN** status records a bounded safe error and last-check timestamp, reveals no raw output or token, and retries only at the configured interval
- **Implementation:** [`poll_watch`](../../github-mcp/src/merge_watch/poll.rs), [`query_pull_request`](../../github-mcp/src/merge_watch/poll.rs)
- **Tests:** [`native_errors_retry_then_valid_merge_is_private_and_bounded`](../../github-mcp/tests/integration/e2e_merge_watch.rs)

#### Scenario: (GHMCP-013-d) Request validation and fixed targeting fail closed
- **WHEN** a client lists tools or calls the watch tool with mixed action fields, an omitted unfixed repo, invalid PR/TTL values, or a startup fixed repo override
- **THEN** discovery exposes a closed object requiring `action`, with no top-level `oneOf`, `anyOf`, or `allOf` and no `repo` property in fixed mode; invalid calls fail before gh runs, and a valid fixed-mode create uses the canonical startup target without cwd or origin inference
- **Implementation:** [`input_schema`](../../github-mcp/src/merge_watch/api.rs), [`parse_request`](../../github-mcp/src/merge_watch/api.rs), [`GitHubServer::pr_merge_watch`](../../github-mcp/src/github/handler.rs)
- **Tests:** [`request_shapes_fail_closed_and_fixed_targeting_is_pinned`](../../github-mcp/tests/integration/e2e_merge_watch.rs)

#### Scenario: (GHMCP-013-e) TTL expiry stops an in-flight query
- **WHEN** an explicit-PR watch TTL expires while native gh is blocked
- **THEN** its direct child is stopped, state becomes expired, and no late response or later poll changes the record
- **Implementation:** [`poll_watch`](../../github-mcp/src/merge_watch/poll.rs), [`WatchEntry::expire_if_due`](../../github-mcp/src/merge_watch/entry.rs)
- **Tests:** [`expiry_shutdown_and_restart_discard_blocked_watches`](../../github-mcp/tests/integration/e2e_merge_watch.rs)

#### Scenario: (GHMCP-013-f) Cancellation invalidates active and merged watches
- **WHEN** a client cancels an explicit-PR watching UUID during a blocked query or a merged UUID before event subscription
- **THEN** its job is stopped and joined, state becomes cancelled, cached merge payload is cleared, repeated cancellation is safe, and no later adapter can deliver that cancelled result
- **Implementation:** [`MergeWatchRegistry::cancel`](../../github-mcp/src/merge_watch/registry.rs), [`WatchEntry::cancel_by_request`](../../github-mcp/src/merge_watch/entry.rs)
- **Tests:** [`control_registration_is_immediate_idempotent_and_cancellable`](../../github-mcp/tests/integration/e2e_merge_watch.rs), [`invalid_event_requests_fail_closed_and_expiry_terminates_stream`](../../github-mcp/tests/integration/e2e_merge_events.rs), [`terminal_retention_is_bounded_to_32_records`](../../github-mcp/tests/integration/e2e_merge_watch.rs)

#### Scenario: (GHMCP-013-g) Watch identifiers do not survive restart
- **WHEN** a client queries an ID created by a previous github-mcp process
- **THEN** it receives an unknown-watch MCP tool error without a native query or disk restoration
- **Implementation:** [`MergeWatchRegistry`](../../github-mcp/src/merge_watch/registry.rs)
- **Tests:** [`expiry_shutdown_and_restart_discard_blocked_watches`](../../github-mcp/tests/integration/e2e_merge_watch.rs)

#### Scenario: (GHMCP-013-h) Unexpired merges remain live at capacity
- **WHEN** a client creates a 33rd distinct watch while 32 nonexpired live records (including merged explicit-PR records) are retained, then explicitly cancels one and retries
- **THEN** the first create fails without evicting any pending merge, and the retry may evict only the explicitly cancelled record
- **Implementation:** [`MergeWatchRegistry::create`](../../github-mcp/src/merge_watch/registry.rs)
- **Tests:** [`terminal_retention_is_bounded_to_32_records`](../../github-mcp/tests/integration/e2e_merge_watch.rs)

#### Scenario: (GHMCP-013-i) HTTP handler clones share one watch registry
- **WHEN** one HTTP client creates a watch and another client session queries its ID
- **THEN** both handler clones expose the same process-local watch snapshot
- **Implementation:** [`GitHubServer::clone`](../../github-mcp/src/github/handler.rs), [`transport::serve_http`](../../github-mcp/src/transport.rs)
- **Tests:** [`legacy_http_clients_keep_independent_sessions_in_both_modes`](../../github-mcp/tests/integration/e2e_http.rs)

#### Scenario: (GHMCP-013-j) Graceful stdio shutdown stops watch jobs
- **WHEN** a stdio server shuts down while a watch query is in flight
- **THEN** the process cancels and joins its watch jobs and stops their direct native children before shutdown completes
- **Implementation:** [`MergeWatchRegistry::shutdown`](../../github-mcp/src/merge_watch/registry.rs), [`run`](../../github-mcp/src/github/startup.rs)
- **Tests:** [`expiry_shutdown_and_restart_discard_blocked_watches`](../../github-mcp/tests/integration/e2e_merge_watch.rs)

#### Scenario: (GHMCP-013-k) Modern event catalog is advertised
- **WHEN** an opted-in client discovers server capabilities and requests `events/list`
- **THEN** discovery advertises `io.modelcontextprotocol/events` and the complete catalog contains exactly one push-only `github.pr.merged` descriptor with closed watch and payload schemas, without invoking native gh
- **Implementation:** [`GitHubServer::get_info`](../../github-mcp/src/github/handler.rs), [`merge_events::list_events`](../../github-mcp/src/merge_events.rs)
- **Tests:** [`catalog_and_cached_stdio_stream_use_the_standard_wire`](../../github-mcp/tests/integration/e2e_merge_events.rs)

#### Scenario: (GHMCP-013-l) Cached merge follows the active handshake
- **WHEN** an explicit-PR watch is already confirmed merged before the first Events stream connects
- **THEN** the server sends `notifications/events/active` first and then delivers the cached one-shot match without requiring another poll or losing the registration race
- **Implementation:** [`merge_events::stream_events`](../../github-mcp/src/merge_events.rs), [`MergeWatchRegistry::acquire_event_stream`](../../github-mcp/src/merge_watch/registry.rs)
- **Tests:** [`catalog_and_cached_stdio_stream_use_the_standard_wire`](../../github-mcp/tests/integration/e2e_merge_events.rs)

#### Scenario: (GHMCP-013-m) Event notifications correlate to the stream
- **WHEN** a modern stream remains active through a cached merge and heartbeat
- **THEN** active, event and heartbeat metadata contain the exact JSON-RPC request ID and null cursors, while the event carries the stable ID, UTC timestamp and flat payload
- **Implementation:** [`merge_events::send_notification`](../../github-mcp/src/merge_events.rs), [`merge_events::try_publish_merge`](../../github-mcp/src/merge_events.rs)
- **Tests:** [`catalog_and_cached_stdio_stream_use_the_standard_wire`](../../github-mcp/tests/integration/e2e_merge_events.rs)

#### Scenario: (GHMCP-013-n) Independent streams stay isolated per watch
- **WHEN** two explicit-PR watch streams are open and only one watched PR becomes merged
- **THEN** only the matching request peer receives the event, and a second stream for the same watch is rejected while a different watch remains active
- **Implementation:** [`MergeWatchRegistry::acquire_event_stream`](../../github-mcp/src/merge_watch/registry.rs), [`merge_events::stream_events`](../../github-mcp/src/merge_events.rs)
- **Tests:** [`streams_are_isolated_and_abort_does_not_cancel_watch`](../../github-mcp/tests/integration/e2e_merge_events.rs)

#### Scenario: (GHMCP-013-p) Stream cancellation releases only its watch lease
- **WHEN** a client cancels an active Events request while its watch is still open
- **THEN** that subscription releases its lease and can reconnect, while the watch remains watching and its poller continues independently
- **Implementation:** [`WatchLease::drop`](../../watch-support/src/delivery.rs), [`merge_events::stream_events`](../../github-mcp/src/merge_events.rs)
- **Tests:** [`streams_are_isolated_and_abort_does_not_cancel_watch`](../../github-mcp/tests/integration/e2e_merge_events.rs)

#### Scenario: (GHMCP-013-q) Watch cancellation and expiry terminate event streams
- **WHEN** an explicit-PR merged watch is cancelled before subscription, an active watch is cancelled, or an explicit-PR stream reaches TTL
- **THEN** cached delivery is invalidated before subscription, active streams receive safe terminal errors and complete final results, and expired polling stops
- **Implementation:** [`WatchEntry::cancel_by_request`](../../github-mcp/src/merge_watch/entry.rs), [`WatchEntry::expire_if_due`](../../github-mcp/src/merge_watch/entry.rs), [`merge_events::send_terminated`](../../github-mcp/src/merge_events.rs)
- **Tests:** [`invalid_event_requests_fail_closed_and_expiry_terminates_stream`](../../github-mcp/tests/integration/e2e_merge_events.rs)

#### Scenario: (GHMCP-013-r) Modern HTTP streams use per-request notification routing
- **WHEN** two opted-in HTTP event streams use named `events/stream` POST/SSE requests for different watches
- **THEN** each response receives notifications correlated to its own JSON-RPC request, and aborting one response releases only its own lease
- **Implementation:** [`merge_events::stream_events`](../../github-mcp/src/merge_events.rs), [`transport::serve_http`](../../github-mcp/src/transport.rs)
- **Tests:** [`modern_http_streams_are_isolated_abortable_and_shutdown_cleanly`](../../github-mcp/tests/integration/e2e_merge_events.rs)

#### Scenario: (GHMCP-013-s) Malformed event subscriptions fail closed
- **WHEN** a client omits modern opt-in or submits an unsupported name, malformed arguments, unknown watch, non-null cursor, or invalid heartbeat/age parameter
- **THEN** the server returns method-not-found, invalid-params, not-found or unsupported immediately without an active notification
- **Implementation:** [`merge_events::supports_events`](../../github-mcp/src/merge_events.rs), [`merge_events::parse_stream_request`](../../github-mcp/src/merge_events.rs)
- **Tests:** [`invalid_event_requests_fail_closed_and_expiry_terminates_stream`](../../github-mcp/tests/integration/e2e_merge_events.rs)

#### Scenario: (GHMCP-013-t) HTTP shutdown cancels streams before drain
- **WHEN** the loopback HTTP server receives graceful shutdown with an active event response
- **THEN** stream handlers stop, active SSE responses close, and the process awaits watch-job termination without hanging
- **Implementation:** [`transport::serve_http`](../../github-mcp/src/transport.rs), [`MergeWatchRegistry::shutdown`](../../github-mcp/src/merge_watch/registry.rs)
- **Tests:** [`modern_http_streams_are_isolated_abortable_and_shutdown_cleanly`](../../github-mcp/tests/integration/e2e_merge_events.rs)

#### Scenario: (GHMCP-013-u) Stdio shutdown cancels active event streams
- **WHEN** the stdio peer sends `notifications/exit` while an Events stream is still active
- **THEN** the process cancels the shared stream/watch shutdown token and exits cleanly after joining watch jobs
- **Implementation:** [`transport::ShutdownOnExit`](../../github-mcp/src/transport.rs), [`MergeWatchRegistry::shutdown`](../../github-mcp/src/merge_watch/registry.rs), [`run`](../../github-mcp/src/github/startup.rs)
- **Tests:** [`catalog_and_cached_stdio_stream_use_the_standard_wire`](../../github-mcp/tests/integration/e2e_merge_events.rs)

#### Scenario: (GHMCP-013-v) Slow HTTP event receivers release terminal stream leases
- **WHEN** an HTTP Events receiver stops reading while active/event/heartbeat delivery is backpressured, then the watch is cancelled or an explicit-PR watch expires
- **THEN** after status still shows the lease active about 200 ms into the terminal-notification attempt, it becomes inactive within a further 1.5 seconds without requiring the response body to be drained
- **Implementation:** [`WatchLease`](../../watch-support/src/delivery.rs), [`merge_events::stream_events`](../../github-mcp/src/merge_events.rs)
- **Tests:** [`http_backpressure_releases_terminal_stream_leases`](../../github-mcp/tests/integration/e2e_merge_events.rs)

### Requirement: GHMCP-014 Continuous repository merge watches
`pr_merge_watch(action="create")` with no `pr` SHALL create a repository-wide
watch for every newly visible merged pull request, regardless of `baseRefName`.
Unless `--fixed-repo` is configured, `repo` SHALL be required and accepted by
the shared canonical repository parser. In fixed mode the request schema SHALL
omit `repo` and every request containing that key SHALL be rejected, including a
null or matching value. Repository mode SHALL reject `ttl_seconds`; explicit
`pr:null`, zero, unknown fields, and invalid scope combinations SHALL fail before
native execution. Supplying a positive `pr` selects only the legacy explicit-PR
scope in GHMCP-013. `github.com` is permitted by default; a non-`github.com` repo
host SHALL be authorized under GHMCP-015 before registry or poller registration,
unless `--fixed-repo` pins the target. Host authorization is read-only and does
not alter exact-repository write authorization.

Repository create SHALL return immediately with a fresh UUID on every call,
including repeated creates for the same canonical repository. Its record SHALL
report `scope: "repository"`, omit `pr` and `expires_at`, and remain
`state: "watching"` after each merge. It SHALL begin polling immediately and
remain active until explicit cancellation or server shutdown; it SHALL have no
TTL or inferred logical session owner. The process-wide registry SHALL share
repository and explicit-PR watches across stdio handlers, HTTP factory clones,
and event receivers, subject to GHMCP-013's 32-record live-watch bound.

Each repository poll SHALL invoke a fixed server-owned native GraphQL read
through direct argv, never caller-selected `gh api` arguments or the public
`gh_command` API. It SHALL pin canonical `RepoIdentity.host` with `--hostname`,
pass owner, repository name, and pagination cursor as string-valued GraphQL
variables, disable prompts, set the pager to `cat`, inherit native gh
authentication, use the shared command timeout, and capture each page privately
with a 64 KiB per-stream bound. The fixed query SHALL
request `pullRequests(states: MERGED, first: 10, after: $cursor, orderBy:
{field: UPDATED_AT, direction: DESC})` and return number, mergedAt, mergeCommit
OID, URL, base/head branch, updatedAt, and pageInfo. The small fixed page size is
a capture-safety bound, not a latest-N limit. The scan SHALL follow all pages
until `updatedAt` is strictly older than its creation baseline; it SHALL fail
safely rather than silently stop after 1,024 pages. Every poll SHALL restart at
the first page so delayed visibility can be found. `updatedAt` SHALL be valid
RFC3339 and at least `mergedAt`; the event SHALL be considered new only when its
valid `mergedAt` is strictly later than the high-precision `created_at` baseline.
No base-branch filter SHALL be applied. Because GitHub `mergedAt` can have only
second-level precision, a merge within the same timestamp second as creation is
inherently ambiguous and may be excluded by the strict comparison; the server
SHALL NOT claim historical replay or perfect classification at that boundary.

Malformed, overfull, out-of-order, failed, or incomplete pages and invalid or
repeated cursors SHALL set only a bounded safe `last_error` and retry at the next
interval. Such a scan SHALL not enqueue any match or advance the seen-ID set.
Repository delivery SHALL use a FIFO of at most 256 pending flat payloads and a
set of at most 16,384 stable IDs in the current `repo:pr:mergedAt` format. A
complete validated scan MAY accept only the oldest unseen matches that fit the
queue and remaining seen-ID capacity; accepted IDs SHALL be recorded atomically
with their queued payloads, and any unaccepted matches SHALL remain unseen for
rediscovery on a later poll. Queue backpressure SHALL be observable as the safe
`last_error` category `repository event backlog is full`; after subscribers
drain the queue, later complete scans SHALL be able to accept the remainder.
Seen-ID exhaustion SHALL use the safe `repository deduplication capacity reached`
category, and exhausting 1,024 pages SHALL use
`native gh repository scan exceeded the bounded page limit`. These errors SHALL
NOT silently evict unseen matches or truncate a scan. These finite limits do not
claim unlimited-lifetime completeness.

The one active Events stream per watch SHALL drain all currently pending
repository payloads in FIFO order after the active handshake. The watch channel
SHALL be used only as a coalescing wakeup, not as the delivery store. A
successful notification send SHALL acknowledge only that payload; failed or
disconnected sends SHALL leave unpublished payloads queued. Events without a
subscriber and across stream reconnects SHALL remain in memory. Disconnecting a
stream or MCP session SHALL release only that subscription and SHALL NOT cancel
or pause repository polling. Explicit cancellation and process shutdown SHALL
clear pending/seen state and stop the poller, its direct child, and active
streams; process restart loses all records. Delivery is best-effort, with no
durable replay or exactly-once claim.

#### Scenario: (GHMCP-014-a) Repository watch scope and lifetime
- **WHEN** a client omits `pr`, optionally relying on startup `--fixed-repo`, and attempts repository mode with or without a TTL
- **THEN** a valid create returns an immediate fresh repository-scoped Watching record with no PR or expiry, TTL and fixed-repo overrides fail, and same-repository creates do not deduplicate
- **Implementation:** [`MergeWatchAction`](../../github-mcp/src/merge_watch/api.rs), [`MergeWatchRegistry::create`](../../github-mcp/src/merge_watch/registry.rs), [`GitHubServer::pr_merge_watch`](../../github-mcp/src/github/handler.rs)
- **Tests:** [`repository_watch_scans_pages_and_delivers_across_stream_disconnects`](../../github-mcp/tests/integration/e2e_repository_watch.rs), [`fixed_repository_watch_schema_and_shutdown_are_process_scoped`](../../github-mcp/tests/integration/e2e_repository_watch.rs), [`legacy_http_clients_keep_independent_sessions_in_both_modes`](../../github-mcp/tests/integration/e2e_http.rs)

#### Scenario: (GHMCP-014-b) All new merges are found across pages
- **WHEN** a repository scan encounters older merged PRs, duplicated nodes, matching timestamps, and new merges on different base branches across multiple pages and later polls
- **THEN** it excludes pre-baseline merges, deduplicates stable IDs, emits every newly observed PR regardless of base branch, follows opaque string cursors with the fixed canonical-host query, and keeps the watch Watching
- **Implementation:** [`scan_repository`](../../github-mcp/src/merge_watch/poll.rs), [`query_repository_page`](../../github-mcp/src/merge_watch/poll.rs)
- **Tests:** [`repository_watch_scans_pages_and_delivers_across_stream_disconnects`](../../github-mcp/tests/integration/e2e_repository_watch.rs), [`repository_graphql_string_variables_preserve_literal_looking_values`](../../github-mcp/tests/integration/e2e_repository_watch.rs)

#### Scenario: (GHMCP-014-c) Failed page does not acknowledge a partial scan
- **WHEN** an unseen merge appears on an earlier page but a later GraphQL page fails, then succeeds on retry
- **THEN** no event or seen-ID advancement occurs for the incomplete scan, status contains only a safe error, and the complete retry publishes the match
- **Implementation:** [`scan_repository`](../../github-mcp/src/merge_watch/poll.rs), [`WatchEntry::record_repository_scan`](../../github-mcp/src/merge_watch/entry.rs)
- **Tests:** [`repository_failed_page_retries_without_partial_delivery`](../../github-mcp/tests/integration/e2e_repository_watch.rs)

#### Scenario: (GHMCP-014-d) Bounded repository delivery reports backpressure
- **WHEN** a validated scan finds more unseen merges than the FIFO can hold and an Events subscriber later drains the accepted batch
- **THEN** the oldest fitting payloads are queued with an observable safe error, remaining IDs are left unseen, and later complete scans deliver the remainder once without exceeding the FIFO or dedup bounds
- **Implementation:** [`scan_repository`](../../github-mcp/src/merge_watch/poll.rs), [`WatchEntry::record_repository_scan`](../../github-mcp/src/merge_watch/entry.rs), [`WatchLease`](../../watch-support/src/delivery.rs)
- **Tests:** [`repository_delivery_capacity_reports_backpressure_and_recovers`](../../github-mcp/tests/integration/e2e_repository_watch.rs) (asserts the 256-entry backlog limit and recovery from 257 arrivals; seen-ID-bound behavior is not exercised)

#### Scenario: (GHMCP-014-e) Independent watchers survive stream disconnects
- **WHEN** separate repository watch IDs for the same repository subscribe independently, one stream disconnects, and one watch is cancelled while a later merge arrives
- **THEN** both IDs receive their own copies, the disconnected watch keeps polling and retains unpublished events across reconnect, explicit cancellation clears that watch's pending items, and the other ID continues unaffected
- **Implementation:** [`MergeWatchRegistry::create`](../../github-mcp/src/merge_watch/registry.rs), [`WatchLease`](../../watch-support/src/delivery.rs), [`merge_events::stream_events`](../../github-mcp/src/merge_events.rs)
- **Tests:** [`repository_watch_scans_pages_and_delivers_across_stream_disconnects`](../../github-mcp/tests/integration/e2e_repository_watch.rs)

#### Scenario: (GHMCP-014-f) Repository watch jobs stop on server shutdown
- **WHEN** the server shuts down with a repository poll blocked in its direct GraphQL child
- **THEN** the process cancels and joins the poller, stops the child without TTL expiry, closes active subscriptions, and does not persist the watch
- **Implementation:** [`MergeWatchRegistry::shutdown`](../../github-mcp/src/merge_watch/registry.rs), [`run`](../../github-mcp/src/github/startup.rs)
- **Tests:** [`fixed_repository_watch_schema_and_shutdown_are_process_scoped`](../../github-mcp/tests/integration/e2e_repository_watch.rs)

### Requirement: GHMCP-015 Read and watch host authorization
`gh_command` read requests and `pr_merge_watch` create requests SHALL permit
`github.com` by default, without `--allow-repo`. A request targeting any other
host SHALL require that host to match at least one startup `--allow-repo`
identity, unless startup `--fixed-repo` pins the target. This authorization is
host-scoped for reads and watches: an allowed identity on a host authorizes
read/watch targeting of any repository on that same host. It SHALL not grant
write permission or change mutation authorization: writes still require `--write`
and an exact allowed repository identity under GHMCP-002. A non-authorized target
SHALL fail before native `gh` execution or merge-watch registry/poller
registration, without exposing the private host or credentials in its diagnostic.

#### Scenario: (GHMCP-015-a) Public and approved additional-host reads
- **WHEN** a read-only request first targets `OWNER/REPO` without an allow-list, then targets a repository on an additional host represented by a startup `--allow-repo` identity for a different repository on that host
- **THEN** the `github.com` read is passed canonically by default and the additional-host read reaches `gh` with its canonical target without write mode
- **Implementation:** [`require_allowed_read_host`](../../github-mcp/src/github/repository.rs), [`GitHubServer::gh_command`](../../github-mcp/src/github/handler.rs)
- **Tests:** [`enterprise_reads_require_host_authorization`](../../github-mcp/tests/integration/e2e_stdio.rs)

#### Scenario: (GHMCP-015-b) Unapproved additional-host reads fail before native execution
- **WHEN** a read-only request targets a non-`github.com` host with ambient native credentials but no matching startup `--allow-repo` host or fixed repository
- **THEN** it fails before native execution and its diagnostic exposes neither the target host nor credential values
- **Implementation:** [`require_allowed_read_host`](../../github-mcp/src/github/repository.rs), [`GitHubServer::gh_command`](../../github-mcp/src/github/handler.rs)
- **Tests:** [`enterprise_reads_require_host_authorization`](../../github-mcp/tests/integration/e2e_stdio.rs)

#### Scenario: (GHMCP-015-c) Unapproved additional-host watches fail before registration
- **WHEN** a `pr_merge_watch` create request targets a non-`github.com` host with ambient native credentials but no matching startup `--allow-repo` host or fixed repository
- **THEN** it fails before registry/poller registration or native execution and its diagnostic exposes neither the target host nor credential values
- **Implementation:** [`GitHubServer::pr_merge_watch`](../../github-mcp/src/github/handler.rs), [`MergeWatchRegistry::create`](../../github-mcp/src/merge_watch/registry.rs)
- **Tests:** [`control_registration_is_immediate_idempotent_and_cancellable`](../../github-mcp/tests/integration/e2e_merge_watch.rs), [`terminal_retention_is_bounded_to_32_records`](../../github-mcp/tests/integration/e2e_merge_watch.rs)

#### Scenario: (GHMCP-015-d) Approved additional-host explicit-PR watches start
- **WHEN** a startup `--allow-repo` identity authorizes an additional host and a client creates an explicit-PR watch for a different repository on that host
- **THEN** the create request returns a canonical explicit-PR watch record and starts its native read poller without write mode
- **Implementation:** [`GitHubServer::pr_merge_watch`](../../github-mcp/src/github/handler.rs), [`MergeWatchRegistry::create`](../../github-mcp/src/merge_watch/registry.rs)
- **Tests:** [`control_registration_is_immediate_idempotent_and_cancellable`](../../github-mcp/tests/integration/e2e_merge_watch.rs)

#### Scenario: (GHMCP-015-e) Approved additional-host repository watches start
- **WHEN** a startup `--allow-repo` identity authorizes an additional host and a client creates a repository-wide watch for a different repository on that host
- **THEN** the create request returns a canonical repository-scoped watch record and starts its native GraphQL read poller without write mode
- **Implementation:** [`GitHubServer::pr_merge_watch`](../../github-mcp/src/github/handler.rs), [`MergeWatchRegistry::create`](../../github-mcp/src/merge_watch/registry.rs)
- **Tests:** [`repository_watch_scans_pages_and_delivers_across_stream_disconnects`](../../github-mcp/tests/integration/e2e_repository_watch.rs)

### Requirement: GHMCP-017 Read-only PR inline review comments
`gh_command(command="pr", args=["review-comments", NUMBER, ...])` SHALL provide
read-only access to inline pull-request diff review comments without exposing
raw `gh api`. It SHALL require neither `--write` nor write-repository
authorization, and remain read-only even when started with `--write`. It SHALL
require exactly one positive integer PR selector (rendered without leading
zeroes) and accept only optional literal `--jq` value flags. Valid requests
SHALL invoke only the fixed read-only command
`gh api --hostname <HOST> --method GET --paginate repos/<OWNER>/<REPO>/pulls/<PR>/comments?per_page=100`
followed by any caller-supplied `--jq` filters, with prompts disabled, pager
fixed to `cat`, and canonical `gh pr review-comments (--repo <HOST/OWNER/REPO>)`
labeling. Explicit `repo`, omitted-`repo` `cwd` origin resolution, startup
`--fixed-repo` pinning and override rejection, and GHMCP-015 read host
authorization SHALL apply identically, and ambient `GH_HOST`/`GH_REPO` SHALL NOT
redirect execution. Missing, zero, non-numeric, URL/branch, or extra selectors,
unsupported flags (including `--json`, `--comments`, `--method`, `--hostname`,
`--repo`, `--slurp`), attachments, and raw `command="api"` SHALL fail closed
before invoking `gh`. Native failures SHALL surface their diagnostics and
canonical command label.

#### Scenario: (GHMCP-017-a) Inline review comments are fetched with canonical targeting and optional jq
- **WHEN** a read-only client requests `pr review-comments` with a positive PR number (including leading zeroes), optional `--jq` filter, explicit `repo`, omitted `repo` resolved from `cwd` origin, or startup `--fixed-repo`
- **THEN** `gh` receives the fixed read-only `api --hostname <HOST> --method GET --paginate repos/<OWNER>/<REPO>/pulls/<PR>/comments?per_page=100` invocation with normalized PR number and literal `--jq` args without write mode
- **Implementation:** [`check_gh_safety`](../../github-mcp/src/github/command_policy.rs), [`GitHubServer::gh_command`](../../github-mcp/src/github/handler.rs), [`configure_pr_review_comments_cmd`](../../github-mcp/src/github/handler.rs)
- **Tests:** [`pr_review_comments_targeting_and_diagnostics`](../../github-mcp/tests/integration/e2e_stdio.rs)

#### Scenario: (GHMCP-017-b) Enterprise host authorization and native error reporting
- **WHEN** a client requests `pr review-comments` on an unapproved Enterprise host, an approved Enterprise host, or when native `gh` exits nonzero
- **THEN** the unapproved host fails before `gh` without leaking host or credentials, the approved host executes with `--hostname <HOST>`, and nonzero `gh` exit returns native diagnostics with the canonical `gh pr review-comments (--repo ...)` label
- **Implementation:** [`require_allowed_read_host`](../../github-mcp/src/github/repository.rs), [`GitHubServer::gh_command`](../../github-mcp/src/github/handler.rs)
- **Tests:** [`pr_review_comments_targeting_and_diagnostics`](../../github-mcp/tests/integration/e2e_stdio.rs)

#### Scenario: (GHMCP-017-c) Invalid review-comments requests and raw API stay blocked
- **WHEN** a client sends `pr review-comments` with missing/zero/URL/extra selectors, unsupported flags, attachments, fixed-repo overrides, or raw `command="api"`, including on a `--write` server
- **THEN** every request fails before invoking `gh`
- **Implementation:** [`check_gh_safety`](../../github-mcp/src/github/command_policy.rs), [`GitHubServer::gh_command`](../../github-mcp/src/github/handler.rs)
- **Tests:** [`pr_review_comments_validation_and_discovery`](../../github-mcp/tests/integration/e2e_stdio.rs)

#### Scenario: (GHMCP-017-d) Review-comments action is discoverable in schema and help
- **WHEN** a client lists tools, inspects the `gh_command` schema, or requests `command="help"`
- **THEN** `pr review-comments` and its `--jq` option are documented without invoking `gh`
- **Implementation:** [`GhCommandRequest`](../../github-mcp/src/github/handler.rs), [`GitHubServer::gh_command`](../../github-mcp/src/github/handler.rs), [`command-policy.md`](../../github-mcp/command-policy.md)
- **Tests:** [`pr_review_comments_validation_and_discovery`](../../github-mcp/tests/integration/e2e_stdio.rs)

## Integration constraints

Repository watches are process-owned and have no TTL. An Events stream or MCP
session is only a subscription and does not express logical ownership or cancel
polling when disconnected. Integrations that need a session-scoped lifetime must
explicitly cancel the returned watch ID according to their own lifecycle; the
server does not infer a session owner or prescribe a receiver/action script.
Explicit-PR compatibility watches retain their optional TTL. Modern Events
clients negotiate the advertised extension and subscribe using the returned
watch ID.

Historical replay scenario `GHMCP-013-o` remains retired; neither scope supports
historical event replay.
