# rm-mcp Specification

[← All specifications](../README.md)

## Purpose

The `rm-mcp` capability is a Unix-only MCP server for safe filesystem removal.
Each request is rooted at its effective request directory (an optional request
`cwd`, canonicalized, or the process working directory), opened per request as
an open directory handle; there is no runtime Git work. Real removal requires
a two-phase dry-run/request-id approval protocol, deletion is filesystem-only
(no shell, no `rm`), protected names (default `.git`) can never be removed,
and recursive removal uses no-follow iterative traversal with bounded
rescans. An optional repeatable `--allow-repo` request-time gate authorizes
each request root's repository identity.

<!-- SPEC-MCP:CAPABILITY-OVERVIEW:START -->

## Capability overview

| Requirement | Scenarios |
| --- | ---: |
| [RMMCP-001 Per-request sandbox root from the request cwd](#requirement-rmmcp-001-per-request-sandbox-root-from-the-request-cwd) | 6 |
| [RMMCP-002 Mandatory two-phase approvals with bounded issuance](#requirement-rmmcp-002-mandatory-two-phase-approvals-with-bounded-issuance) | 10 |
| [RMMCP-003 Relative paths only](#requirement-rmmcp-003-relative-paths-only) | 4 |
| [RMMCP-004 Protected components](#requirement-rmmcp-004-protected-components) | 3 |
| [RMMCP-005 Explicit recursion and missing-path behavior](#requirement-rmmcp-005-explicit-recursion-and-missing-path-behavior) | 6 |
| [RMMCP-006 fd/openat confinement and symlink behavior](#requirement-rmmcp-006-fd-openat-confinement-and-symlink-behavior) | 3 |
| [RMMCP-007 Iterative traversal and bounded rescans](#requirement-rmmcp-007-iterative-traversal-and-bounded-rescans) | 3 |
| [RMMCP-008 Type-specific unlink race resistance](#requirement-rmmcp-008-type-specific-unlink-race-resistance) | 4 |
| [RMMCP-009 Allow-repo request-time gate](#requirement-rmmcp-009-allow-repo-request-time-gate) | 17 |
| [RMMCP-010 Git subprocess environment sanitization](#requirement-rmmcp-010-git-subprocess-environment-sanitization) | 3 |
| [RMMCP-011 Loopback-only HTTP](#requirement-rmmcp-011-loopback-only-http) | 2 |
| [RMMCP-012 Structured response envelope](#requirement-rmmcp-012-structured-response-envelope) | 4 |

<!-- SPEC-MCP:CAPABILITY-OVERVIEW:END -->

## Requirements

### Requirement: RMMCP-001 Per-request sandbox root from the request cwd
The `remove_path` request SHALL accept an optional `cwd` field. When present,
it MUST be canonicalized to an absolute path and MUST resolve through the
filesystem; an unresolvable path is rejected with the shared cmd-mcp
`Invalid cwd <path>: <error>` error and no removal is attempted. When absent,
the process current working directory is used. Each request opens the
effective directory as the sandbox root handle for that request; requests
SHALL never change cwd, select a different root, or escape that request's
handle. The request schema is strict (`deny_unknown_fields`): `cwd` is a
known field, and any other unknown field is rejected at deserialization
rather than silently ignored. Non-Unix builds fail closed.

#### Scenario: (RMMCP-001-a) The request cwd is the only removal root
- **WHEN** a request supplies a `cwd` and names a path
- **THEN** the path resolves only beneath the canonicalized request cwd opened as that request's root handle, regardless of the process cwd
- **Implementation:** [`resolve_request_root`](../../rm-mcp/src/rm/sandbox.rs), [`perform_remove_async`](../../rm-mcp/src/rm/server.rs)
- **Tests:** [`real_rm_mcp_removes_contents_in_the_request_directory`](../../rm-mcp/tests/integration/e2e.rs)

#### Scenario: (RMMCP-001-b) The request cwd is accepted
- **WHEN** a request JSON carries `"cwd": "/some/path"`
- **THEN** deserialization succeeds and the removal runs against the canonicalized `/some/path` root
- **Implementation:** [`RemoveRequest`](../../rm-mcp/src/rm/server.rs)
- **Tests:** [`real_rm_mcp_accepts_request_cwd_field`](../../rm-mcp/tests/integration/e2e.rs)

#### Scenario: (RMMCP-001-c) Missing cwd uses the process working directory
- **WHEN** a request omits the `cwd` field
- **THEN** the removal runs against the process current working directory as the root
- **Implementation:** [`resolve_effective_directory`](../../cmd-mcp/src/lib.rs)
- **Tests:** [`real_rm_mcp_uses_linked_startup_worktree_when_cwd_is_omitted`](../../rm-mcp/tests/integration/e2e.rs)

#### Scenario: (RMMCP-001-d) Invalid cwd is rejected before any removal
- **WHEN** a request supplies a `cwd` that does not resolve through the filesystem
- **THEN** the result is the `Invalid cwd <path>: <error>` error and no removal is attempted
- **Implementation:** [`resolve_effective_directory`](../../cmd-mcp/src/lib.rs)
- **Tests:** [`real_rm_mcp_request_gate_fails_closed`](../../rm-mcp/tests/integration/e2e.rs)

#### Scenario: (RMMCP-001-e) Non-Unix builds fail closed
- **WHEN** the server is built or started on a non-Unix platform
- **THEN** startup fails with `rm-mcp is supported on Unix platforms only` before CLI parsing or serving, so removal is unreachable
- **Implementation:** [`run`](../../rm-mcp/src/rm/mod.rs)
- **Tests:** none

#### Scenario: (RMMCP-001-f) Unknown request fields are rejected
- **WHEN** a `remove_path` request includes an unknown field other than `cwd`, such as `sandbox`
- **THEN** request deserialization rejects that field rather than silently ignoring it
- **Implementation:** [`RemoveRequest`](../../rm-mcp/src/rm/server.rs)
- **Tests:** [`real_rm_mcp_accepts_request_cwd_field`](../../rm-mcp/tests/integration/e2e.rs)

### Requirement: RMMCP-002 Mandatory two-phase approvals with bounded issuance
Real removal SHALL require a prior successful dry run. Phase one calls with
`dry_run=true` and no `request_id` and, on success, returns a one-time opaque
random `request_id` plus expiry metadata (the token expires after 300 seconds).
Phase two repeats the exact normalized path and `recursive` value with
`dry_run=false` and that `request_id`; the matching token is consumed before
any mutation, so any failed execute attempt requires a fresh dry run. A dry run
rejects a supplied `request_id`; an execute without one is rejected. Missing,
expired, or mismatched tokens are rejected with fresh-dry-run guidance. Pending
approvals are bounded (128) with expired entries pruned; unique request IDs are
retried up to 8 times; a poisoned approval store fails closed. Approvals bind
the issuing request's root handle and its canonical path, the normalized path,
and the recursive flag — a token can only ever execute against the exact root
it was issued for, even if the directory at that path is later replaced.

#### Scenario: (RMMCP-002-a) Successful dry run issues a one-time token
- **WHEN** `remove_path(cwd="/repo", path="file.txt", recursive=false, dry_run=true)` succeeds
- **THEN** the response is `success: true` with `action: "would_remove"`, a `request_id`, `request_expires_in_seconds: 300`, and the file still exists
- **Implementation:** [`approve_removal`](../../rm-mcp/src/rm/server.rs#L288), [`ApprovalStore::issue`](../../rm-mcp/src/rm/approval.rs#L68)
- **Tests:** [`real_rm_mcp_removes_contents_in_the_request_directory`](../../rm-mcp/tests/integration/e2e.rs)

#### Scenario: (RMMCP-002-b) Matching execute consumes the token and removes the target
- **WHEN** the same path and `recursive` value are repeated with `dry_run=false` and the returned `request_id`
- **THEN** the response is `success: true` with `action: "removed"` and the target is gone
- **Implementation:** [`perform_remove_with_root`](../../rm-mcp/src/rm/server.rs#L254), [`ApprovalStore::consume`](../../rm-mcp/src/rm/approval.rs#L150), [`execute_removal`](../../rm-mcp/src/rm/server.rs#L340)
- **Tests:** [`real_rm_mcp_removes_contents_in_the_request_directory`](../../rm-mcp/tests/integration/e2e.rs)

#### Scenario: (RMMCP-002-c) Token replay is rejected
- **WHEN** the same `request_id` is used for a second execute
- **THEN** the removal is rejected with `missing or expired removal approval; perform a fresh dry run first`
- **Implementation:** [`ApprovalStore::consume`](../../rm-mcp/src/rm/approval.rs)
- **Tests:** [`real_rm_mcp_removes_contents_in_the_request_directory`](../../rm-mcp/tests/integration/e2e.rs)

#### Scenario: (RMMCP-002-d) Path or recursive mismatch does not consume the token
- **WHEN** an execute supplies a valid token with a different path or a different `recursive` value
- **THEN** the removal is rejected with a does-not-match error and the original token remains usable
- **Implementation:** [`ApprovalStore::consume`](../../rm-mcp/src/rm/approval.rs)
- **Tests:** none

#### Scenario: (RMMCP-002-e) A token cannot execute against a different root
- **WHEN** an execute supplies a valid token with the same path and `recursive` value but a different canonical `cwd`
- **THEN** the removal is rejected with a root-mismatch error and the original token remains usable
- **Implementation:** [`ApprovalStore::consume`](../../rm-mcp/src/rm/approval.rs)
- **Tests:** [`real_rm_mcp_authorizes_registered_linked_worktree`](../../rm-mcp/tests/integration/e2e.rs)

#### Scenario: (RMMCP-002-f) Dry run rejects a supplied request_id
- **WHEN** `dry_run=true` with a `request_id` present
- **THEN** the response is an error `request_id must not be supplied for dry_run=true`
- **Implementation:** [`approve_removal`](../../rm-mcp/src/rm/server.rs)
- **Tests:** none

#### Scenario: (RMMCP-002-g) Execute requires a non-empty request_id
- **WHEN** `dry_run=false` with a missing or empty `request_id`
- **THEN** the removal is rejected with `request_id is required when dry_run=false`
- **Implementation:** [`perform_remove_with_root`](../../rm-mcp/src/rm/server.rs)
- **Tests:** none

#### Scenario: (RMMCP-002-h) Expired approvals are rejected and free capacity
- **WHEN** a token is consumed after its 300-second expiry
- **THEN** consumption fails and the expired approval no longer counts against the pending bound
- **Implementation:** [`ApprovalStore::prune_expired`](../../rm-mcp/src/rm/approval.rs), [`ApprovalStore::consume`](../../rm-mcp/src/rm/approval.rs)
- **Tests:** none

#### Scenario: (RMMCP-002-i) Pending approvals are bounded
- **WHEN** the pending-approval capacity (128) is exhausted
- **THEN** dry-run issuance fails closed with the too-many-pending error until approvals expire or are used
- **Implementation:** [`ApprovalStore::issue`](../../rm-mcp/src/rm/approval.rs)
- **Tests:** none

#### Scenario: (RMMCP-002-j) A poisoned approval store fails closed
- **WHEN** the approval store mutex is poisoned
- **THEN** both issuance and consumption fail with `internal error: approval store lock poisoned ...; request denied`
- **Implementation:** [`issue_removal_approval`](../../rm-mcp/src/rm/server.rs), [`consume_removal_approval`](../../rm-mcp/src/rm/server.rs)
- **Tests:** none

### Requirement: RMMCP-003 Relative paths only
Every request SHALL remove exactly one path relative to the sandbox root. Rejected
immediately: empty paths; `.`; any `.` component — including interior ones,
because the raw request spelling is scanned before normalization (`a/./b` must
not collapse to `a/b`); any `..` component; absolute paths and platform
prefix/root forms; and paths containing NUL bytes (valid UTF-8 that survives
path normalization, so the raw spelling is scanned). The sandbox root itself is
unnameable: a relative path can never collapse to the root.

#### Scenario: (RMMCP-003-a) Interior dot components are rejected
- **WHEN** a request path is `.`, `./a`, `a/./b`, `a/b/.`, or `a/././b`
- **THEN** the removal is rejected with a `'.'`-component error before any normalization and nothing is removed
- **Implementation:** [`reject_non_relative_request_path`](../../rm-mcp/src/rm/sandbox.rs)
- **Tests:** none

#### Scenario: (RMMCP-003-b) Traversal and absolute paths are rejected
- **WHEN** a request path is `../escape` or `/tmp/escape`
- **THEN** the removal is rejected with the `..` or absolute-path error
- **Implementation:** [`reject_non_relative_request_path`](../../rm-mcp/src/rm/sandbox.rs)
- **Tests:** none

#### Scenario: (RMMCP-003-c) NUL bytes are rejected anywhere in the path
- **WHEN** a request path contains a NUL byte in a leaf (`a\0b`) or an intermediate component (`a\0b/c`, `a/b\0c`)
- **THEN** the removal is rejected with the NUL error before any filesystem resolution
- **Implementation:** [`reject_non_relative_request_path`](../../rm-mcp/src/rm/sandbox.rs)
- **Tests:** none

#### Scenario: (RMMCP-003-d) Empty paths are rejected
- **WHEN** a request path is empty
- **THEN** the removal is rejected with `path must not be empty`
- **Implementation:** [`reject_non_relative_request_path`](../../rm-mcp/src/rm/sandbox.rs)
- **Tests:** none

### Requirement: RMMCP-004 Protected components
Protected path components SHALL be a policy list, not a path prefix check. `.git` is
always protected; repeatable `--protect NAME` values add names (each must be a
single path component without separators, `.`, or `..`; empty names are
rejected). Matching is ASCII case-insensitive and applies only to UTF-8
component names. Recursive operations perform live descendant scans — during
both the dry-run preflight and the real removal — and abort if a protected
component appears anywhere in the subtree.

#### Scenario: (RMMCP-004-a) Direct protected paths are blocked
- **WHEN** a request names `.git` (or `.GIT`, or any case variant) or a configured `--protect` name
- **THEN** the removal is rejected with `path contains protected component` and the entry survives
- **Implementation:** [`validate_request_path`](../../rm-mcp/src/rm/sandbox.rs)
- **Tests:** [`real_rm_mcp_rejects_case_insensitive_protected_names`](../../rm-mcp/tests/integration/e2e.rs)

#### Scenario: (RMMCP-004-b) A protected descendant appearing before execute blocks removal
- **WHEN** a recursive dry run approves `tree`, and a `.git` directory is then created inside `tree` before the execute
- **THEN** the execute fails with the protected-component error and the tree survives
- **Implementation:** [`preflight_recursive_dir`](../../rm-mcp/src/rm/removal.rs)
- **Tests:** none

#### Scenario: (RMMCP-004-c) Protected-name validation rejects malformed values
- **WHEN** `--protect` is given an empty name or a value with separators such as `a/b`
- **THEN** startup fails with the invalid protected-name error
- **Implementation:** [`validate_protected_name`](../../rm-mcp/src/rm/sandbox.rs)
- **Tests:** none

### Requirement: RMMCP-005 Explicit recursion and missing-path behavior
Directory deletion is explicit. `recursive: false` unlinks any non-directory
entry (regular files, symlinks, FIFOs, sockets, devices) and removes empty
directories only; `recursive: true` enables recursive directory deletion.
Missing targets fail with a structured `path does not exist` error. A dry run
performs the current preflight checks without mutating anything, and it MUST NOT
issue an approval for a target whose removal cannot be verified to succeed
(for example a directory that cannot be opened for inspection).

#### Scenario: (RMMCP-005-a) Non-recursive removal unlinks a file
- **WHEN** `remove_path(path="file.txt", recursive=false)` completes both phases
- **THEN** the file is unlinked and the response echoes the normalized relative path `file.txt`
- **Implementation:** [`perform_remove_with_root`](../../rm-mcp/src/rm/server.rs)
- **Tests:** [`real_rm_mcp_removes_contents_in_the_request_directory`](../../rm-mcp/tests/integration/e2e.rs)

#### Scenario: (RMMCP-005-b) A non-empty directory without recursion is refused
- **WHEN** a non-recursive request targets a non-empty directory
- **THEN** the removal fails with a directory-not-empty error and the directory survives
- **Implementation:** [`ensure_dir_is_empty`](../../rm-mcp/src/rm/removal.rs)
- **Tests:** none

#### Scenario: (RMMCP-005-c) Recursive removal descends the whole tree
- **WHEN** `remove_path(path="tree", recursive=true)` completes both phases and the tree contains nested directories and files
- **THEN** the whole tree is removed
- **Implementation:** [`remove_dir_contents`](../../rm-mcp/src/rm/removal.rs)
- **Tests:** none

#### Scenario: (RMMCP-005-d) Missing targets fail with a structured error
- **WHEN** a request names a path that does not exist
- **THEN** the response has `success: false` and the error `path does not exist: <path>`
- **Implementation:** [`perform_remove_with_root`](../../rm-mcp/src/rm/server.rs)
- **Tests:** none

#### Scenario: (RMMCP-005-e) Dry runs never mutate
- **WHEN** a dry run succeeds for an existing target
- **THEN** the target still exists afterwards
- **Implementation:** [`perform_remove_with_root`](../../rm-mcp/src/rm/server.rs)
- **Tests:** [`real_rm_mcp_removes_contents_in_the_request_directory`](../../rm-mcp/tests/integration/e2e.rs)

#### Scenario: (RMMCP-005-f) Uninspectable targets are not approved
- **WHEN** a dry run targets a directory that cannot be opened for inspection (for example mode 000)
- **THEN** the dry run fails with `failed to open path for inspection` and no `request_id` is issued
- **Implementation:** [`approve_removal`](../../rm-mcp/src/rm/server.rs)
- **Tests:** none

### Requirement: RMMCP-006 fd/openat confinement and symlink behavior
Deletion SHALL stay rooted at already-open directory file descriptors and use
`openat`/`unlinkat`-style handle-relative filesystem APIs; it never shells out
and never invokes `rm`. The root handle for each request is captured by
opening the canonicalized request cwd with
`O_DIRECTORY | O_CLOEXEC | O_NOFOLLOW`. Ancestor symlinks are rejected while
resolving the sandbox-relative path; target symlinks are unlinked as links and
never followed; recursive descent uses no-follow directory opens. Git
administrative entries opened by the allow-repo gate use
`O_NONBLOCK | O_NOFOLLOW | O_CLOEXEC` with an exact type check, so a FIFO or
socket planted at the config path fails promptly instead of blocking.

#### Scenario: (RMMCP-006-a) Ancestor symlinks are rejected
- **WHEN** a path resolves through a symlinked directory component pointing outside the sandbox
- **THEN** the removal fails with a directory-open error and the outside target is untouched
- **Implementation:** [`open_directory_child`](../../rm-mcp/src/rm/sandbox.rs)
- **Tests:** none

#### Scenario: (RMMCP-006-b) Target symlinks are unlinked, not followed
- **WHEN** a request targets a symlink pointing outside the sandbox
- **THEN** the symlink itself is removed and the outside destination survives
- **Implementation:** [`execute_removal`](../../rm-mcp/src/rm/server.rs)
- **Tests:** none

#### Scenario: (RMMCP-006-c) A FIFO or socket config entry fails promptly
- **WHEN** the repository `config` entry is replaced by a writerless FIFO or a Unix socket
- **THEN** the gate fails with a non-regular-file or open error rather than blocking
- **Implementation:** [`open_git_admin_entry`](../../rm-mcp/src/rm/repository.rs)
- **Tests:** none

### Requirement: RMMCP-007 Iterative traversal and bounded rescans
Traversal SHALL be iterative, not recursive: the no-follow descent (preflight and
deletion) keeps an explicit heap stack of open directory handles instead of the
call stack, so arbitrarily deep trees cannot overflow the stack and descriptor
usage stays constant per level. Each directory keeps its own bounded rescan
budget (16 passes): recursive removal rescans live directory handles and
retries a bounded number of times when a concurrent mutation causes a transient
`NOTEMPTY` race. A child directory that hits `NOTEMPTY` is left in place for
the parent's next scan, which re-descends with a fresh child budget, so child
retries are bounded by the parent's rescan cycle. When a per-directory budget is
exhausted the removal aborts with the retry-limit error instead of retrying
forever. The scan is defense-in-depth, not transactional.

#### Scenario: (RMMCP-007-a) Deep trees are removed without stack overflow
- **WHEN** a chain of thousands of nested directories (beyond a 128 KiB thread stack) is removed recursively
- **THEN** the preflight and removal both complete and the whole chain is gone
- **Implementation:** [`preflight_recursive_dir_with`](../../rm-mcp/src/rm/removal.rs), [`remove_dir_contents_with`](../../rm-mcp/src/rm/removal.rs)
- **Tests:** none

#### Scenario: (RMMCP-007-b) Transient races are retried within the budget
- **WHEN** a nested child open reports a replacement or disappearance a few times and then succeeds
- **THEN** the removal completes on a later rescan pass
- **Implementation:** [`remove_dir_contents_with`](../../rm-mcp/src/rm/removal.rs)
- **Tests:** none

#### Scenario: (RMMCP-007-c) Persistent races abort with the retry-limit error
- **WHEN** a nested child keeps reporting a replacement on every attempt
- **THEN** the removal aborts with `directory changed concurrently while being removed; retry limit exceeded` and the tree survives
- **Implementation:** [`MAX_RESCAN_PASSES`](../../rm-mcp/src/rm/removal.rs), [`remove_dir_contents_with`](../../rm-mcp/src/rm/removal.rs)
- **Tests:** none

### Requirement: RMMCP-008 Type-specific unlink race resistance
Real removal SHALL recheck the current target type in both race directions. A plain
unlink that hits a directory returns EISDIR on Linux or EPERM on macOS; an
EPERM is reclassified with an fd-relative no-follow stat of the current entry,
so only a directory is routed to directory-aware handling while a genuine
permission failure on a non-directory entry (immutable flag, sticky parent) is
preserved as EPERM. A child directory that disappears before its removal frame
opens (ENOENT) is treated as completed; a nested directory replaced by a
non-directory (ENOTDIR, or ELOOP for a symlink replacement) returns to the
bounded parent rescan, which redispatches the replacement as a plain unlink;
the top-level rmdir redispatches a replaced entry the same way. An entry read
without a type (`DT_UNKNOWN`) is resolved with an fd-relative no-follow stat; a
vanished entry (ENOENT) is skippable by both preflight and removal, while every
other stat failure is preserved as an inspection error.

#### Scenario: (RMMCP-008-a) A file replaced by a directory is dispatched as a directory
- **WHEN** a target approved as a file is replaced by a directory before execute
- **THEN** the plain unlink's EISDIR/EPERM routes the entry through directory handling (policy error without recursion, descent with recursion) instead of a permission error
- **Implementation:** [`classify_unlink_attempt`](../../rm-mcp/src/rm/removal.rs)
- **Tests:** none

#### Scenario: (RMMCP-008-b) Genuine EPERM on a non-directory is preserved
- **WHEN** an immutable regular file (macOS `chflags uchg`) is removed
- **THEN** the removal fails with the preserved permission error and the file survives
- **Implementation:** [`classify_unlink_attempt`](../../rm-mcp/src/rm/removal.rs)
- **Tests:** none

#### Scenario: (RMMCP-008-c) Vanished unknown-typed entries are skippable
- **WHEN** a `DT_UNKNOWN` scan entry vanishes between the scan and its fd-relative stat
- **THEN** it is treated as disappeared and the rest of the tree still completes
- **Implementation:** [`classify_entry_type`](../../rm-mcp/src/rm/sandbox.rs)
- **Tests:** none

#### Scenario: (RMMCP-008-d) Non-ENOENT stat failures are preserved
- **WHEN** a `DT_UNKNOWN` entry's fd-relative stat fails with a real error (for example EACCES)
- **THEN** the preflight or removal aborts with the inspection error
- **Implementation:** [`classify_entry_type`](../../rm-mcp/src/rm/sandbox.rs)
- **Tests:** none

### Requirement: RMMCP-009 Allow-repo request-time gate
The repeatable `--allow-repo OWNER/REPO|HOST/OWNER/REPO` flag optionally
authorizes the Git repository identity of the effective request root. With one
or more values, the request root MUST be either a primary directory of one
repository or a registered linked-worktree root of one repository, and that
repository's origin remote MUST resolve unambiguously to an allowed identity;
anything else fails the request closed. The gate runs per request in a fixed
order: the request root handle is opened first; the root's own `.git` entry is
opened relative to that handle with no-follow, non-blocking, type-checked
semantics. A primary checkout pins its `.git` directory as the common Git
directory. A linked checkout's regular `.git` gitfile is bounded and parsed,
then its administrative directory is opened component by component without
following symlinks; that directory's `commondir` must resolve to a common
directory which registers the exact administrative directory under
`worktrees/<id>`, and its `gitdir` backlink must identify the request root's
pinned `.git` entry: the backlink's no-follow opened parent must be the
pinned request-root directory, its leaf must be exactly `.git`, and its
opened file must match the pinned `.git` file. Malformed, mismatched,
foreign, or unregistered linked metadata fails closed. Non-Git directories,
bare repositories, and repository subdirectories also fail closed. The
configured `remote.origin.url` is read from the repository's own `config`
file (bounded at 128 KiB, regular file only) through the pinned common-directory
handle and parsed by a bounded,
`GIT_*`-sanitized `git config --file - --no-includes --get-all
remote.origin.url` subprocess fed those pinned bytes on stdin, so global
config, `include`/`includeIf` expansion, `url.*.insteadOf` rewrites, and
inherited `GIT_*` overrides can neither supply nor replace the identity. The
parser's captured stdout and stderr remain separately bounded to 64 KiB each.
The origin must be exactly one URL with explicit host identity in a supported
URL form and must exactly equal one allowed identity (allowing any one of the
repeatable values). Invalid `--allow-repo` values fail startup. With no
`--allow-repo`, the gate does not run and the legacy sandbox mode applies to
any request root (Git or not) with no git subprocess required.
Origin-authorization diagnostics MUST NOT echo a configured URL or any part of
it. Malformed-origin errors report the parsing reason, ambiguity errors report
only the number of configured URLs, and identity-mismatch errors report the
mismatch without rendering the configured identity.

#### Scenario: (RMMCP-009-a) Matching primary checkout authorizes the request
- **WHEN** the request cwd is a primary repository whose pinned origin is `https://github.com/example/repo.git` and `--allow-repo example/repo` is configured
- **THEN** the request runs from that root
- **Implementation:** [`authorize_request_repository`](../../rm-mcp/src/rm/repository.rs)
- **Tests:** [`real_rm_mcp_removes_contents_in_the_request_directory`](../../rm-mcp/tests/integration/e2e.rs)

#### Scenario: (RMMCP-009-b) Any one of the repeatable values can authorize
- **WHEN** two `--allow-repo` values are configured and only the second matches the pinned origin
- **THEN** the request runs
- **Implementation:** [`authorize_request_repository`](../../rm-mcp/src/rm/repository.rs)
- **Tests:** none

#### Scenario: (RMMCP-009-c) Identity mismatch fails the request closed
- **WHEN** the pinned origin does not match any allowed identity
- **THEN** the request fails with `configured origin identity does not match any --allow-repo value` without rendering the configured identity
- **Implementation:** [`authorize_request_repository`](../../rm-mcp/src/rm/repository.rs)
- **Tests:** [`real_rm_mcp_request_gate_fails_closed`](../../rm-mcp/tests/integration/e2e.rs), [`real_rm_mcp_rejects_credential_bearing_origins_without_disclosure`](../../rm-mcp/tests/integration/e2e.rs)

#### Scenario: (RMMCP-009-d) Plain and repository-subdirectory request roots fail closed
- **WHEN** the request root is a plain directory or a repository subdirectory while `--allow-repo` is configured
- **THEN** the request fails with the no-readable-.git-entry error
- **Implementation:** [`capture_request_repository_chain`](../../rm-mcp/src/rm/repository.rs)
- **Tests:** [`real_rm_mcp_request_gate_fails_closed`](../../rm-mcp/tests/integration/e2e.rs)

#### Scenario: (RMMCP-009-e) Global configuration cannot supply or replace an origin
- **WHEN** global configuration supplies an origin for a repository without one or supplies a different origin for a repository with one
- **THEN** the request fails with the no-configured-URL error in the first case and the repository's own origin authorizes the second case
- **Implementation:** [`read_pinned_common_config_origin_values`](../../rm-mcp/src/rm/repository.rs)
- **Tests:** [`real_rm_mcp_global_config_cannot_supply_or_replace_origin`](../../rm-mcp/tests/integration/e2e.rs)

#### Scenario: (RMMCP-009-f) Hostless origins cannot be authorized by a shorthand
- **WHEN** the pinned origin is the hostless path `owner/repo` and the allow list contains the `owner/repo` shorthand
- **THEN** the request fails with the explicit-host-identity error
- **Implementation:** [`authorize_pinned_repository_chain`](../../rm-mcp/src/rm/repository.rs)
- **Tests:** none

#### Scenario: (RMMCP-009-g) The origin read is anchored to the pinned handle, not the path
- **WHEN** the repository directory is renamed away and a decoy repository with an allowed origin is placed at the old path after the request root handle capture
- **THEN** the gate still evaluates the original repository's origin and fails the request closed
- **Implementation:** [`read_pinned_common_config_origin_values`](../../rm-mcp/src/rm/repository.rs)
- **Tests:** none

#### Scenario: (RMMCP-009-h) Include-expanded origins do not authorize
- **WHEN** the repository's own config uses `include.path` to supply an origin
- **THEN** the pinned read returns no origin (`--no-includes`) and the request fails closed
- **Implementation:** [`read_pinned_common_config_origin_values`](../../rm-mcp/src/rm/repository.rs)
- **Tests:** [`real_rm_mcp_ignores_local_config_include_expansion_for_origin`](../../rm-mcp/tests/integration/e2e.rs)

#### Scenario: (RMMCP-009-i) Legacy mode removes from a plain directory
- **WHEN** no `--allow-repo` is supplied and the request root is a plain (non-Git) directory
- **THEN** the request runs and the named file is removed
- **Implementation:** [`perform_remove_async`](../../rm-mcp/src/rm/server.rs)
- **Tests:** [`real_rm_mcp_legacy_mode_requires_no_git`](../../rm-mcp/tests/integration/e2e.rs)

#### Scenario: (RMMCP-009-j) Matching registered linked checkout authorizes an ordinary-file removal
- **WHEN** the request cwd is a registered linked-worktree root whose `.git` file, administrative directory, common-directory registration, and backlink identify one repository with an origin matching `--allow-repo`
- **THEN** a successful dry run and matching execute remove an ordinary file while the linked-worktree metadata and common config remain in place
- **Implementation:** [`capture_linked_worktree_common_dir`](../../rm-mcp/src/rm/repository.rs), [`authorize_request_repository`](../../rm-mcp/src/rm/repository.rs)
- **Tests:** [`real_rm_mcp_authorizes_registered_linked_worktree`](../../rm-mcp/tests/integration/e2e.rs)

#### Scenario: (RMMCP-009-k) Linked checkout origin mismatch fails the request closed
- **WHEN** a registered linked-worktree root refers to a common repository whose origin does not match any configured `--allow-repo` value
- **THEN** the request fails with the origin-mismatch error and the target remains
- **Implementation:** [`authorize_pinned_repository_chain`](../../rm-mcp/src/rm/repository.rs)
- **Tests:** [`real_rm_mcp_rejects_mismatched_and_forged_linked_worktrees`](../../rm-mcp/tests/integration/e2e.rs)

#### Scenario: (RMMCP-009-l) Malformed or unregistered linked-worktree metadata fails closed
- **WHEN** a linked-worktree root has a malformed `.git` gitfile or points to an administrative directory absent from the common repository's `worktrees` registry
- **THEN** authorization fails closed and the target remains
- **Implementation:** [`parse_gitfile_admin_path`](../../rm-mcp/src/rm/repository.rs), [`verify_registered_worktree_admin`](../../rm-mcp/src/rm/repository.rs)
- **Tests:** [`real_rm_mcp_rejects_mismatched_and_forged_linked_worktrees`](../../rm-mcp/tests/integration/e2e.rs)

#### Scenario: (RMMCP-009-m) Foreign or repointed linked-worktree metadata fails closed
- **WHEN** a linked-worktree root points to another worktree's registered administrative directory or presents a hardlink to that worktree's `.git` file in a different directory, even when the common origin is allowed
- **THEN** authorization rejects the request unless the backlink's opened parent is the pinned request root, its leaf is exactly `.git`, and its opened file matches the pinned `.git` entry; the target remains
- **Implementation:** [`capture_linked_worktree_common_dir`](../../rm-mcp/src/rm/repository.rs)
- **Tests:** [`real_rm_mcp_rejects_mismatched_and_forged_linked_worktrees`](../../rm-mcp/tests/integration/e2e.rs)

#### Scenario: (RMMCP-009-n) Symlinked linked-worktree metadata fails closed
- **WHEN** the linked-worktree `.git` gitfile points through a symlink to an administrative directory
- **THEN** no symlink is followed, authorization fails closed, and the target remains
- **Implementation:** [`open_metadata_directory_path`](../../rm-mcp/src/rm/repository.rs)
- **Tests:** [`real_rm_mcp_rejects_mismatched_and_forged_linked_worktrees`](../../rm-mcp/tests/integration/e2e.rs)

#### Scenario: (RMMCP-009-o) Malformed or ambiguous origins fail without disclosure
- **WHEN** the configured origin URL is malformed or more than one origin URL is configured
- **THEN** authorization fails before dry-run approval; the diagnostic reports the failure reason and, for multiple URLs, only their count, without exposing any configured URL value or component
- **Implementation:** [`authorize_pinned_repository_chain`](../../rm-mcp/src/rm/repository.rs)
- **Tests:** [`real_rm_mcp_rejects_credential_bearing_origins_without_disclosure`](../../rm-mcp/tests/integration/e2e.rs)

#### Scenario: (RMMCP-009-p) Repository configs at or below 128 KiB authorize
- **WHEN** the pinned common `config` is exactly 73,307 bytes or 131,072 bytes, with harmless comment padding and one matching origin
- **THEN** a request from its registered linked-worktree root succeeds in dry-run and returns a one-time token while leaving the target intact
- **Implementation:** [`read_pinned_common_config_origin_values`](../../rm-mcp/src/rm/repository.rs)
- **Tests:** [`real_rm_mcp_bounds_pinned_repository_config_reads`](../../rm-mcp/tests/integration/e2e.rs)

#### Scenario: (RMMCP-009-q) Repository config above 128 KiB fails closed
- **WHEN** the pinned common `config` is exactly 131,073 bytes
- **THEN** the request fails with the bounded-read error before issuing a token and leaves the target intact
- **Implementation:** [`read_pinned_common_config_origin_values`](../../rm-mcp/src/rm/repository.rs)
- **Tests:** [`real_rm_mcp_bounds_pinned_repository_config_reads`](../../rm-mcp/tests/integration/e2e.rs)

### Requirement: RMMCP-010 Git subprocess environment sanitization
The single git subprocess spawned by the allow-repo gate (the origin parse)
SHALL run with every inherited `GIT_*` environment variable removed from its
child environment — including the dynamically named `GIT_CONFIG_KEY_<N>` /
`GIT_CONFIG_VALUE_<N>` pairs, `GIT_CONFIG_PARAMETERS`, `GIT_DIR`,
`GIT_WORK_TREE`, `GIT_COMMON_DIR`, and `GIT_CONFIG_COUNT` — so inherited
overrides can neither redirect repository discovery nor inject config values.
Non-Git environment such as `PATH` and `HOME` is retained. The sanitization is
centralized in the single git command constructor used by the whole gate, so no
git invocation path can bypass it.

#### Scenario: (RMMCP-010-a) Tested GIT_DIR overrides cannot redirect the gate child
- **WHEN** the inherited environment contains a `GIT_DIR` pointing to a decoy repository
- **THEN** the gate still authorizes the requested repository and removal succeeds
- **Implementation:** [`git_command`](../../rm-mcp/src/rm/repository.rs), [`is_git_environment_override`](../../rm-mcp/src/rm/repository.rs)
- **Tests:** [`real_rm_mcp_ignores_inherited_git_dir_override`](../../rm-mcp/tests/integration/e2e.rs)

#### Scenario: (RMMCP-010-b) Dynamic GIT_CONFIG overrides cannot inject gate configuration
- **WHEN** the inherited environment contains `GIT_CONFIG_COUNT`, `GIT_CONFIG_KEY_0`/`GIT_CONFIG_VALUE_0`, and a decoy origin or `core.bare` value
- **THEN** the gate still authorizes the requested repository and removal succeeds
- **Implementation:** [`git_command`](../../rm-mcp/src/rm/repository.rs), [`is_git_environment_override`](../../rm-mcp/src/rm/repository.rs)
- **Tests:** [`real_rm_mcp_ignores_inherited_git_config_overrides`](../../rm-mcp/tests/integration/e2e.rs)

#### Scenario: (RMMCP-010-c) Non-Git environment is retained
- **WHEN** the inherited environment contains `PATH`, `HOME`, `LANG`, or `TMPDIR`
- **THEN** those variables remain in the gate's git subprocess environment
- **Implementation:** [`is_git_environment_override`](../../rm-mcp/src/rm/repository.rs)
- **Tests:** none

### Requirement: RMMCP-011 Loopback-only HTTP
`--bind` is loopback-only: the bind address MUST parse to a loopback IP
(IPv4 or IPv6). Non-loopback addresses are rejected at startup.

#### Scenario: (RMMCP-011-a) Loopback binds are accepted
- **WHEN** `rm-mcp --bind 127.0.0.1:8080` or `rm-mcp --bind [::1]:8080` is started
- **THEN** startup succeeds
- **Implementation:** [`validate_bind_addr`](../../rm-mcp/src/rm/server.rs)
- **Tests:** none

#### Scenario: (RMMCP-011-b) Non-loopback binds are refused
- **WHEN** `rm-mcp --bind 0.0.0.0:8080` is started
- **THEN** startup fails with `refusing to expose rm-mcp over non-loopback HTTP bind address`
- **Implementation:** [`validate_bind_addr`](../../rm-mcp/src/rm/server.rs)
- **Tests:** none

### Requirement: RMMCP-012 Structured response envelope
In default direct mode every removal SHALL return readable YAML text, not a JSON document, with the fields `success`, `action`
(`would_remove` for an approved dry run, `removed` for a successful execute, or
`error`), `dry_run`, `path` (the normalized relative-path echo on success),
`error`, and the approval fields `request_id`,
`request_expires_at_unix_ms`, and `request_expires_in_seconds` (present only on
approved dry runs). Error responses may set `path` to `null`. Response
serialization is shared with the structured response renderer and subject to
its finite response ceiling.

#### Scenario: (RMMCP-012-a) Approved dry run returns the approval metadata
- **WHEN** a dry run succeeds
- **THEN** the YAML contains `action: "would_remove"`, the normalized `path`, a `request_id`, and both expiry metadata fields
- **Implementation:** [`RemoveResponse::approved`](../../rm-mcp/src/rm/server.rs)
- **Tests:** [`real_rm_mcp_removes_contents_in_the_request_directory`](../../rm-mcp/tests/integration/e2e.rs)

#### Scenario: (RMMCP-012-b) Execute success returns the normalized path
- **WHEN** an execute succeeds
- **THEN** the YAML contains `action: "removed"`, `dry_run: false`, `path` set to the normalized relative path, and null approval fields
- **Implementation:** [`RemoveResponse::ok`](../../rm-mcp/src/rm/server.rs)
- **Tests:** [`real_rm_mcp_removes_contents_in_the_request_directory`](../../rm-mcp/tests/integration/e2e.rs)

#### Scenario: (RMMCP-012-c) Errors carry the structured shape
- **WHEN** any validation or filesystem error occurs
- **THEN** the YAML has `success: false`, `action: "error"`, the matching `dry_run` value, and the error text in `error`
- **Implementation:** [`RemoveResponse::err`](../../rm-mcp/src/rm/server.rs)
- **Tests:** [`real_rm_mcp_removes_contents_in_the_request_directory`](../../rm-mcp/tests/integration/e2e.rs)

#### Scenario: (RMMCP-012-d) Readable removal responses
- **WHEN** a client receives an approved dry run, successful execute or validation error
- **THEN** its YAML fields occupy physical lines without a JSON wrapper, preserving approval, path and error values
- **Implementation:** [`serialize_response`](../../rm-mcp/src/rm/server.rs)
- **Tests:** [`real_rm_mcp_removes_contents_in_the_request_directory`](../../rm-mcp/tests/integration/e2e.rs)
