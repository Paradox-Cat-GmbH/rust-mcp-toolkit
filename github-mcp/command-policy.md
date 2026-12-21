# gh_command policy

Native `command` is `issue`, `pr`, or `release`; `args` starts with an action. Use full
flags and separate literal values, never shell syntax or combined/equals/short
options. `command="help"` returns this policy without executing gh.

`command="pr-diff-link"` is local: args are a positive PR number, a canonical
repository-relative file path, and optionally `R` or `L` followed by a positive
line number (`R` is the new side, `L` is the old side). The URL is
`https://HOST/OWNER/REPO/pull/PR/changes#diff-HASH` with the optional line
suffix; PR and line numbers are rendered without leading zeroes. The file
anchor HASH is SHA-256 of the exact UTF-8 path bytes. Empty,
absolute, dot-segment, empty-segment and NUL-containing paths are rejected;
case, whitespace and Unicode are preserved. Repository targeting and host
authorization follow read commands, including fixed-repo restrictions. Supply
an explicit `OWNER/REPO` or `HOST/OWNER/REPO` without cwd, or use startup
`--fixed-repo`; origin lookup is never used. No gh or network request is made;
nonempty attachments are not accepted.

Read-only actions:
- issue list: --assignee, --author, --label, --limit, --mention, --milestone,
  --search, --state, --json, --jq
- pr list: --assignee, --author, --base, --head, --label, --limit, --search,
  --state, --json, --jq, --draft
- issue/pr view NUMBER: --json, --jq, --comments
- pr diff NUMBER: --color, --name-only, --patch
- pr checks NUMBER: --json, --jq, --required
- pr status: --json, --jq, --conflict-status
- pr review-comments NUMBER: --jq (fetches paginated inline diff review comments
  via fixed read-only GET `repos/OWNER/REPO/pulls/NUMBER/comments?per_page=100`;
  raw `api` remains blocked)
- release list: --limit, --order, --json, --jq, --exclude-drafts,
  --exclude-pre-releases
- release view [TAG]: --json, --jq. No TAG selects the latest release; one
  literal tag such as `v1.2.3` or `release/1.2` selects that release.

Only issue/pr write actions require --write and an exact --allow-repo identity:
- issue/pr create: --title and --body required; --assignee, --label,
  --milestone, --project optional. pr also allows --base, --head, --reviewer,
  --draft (a boolean flag). pr create requires a nonempty explicit --head to
  disable implicit Git pushing/forking; push separately with an authorized Git tool.
- issue/pr edit NUMBER: at least one of --title, --body, --add-assignee,
  --remove-assignee, --add-label, --remove-label, --milestone, --add-project,
  --remove-project. pr also allows --base, --add-reviewer, --remove-reviewer.

All options take a value except the explicitly listed boolean flags:
--comments, --draft, --name-only, --patch, --required, --conflict-status,
--exclude-drafts, --exclude-pre-releases.
Issue/PR NUMBER selectors must be positive integers, not URLs or branch names.
Release tags must be nonempty, may contain slashes, and must not start with `-`;
NUL bytes and URL-like selectors are rejected. Only one optional release tag is
accepted, and release list takes no positional selector. `release view` does not
accept --comments. No release filters or exclusions are added unless requested.

Release access is read-only: only `release list` and `release view` are supported.
Create, edit, delete, delete-asset, upload, download, verify-asset, raw api and
all other release actions are blocked, even when the server starts with --write.

For native commands, use the request's repo field (OWNER/REPO or HOST/OWNER/REPO)
for targeting; omitted repo resolves the cwd origin. With startup --fixed-repo, every
gh command targets that canonical identity and per-call repo/cwd values are
rejected. gh always receives canonical --repo.
Fixed targeting does not grant write access: mutations still require --write
and an exact matching --allow-repo.
Use attachments for sandboxed files on issue create or pr create/edit with
--body. Raw --attach, file inputs, browser/editor/template modes, overrides,
unknown flags/commands, aliases, extensions, api, auth and config are blocked.
No labels, filters, quotas or issue-pickup conventions are injected.

## PR merge watch (separate tool)

`pr_merge_watch` is read-only and supports `create`, `status`, and `cancel`;
status and cancel accept only `watch_id`. Create requires `repo` unless startup
`--fixed-repo` is set, and fixed mode rejects every request `repo` field.
Both scopes start asynchronous native-`gh` polling with canonical repository
targeting; `--merge-poll-seconds` defaults to 60 and is 1..=3600.

A positive `pr` selects the legacy explicit-PR scope. `ttl_seconds` defaults to
86400 and is 1..=604800; only this scope has a TTL. Duplicate live creates for
the same canonical repository/PR reuse one watch. Already-merged PRs qualify,
and a confirmed merge remains in status until expiry or cancellation and can be
published once with a stable event ID to a compatible Events subscriber; TTL
expiry invalidates its cached merge.

Omitting `pr` selects continuous repository scope. Every create returns a fresh
watch ID, even for the same repository; repository scope rejects `ttl_seconds`,
has no TTL, reports `scope: "repository"`, and remains `watching` after merges
without `expires_at`. It polls for new merges on any base branch until
cancellation or server shutdown.

The process-local registry retains at most 32 records; live and merged records
are not evicted. Disconnecting an Events stream or MCP session only drops that
subscription and does not cancel the watch; repository watches keep polling.
Events have no cursor/history replay; undelivered repository events remain in
memory across disconnects. Process restart loses all watches, and delivery is
best-effort with no durable replay or exactly-once claim. Cancellation clears
cached/pending payloads. This tool does not merge PRs or manage OpenCode
automations.
