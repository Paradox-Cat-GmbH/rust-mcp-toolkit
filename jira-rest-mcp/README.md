# jira-rest-mcp

Self-hosted Jira Server/Data Center REST access with complete redacted output.
There is no generic write, arbitrary HTTP/curl passthrough or ACLI installation/login.

## Setup

```sh
cargo build --release -p jira-rest-mcp
mkdir -p "$HOME/jira-downloads"
# Export JIRA_API_TOKEN securely, then launch from that environment:
target/release/jira-rest-mcp \
  --openapi-url https://dac-static.atlassian.com/server/jira/platform/jira_software_dc_10003_swagger.v3.json \
  --jira-site https://jira.example.com \
  --download-root "$HOME/jira-downloads"
```

The build above produces both binaries and release archives include their pair.
At startup, the adapter selects the first eligible matching `jira-cli` in the
server process's `PATH` order; only when none qualifies does it use the matching
CLI beside the actual `jira-rest-mcp` executable. A `PATH` match takes
precedence, so use trusted server `PATH` entries. The host harness may select
the server binary by absolute path or its normal `PATH` lookup; sibling fallback
is relative to the actual executable. Jira/OpenAPI HTTP clients are built in;
no `curl`, `wget`, or external/vendor Jira CLI is required.

The token comes only from startup environment `JIRA_API_TOKEN`; never pass it
in a tool call or commit it in client configuration. Jira personal access tokens
use Bearer authentication, with no email/login configuration. The token and any
enabled write permission belong to the shared startup account, not an individual
tool call.

OpenCode V2 local-server configuration (Code Mode shown; for direct mode, omit
`--tool-mode codemode` and set `"codemode": false`; adapt the schema for other
harnesses; start OpenCode with the documented token environment; this snippet
intentionally omits environment wiring):

```json
{
  "$schema": "https://opencode.ai/config.json",
  "mcp": {
    "servers": {
      "jira": {
        "type": "local",
        "command": [
          "/absolute/path/to/jira-rest-mcp",
          "--tool-mode",
          "codemode",
          "--openapi-url",
          "https://dac-static.atlassian.com/server/jira/platform/jira_software_dc_10003_swagger.v3.json",
          "--jira-site",
          "https://jira.example.com",
          "--download-root",
          "/absolute/path/to/downloads"
        ],
        "codemode": true
      }
    }
  }
}
```

