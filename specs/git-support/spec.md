# git-support Specification

[← All specifications](../README.md)

## Purpose

The `git-support` capability is the shared host-aware Git repository identity
domain used by the git-family MCP servers (git-mcp, github-mcp, and rm-mcp): the canonical `(host, owner, repo)` identity value plus the two
input parsers — `parse_allow_list` for CLI `--allow-repo` values and
`parse_origin` for configured remote/origin URLs — and the shared allow-list
startup normalizer `normalize_allowed_repos`. It has no third-party
dependencies and contains only the demonstrated shared identity logic.

<!-- SPEC-MCP:CAPABILITY-OVERVIEW:START -->

## Capability overview

| Requirement | Scenarios |
| --- | ---: |
| [GITS-001 Canonical host-aware repository identity](#requirement-gits-001-canonical-host-aware-repository-identity) | 3 |
| [GITS-002 Allow-list parsing](#requirement-gits-002-allow-list-parsing) | 6 |
| [GITS-003 Explicit-host remote or origin parsing](#requirement-gits-003-explicit-host-remote-or-origin-parsing) | 4 |
| [GITS-004 Single-owner limitation](#requirement-gits-004-single-owner-limitation) | 3 |

<!-- SPEC-MCP:CAPABILITY-OVERVIEW:END -->

## Requirements

### Requirement: GITS-001 Canonical host-aware repository identity
A repository identity is the triple `(host, owner, repo)`. All three parts MUST be
normalized to ASCII lowercase and compared with structural equality, so
identities from different hosts can never collide. The stable canonical
representation is `host/owner/repo`; that is the form used in error messages,
tool arguments, and ambiguity reporting.

#### Scenario: (GITS-001-a) Mixed-case input normalizes to lowercase
- **WHEN** an identity is parsed from input such as `GitHub.Com/Owner/Repo`
- **THEN** the resulting canonical representation is `github.com/owner/repo`
- **Implementation:** [`parse_repo_identity`](../../git-support/src/lib.rs)
- **Tests:** [`enterprise_reads_require_host_authorization`](../../github-mcp/tests/integration/e2e_stdio.rs)

#### Scenario: (GITS-001-b) Different hosts never collide
- **WHEN** two identities differ only in host (`gitlab.example.com/owner/repo` versus `github.com/owner/repo`)
- **THEN** they compare unequal even though the owner and repo segments match
- **Implementation:** [`RepoIdentity`](../../git-support/src/lib.rs)
- **Tests:** [`host_aware_write_authorization_uses_full_identity`](../../github-mcp/tests/integration/e2e_stdio.rs)

#### Scenario: (GITS-001-c) Display renders the canonical form
- **WHEN** a normalized identity is rendered as text
- **THEN** it renders exactly as `host/owner/repo` in ASCII lowercase
- **Implementation:** [`Display for RepoIdentity`](../../git-support/src/lib.rs)
- **Tests:** [`enterprise_reads_require_host_authorization`](../../github-mcp/tests/integration/e2e_stdio.rs)

### Requirement: GITS-002 Allow-list parsing
`parse_allow_list` MUST parse CLI `--allow-repo` values. `OWNER/REPO` defaults to
the `github.com` host; `HOST/OWNER/REPO` and the common Git URL forms
(`git@HOST:...`, `ssh://`, `https://`, `http://`) preserve the host. Trailing
`/` and `.git` suffixes are accepted, and all identity parts are compared
ASCII case-insensitively. In URL forms, one nonempty `userinfo@` may precede the
authority host; it is not interpreted after the authority/path separator.
Queries, fragments, raw path `@`, percent escapes, backslashes, dot segments,
and empty or repeated path segments are invalid rather than normalized into a
different identity. Invalid values parse to `None`. The shared
`normalize_allowed_repos` normalizes a startup `--allow-repo` value list through
`parse_allow_list`, so the first malformed value fails startup in the consuming
server with the canonical `invalid --allow-repo value: <value>` error.

#### Scenario: (GITS-002-a) Plain shorthand defaults to github.com
- **WHEN** the value `Owner/Repo` is parsed
- **THEN** it normalizes to the identity `github.com/owner/repo`
- **Implementation:** [`parse_allow_list`](../../git-support/src/lib.rs)
- **Tests:** [`real_rm_mcp_removes_contents_in_the_request_directory`](../../rm-mcp/tests/integration/e2e.rs) (the shorthand `example/rm-mcp-repo` authorizes its matching GitHub origin)

#### Scenario: (GITS-002-b) URL forms preserve the host
- **WHEN** values such as `https://github.com/owner/repo.git`, `git@github.com:owner/repo.git`, `ssh://git@github.com/owner/repo.git`, or `github.com/owner/repo` are parsed
- **THEN** each normalizes to the identical canonical identity `github.com/owner/repo`
- **Implementation:** [`parse_allow_list`](../../git-support/src/lib.rs)
- **Tests:** [`github_repository_url_authority_boundaries_fail_closed`](../../github-mcp/tests/integration/e2e_stdio.rs) (the credentialed HTTPS authority case retains the authorized host at the production MCP boundary)

#### Scenario: (GITS-002-c) Explicit enterprise hosts are preserved
- **WHEN** values such as `git@gitlab.example.com:team/project.git` or `ghe.example.com/Owner/Repo` are parsed
- **THEN** the host component is preserved exactly (lowercased) and never collapsed to github.com
- **Implementation:** [`parse_allow_list`](../../git-support/src/lib.rs)
- **Tests:** [`real_git_mcp_rebases_main_master_and_pins_safe_state`](../../git-mcp/tests/e2e_rebase_lease.rs) (an explicit `example.invalid` host authorizes the matching remote)

#### Scenario: (GITS-002-d) Malformed values parse to None
- **WHEN** values such as ``, `owner`, `a/b/c/d`, `/repo`, or `owner/` are parsed
- **THEN** parsing returns `None` and the consuming server fails startup
- **Implementation:** [`parse_allow_list`](../../git-support/src/lib.rs), [`normalize_allowed_repos`](../../git-support/src/lib.rs)
- **Tests:** [`real_rm_mcp_request_gate_fails_closed`](../../rm-mcp/tests/integration/e2e.rs) (one malformed value causes startup failure; the test checks the diagnostic prefix, not its complete canonical value, and does not cover the full malformed-input matrix)

#### Scenario: (GITS-002-e) The allow list normalizes at startup
- **WHEN** the consuming server starts with one or more `--allow-repo` values
- **THEN** every value is normalized through `parse_allow_list` into identities, and the first malformed value fails startup with the canonical `invalid --allow-repo value: <value>` error
- **Implementation:** [`normalize_allowed_repos`](../../git-support/src/lib.rs)
- **Tests:** [`real_git_mcp_pulls_clean_main_before_branch_setup`](../../git-mcp/tests/integration/e2e_stash_apply.rs), [`real_git_mcp_reports_canonical_malformed_allow_repo_value`](../../git-mcp/tests/integration/e2e_stash_apply.rs) (asserts valid repeated values and one exact malformed value; multiple-invalid first-error ordering is not exercised)

#### Scenario: (GITS-002-f) URL allow-list boundaries fail closed
- **WHEN** a URL-shaped `--allow-repo` value places `@` in the path or contains a query, fragment, dot segment, or percent-escaped path component
- **THEN** parsing returns `None` instead of authorizing a host-looking suffix, and a consuming server rejects the value at startup or repository targeting
- **Implementation:** [`parse_allow_list`](../../git-support/src/lib.rs), [`normalize_allowed_repos`](../../git-support/src/lib.rs)
- **Tests:** [`github_repository_url_authority_boundaries_fail_closed`](../../github-mcp/tests/integration/e2e_stdio.rs)

### Requirement: GITS-003 Explicit-host remote or origin parsing
`parse_origin` parses configured remote/origin URLs. Unlike allow-list CLI
values, a remote MUST carry explicit host identity in a supported URL form
(`git@HOST:...`, `ssh://`, `https://`, `http://`). Hostless or local paths
(`owner/repo`, `/path/repo`, `../repo`) and `file://` URLs are rejected, so an
`--allow-repo` shorthand can never authorize a hostless remote. URL parsing
separates the authority from the path before interpreting optional userinfo: a
single nonempty `userinfo@` in the authority is ignored for identity, while a
raw `@` in the path is invalid. Queries, fragments, percent escapes,
backslashes, dot segments, and empty or repeated path segments are rejected;
the parser does not normalize them into another repository identity. One
trailing `/` and a `.git` suffix are accepted. This parser backs the git-mcp
write gate, spec-mcp repository authorization, and rm-mcp request-time
repository authorization.
(github-mcp intentionally parses its inferred remote with `parse_allow_list`
instead, so a hostless configured value there defaults to github.com — a
github-mcp choice, not a property of this parser.)

#### Scenario: (GITS-003-a) Supported URL forms parse to their explicit host
- **WHEN** origins such as `git@github.com:owner/repo`, `ssh://git@github.com/owner/repo.git`, or `https://user@github.com/owner/repo.git/` are parsed
- **THEN** each parses to its explicit host identity with `.git` and trailing `/` stripped
- **Implementation:** [`parse_origin`](../../git-support/src/lib.rs)
- **Tests:** [`real_git_mcp_accepts_supported_origin_url_forms_through_write_gate`](../../git-mcp/tests/integration/e2e_stash_apply.rs), [`real_rm_mcp_removes_contents_in_the_request_directory`](../../rm-mcp/tests/integration/e2e.rs)

#### Scenario: (GITS-003-b) Hostless and local-path origins are rejected
- **WHEN** origins such as `owner/repo`, `github.com/owner/repo`, `/abs/path/to/repo`, `../relative/repo`, or `file:///abs/path/to/repo` are parsed
- **THEN** parsing returns `None` so the consumer fails closed
- **Implementation:** [`parse_origin`](../../git-support/src/lib.rs)
- **Tests:** [`real_git_mcp_rejects_hostless_and_local_origin_forms`](../../git-mcp/tests/e2e_rebase_lease.rs)

#### Scenario: (GITS-003-c) Different origin hosts never collide
- **WHEN** `https://gitlab.example.com/owner/repo` and `https://github.com/owner/repo` are parsed
- **THEN** the resulting identities are unequal
- **Implementation:** [`parse_origin`](../../git-support/src/lib.rs)
- **Tests:** none

#### Scenario: (GITS-003-d) URL authority boundaries fail closed
- **WHEN** a supported origin URL has `userinfo@host` in its authority, or has a raw `@` in its path, query/fragment syntax, a percent escape, a backslash, a dot segment, or an empty path segment
- **THEN** valid authority userinfo leaves the actual host identity unchanged, while path `@` and ambiguous URL syntax are rejected rather than authorizing a host-shaped path suffix or normalizing the path
- **Implementation:** [`parse_origin`](../../git-support/src/lib.rs)
- **Tests:** [`real_git_mcp_rejects_url_authority_spoofs_before_transfer`](../../git-mcp/tests/e2e_rebase_lease.rs), [`authorization_ignores_git_overrides_and_redacts_origins`](../../spec-mcp/tests/safe_io.rs), [`real_rm_mcp_rejects_credential_bearing_origins_without_disclosure`](../../rm-mcp/tests/integration/e2e.rs)

### Requirement: GITS-004 Single-owner limitation
Exactly one owner segment is supported: `HOST/OWNER/REPO` (and the equivalent
URL forms) name a single-owner repository. Nested subgroup paths such as
`HOST/GROUP/SUBGROUP/REPO` are not supported and MUST be rejected. A three-segment
non-URL value is always interpreted as `HOST/OWNER/REPO`, never as a nested
owner path.

#### Scenario: (GITS-004-a) One owner segment parses
- **WHEN** a value with exactly host, owner, and repo segments is parsed
- **THEN** it produces a valid identity
- **Implementation:** [`parse_repo_identity`](../../git-support/src/lib.rs)
- **Tests:** [`real_rm_mcp_removes_contents_in_the_request_directory`](../../rm-mcp/tests/integration/e2e.rs) (the configured HTTPS origin has one owner segment)

#### Scenario: (GITS-004-b) Nested subgroup paths are rejected
- **WHEN** a value with more than three segments such as `github.com/owner/repo/extra` is parsed
- **THEN** parsing returns `None`
- **Implementation:** [`parse_repo_identity`](../../git-support/src/lib.rs)
- **Tests:** none

#### Scenario: (GITS-004-c) Three-segment values are HOST/OWNER/REPO
- **WHEN** a non-URL value with exactly three segments such as `owner/repo/extra` is parsed
- **THEN** it is interpreted as host `owner`, owner `repo`, and repo `extra`, never as a nested owner path
- **Implementation:** [`parse_repo_identity`](../../git-support/src/lib.rs)
- **Tests:** [`real_git_mcp_rebases_main_master_and_pins_safe_state`](../../git-mcp/tests/e2e_rebase_lease.rs) (the explicit allow-list is `example.invalid/example/rebase-workflows`)
