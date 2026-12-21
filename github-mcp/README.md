# github-mcp

`github-mcp` is an MCP server for the authenticated GitHub CLI and PR merge
watches. The server process must resolve `gh` on its host `PATH` and have
authentication available through `gh auth login`, `GH_TOKEN`, or `GITHUB_TOKEN`;
credentials remain in the CLI environment, not process arguments. The `git`
executable is needed on the server process's `PATH` only for repository-origin
target inference. For Enterprise hosts,
authenticate with
`gh auth login --hostname HOST` or use `GH_ENTERPRISE_TOKEN` /
`GITHUB_ENTERPRISE_TOKEN`; the native CLI uses the inherited credentials.

## Server arguments

| Argument | Default | Purpose / restrictions |
| --- | --- | --- |
| `--bind [HOST:PORT]` | unset (stdio); bare `--bind` selects `127.0.0.1:8080` | Serve Streamable HTTP instead of stdio. HTTP binds must be numeric IPv4/IPv6 loopback addresses in both modes; the endpoint is unauthenticated. See the [workspace HTTP trust model](../cmd-mcp/README.md#http-trust-model). |
| `--write` | `false` | Enable only supported issue/PR create and edit mutations; each still requires an exact matching `--allow-repo`. Read-only commands and watches do not require write mode. |
| `--allow-repo OWNER/REPO\|HOST/OWNER/REPO` | empty list | Repeatable: exact repository authorization for writes and host-scoped read/watch authorization for additional hosts. `OWNER/REPO` defaults to `github.com`; github.com reads/watches need no entry. Invalid identities fail startup. See [identity parsing](../git-support/README.md) and [repository targeting](#repository-targeting). |
| `--fixed-repo OWNER/REPO` or `HOST/OWNER/REPO` | unset | Pin every `gh_command` and `pr_merge_watch` target and avoid origin lookup. For `gh_command`, omit per-call `repo` and `cwd`; non-null values are rejected even if they match. For `pr_merge_watch`, omit the `repo` field entirely. Fixed mode authorizes reads/watches to the pinned repository, including on an additional host without a separate host allow-list entry; it works without `--write` but does not authorize writes. Invalid pins fail startup. See [repository targeting](#repository-targeting). |
| `--upload-root DIR` | `.` (startup directory) | Canonicalized and opened at startup; attachment files must be confined beneath this root. Attachment writes are limited to 5 files, 25 MiB each, and 50 MiB total. An invalid or inaccessible root fails startup; see [attachments](#attachments). |
| `--timeout-seconds SECONDS` | `300` seconds; `1..=1800` | Hard deadline for each external `gh`/`git` command, including output draining; the child is killed on timeout or cancellation. |
| `--merge-poll-seconds SECONDS` | `60` seconds; `1..=3600` | Poll interval for background pull-request merge watches; see [PR merge watches](#pr-merge-watches). |
| `-h, --help` | not requested | Print CLI usage and exit. |

## Available commands

| Interface | Command/tool | Purpose / restrictions |
| --- | --- | --- |
| MCP tool | `gh_command` | Runs the native actions below. `command="help"` returns the full flag policy without running `gh`; aliases, raw `api`, extensions, overrides, auth/config, file inputs, templates, browser/editor modes, and unsupported actions/flags are blocked. |
| `gh_command` native issue/PR actions | `issue list/view/create/edit`; `pr list/view/diff/checks/status/review-comments/create/edit` | Single-item issue/PR reads and edits, plus PR diff/checks/review-comments, require positive numeric selectors. `pr review-comments` is read-only and fetches paginated inline diff review comments (`--jq` optional) without exposing raw `api`. Create requires explicit title/body; PR create also needs a nonempty head to prevent implicit push/fork; edit requires a change flag. Full flags use separate values and arguments are literal. Issue/PR mutations require `--write` plus an exact allowed repository; attachments are limited to issue create and PR create/edit with an actual `--body` option. Push separately through an authorized Git tool. See the [complete command/flag policy](command-policy.md) and [attachment limits](#attachments). |
| `gh_command` native release actions | `release list/view` | Read-only even with `--write`; `release view` selects the latest release or one literal tag. Release writes/downloads are blocked. See the [complete command/flag policy](command-policy.md). |
| MCP tool | `pr_merge_watch` | Supports `create`, `status`, and `cancel`: create watches one positive PR number or continuously watches a repository for newly merged PRs; explicit-PR TTL defaults to `86400` seconds (`1..=604800`), while repository watches have no TTL. A repository is required unless `--fixed-repo` is set. Status/cancel use a `watch_id`. Read-only; emits the `github.pr.merged` event. See [PR merge watches](#pr-merge-watches). |

Ordinary results contain complete stdout/stderr up to the shared 16 MiB
capture/result ceilings; overflow returns an explicit incomplete error with
output tails. See [shared output safety limits](../cmd-mcp/README.md#complete-tool-output).
Attachment output follows its separate sanitized path; raw sensitive native
diagnostics are never exposed.

## Usage

```sh
github-mcp
github-mcp --fixed-repo owner/repo
github-mcp --allow-repo ghe.example.com/approved/repo
github-mcp --write --allow-repo owner/repo
github-mcp --write --allow-repo ghe.example.com/owner/repo
github-mcp --write --fixed-repo owner/repo --allow-repo owner/repo
github-mcp --write --allow-repo owner/repo --upload-root /path/to/uploads
github-mcp --bind 127.0.0.1:8081
github-mcp --timeout-seconds 900
```

HTTP is unauthenticated and restricted to loopback IPv4/IPv6 binds in **both**
modes. Before MCP dispatch, the shared request policy requires one well-formed
authority for `localhost`, the exact case-insensitive `host.docker.internal`
alias, numeric IPv4, or bracketed numeric IPv6, optionally with a port from 1
through 65535. Missing, duplicate, malformed, mismatched, invalid-port or other
DNS authorities and every request carrying an `Origin` header are rejected.
These checks are defense-in-depth, not authentication, and do not change the
loopback-only bind restriction.

OpenCode V2 local-server configuration (adapt the schema for other harnesses):

```json
{
  "$schema": "https://opencode.ai/config.json",
  "mcp": {
    "servers": {
      "github": {
        "type": "local",
        "command": ["github-mcp"],
        "codemode": false
      }
    }
  }
}
```

## Command API

```json
{"command":"issue","args":["list","--state","open","--label","bug","--limit","100","--json","number,title,url"],"repo":"owner/repo"}
```

```json
{"command":"pr","args":["review-comments","42","--jq",".[] | {id, path, line, user: .user.login, body}"],"repo":"owner/repo"}
```

```json
{"command":"release","args":["list","--limit","20","--order","desc","--exclude-drafts","--json","tagName,name,publishedAt"],"repo":"owner/repo"}
```

```json
{"command":"release","args":["view","--json","tagName,name,publishedAt"],"repo":"owner/repo"}
```

Tagged release example:

```json
{"command":"release","args":["view","release/1.2","--json","tagName,name"],"repo":"owner/repo"}
```

```json
{"command":"pr","args":["create","--title","Fix X","--body","Description","--base","main","--head","fix/x","--draft"],"repo":"owner/repo"}
```

```json
{"command":"pr","args":["edit","42","--body","Replacement description"],"repo":"owner/repo"}
```

```json
{"command":"issue","args":["edit","42","--add-label","progress"],"repo":"owner/repo"}
```

The server disables prompts and fixes `GH_PAGER` to `cat`.

### Repository targeting

The optional cwd must be a valid local directory; errors do not fall back.
The target is `repo`, or the cwd's Git origin when omitted, and `gh` receives an
explicit canonical `--repo`. `OWNER/REPO` defaults to `github.com`; additional
host identities use `HOST/OWNER/REPO`. Reads and watches on `github.com` need no
allow-list and can target any repository. A read or watch on another host
requires at least one startup `--allow-repo HOST/OWNER/REPO` entry for that host,
or a startup `--fixed-repo` pin. This authorization is host-scoped for reads and
watches, so the listed owner/repository need not match the read/watch target.
Authenticate for that host with `gh auth login --hostname HOST` or the supported
Enterprise token environment variables before use. Host authorization does not
grant write permission: every mutation still requires `--write` and an exact
allowed repository identity. Ambient `GH_REPO`/`GH_HOST` cannot redirect
execution. See [identity parsing](../git-support/README.md).

## PR merge watches

GitHub PR watches and Jira's `jira_jql_watch` use the same MCP Events protocol
path for negotiation, catalog/stream validation, heartbeats, request correlation,
delivery acknowledgement, cancellation and termination. They also share the
bounded delivery buffer, deduplication and stream lease. Event names, payload
schemas and watch lifecycle policies remain service-specific. A send accepted by
the notification transport is not a client acknowledgement and does not provide
durable replay or exactly-once receipt; see the [Jira watch contract](../jira-rest-mcp/README.md#jql-watches-and-mcp-events).

`pr_merge_watch` supports two create scopes. Omit `pr` to watch a repository for
every newly merged pull request, regardless of its target branch:

```json
{"action":"create","repo":"owner/repo"}
```

With `--fixed-repo`, omit `repo` as well. Repository watches start polling
immediately, return a fresh UUID for each create call (including repeated calls
for the same repository), and have no artificial TTL. Their status reports
`scope: "repository"`, remains `state: "watching"` after merges, and omits
`expires_at`. Repository mode rejects `ttl_seconds`.

`github.com` watch targets are permitted by default. An additional host requires
a startup `--allow-repo` entry on that host or a `--fixed-repo` pin; this is
host-scoped read authorization, not write authorization.

The server uses a fixed, read-only `gh api graphql` query with typed repository
and cursor variables. It requests 10 merged PRs per page and follows every
relevant page until the watch's creation-time baseline; this page size is a
bounded capture safety measure, not a latest-N limit. The query is internal to
the watcher and does not expose raw API access through `gh_command`. Older
merges are excluded. Scans restart from the beginning on each poll so delayed
visibility can be found, and a failed or incomplete page is retried without
partially acknowledging that scan. The cutoff is a strict, high-precision
comparison against `created_at`; GitHub's `mergedAt` precision may be only one
second, so a merge in the same timestamp second as watch creation cannot always
be classified perfectly and may be excluded. There is no historical replay.

Subscribe to the existing `github.pr.merged` Events event with the returned
`watch_id`. Pending events are held in memory when no stream is connected. A
stream or MCP-session disconnect only drops that subscription; it does not stop
the watch. Explicit `cancel` stops one watch, and server shutdown stops all
watches. Repository watches, pending events, and deduplication state are lost on
process restart. Delivery is best-effort, with no durable replay or exactly-once
claim. Each watch is bounded to 256 pending events and 16,384 seen event IDs;
each scan is bounded to 1,024 pages. If a scan or delivery limit is reached,
status exposes a safe `last_error`; the server does not silently truncate a
scan or evict unseen matches. Queue backpressure accepts only the oldest batch
that fits and retries the remaining unseen matches after the pending queue is
drained. The seen-ID and page bounds are hard limits: operators must inspect
those errors and reconcile/restart explicitly if they are reached. Capacity
categories include `repository event backlog is full`,
`repository deduplication capacity reached`, and
`native gh repository scan exceeded the bounded page limit`. The watcher makes
no unlimited-lifetime completeness claim beyond these bounds.

To retain the legacy one-PR behavior, provide a positive `pr`:

```json
{"action":"create","repo":"owner/repo","pr":42,"ttl_seconds":3600}
```

Explicit-PR watches remain idempotent by canonical repository/PR, default to an
86,400-second TTL, accept TTLs from 1 through 604,800 seconds, and retain the
one-shot `merged` status/payload behavior. Only this legacy scope has a TTL.

## Attachments

Use **attachments**, never raw --attach or body-file options:

```json
{"command":"issue","args":["create","--title","Bug","--body","Reproduction"],"repo":"owner/repo","attachments":["screenshots/failure.png","recordings/repro.webm"]}
```

Files are accepted only for issue create and pr create/edit with an actual --body
option. Native `gh --attach` requires **gh 2.99.0+**, github.com, and normal gh
authentication with repository write access; enterprise uploads are rejected.
No extension, browser cookies, GH_SESSION_TOKEN setup or separate upload/probe runs.

Paths must be existing regular files beneath startup --upload-root, relative,
with no traversal or symlink components. Supported types: png, jpg/jpeg, gif,
webp, mp4, mov, webm (case insensitive). Limits: 5 files, 25 MiB each, 50 MiB total;
GitHub may impose lower limits. No URLs or PATH#alt-text syntax; literal # in a
real filename is safe because the file is privately staged under a generated name.
Startup rejects invalid/inaccessible upload roots. Files are copied through
no-follow descriptors into private staging, held through execution and cleaned
on success or failure. gh owns appending media to the supplied body; PR edit
replaces the description before attachments are incorporated.

**Partial writes:** gh may create/update successfully, then exit nonzero for a
failed upload. Timeouts and output overflow also leave mutation uncertain.
Results warn to inspect GitHub before retrying; there are no automatic retries.
The command is bounded to 64 KiB per stream; returned output/diagnostics are
single-line, capped at 1024 UTF-8 bytes each and redact known staged paths/parents
and known credential values. Failure details prefer stderr, fall back to stdout,
and retain sanitized stdout (including any created URL). No raw transcript is kept.

## Migration

This is an intentional MCP API replacement: the six bespoke github_* tools are
removed in favor of gh_command. Restart the MCP connection after upgrading to
rediscover schemas. Replace tool calls with native args as above; PR description
edits become `command="pr", args=["edit","42","--body",body]`.

The --issue-label and --max-created-issues startup options are removed. There are
no forced draft labels, draft/progress exclusions, listing defaults, pickup
preflights or issue-creation quotas. Select filters and labels with native flags;
put any desired lifecycle conventions in agent instructions, not this wrapper.