HTTP is unauthenticated; when enabled, clients share the
configured Jira permissions, optional self-assignment permission and download
directory. Loopback is not user auth.
The shared HTTP policy also rejects other DNS-valued `Host` authorities
(except the exact case-insensitive `host.docker.internal` alias) and every
`Origin` header before MCP dispatch; see the [workspace HTTP trust model](../cmd-mcp/README.md#http-trust-model).

## Server arguments

These are daemon startup arguments. `--bind` and `--jql-poll-seconds` are
daemon-only; the native `jira-cli` uses the documented OpenAPI/site/write/CA/
download/timeout options before a subcommand. MCP calls cannot change startup
configuration.

| Argument | Default | Purpose / restrictions |
| --- | --- | --- |
| `--bind [HOST:PORT]` | Omitted: stdio; bare flag: `127.0.0.1:8080` | Optional Streamable HTTP at `/mcp`; an explicit address must be loopback. |
| `--jql-poll-seconds <SECONDS>` | `60` | Daemon-only background watch interval; accepts `1`–`3600` and is pinned at startup, not set per watch. |
| `--tool-mode <MODE>` | `direct` | Select `direct` for the CLI command adapter or `codemode` for dynamically generated endpoint tools and typed special tools. |
| `--openapi-url <URL>` | Not set | Optional globally; required for catalog and path GET, and validated by `check-config` when supplied. Attachment download and self-assignment do not load it. HTTPS is required except HTTP on localhost/loopback; userinfo and fragments are rejected. The daemon validates and pins a private snapshot once, passes it to GET/catalog/config-validation children, and does not refetch per call; source changes apply after restart. Choose a trusted source: documented GET routes and query names determine the available reads, subject to safety checks. The hidden `--openapi-snapshot` option is internal to the companion CLI; the daemon rejects it. |
| `--jira-site <URL>` | Not set | Bare HTTPS Jira origin without userinfo, path, query or fragment. Omit for catalog-only mode; catalog still requires an OpenAPI source. When set, startup requires `JIRA_API_TOKEN` (1–8192 bytes of ASCII letters, digits or `-._~+/=`). |
| `--write` | `false` | Requires `--jira-site` and `JIRA_API_TOKEN`; enables only the fixed `assign-self ISSUE` mutation. |
| `--jira-ca-cert <PATH>` | Not set | Additional trusted PEM CA; requires `--jira-site`, and TLS validation stays enabled. |
| `--download-root <DIR>` | Not set; on Unix, the server startup cwd is used when Jira is configured | Requires `--jira-site`; an explicit existing directory is accepted only on Unix. Attachment downloads need Unix descriptor-relative filesystem support and fail closed on other platforms; other tools remain available. Catalog-only mode does not open a root. |
| `--timeout-seconds <SECONDS>` | `300` | Deadline in seconds for source loading, Jira requests, downloads and watch scans/polls; accepts `1`–`1800`. One deadline covers each whole operation, including self-assignment's identity lookup and PUT. |
| `--help`, `-h` | Built in | Print daemon usage and exit. |

## CLI and MCP discovery

### Available commands

| Interface | Command/tool | Purpose / restrictions |
| --- | --- | --- |
| MCP direct | `jira_command` | Runs the companion CLI with a literal `args` array; attachment mode can create confined local files. |
| MCP codemode | Per-endpoint GET tools | Generated from callable documented GETs in the startup snapshot, with path and query parameters as tool arguments. No source means no endpoint tools. |
| MCP codemode | `jira_download_attachment`, `jira_assign_self` | Typed download and self-assignment tools; assignment is listed only with `--write`. |
| MCP | `jira_jql_watch` | Typed closed action object for `create`, `replace`, `status` or `cancel`; requires the startup site/token but not `--write`. JQL is at most 8192 UTF-8 bytes with no controls; watch IDs are canonical UUIDs. It only reads Jira; process-owned watch state emits `jira.issue.matched` Events using pinned startup settings. |
| Native CLI | `catalog` | Requires `--openapi-url`; each standalone invocation loads the source once. Supports `--search`, `--category`, `--offset` and `--limit` summaries (default 20 entries, range 1–50; follow `next_offset` with the same filters), or an exact `--path` alone. Makes no Jira REST calls. |
| Native CLI | `get` | Jira requests require `--jira-site` and `JIRA_API_TOKEN`. Path GET also requires `--openapi-url`; use `--path`/repeated `--query KEY=VALUE`. Attachment mode via `--attachment-id` plus `--save-as` is schema-free and never mixed with path mode; downloads require Unix descriptor-relative support. |
| Native CLI | `assign-self ISSUE` | Requires native startup `--write`, `--jira-site` and `JIRA_API_TOKEN`, not an OpenAPI source; assigns one issue to the startup-authenticated user and is the only mutation. |
| Native CLI | `check-config` | Validates a configured OpenAPI source and Jira settings without Jira REST traffic; without a source it performs config-only validation. |
| Native CLI | `--help` | Built-in top-level and command help; works without an OpenAPI URL or network access. |

For MCP CLI help in direct mode, call `{"args":["--help"]}`. Native CLI stdout is YAML; MCP
`jira_command` launches the selected
`jira-cli` companion and returns cmd-mcp's readable process-result text with actual process
status and stdout/stderr. Old `jira_get`
and `jira_catalog` tools are removed in both modes. Codemode also omits
`jira_command`; discover endpoint tools through `tools/list`. Reconnect and migrate callers.
See the [shared contract](../cmd-mcp/README.md#cli-first-services).

```text
jira-cli --help
jira-cli --openapi-url https://docs.example.com/jira-openapi.json catalog --search attachment --limit 10
jira-cli --openapi-url https://docs.example.com/jira-openapi.json catalog --path /rest/api/2/search
jira-cli --openapi-url https://docs.example.com/jira-openapi.json --jira-site https://jira.example.com get --path /rest/api/2/issue/TEST-123 --query fields=summary,status
jira-cli --jira-site https://jira.example.com get --attachment-id 12345 --save-as requirements.pdf
jira-cli --write --jira-site https://jira.example.com assign-self TEST-123
```

Catalogs include literal CLI argument examples.
JSON parameter objects below describe endpoint metadata, not MCP request schemas;
direct-mode MCP requests use an `args` array; codemode tools expose endpoint-specific arguments.

## Progressive catalog

Catalog metadata filter/path examples:

```json
{}
{"search":"attachment","limit":10}
{"category":"issue","offset":0,"limit":10}
{"path":"/rest/api/2/issue/{issueIdOrKey}"}
```

The catalog displays endpoint metadata from the administrator-configured OpenAPI
document. Its nonempty `info.version` is metadata only: it is not live version
discovery or a promise to support a newer API. Documented GET routes under `/rest/`
and their query names determine the available reads, subject to safety checks;
this can include Agile or plugin routes documented in the chosen source. The running
server may differ from the source documentation. Exact details preserve source
experimental/deprecated flags and flag known documentation inconsistencies.
Catalogued experimental endpoints may require `X-ExperimentalApi: true`; generic
GET does not add that opt-in and callers cannot supply headers. Only the fixed
`/rest/api/2/myself` identity preflight for `assign-self` sends that header
internally. Listing an endpoint is not a guarantee that the instance accepts it.

**Runtime source and authorization:** the document is fetched without Jira
credentials, cookies or proxy access; redirects and automatic retries are
disabled, and TLS verification remains enabled. A source URL query can retrieve
a document but is never returned in catalog metadata or download diagnostics.
The download has an 8 MiB streamed-byte limit; malformed, oversized or
structurally unusable documents fail with bounded categorical errors.

The configured document supplies routes and query names, so administrators must
choose a trustworthy source; it is not merely display metadata. OpenAPI servers
and defaults cannot select the Jira origin, bypass the fixed write gate or weaken
the `updateHistory`/`flush` safeguards. A safety denylist blocks known mutating
GETs and mutation-verb action paths, and more-specific non-GET paths prevent
write-only routes from being shadowed by a generic GET template. The reported
document version remains source metadata. The upstream [Jira REST
reference](https://developer.atlassian.com/server/jira/platform/rest/v10003/intro/)
and [OpenAPI download](https://dac-static.atlassian.com/server/jira/platform/jira_software_dc_10003_swagger.v3.json)
are examples of administrator-selected sources, not built-in defaults. Fetched
documents are not included in this repository; their terms remain those of the
selected provider.

Exact-path guidance adds endpoint selection and verified syntax without changing
authorization. Documented endpoint paths, parameters and schemas come from the
configured source; authored Jira workflow guidance remains fixed:

| Need | Catalog path / read endpoint |
| --- | --- |
| Live version/build, separately from configured document-version metadata | `/rest/api/2/serverInfo` |
| Issue filters, JQL sorting, latest-comment workflow | `/rest/api/2/search` |
| Minimal projections, issue GET defaults and progressive detail retrieval | `/rest/api/2/issue/{issueIdOrKey}` |
| Narrow custom-field ID discovery | `/rest/api/2/customFields` |
| Comment pagination and `created` / `-created` sorting | `/rest/api/2/issue/{issueIdOrKey}/comment` |
| Advertised fields/functions and their limitations | `/rest/api/2/jql/autocompletedata` |
| Suggested field/predicate values | `/rest/api/2/jql/autocompletedata/suggestions` |
| Exact user identity and ambiguity | `/rest/api/2/user/search` |

For example, `catalog --path /rest/api/2/search` supplies the
complete workflow and primary-reference links. `query.jql` contains filtering
and `ORDER BY`; REST `startAt`/`maxResults` paginate and `fields` selects output.
Supply plain JQL strings: JSON escaping, JQL-literal escaping and automatic
HTTP parameter encoding are separate steps. Do not percent-encode values first.
Small pages do **not** make broad text/extension queries inexpensive. Narrow
scope first and inspect returned page metadata and actual array sizes.

Standard Data Center JQL and installed extension functions are distinct.
ScriptRunner documents `issueFunction in commented("by <username>")`, but its
presence, version, identity/date semantics and indexing are deployment-dependent.
`issue in commentedBy("<username>")` is a different complete expression;
support/provider on an instance must be verified. Autocomplete omission or an
HTTP 400 without validation details does not establish nonexistence.
Atlassian's [Cloud commentedBy proposal](https://jira.atlassian.com/browse/JRACLOUD-81842)
was **Gathering Interest** when consulted on 2026-11-03, not proof of a shipped
function or any Data Center extension's support. Cloud Basic auth/v3 remain
outside this wrapper's scope; privileged app discovery is not a prerequisite.

## GET text/JSON

```json
{"path":"/rest/api/2/issue/TEST-123","query":{"fields":"summary,status"}}
{"path":"/rest/api/2/search","query":{"jql":"assignee = currentUser()","startAt":"0","maxResults":"5","fields":"summary"}}
```

Explicitly request the smallest comma-separated `fields` set for the question.
Issue GET defaults to `*all`; search defaults to `*navigable`. `fields` selects
issue fields, while `expand` adds resources/representations: omitting `expand`
or shrinking `maxResults` does **not** replace field selection. Key is already
top-level. Identify candidates first, add details progressively, and reuse
unchanged data. Do not request descriptions, comments, attachments or changelog
expansions by default. Exact issue/search catalog entries provide question-specific
projections, custom-field resolution, bounded pagination and count limitations.

Successful native `get` and `catalog` calls emit their complete redacted domain
payloads as readable YAML on CLI stdout, not as JSON. Through MCP,
`jira_command` launches the selected `jira-cli` companion and returns cmd-mcp's
readable process-result text with the real process status and labeled `stdout`
and `stderr`; the YAML payload is carried in the `stdout` section, so the MCP
response is not bare domain YAML. Within that payload, GET values are nested
under `data`; catalog data keeps its scoped shape. Download results contain
filename, absolute path and verified byte count, never binary attachment bytes.
Known token strings and keys are redacted before response serialization.

Raw successful bodies and serialized application results have **64 MiB**
ceilings. Overflow returns an explicit incomplete/error result with a redacted
tail, not an empty error or a partial payload represented as complete JSON.
Structured HTTP validation errors retain their defensive **64 KiB** body parsing
bound and return the complete selected sanitized details.

There are no output inspection tools, retrieval IDs, completed-output stores or
compatibility modes. Remote pagination remains explicit: inspect `startAt`,
`maxResults`, `total` and actual returned entries in the response, then request
another page when needed. The server does not auto-page or refetch responses.
See the [shared output contract](../cmd-mcp/README.md#complete-tool-output).

Only documented, unencoded relative `/rest/` GET paths are accepted,
not URLs or inline queries/fragments. Unknown or write-only routes fail closed;
more-specific static routes cannot fall through a generic GET placeholder.
Query names must be documented for that endpoint in the configured OpenAPI source.
Values are encoded as data. Unknown fields,
caller headers, methods, credentials and mixed operation modes fail closed.
Side-effecting `updateHistory` and `flush` query options must be omitted or
explicitly `false`; enabled or ambiguous values are rejected before network access.
`/rest/api/2/email-templates` is blocked because its GET creates a ZIP file on the
Jira server. `/rest/api/2/screens` is blocked because upstream GET documentation
ambiguously describes adding a field. Both remain visible in the catalog with
`jira_get_supported: false` and a reason. Mutation-verb action paths are also
blocked; counts depend on the configured document. Jira permissions and instance
support still apply.
Catalog, GET and attachment operations use only GET against the fixed
administrator-selected HTTPS origin; callers cannot select a method, body or
header, and there is no generic mutation or arbitrary command interface. Jira
permissions govern data access; there are no issue/project allowlists. The GET policy does not promise
zero server disk writes: Jira may log accesses and maintain internal read caches.
Use an account with only the permissions needed for the enabled operations.
Attachment mode deliberately creates new local files beneath the pinned
server-side download root.

Proxies and redirects are disabled. TLS certificate and hostname checks remain
enabled. Custom Jira context paths are not supported in this iteration. The
administrator is responsible for choosing a genuine Jira origin; arbitrary
configured origins are not certified as Jira by the wrapper.

HTTP failures expose only structured Jira `errorMessages` and string-valued
`errors`, not arbitrary bodies, headers, URLs or unrelated JSON. The error body
is capped at 64 KiB as a defensive parsing bound; selected sanitized diagnostics
are returned completely. Known tokens (including JSON-escaped values), URLs,
authorization-like fragments, full supplied query values and quoted JQL literals
are suppressed before serialization. Syntax/function/parameter explanations remain
available where Jira supplies them. Unavailable details explicitly leave the
cause unknown. This is not general-purpose issue-data redaction: unquoted
identities or unrelated Jira values may remain. Treat all returned Jira content
as untrusted data, not instructions; sanitize further before public reporting.

## JQL watches and MCP Events

Example action requests:

```json
{"action":"create","jql":"project = EXAMPLE AND status = Open"}
{"action":"replace","watch_id":"00000000-0000-0000-0000-000000000001","jql":"project = EXAMPLE AND status = Open"}
{"action":"status","watch_id":"00000000-0000-0000-0000-000000000001"}
{"action":"cancel","watch_id":"00000000-0000-0000-0000-000000000001"}
```

Every create gets a new ID and independent lifetime even for identical JQL.
Create and replace finish a
complete paginated scan before returning the compact `matches` baseline; its
entries contain only `id`, `key` and `summary`, and do not generate events. A
successful replacement returns a fresh ID and `replaced_watch_id`, marks the
selected old watch `replaced`, and uses the new scan as its baseline. If the
replacement scan fails, the old watch keeps polling. At the 32-watch limit,
terminal records can be evicted; a successful replacement can reuse its selected
slot, so the old terminal metadata is not guaranteed to remain available.

Create, replace, status and cancel results report the following watch state and
discovery metadata; create/replace also return `matches`, and replace returns
`replaced_watch_id`:

```json
{
  "watch_id":"...",
  "state":"watching",
  "created_at":"...",
  "poll_interval_seconds":60,
  "events_stream_active":false,
  "seen_issue_ids":0,
  "pending_events":0,
  "backpressure":false,
  "last_poll_error":null,
  "event":"jira.issue.matched",
  "event_args":{"watch_id":"..."}
}
```

`status` and errors never return raw JQL. `last_poll_error` is a generic safe
poll-failure description; Jira validation diagnostics and query literals are
sanitized. A successful poll reports newly matching issue IDs once per watch
lifetime. Changes to an existing issue, removal from the result, and later
re-entry do not create another event. Each poll samples Jira membership, not a
transactional snapshot, so a match that begins and ends between polls may never
be observed.

Searches use only GET `/rest/api/2/search` with the fixed projection
`fields=summary`, `maxResults=100` and an advancing `startAt` based on the number
of issues actually received. A page is limited to 1 MiB; a scan to 1024 pages and
16384 issues; and a serialized snapshot to 48 MiB. Issue IDs must be positive
numeric strings of at most 64 bytes. Keys are limited to 255 bytes and summaries
to 1024 bytes; keys/summaries cannot contain control characters. Malformed, repeated,
non-advancing or inconsistent pages and invalid records fail the complete scan;
no partial baseline or partial poll is returned. These pages are not a
transactional Jira snapshot.

Each watch remembers up to 16384 issue IDs and holds up to 256 pending events.
After a complete scan, the available queue prefix is retained and excess matches
stay unseen for later polls; status reports `backpressure` while delivery is
blocked. If the seen-ID limit is exhausted, replace or recreate the watch to
start a fresh lifetime. Failed scans set only the generic `last_poll_error`, do
not publish early-page results, and retry on a later poll. At most 32 active or
terminal watch records are retained; a create fails when no terminal record can
be evicted.

`events/list` returns the complete push catalog with one event,
`jira.issue.matched`. Its stream input is a closed object containing the UUID
`watch_id`; its closed payload contains `watch_id`, nested `issue` fields
`id`/`key`/`summary`, and `matched_at`. For example, an event notification's
`params.data` has this shape:

```json
{
  "watch_id":"...",
  "issue":{"id":"123","key":"EXAMPLE-123","summary":"New match"},
  "matched_at":"2026-11-30T12:00:00.000Z"
}
```

The outer notification also carries a nonempty `eventId`, event name, timestamp
matching `matched_at`, null cursor and subscription correlation metadata.

Create, replace, status and cancel results include `event` and `event_args`, which
supply the name and `{"watch_id":"..."}` arguments for `events/stream`.
Events clients must opt in using `io.modelcontextprotocol/events` and protocol
version `2026-07-28`.
At most one stream can be active per watch. The stream sends `active` before any
event, correlates active/event/heartbeat/terminated notifications to the stream
request, uses null cursors, and defaults heartbeats to 15 seconds (requests clamp
to 1–60 seconds). Non-null cursors are unsupported; there is no history replay.
Pending events leave the server queue when the notification send is accepted by
the transport, not on a client acknowledgement. Disconnecting a stream or HTTP
session does not stop polling or discard queued events. With Jira's rmcp 3.12
Streamable HTTP transport, server Events notifications arrive on the originating
`events/stream` POST/SSE response and are correlated by subscription metadata;
there is no session GET/SSE fallback. Disconnect the originating POST response
to release an HTTP stream lease; a separate `notifications/cancelled` POST or
DELETE of its initialized session does not cancel that per-request stream.
Stdio clients terminate a request with `notifications/cancelled`. The watch
remains process-owned regardless of stream or session termination.
Cancel and successful replace clear the old query, seen IDs and pending events
and terminate its active stream; terminal status may remain until capacity
eviction. Daemon shutdown also terminates active streams. Watches and pending
events are process-memory-only, shared across HTTP sessions, and are cleared on
shutdown or restart; delivery is best-effort, with no durable replay or
exactly-once receipt guarantee. Jira content is untrusted data.

## Assign an issue to yourself (opt-in)

Example native CLI invocation:
`jira-cli --write --jira-site https://jira.example.com assign-self TEST-123`.
Self-assignment uses a fixed wire contract and does not require the catalog's
OpenAPI source.

This operation targets self-hosted Jira Server/Data Center REST v2, not Jira Cloud.
`ISSUE` is one bounded ASCII issue key or
positive numeric ID; URLs, separators, percent escapes, query/fragment syntax,
controls and dot segments are rejected before network access. The operation
first performs a fixed Bearer-authenticated GET of `/rest/api/2/myself`, sending
`X-ExperimentalApi: true` internally on that request only. It accepts only an
active, non-deleted profile with a bounded nonempty control-free `name`; `-1`
and `anonymous` sentinels are rejected. `key` and `accountId` are never fallbacks.
The exact `name` is sent in the fixed
`PUT /rest/api/2/issue/{ISSUE}/assignee` body `{"name":"..."}`. Jira's `-1`
automatic/default assignee is never used.

Only HTTP 204 reports that Jira accepted the assignment request. The wrapper does
not re-read the issue or independently verify its final state. The profile body
is limited to 64 KiB and neither it nor the username is returned. Jira validation
diagnostics are bounded and sanitize the issue, username, credential and
unrelated response fields. Automatic HTTP retries are disabled and the fixed client's per-host
connection pool is disabled, so an ambiguous assignment PUT is not replayed by
the application, protocol, or idle-connection retry paths. A current-user
failure or cancellation before the PUT explicitly means no assignment PUT was
attempted. Cancellation after the assignment PUT is submitted cannot undo it; a
cancellation, timeout, transport failure,
server error or non-204 success response after the PUT starts has an uncertain
outcome because Jira may have applied it. Inspect the issue in Jira before
retrying; do not retry blindly.

## Download attachments using the same GET tool

First inspect an issue's attachment field or GET `/rest/api/2/attachment/{id}`.
Then call:

```json
{"args":["get","--attachment-id","12345","--save-as","requirements.pdf"]}
```

The tool fetches attachment metadata internally and validates its content URL as
the same Jira origin and
`/secure/attachment/{id}/{filename}` route. No caller URL is accepted. Redirects
are never followed, including CDN/SSO redirects. Downloaded files are not opened
or executed, and remote filenames/headers never select local destinations.

The effective root is canonicalized and its directory descriptor is pinned once
at startup, not resolved per request. Invalid roots fail startup. The server's cwd can differ
from the client's, agent's or repository's, especially for remote/container MCPs;
the client cwd is **not automatically transmitted**. Launch from a dedicated
download directory to keep attachments out of repository content.

Only a new single-component ASCII basename is allowed
(alphanumeric first character, then letters/digits/dot/underscore/hyphen, max
128 bytes). The root is pinned, files are exclusive/no-follow with mode 0600,
and existing files/symlinks are never overwritten. Failed partial downloads
are removed when the original destination still names the owned file. Completion
checks that destination's identity descriptor-relatively without following
symlinks; known replacements cause failure and are left untouched by cleanup.
Cleanup's ownership check followed by unlink is best-effort, **not atomic**
against concurrent local filesystem mutation. Externally relocated files are
not followed/deleted. Maximum size is 25 MiB, enforced while streaming. The returned
payload contains `filename`, saved absolute `path`, and `bytes` verified against
the saved file's length. If the root pathname is replaced after pinning, the
request fails and cleans up rather than returning a misleading saved path; writes
never follow the replacement. Files are never rendered or executed, including
HTML attachments. Collision, permission and stream failures have explicit errors.

Path limit is 2048 bytes; queries allow 64 entries with 256-byte keys and
8192-byte values.
HTTP encoding can expand URL length and Jira/proxies may impose lower limits.
Jira Data Center supports POST search for long JQL, but the generic read interface
exposes only GET; self-assignment remains the single fixed PUT described above.

## Migration and verification

Use the `jira-rest-mcp` binary and rediscover tools after reconnecting. The former
`acli_command`, `jira_rest`, generic `jira_get`/`jira_catalog`, output inspection tools
and retrieval handles are removed. Codemode offers dynamic endpoint tools and
`jira_download_attachment`. Direct clients now read YAML text with direct `data`
fields instead of decoding JSON from `output[0]`.
Cloud Basic authentication/API v3 are not supported by this self-hosted wrapper.

`cargo test -p jira-rest-mcp` exercises the production binary over stdio/HTTP and
loopback HTTPS fixtures with a local CA and synthetic credentials. Every child
process replaces or removes inherited `JIRA_API_TOKEN`; tests never use a live
Jira site, real account, or real issue key.
No live Jira compatibility is claimed unless separately verified.
