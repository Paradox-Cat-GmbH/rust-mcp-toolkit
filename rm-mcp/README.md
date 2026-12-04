# rm-mcp

MCP server for safe filesystem removal.

The following arguments and `remove_path` tool apply only on Unix. On non-Unix
platforms, startup fails before CLI parsing or serving, including for `--help`.

## Server arguments

| Argument | Default | Purpose / restrictions |
| --- | --- | --- |
| `--bind [HOST:PORT]` | unset (stdio); bare `--bind` selects `127.0.0.1:8080` | Serve Streamable HTTP instead of stdio. The bind address must be a loopback IP; see [loopback HTTP](#loopback-http). |
| `--allow-repo OWNER/REPO\|HOST/OWNER/REPO` | empty list | Repeatable per-request repository authorization. With no values, any request root is accepted and `git` is not required; when configured, each request root must be a primary checkout or registered linked-worktree with exactly one configured origin URL matching an allowed identity, and native `git` must be on the server `PATH`. Invalid values fail startup; see [allow-list parsing](../specs/git-support/spec.md#requirement-gits-002-allow-list-parsing) and [single-owner limitation](../specs/git-support/spec.md#requirement-gits-004-single-owner-limitation), plus [request repository authorization](#request-repository-authorization). |
| `--timeout-seconds SECONDS` | `300` seconds; `1..=1800` | Deadline for the bounded `git config` subprocess used by the per-request repository gate; removal itself spawns no subprocess. |
| `--protect NAME` | `.git` is always protected | Repeatable additional protected path-component name. Names must be a single component; UTF-8 component matches are ASCII case-insensitive. Invalid names fail startup. See [protected components](#protected-components). |
| `-h, --help` | not requested | Print CLI usage and exit (Unix only). |

## Available commands

| Interface | Command/tool | Purpose / restrictions |
| --- | --- | --- |
| MCP tool | `remove_path` | Removes one relative `path` beneath optional `cwd` (default: the server's current working directory). Rejects empty paths, any `.`/`..` component, absolute/prefixed forms, NULs, unknown fields, and invalid `cwd` before removal (reported as `Invalid cwd <path>: <error>`). No native `rm` is invoked; see [relative paths](#relative-paths-only). |
| `remove_path` dry-run phase | `dry_run=true` | Rejects a supplied `request_id`; a successful preflight returns a one-time token. |
| `remove_path` execute phase | `dry_run=false` | Requires the returned `request_id` and same normalized path, `recursive` value, and request root. Tokens expire after 300 seconds; at most 128 approvals may be pending. `recursive=false` removes non-directories or empty directories only; `true` enables recursive deletion. See the [two-phase approval protocol](#mandatory-two-phase-request-id-protocol) and [protected components](#protected-components). |

## Security model

### Per-request sandbox from the request cwd

Each request root is canonicalized to an absolute path and opened as its sandbox
root handle. That pinned handle prevents a request from changing roots or
escaping its sandbox; every later request re-resolves and opens its own root.

### Request repository authorization

For a configured allow-list, the request-time gate proceeds in this order:

1. The request root handle is opened first; it is the trust anchor for
   everything that follows.
2. The root's own `.git` entry is opened relative to the root handle with
   no-follow, non-blocking, type-checked semantics. For a primary checkout,
   its `.git` directory is pinned directly as the common Git directory. For a
   linked checkout, its regular `.git` gitfile is parsed with a bounded read;
   the administrative directory and common directory are opened by
   fd-relative component traversal without following symlinks. The common
   directory must register that exact administrative directory under
   `worktrees/<id>`, and its `gitdir` backlink must resolve to the exact `.git`
   entry beneath the pinned request-root directory: the opened parent must be
   that root, the leaf must be exactly `.git`, and the opened file must match
   the pinned root `.git` file. This prevents a hardlink placed in a different
   directory from impersonating the registered root. Malformed, mismatched,
   foreign, and unregistered metadata fail closed. Non-Git directories, bare
   repositories, and repository subdirectories also fail the request closed.
3. The configured `remote.origin.url` is read from the repository's own
   `config` file through the **pinned common Git directory handle** — never
   through a mutable path string — and parsed by a bounded
   `git config --file - --no-includes --get-all remote.origin.url` subprocess
   fed those pinned config bytes on stdin (never `git remote get-url`, never
   multi-scope config). `--file -` scopes the read to exactly the pinned bytes
   and `--no-includes` explicitly disables `include`/`includeIf` expansion,
   so global/system config, include-expanded values, `url.*.insteadOf`
   rewrites, and inherited `GIT_*` overrides can neither supply nor replace
    the identity. The origin URL must carry explicit host identity in a
    supported URL form; hostless and local paths (including `file://` URLs) are
    rejected, so an allow-list shorthand can never authorize a hostless origin.
    See the [origin parsing specification](../specs/git-support/spec.md#requirement-gits-003-explicit-host-remote-or-origin-parsing).
   The origin must resolve unambiguously (exactly one configured URL) to
   exactly one allowed `--allow-repo` identity. Every capture failure, a
   non-Git or bare root, a missing or ambiguous origin, and an identity
   mismatch fail the request closed.

Linked-worktree metadata files are regular files bounded to 8 KiB each;
symlinks and special files are never followed. The repository `config` read
through the pinned common handle is bounded: a `config` file larger than
128 KiB (or unreadable at all) fails the request closed. Those bounded bytes
are fed to the child parser; its captured stdout and stderr remain separately
bounded to 64 KiB each.

### Relative paths only

The raw request spelling is checked before path normalization; otherwise an
interior `.` such as `a/./b` would collapse to `a/b`. Rejecting dot segments
keeps the sandbox root itself unnameable.

### fd/openat confinement

The implementation stays rooted at already-open directory file descriptors and
uses `openat`/`unlinkat`-style handle-relative filesystem APIs. It never
shells out for deletion and does not require or invoke an external `rm`
executable. The request root and primary
`.git` directory or verified linked-worktree metadata chain are captured
through filesystem-only handle operations. The only bounded, direct git
subprocess is used per request and only when `--allow-repo` is configured:
origin authorization, where the repository's `config` file is read through the
pinned common Git directory handle and parsed by
`git config --file - --no-includes --get-all remote.origin.url` fed those
pinned bytes on stdin. Runtime deletion spawns no subprocess at all.

### Git subprocess environment

The single git subprocess spawned by the request gate (the origin parse) runs
with all inherited `GIT_*` environment variables removed from its child
environment — including the dynamically named `GIT_CONFIG_KEY_<N>` /
`GIT_CONFIG_VALUE_<N>` pairs and `GIT_CONFIG_PARAMETERS` — so inherited
`GIT_DIR`, `GIT_WORK_TREE`, `GIT_COMMON_DIR`, `GIT_CONFIG_COUNT`, and similar
overrides can neither redirect repository discovery nor inject config values.
Non-Git environment such as `PATH` and `HOME` is retained. The sanitization is
centralized in the single git command constructor used by the whole gate, so
no git invocation path can bypass it. The origin parse additionally runs
`--file -`, which scopes the read to exactly the pinned config bytes on stdin,
and `--no-includes`, which disables `include`/`includeIf` expansion; the stdin
feed and all captured output are bounded, and the child runs under a
wall-clock deadline with kill/wait cleanup.

### Symlink behavior

- Ancestor symlinks are rejected while resolving the sandbox-relative path.
- Target symlinks are unlinked as links; they are not followed to their
  destination.
- Recursive descent also uses no-follow directory opens.
- The request gate opens the primary `.git` directory or linked-checkout
  gitfile with no-follow semantics. Linked-worktree metadata paths are walked
  component by component without following symlinks.

### Protected components

Protection is evaluated per path component, not as a string-prefix check.

Recursive operations perform live descendant scans and abort if a protected component
appears anywhere in the subtree.

### Recursive rescans and bounded retries

Traversal is iterative, not recursive: the no-follow descent (preflight and
deletion) keeps an explicit heap stack of open directory handles instead of
the call stack, so arbitrarily deep trees cannot overflow the stack and
descriptor usage stays constant per level. Each directory keeps its own
bounded rescan budget: recursive removal rescans live directory handles and
retries a bounded number of times when a concurrent mutation causes a
transient `NOTEMPTY` race. A child directory whose own removal hits a
transient `NOTEMPTY` (new entries appeared after its last scan) does not
retry against its own budget: it is left in place for the parent's next
scan, which re-descends with a fresh child budget — so child `NOTEMPTY`
retries are bounded by the parent's rescan cycle, each retry consuming one
unit of the parent's budget. The scan is defense-in-depth, not
transactional.

### Type-specific unlink race resistance

The implementation rechecks the current target type during real removal, in
both race directions:

- **Non-directory → directory**: a plain unlink that hits a directory returns
  EISDIR on Linux or EPERM on macOS, and an EPERM is reclassified with an
  fd-relative no-follow stat of the current entry — only a directory is
  routed to the directory-aware handling, while a genuine permission failure
  on a non-directory entry (immutable flag, sticky parent) is preserved as
  EPERM.
- **Directory → non-directory / disappearance**: a child directory that
  disappears before its removal frame opens (ENOENT) is treated as completed;
  a nested directory replaced by a non-directory (ENOTDIR at the child open
  or at the rmdir — ELOOP for a symlink replacement) returns to the bounded
  parent rescan, which redispatchs the replacement as a plain unlink; the
  top-level rmdir redispatches a replaced entry the same way.
- **Vanished unknown-typed scan entries**: an entry read without a type
  (`DT_UNKNOWN`, on filesystems that do not report entry types) is resolved
  with an fd-relative no-follow stat of the current entry; if it vanished
  between the scan and the stat (ENOENT) it is treated as disappeared and
  skippable by both the recursive preflight and the removal scan, while
  every other stat failure is preserved as an inspection error.
- the no-follow directory open path resists ancestor symlink tricks

### Mandatory two-phase request ID protocol

Properties:

- request IDs are opaque, random, one-time-use, and server-instance scoped
- the matching token is consumed before mutation
- any failed execute attempt requires a fresh dry run
- the real operation repeats the filesystem safety checks; approval is not a stale
  filesystem authorization or snapshot guarantee
- pending approvals are bounded; if capacity is exhausted, dry-run issuance fails
  closed until approvals expire or are used

The approval binds the normalized path, the recursive flag, AND the issuing
request's root handle and canonical path — a token can only ever execute
against the exact root it was issued for, even if the directory at that path is
later replaced.

### Dry-run snapshot limitations

A successful dry run is an intent-approval preflight, not an atomic filesystem
snapshot; concurrent changes can alter the result before execution.

### Missing-path behavior

Missing targets fail with a structured error response.

### Structured relative responses

Responses are readable YAML fields with a normalized relative-path echo on success and a
clear success/error shape. Error responses may set `path` to `null`.

Dry-run success example:

```yaml
success: true
action: would_remove
dry_run: true
path: build/output
error: null
request_id: 8f5f6f2c1f4e0c3b...
request_expires_at_unix_ms: 1760000000000
request_expires_in_seconds: 300
```

Execute success example:

```yaml
success: true
action: removed
dry_run: false
path: build/output
error: null
request_id: null
request_expires_at_unix_ms: null
request_expires_in_seconds: null
```

### Loopback HTTP

The shared HTTP policy also rejects other DNS-valued `Host` authorities
(except the exact case-insensitive `host.docker.internal` alias) and every
`Origin` header before MCP dispatch; see the [workspace HTTP trust model](../cmd-mcp/README.md#http-trust-model).

### Least privilege

The server only needs the filesystem permissions required to remove within
each request's root. It never gains broader authority through a shell
or external command runner; the request gate's single git subprocess (only
when `--allow-repo` is configured) is bounded, direct, environment-sanitized,
and limited to the origin authorization query (pinned config bytes fed to
`git config --file -` on stdin). Chain capture and deletion are
filesystem-only.

### Defense-in-depth order

1. Per-request root handle capture (canonicalized request `cwd`)
2. Optional `--allow-repo` per-request repository gate (captured root→primary
   `.git` directory or verified linked-worktree admin/common/backlink chain,
   plus an unambiguous explicit-host origin match) — skipped entirely in
   legacy mode
3. Path syntax rejection
4. Protected-component policy
5. Dry-run preflight
6. Request ID issuance (bound to root + path + recursive)
7. Request ID validation and consumption
8. Fresh filesystem checks during execute
9. Mutation

### Recommended launch

Legacy sandbox example:

```bash
rm-mcp --protect node_modules
```

Repository-authorized example:

```bash
rm-mcp --allow-repo acme/app --protect node_modules
```

Multiple allowed repositories:

```bash
rm-mcp --allow-repo acme/app --allow-repo acme/other --protect node_modules
```

HTTP example:

```bash
rm-mcp --bind 127.0.0.1:8080
```

## Request / response examples

### Phase 1: dry run

Request:

```json
{
  "cwd": "/Users/me/workspace/acme/app",
  "path": "build/output",
  "recursive": true,
  "dry_run": true
}
```

Response:

```yaml
success: true
action: would_remove
dry_run: true
path: build/output
error: null
request_id: 8f5f6f2c1f4e0c3b...
request_expires_at_unix_ms: 1760000000000
request_expires_in_seconds: 300
```

### Phase 2: execute

Request:

```json
{
  "cwd": "/Users/me/workspace/acme/app",
  "path": "build/output",
  "recursive": true,
  "dry_run": false,
  "request_id": "8f5f6f2c1f4e0c3b..."
}
```

Response:

```yaml
success: true
action: removed
dry_run: false
path: build/output
error: null
request_id: null
request_expires_at_unix_ms: null
request_expires_in_seconds: null
```

## Residual limitations / threat model

- Concurrent filesystem mutation can still change outcomes between dry run and
  execute; the root handle pins the request directory, but nothing is locked.
- Approval is intent, not an atomic snapshot guarantee.
- A successful dry run does not prove the target will still exist later.
- `--allow-repo` protects request authorization, not post-request namespace
  changes; the server stays pinned to the captured request root handle.
- The authorization handle and origin config are captured through pinned
  repository metadata before authorization; relocating the path afterward
  cannot change the decision.
- Linked-checkout metadata must resolve without symlinks to an administrative
  directory registered under the pinned common directory, and its backlink
  must identify the request root's `.git` file.
- The tool remains dependent on the user's Unix filesystem permissions.
