# jira Specification

[← All specifications](../README.md)

## Purpose

The `jira` capability provides fixed-origin OpenAPI-derived REST GET (including safe attachment
downloads), a progressive catalog backed by an administrator-configured OpenAPI
startup snapshot, and one startup-gated self-assignment operation through a native
CLI and one MCP command adapter, returning complete redacted results for self-hosted
Jira Server/Data Center; it also exposes process-owned read-only JQL watches and
Events through a separate `jira_jql_watch` MCP tool.
It replaces the Cloud-only ACLI wrapper; no ACLI installation or CLI login is needed.

<!-- SPEC-MCP:CAPABILITY-OVERVIEW:START -->

## Capability overview

| Requirement | Scenarios |
| --- | ---: |
| [JIRA-001 Fixed-origin GET](#requirement-jira-001-fixed-origin-get) | 6 |
| [JIRA-002 Confined downloads](#requirement-jira-002-confined-downloads) | 5 |
| [JIRA-003 Progressive catalog](#requirement-jira-003-progressive-catalog) | 3 |
| [JIRA-004 Startup and transport](#requirement-jira-004-startup-and-transport) | 2 |
| [JIRA-005 Complete response output](#requirement-jira-005-complete-response-output) | 3 |
| [JIRA-006 CLI frontends](#requirement-jira-006-cli-frontends) | 2 |
| [JIRA-007 Startup-gated self-assignment](#requirement-jira-007-startup-gated-self-assignment) | 7 |
| [JIRA-008 JQL watches and MCP Events](#requirement-jira-008-jql-watches-and-mcp-events) | 8 |
| [JIRA-009 Runtime OpenAPI source](#requirement-jira-009-runtime-openapi-source) | 6 |

<!-- SPEC-MCP:CAPABILITY-OVERVIEW:END -->

## Requirements

### Requirement: JIRA-001 Fixed-origin GET

The CLI `get` command SHALL issue GET only to the startup-configured bare HTTPS Jira origin.
Bearer authentication SHALL use only environment `JIRA_API_TOKEN`, never caller
credentials or headers. Requests SHALL accept either a relative unencoded
`/rest/` path and structured query parameters, or attachment download mode.
Execution SHALL allow documented GET routes and query parameters from the configured
OpenAPI source, subject to the safety denylist and path validation. Unknown
routes/queries and more-specific write-only
routes SHALL fail before HTTP, rather than falling through a generic GET
placeholder. The email-template ZIP creation GET and ambiguous screens GET
and mutation-verb action routes SHALL be blocked. Callers SHALL NOT select a method, request body, command or
override headers. The wrapper cannot control Jira access logs or internal read
caches; local attachment file creation remains intentional.
URLs, traversal, ambiguous encodings, other methods, unknown fields and mixed
modes SHALL fail closed. Proxies and redirects SHALL be disabled, TLS certificate
and hostname verification enabled. HTTP failures SHALL expose only bounded,
sanitized structured Jira errorMessages/errors, never arbitrary error bodies,
headers or unrelated JSON. Known token values, URLs, authorization-like fragments,
full supplied query values and quoted JQL literals SHALL be suppressed in these
diagnostics before response serialization. Missing, unreadable, malformed, oversized or
unsafely complex error details SHALL leave the cause explicitly unknown rather
than inferring invalid syntax/function support. Error bodies SHALL be capped at
64 KiB as a defensive parsing bound. Selected sanitized details are returned completely. Known raw
token values SHALL also be redacted from successful text and decoded JSON
strings/keys. If token redaction would make two object keys identical, the whole
response SHALL fail closed without partial data or diagnostics containing the
token, conflicting keys or their values. This is not general-purpose Jira-data redaction.
Network text bodies and serialized application results
SHALL be limited to 16 MiB. Overflow SHALL return an explicit incomplete error
containing a redacted tail within the shared response ceiling. Below that limit
results SHALL be complete with no presentation truncation or retention. A shared parsed
deadline (default 300, range 1–1800 seconds) SHALL bound the entire operation.
The side-effecting `updateHistory` and `flush` query options SHALL be rejected
unless explicitly false; omission SHALL preserve the endpoint's read defaults.

#### Scenario: (JIRA-001-a) Bearer GET and query encoding
- **WHEN** a caller requests an issue with structured query values
- **THEN** one Bearer-authenticated TLS GET reaches the configured origin with query values encoded as data
- **Implementation:** [`Jira::value`](../../jira-rest-mcp/src/rest/mod.rs), [`Server::get`](../../jira-rest-mcp/src/lib.rs)
- **Tests:** [`get_isolation_and_authentication`](../../jira-rest-mcp/tests/integration/e2e.rs)

#### Scenario: (JIRA-001-b) URL and schema escapes fail closed
- **WHEN** callers provide URLs, wrong API prefixes, path escapes, inline queries, credentials/headers/methods, mixed operation modes or enabled/ambiguous updateHistory/flush options
- **THEN** validation fails before contacting Jira
- **Implementation:** [`GetRequest`](../../jira-rest-mcp/src/lib.rs), [`Jira::value`](../../jira-rest-mcp/src/rest/mod.rs)
- **Tests:** [`get_isolation_and_authentication`](../../jira-rest-mcp/tests/integration/e2e.rs)

#### Scenario: (JIRA-001-c) Redirects TLS and secrets are contained
- **WHEN** responses redirect to another controlled origin, use untrusted TLS, fail with a body containing credentials, echo raw/JSON-escaped tokens, or contain token-bearing object keys that collide after redaction
- **THEN** foreign targets are not contacted, untrusted TLS fails, public results do not expose known token values, and colliding-key responses fail without partial data or sensitive diagnostics
- **Implementation:** [`Jira`](../../jira-rest-mcp/src/rest/mod.rs)
- **Tests:** [`get_isolation_and_authentication`](../../jira-rest-mcp/tests/integration/e2e.rs)

#### Scenario: (JIRA-001-d) Response bounds and pagination guidance
- **WHEN** responses exceed safety limits, are binary/malformed, or stall
- **THEN** overflow returns an explicit incomplete error with a redacted tail, invalid/stalled calls fail explicitly, and valid large payloads are returned completely
- **Implementation:** [`Jira::value`](../../jira-rest-mcp/src/rest/mod.rs), [`Server::get`](../../jira-rest-mcp/src/lib.rs)
- **Tests:** [`response_limits_and_guidance`](../../jira-rest-mcp/tests/integration/e2e.rs), [`complete_response_output`](../../jira-rest-mcp/tests/integration/e2e.rs)

#### Scenario: (JIRA-001-e) Strict read-only execution policy
- **WHEN** callers attempt write methods, bodies/commands/override headers, unknown or write-only routes, undocumented query parameters, ZIP creation or the ambiguous screens GET
- **THEN** no HTTP request is emitted, while supported issue/search/priority reads and explicitly false history/cache options emit GET only
- **Implementation:** [`authorize_get`](../../jira-rest-mcp/src/policy.rs), [`Jira::value`](../../jira-rest-mcp/src/rest/mod.rs)
- **Tests:** [`strict_read_only_policy`](../../jira-rest-mcp/tests/integration/e2e.rs)

#### Scenario: (JIRA-001-f) Sanitized validation diagnostics
- **WHEN** Jira rejects a request with structured validation errors or unavailable/malformed/oversized error details
- **THEN** complete sanitized diagnostics preserve useful function/syntax/parameter explanations while suppressing known credentials, URLs, unrelated response data and echoed query literals, with explicit unknown-cause fallbacks
- **Implementation:** [`Jira::validation_error`](../../jira-rest-mcp/src/rest/mod.rs), [`Server::respond_error`](../../jira-rest-mcp/src/lib.rs)
- **Tests:** [`sanitized_validation_diagnostics`](../../jira-rest-mcp/tests/integration/e2e.rs)

### Requirement: JIRA-002 Confined downloads

Attachment mode SHALL require a positive numeric `attachment_id` and `save_as`
basename, with no path or query. It SHALL GET REST v2 attachment metadata and
accept only same-origin `/secure/attachment/{id}/{filename}` content URLs with
no caller override, query, fragment or redirect. Local downloads SHALL require
a startup-pinned directory descriptor defaulting to the server's startup cwd
when --download-root is omitted, with an explicit existing-directory override.
Clients SHALL NOT select a request cwd. Local downloads SHALL use exclusive no-follow mode-0600 creation
of a safe ASCII basename, no overwrite and a 25 MiB streaming limit. Failure,
truncation, overflow and deadline cancellation SHALL remove owned partial files
at the original destination. Completion SHALL verify descriptor-relative
destination identity without following symlinks. Known replacement files or
symlinks SHALL NOT be unlinked by cleanup or reported as successful downloads.
Ownership check followed by unlink is best-effort, not atomic against concurrent
local filesystem mutation; externally relocated files are not followed/deleted.
Results SHALL return filename, saved absolute path and byte count verified
against saved file length, never binary bytes. A replaced root pathname SHALL
fail and remove the partial file rather than return a misleading success path.
Downloaded files, including HTML, SHALL NOT be rendered or executed. Unsupported
platforms SHALL fail closed rather than falling back to unsafe filesystem writes.

#### Scenario: (JIRA-002-a) Metadata to confined file
- **WHEN** attachment mode resolves metadata and downloads bytes, including after root pathname replacement
- **THEN** successful downloads have exact bytes and private permissions under the original pinned root, while replaced root pathnames fail with cleanup and never redirect writes
- **Implementation:** [`download`](../../jira-rest-mcp/src/download.rs)
- **Tests:** [`attachment_mode_safety`](../../jira-rest-mcp/tests/integration/e2e.rs)

#### Scenario: (JIRA-002-b) Destination and content URL escapes are rejected
- **WHEN** callers supply unsafe IDs/names or existing/symlink destinations, or metadata supplies foreign/non-attachment/encoded/query URLs or redirects
- **THEN** the operation fails without overwriting outside data or sending credentials to the foreign controlled server
- **Implementation:** [`download`](../../jira-rest-mcp/src/download.rs), [`Jira::attachment`](../../jira-rest-mcp/src/rest/mod.rs)
- **Tests:** [`attachment_mode_safety`](../../jira-rest-mcp/tests/integration/e2e.rs)

#### Scenario: (JIRA-002-c) Partial downloads are cleaned up
- **WHEN** an unknown-length download overflows, truncates or exceeds the deadline
- **THEN** failure leaves no partial destination file
- **Implementation:** [`Pending`](../../jira-rest-mcp/src/download.rs), [`Server::get`](../../jira-rest-mcp/src/lib.rs)
- **Tests:** [`attachment_mode_safety`](../../jira-rest-mcp/tests/integration/e2e.rs)

#### Scenario: (JIRA-002-d) Startup cwd default and explicit override
- **WHEN** Jira-configured servers launch in a temporary directory or genuine linked worktree whose `.git` entry is a file, with omitted or explicit download roots, and download attachments including HTML
- **THEN** omitted roots save beneath only the canonical server startup cwd, explicit roots override it, results report the saved absolute path and verified byte count, collisions fail without overwrite, and replacing the pinned startup path does not redirect writes
- **Implementation:** [`main`](../../jira-rest-mcp/src/main.rs), [`open_root`](../../jira-rest-mcp/src/download.rs), [`download`](../../jira-rest-mcp/src/download.rs)
- **Tests:** [`default_download_root_and_override`](../../jira-rest-mcp/tests/integration/e2e.rs)

#### Scenario: (JIRA-002-e) Destination replacement during streaming
- **WHEN** another filesystem actor replaces a created download basename with a different file or symlink while a response completes, truncates or times out
- **THEN** no misleading success path is returned and ownership-aware cleanup leaves known replacement data untouched
- **Implementation:** [`Pending::destination_matches`](../../jira-rest-mcp/src/download.rs), [`Pending::drop`](../../jira-rest-mcp/src/download.rs)
- **Tests:** [`destination_replacement_during_streaming`](../../jira-rest-mcp/tests/integration/e2e.rs)

### Requirement: JIRA-003 Progressive catalog

In direct mode the server SHALL expose exactly two MCP tools: `jira_command`, forwarding literal
CLI arguments to native `get`, `catalog` and the separately startup-gated
`assign-self` command, and `jira_jql_watch`, a typed object-schema control for
read-only JQL watches. There SHALL be no inspection or ACLI tool. Codemode SHALL
expose dynamically generated per-endpoint GET tools from the configured source
(using deterministic path-derived names whenever an OpenAPI `operationId` is
missing, generic, numeric-suffixed, or duplicated across exposed GET routes, and
projecting native scalar parameter schemas including bounds and defaults),
`jira_download_attachment` and `jira_jql_watch`, plus `jira_assign_self` only with
`--write`; `jira_command`, `jira_catalog` and `jira_get` SHALL be unknown tools.
Without a source there are no endpoint tools. The catalog SHALL use a required
administrator-configured OpenAPI 3.x JSON document for endpoint metadata and GET
authorization, not live account permissions. Its bounded nonempty `info.version`
SHALL be reported as document metadata only, not a live-version or compatibility
claim. No arguments SHALL return a compact overview including categories,
authentication/site restrictions, examples, pagination and download syntax.
Search/category queries SHALL return bounded paginated summaries; exact endpoint
templates SHALL return parameters, usage examples and pagination guidance,
preserving upstream descriptions and experimental/deprecated flags. Known
upstream inconsistencies and unsupported caller/experimental headers SHALL be
identified rather than silently correcting the source or promising availability.
Catalog details SHALL distinguish documented GETs from callable reads and
explain policy-blocked endpoints without removing their source documentation.
Catalog-only mode SHALL need no Jira site or token and SHALL NOT contact Jira,
but it SHALL use the configured documentation source. Invalid combinations/limits
SHALL fail.
Exact search/comment/JQL-discovery/identity/serverInfo endpoints SHALL provide
concise authored guidance distinguishing configured source-version metadata from live discovery,
REST parameters from JQL, standard from extension capabilities, encoding,
endpoint-specific sorting, explicit pagination and query/completeness
limits. The latest-comment workflow SHALL use original authors and matching
created timestamps, never issue updated ordering as comment chronology.
CLI/catalog guidance and the catalog overview SHALL direct agents to minimal
issue GET/search field selection before requests. Exact issue/search guidance
SHALL distinguish fields from expand, all-fields versus navigable defaults,
bounded pages and counts/completeness, with question-specific projections and
progressive retrieval. Custom-field discovery SHALL recommend narrow resolution
and reuse rather than organization-specific IDs. This guidance SHALL NOT inject
projections or change caller defaults.

#### Scenario: (JIRA-003-a) Catalog overview
- **WHEN** a catalog-only client discovers tools and requests an overview with a configured OpenAPI source
- **THEN** one lean command adapter and a complete scoped catalog overview are available without Jira credentials or Jira requests, with minimal fields/expand/pagination guidance visible before GET
- **Implementation:** [`respond`](../../jira-rest-mcp/src/catalog.rs), [`main`](../../jira-rest-mcp/src/main.rs)
- **Tests:** [`catalog_progressive_disclosure`](../../jira-rest-mcp/tests/integration/e2e.rs)

#### Scenario: (JIRA-003-b) Search and exact endpoint details
- **WHEN** a client searches summaries, follows pagination, requests an exact endpoint template, or discovers and calls codemode tools from the pinned source snapshot
- **THEN** it receives documented GET templates with bounded matching pages, denylist callability/block status, source parameters/descriptions/flags, safe examples and explicit warnings; unknown/no-GET templates and invalid modes/limits fail explicitly. Codemode exposes callable endpoint tools and gated special tools, rejects removed generic tools as unknown and applies the same safety policy
- **Implementation:** [`respond`](../../jira-rest-mcp/src/catalog.rs), [`Wrapper`](../../jira-rest-mcp/src/lib.rs)
- **Tests:** [`catalog_progressive_disclosure`](../../jira-rest-mcp/tests/integration/e2e.rs), [`semantic_tool_mode_and_policies`](../../jira-rest-mcp/tests/integration/e2e.rs)

#### Scenario: (JIRA-003-c) Endpoint specific query and inspection guidance
- **WHEN** clients request exact issue, search, custom-field, comment, serverInfo, JQL autocomplete/suggestion or user-search catalog paths
- **THEN** authored guidance separates configured document-version metadata from live serverInfo discovery and explains minimal field selection and differing defaults, progressive retrieval, counts/completeness, the distinct JQL/REST parameter and sorting syntax, function-discovery uncertainty, latest-comment chronology workflow, GET-only limitations and sanitized diagnostics without Jira traffic; supported projection examples reach HTTP unchanged when executed
- **Implementation:** [`respond`](../../jira-rest-mcp/src/catalog.rs), [`guidance.json`](../../jira-rest-mcp/catalog/guidance.json)
- **Tests:** [`query_guidance_and_encoding`](../../jira-rest-mcp/tests/integration/e2e.rs)

### Requirement: JIRA-004 Startup and transport

The server SHALL support default MCP stdio and unauthenticated loopback-only
Streamable HTTP at `/mcp`, using shared HTTP session lifecycle. Public binds,
invalid site/token configuration SHALL fail before serving. `--write` SHALL
default off, require both `--jira-site` and environment `JIRA_API_TOKEN`, and
enable only the JIRA-007 self-assignment command; it SHALL NOT gate read-only JQL
watches. REST GET, downloads and JQL watches require a configured site and token.
The daemon-only `--jql-poll-seconds` SHALL default to 60 and accept 1 through 3600
seconds; its value SHALL be pinned at startup and SHALL NOT be changeable per
watch request. Supported downloads resolve and pin the effective root at startup
(server cwd by default, explicit override). Invalid roots SHALL fail startup with
clear errors. Catalog-only mode SHALL NOT open a download root. A configured
OpenAPI source SHALL be fetched and validated once at daemon startup; the source
is optional for schema-free command and JQL-watch use, while GET and catalog requests
without it SHALL fail clearly. Clients share the configured account, optional
write permission and root; loopback is not authentication.

#### Scenario: (JIRA-004-a) Invalid startup fails closed
- **WHEN** startup receives public IPv4/IPv6 binds, unsafe Jira origins, missing/invalid tokens, invalid roots, a root without site, or --write without its required site/token
- **THEN** startup fails without revealing the token
- **Implementation:** [`main`](../../jira-rest-mcp/src/main.rs), [`Jira::new`](../../jira-rest-mcp/src/rest/mod.rs)
- **Tests:** [`startup_rejections`](../../jira-rest-mcp/tests/integration/e2e.rs)

#### Scenario: (JIRA-004-b) HTTP clients use the two tool surface
- **WHEN** two clients connect to loopback `/mcp`
- **THEN** both can use the single command adapter through independent sessions with complete CLI responses and no inspection tools
- **Implementation:** [`main`](../../jira-rest-mcp/src/main.rs)
- **Tests:** [`http_complete_results`](../../jira-rest-mcp/tests/integration/e2e.rs)

### Requirement: JIRA-005 Complete response output

GET, catalog and download metadata SHALL return complete redacted values in native
CLI stdout as readable YAML text with indented fields, lists and literal multiline
values, without JSON or an encoded payload string. In direct mode MCP SHALL execute the trusted
companion and report real process status and labeled stdout/stderr; codemode follows CMD-017. Structured
response/data assertions refer to the unchanged payload inside stdout. GET retains its `data` field;
catalog and download metadata retain their own payload fields. Genuine string
values SHALL remain unchanged apart from required redaction and reversible scalar quoting.
Errors SHALL return complete sanitized diagnostics subject to defensive parsing
bounds. There SHALL be no retrieval handles, completed-output storage, paging
or search wrapper. Remote pagination remains explicit and is not output loss.
The shared 16 MiB application-result ceiling includes escaping, indentation and metadata;
overflow returns an explicit incomplete error with a redacted tail.

#### Scenario: (JIRA-005-a) Complete JSON without refetching
- **WHEN** a requested page contains many rows or long Unicode/whitespace-heavy values
- **THEN** its complete redacted data is returned from one remote request without inspection tools
- **Implementation:** [`Server`](../../jira-rest-mcp/src/lib.rs), [`serialize_cli_structured`](../../cmd-mcp/src/output.rs)
- **Tests:** [`complete_response_output`](../../jira-rest-mcp/tests/integration/e2e.rs)

#### Scenario: (JIRA-005-b) Overflow returns a redacted tail
- **WHEN** a successful remote body exceeds 16 MiB and then reaches EOF, disconnects or stalls until its deadline
- **THEN** the result explicitly reports incompleteness and the actual failure cause, and includes the redacted tail within the serialized ceiling without another remote request
- **Implementation:** [`Jira::value`](../../jira-rest-mcp/src/rest/mod.rs), [`serialize_structured`](../../cmd-mcp/src/output.rs)
- **Tests:** [`response_limits_and_guidance`](../../jira-rest-mcp/tests/integration/e2e.rs) (the >16 MiB overflow case exercises EOF through the production CLI; interrupted-overflow variants are not exercised)

#### Scenario: (JIRA-005-c) Direct readable structured text
- **WHEN** a client invokes GET, catalog or attachment download successfully
- **THEN** the complete result uses readable YAML fields and lists rather than JSON or a JSON string inside `output`, preserving string content and redaction
- **Implementation:** [`Server`](../../jira-rest-mcp/src/lib.rs), [`serialize_cli_structured`](../../cmd-mcp/src/output.rs)
- **Tests:** [`complete_response_output`](../../jira-rest-mcp/tests/integration/e2e.rs), [`catalog_progressive_disclosure`](../../jira-rest-mcp/tests/integration/e2e.rs), [`attachment_mode_safety`](../../jira-rest-mcp/tests/integration/e2e.rs)

### Requirement: JIRA-006 CLI frontends

The package SHALL ship `jira-cli` beside `jira-rest-mcp`, exposing offline top-level/command help, a progressive catalog and GET requiring `--openapi-url`, attachment downloads and the startup-gated `assign-self ISSUE` command; downloads and assignment SHALL NOT require or load an OpenAPI source. In direct mode MCP SHALL expose one lean `jira_command` args-only wrapper invoking its trusted companion with real process streams/status and immutable startup configuration, including the write gate and an optional pinned OpenAPI snapshot supplied only to schema-consuming commands; codemode follows CMD-017. It SHALL separately expose the daemon-only, object-schema `jira_jql_watch` tool in both modes; native CLI arguments SHALL NOT add watch controls. The pinned download-directory capability SHALL transfer to subprocesses without reopening its pathname. Cancellation SHALL request bounded cooperative cleanup before forced termination; owned partial cleanup SHALL preserve known replacements.

#### Scenario: (JIRA-006-a) CLI and MCP command interfaces
- **WHEN** clients use native top-level/command help without a source URL, then use a configured catalog or the MCP command adapter
- **THEN** help works offline, normal catalog execution uses the required document source, native/MCP payloads agree, malformed/oversized/NUL arguments and startup overrides fail without writes, and a companion absent from both startup `PATH` and beside the MCP binary fails startup
- **Implementation:** [`Config`](../../jira-rest-mcp/src/lib.rs), [`CliWrapper`](../../cmd-mcp/src/cli_wrapper.rs)
- **Tests:** [`cli_first_contract`](../../jira-rest-mcp/tests/integration/cli.rs)

#### Scenario: (JIRA-006-b) Cancel writer CLI safely
- **WHEN** clients cancel actual MCP requests after a native download creates a partial destination, including when its basename is replaced
- **THEN** the connection closes promptly, owned partials are removed, known replacements remain untouched, and subsequent downloads succeed
- **Implementation:** [`cancellable_cli`](../../cmd-mcp/src/cli_cancel.rs), [`Pending`](../../jira-rest-mcp/src/download.rs)
- **Tests:** [`cancel_active_cli_download_safely`](../../jira-rest-mcp/tests/integration/e2e.rs)

### Requirement: JIRA-007 Startup-gated self-assignment

The native CLI SHALL expose only the fixed `assign-self ISSUE` mutation; it SHALL
not expose generic methods, caller-supplied bodies/headers or arbitrary write
routes. Assignment SHALL be disabled by default and SHALL require startup
`--write`, `--jira-site` and environment `JIRA_API_TOKEN`. The MCP server SHALL
forward and pin `--write`, rejecting per-call attempts to set or replace it.
Before any network request, `ISSUE` SHALL be validated as one bounded ASCII Jira
issue key or positive numeric issue ID; URLs, path separators, percent escapes,
query/fragment syntax, controls and dot segments SHALL be rejected.

The identity preflight SHALL use only Bearer-authenticated GET
`/rest/api/2/myself` against the configured Jira Server/Data Center origin, with
`X-ExperimentalApi: true` scoped internally to that GET only. Its JSON profile
body SHALL be limited to 64 KiB. Assignment SHALL fail closed unless the response
is an object with `active: true`, absent or boolean-false `deleted`, and a
nonempty `name` of at most 255 UTF-8 bytes with no controls, whitespace-only
content or `-1`/`anonymous` sentinel. The exact `name` SHALL be preserved; `key`
and `accountId` SHALL NOT be fallback identities, and the profile/username SHALL
not appear in successful output.

After identity validation, the only write SHALL be PUT
`/rest/api/2/issue/{ISSUE}/assignee` with exactly the top-level JSON field
`name` set to that username. The Jira `-1` automatic/default assignee SHALL never
be used. Only HTTP 204 SHALL report that Jira accepted the request; this SHALL
not imply the final issue state was independently verified. Existing HTTPS
origin, Bearer authentication, TLS validation, no-proxy and no-redirect controls
SHALL remain in effect. Selected Jira diagnostics SHALL use the bounded sanitized
error policy and suppress the issue and resolved username. One overall deadline
SHALL cover identity lookup and PUT with no automatic retries, including
protocol-level retries. A current-user failure or cancellation before the PUT
starts SHALL state that no PUT was attempted; cancellation, timeout or transport
failure after PUT starts SHALL state that the outcome is uncertain and may have
succeeded. Cancellation SHALL NOT claim to undo a submitted PUT, and the user
SHALL be told to inspect the issue before retrying. A server error or non-204
success response after the PUT SHALL also avoid claiming rejection or acceptance
and report an uncertain outcome.

#### Scenario: (JIRA-007-a) Startup write gate requires site and cannot be overridden
- **WHEN** a caller requests assignment without startup `--write`, startup supplies `--write` without site credentials, or an MCP request attempts `--write`/equals-form overrides
- **THEN** the request/startup fails without Jira traffic unless the server was started with the required site, token and pinned write permission
- **Implementation:** [`Config`](../../jira-rest-mcp/src/lib.rs), [`CliWrapper`](../../cmd-mcp/src/cli_wrapper.rs)
- **Tests:** [`self_assignment_write_gate_and_pinned_flag`](../../jira-rest-mcp/tests/integration/e2e.rs)

#### Scenario: (JIRA-007-b) Issue identifiers are validated before network
- **WHEN** `assign-self` receives a URL, path/query/fragment escape, control, dot segment, zero/negative ID, malformed key or oversized identifier
- **THEN** it returns an error before either the identity GET or assignment PUT
- **Implementation:** [`validate_issue`](../../jira-rest-mcp/src/rest/mod.rs)
- **Tests:** [`self_assignment_rejects_unsafe_issue_inputs`](../../jira-rest-mcp/tests/integration/e2e.rs)

#### Scenario: (JIRA-007-c) Current-user profile must provide an active username
- **WHEN** `/myself` is missing, inactive, deleted, malformed, oversized, uses a sentinel or has no usable `name`
- **THEN** assignment stops after the bounded scoped identity GET without profile disclosure or fallback to `key`/`accountId`
- **Implementation:** [`Jira::current_username`](../../jira-rest-mcp/src/rest/mod.rs)
- **Tests:** [`self_assignment_requires_active_exact_identity`](../../jira-rest-mcp/tests/integration/e2e.rs)

#### Scenario: (JIRA-007-d) Assignment uses the exact self identity
- **WHEN** a valid key or positive numeric ID is assigned and Jira returns HTTP 204
- **THEN** the wire is exactly GET `/myself` then PUT `/issue/{ISSUE}/assignee` with the exact profile `name`, and output reports acceptance without a final issue read or profile disclosure
- **Implementation:** [`Jira::assign_self`](../../jira-rest-mcp/src/rest/mod.rs), [`Server::assign_self`](../../jira-rest-mcp/src/lib.rs)
- **Tests:** [`self_assignment_uses_fixed_wire_contract`](../../jira-rest-mcp/tests/integration/e2e.rs)

#### Scenario: (JIRA-007-e) Assignment errors are bounded and redacted
- **WHEN** Jira returns HTTP 400, 401, 404, a redirect, a server error or a non-204 success response
- **THEN** only sanitized diagnostics are returned, known issue/username/token values and unrelated body fields are suppressed, redirect targets are not contacted, and server/non-204 success responses report uncertainty
- **Implementation:** [`Jira::validation_error`](../../jira-rest-mcp/src/rest/mod.rs), [`Jira::put_assignee`](../../jira-rest-mcp/src/rest/mod.rs)
- **Tests:** [`self_assignment_sanitizes_remote_failures`](../../jira-rest-mcp/tests/integration/e2e.rs)

#### Scenario: (JIRA-007-f) Write deadlines distinguish prewrite and uncertain outcomes
- **WHEN** the current-user lookup stalls or the assignment PUT stalls after starting
- **THEN** the first case states no PUT was attempted, while the second states the outcome is uncertain and may have succeeded, with no retry
- **Implementation:** [`Server::assign_self`](../../jira-rest-mcp/src/lib.rs), [`Jira::put_assignee`](../../jira-rest-mcp/src/rest/mod.rs)
- **Tests:** [`self_assignment_deadlines_are_stage_aware`](../../jira-rest-mcp/tests/integration/e2e.rs)

#### Scenario: (JIRA-007-g) Cancellation and transport interruption preserve assignment uncertainty
- **WHEN** a caller cancels while the current-user lookup is pending, cancels after Jira receives the assignment PUT, or the PUT transport is interrupted after Jira receives it
- **THEN** prewrite cancellation reports no PUT, while postwrite cancellation or interruption closes the active request without replay and captured CLI diagnostics warn that the assignment may have succeeded and the issue must be inspected before retrying
- **Implementation:** [`Server::assign_self`](../../jira-rest-mcp/src/lib.rs), [`Jira::put_assignee`](../../jira-rest-mcp/src/rest/mod.rs)
- **Tests:** [`self_assignment_mcp_cancellation_closes_submitted_put`](../../jira-rest-mcp/tests/integration/e2e.rs), [`self_assignment_cli_cancellation_reports_stage`](../../jira-rest-mcp/tests/integration/e2e.rs), [`self_assignment_transport_interruption_is_not_replayed`](../../jira-rest-mcp/tests/integration/e2e.rs)

### Requirement: JIRA-008 JQL watches and MCP Events

The daemon SHALL advertise `jira_jql_watch` in `tools/list` as a flat object
schema without root `oneOf`, `anyOf` or `allOf`, closed to unknown properties.
It SHALL require `action`, enumerate `create`, `replace`, `status` and `cancel`,
and describe the per-action requirements for the optional-at-discovery `jql` and
`watch_id` properties, including their applicable length bounds.

At runtime the daemon SHALL accept exactly four closed action shapes:
`create` with `jql`, `replace` with `watch_id` and `jql`, and `status` or `cancel`
with `watch_id`. Unknown, missing or additional fields SHALL fail closed. JQL
SHALL be nonblank, at most 8192 UTF-8 bytes and contain no control characters;
watch IDs SHALL be canonical UUIDs. Each create SHALL establish an independent
watch and return a fresh UUID even when another watch uses identical JQL.

Create and replace SHALL complete a full bounded initial search before returning
the compact current matches (`id`, `key`, `summary`) and status/discovery metadata.
That complete set SHALL be the new watch's baseline and SHALL NOT generate events.
Replace SHALL leave the selected old watch active if its new scan fails; on success
it SHALL create a fresh watch ID and baseline, mark the old watch `replaced`, and
terminate its active stream. Status and control results SHALL expose only
`watch_id`, `state`, `created_at`, `poll_interval_seconds`, `events_stream_active`,
`seen_issue_ids`, `pending_events`, `backpressure` and the safe
`last_poll_error`, together with `event` and `event_args` discovery metadata.
Create and replace results SHALL also include `matches`; successful replacement
SHALL include `replaced_watch_id`. Raw JQL SHALL NOT be returned in status, errors
or event metadata.

All watch searches SHALL use the same startup-pinned HTTPS origin, Bearer token,
TLS CA and request deadline as the existing Jira client, with no proxy, redirect
or caller-selected headers. The complete initial/replacement scan and each poll
SHALL be bounded by the pinned `--timeout-seconds` deadline. Searches SHALL use
only GET `/rest/api/2/search`, with `fields=summary`, `maxResults=100`, and
`startAt` equal to the number of issues actually received so far. JQL SHALL be
encoded as query data. Each page SHALL be at most 1 MiB; a scan SHALL use at most
1024 pages and 16384 issues, and its serialized snapshot SHALL be at most 48 MiB.
Issue IDs SHALL be positive numeric strings of at most 64 bytes; keys SHALL be at
most 255 bytes and summaries at most 1024 bytes; keys and summaries SHALL contain no control
characters. Malformed, repeated, non-advancing or inconsistent pages, invalid
records, and any exceeded bound SHALL fail the whole scan rather than return a
partial snapshot or commit partial poll results. Jira pagination SHALL NOT be
represented as a transactional snapshot, and periodic membership sampling cannot
guarantee observing matches that begin and end between polls.

Polling SHALL emit one `jira.issue.matched` event for each newly matching issue ID
per watch lifetime. Identical queries and issue IDs in different watches SHALL
remain independent. Changes to an already-seen issue, removal from the result,
or later re-entry of the same ID SHALL NOT emit another event. Each watch SHALL
retain at most 16384 seen issue IDs and 256 pending events. After a complete scan,
only the prefix that fits the pending-event bound SHALL be queued; additional
matches SHALL remain unseen for later polls and status SHALL report backpressure.
If the seen-ID bound is exhausted, a watch requires replacement or recreation to
reset its lifetime; it SHALL NOT silently evict seen IDs or redeliver them.
Failed polls SHALL expose only a generic private `last_poll_error`, SHALL NOT
update the seen set or publish partial matches, and SHALL retry on a later poll.
A response redaction collision SHALL fail the whole scan. Initial/replacement
scan failures SHALL return no partial matches and SHALL NOT create or replace a
watch. Poll failures SHALL leave seen/pending state unchanged and retry. Collided
keys and values SHALL NOT be returned or persisted in watch state or public diagnostics.

At most 32 watch records, active or terminal, SHALL be retained. Capacity SHALL
be recovered only by evicting terminal records; at capacity, a create SHALL fail
when no terminal slot is available. A successful replacement at capacity MAY reuse its
selected watch's slot after its new scan succeeds, so the old terminal metadata
is not guaranteed to remain available. Cancel and successful replace SHALL clear
the old watch's query, seen IDs and pending events. Cancelled or replaced records
may remain queryable until evicted. Watch state and pending events SHALL remain
in process memory only, shared across HTTP sessions. Losing an HTTP response
connection, cancelling an Events request, or terminating a session SHALL NOT
cancel the process-owned poller or clear pending events; watch cancellation,
successful replacement, daemon shutdown or process restart ends the watch.

The server SHALL advertise the `io.modelcontextprotocol/events` extension, and
standard `server/discover` SHALL return its complete capability record. It SHALL
accept Events methods only from an opted-in client using protocol version
`2026-07-28`, a nonempty client name/version and the Events client capability.
`events/list` SHALL return one complete push descriptor named
`jira.issue.matched`, with a closed UUID `watch_id` input schema and a closed
payload schema containing `watch_id`, a nested `issue` object (`id`, `key`,
`summary`) and `matched_at`. Create, replace, status and cancel results SHALL provide the
event name and `{ "watch_id": "..." }` arguments needed to subscribe.

An Events stream SHALL accept only the listed event and its watch ID; non-null
cursors SHALL fail as unsupported replay. A watch SHALL permit only one active
Events lease at a time. The stream SHALL send its active notification before
events and heartbeats, correlate notifications and its complete terminal result
to the stream request ID, and use null cursors. Heartbeats SHALL default to
15000 ms and clamp requested values to 1000–60000 ms. Each event's `data` SHALL
contain `{ "watch_id": "...", "issue": { "id": "...", "key": "...",
"summary": "..." }, "matched_at": "..." }`. A pending event SHALL remain
queued until its notification send is accepted by the transport; this is not a
client acknowledgement. Event notifications SHALL contain a nonempty `eventId`,
an outer timestamp equal to `matched_at`, and subscription correlation metadata.
Each Events stream SHALL use its own request peer and correlation ID, including
named HTTP POST/SSE delivery on the originating `events/stream` response; a
shared session GET/SSE notification path SHALL NOT be used. For stdio, an
explicit `notifications/cancelled` for the stream request SHALL release only its
Events lease. For modern HTTP POST/SSE, disconnecting the originating response
SHALL release only that request's lease; a separate `notifications/cancelled`
POST or HTTP DELETE of an initialized session SHALL NOT terminate the
per-request stream. Neither response-body loss nor request/session termination
SHALL cancel the process-owned watch or clear pending events. Replacement and
daemon shutdown SHALL also terminate active streams, but delivery SHALL remain
best-effort with no durable cursor replay or exactly-once client receipt
guarantee. Jira issue content is untrusted data.

#### Scenario: (JIRA-008-a) Request validation and fixed targeting
- **WHEN** a caller lists tools, supplies an unknown action, missing or extra watch field, creates without startup Jira configuration, creates a valid quoted-JQL watch, or its initial search response has colliding redacted keys
- **THEN** discovery returns the compatible flat schema with action guidance and bounds; malformed controls and unconfigured creation fail without a Jira search, a valid watch uses the startup-authenticated fixed origin and summary projection and returns a token-redacted summary, and a collision aborts creation without partial matches or sensitive diagnostics
- **Implementation:** [`WatchAction`](../../jira-rest-mcp/src/jql_watch/api.rs), [`Jira::jql_search_page`](../../jira-rest-mcp/src/rest/jql.rs), [`Wrapper`](../../jira-rest-mcp/src/lib.rs)
- **Tests:** [`request_validation_and_fixed_targeting`](../../jira-rest-mcp/tests/integration/e2e_jql_watch.rs), [`redaction_collisions_fail_scans_and_retry_without_partial_commit`](../../jira-rest-mcp/tests/integration/e2e_jql_watch.rs)

#### Scenario: (JIRA-008-b) Initial paginated snapshot and independent watches
- **WHEN** callers create identical watches over a 105-issue result spanning pages at `startAt=0` and `startAt=100`
- **THEN** each successful create returns a fresh UUID and the exact complete 105-record `id`/`key`/`summary` match set as an independent no-event baseline
- **Implementation:** [`scan`](../../jira-rest-mcp/src/jql_watch/scan.rs), [`JqlWatchRegistry::create`](../../jira-rest-mcp/src/jql_watch/registry.rs)
- **Tests:** [`paginated_baselines_new_matches_and_lifetime_deduplication`](../../jira-rest-mcp/tests/integration/e2e_jql_watch.rs)

#### Scenario: (JIRA-008-c) New matches and lifetime deduplication
- **WHEN** an issue ID first enters one or more watch results, is edited, leaves the result and later re-enters
- **THEN** one correlated event is emitted for the new ID in each matching watch, while edits, removals and re-entry do not emit another event for that watch
- **Implementation:** [`WatchEntry`](../../jira-rest-mcp/src/jql_watch/entry.rs), [`poll_watch`](../../jira-rest-mcp/src/jql_watch/poll.rs)
- **Tests:** [`paginated_baselines_new_matches_and_lifetime_deduplication`](../../jira-rest-mcp/tests/integration/e2e_jql_watch.rs)

#### Scenario: (JIRA-008-d) Failed scans retry without losing matches
- **WHEN** a later poll page is malformed or redaction would collide response object keys after an earlier page contains a new issue
- **THEN** the failed scan exposes only a generic private error without committing partial matches or sensitive response content, and a later complete retry publishes the missed issue
- **Implementation:** [`scan`](../../jira-rest-mcp/src/jql_watch/scan.rs), [`WatchEntry::record_scan`](../../jira-rest-mcp/src/jql_watch/entry.rs)
- **Tests:** [`failed_poll_retries_without_partial_commit`](../../jira-rest-mcp/tests/integration/e2e_jql_watch.rs), [`redaction_collisions_fail_scans_and_retry_without_partial_commit`](../../jira-rest-mcp/tests/integration/e2e_jql_watch.rs)

#### Scenario: (JIRA-008-e) Events catalog and correlated delivery
- **WHEN** an opted-in client discovers the server, lists `jira.issue.matched` and streams after a watch gains a new issue
- **THEN** discovery advertises the Events extension, the single push descriptor requires UUID `watch_id`, and its payload schema requires `watch_id`, nested `issue` fields `id`/`key`/`summary`, and `matched_at`; new-match notifications carry the complete nested issue payload and subscription correlation
- **Implementation:** [`event_catalog`](../../jira-rest-mcp/src/jql_watch/events.rs), [`stream`](../../watch-support/src/stream.rs)
- **Tests:** [`paginated_baselines_new_matches_and_lifetime_deduplication`](../../jira-rest-mcp/tests/integration/e2e_jql_watch.rs)

#### Scenario: (JIRA-008-f) Stream disconnect and process-owned lifecycle
- **WHEN** a client cancels an stdio Events request, sends a separate HTTP `notifications/cancelled` or deletes its initialized session while an Events POST/SSE response remains open, disconnects that response, reconnects from another session, or the daemon shuts down with a stream active
- **THEN** stdio cancellation releases only its Events lease and leaves the process-owned watch active; separate HTTP cancellation and session deletion leave the originating stream active; disconnecting that response releases only its lease; the watch remains visible and polling while disconnected, queued events can be delivered after reacquisition through the originating `events/stream` POST/SSE response, and shutdown stops further polls
- **Implementation:** [`JqlWatchRegistry`](../../jira-rest-mcp/src/jql_watch/registry.rs), [`shutdown_on_exit`](../../jira-rest-mcp/src/transport.rs)
- **Tests:** [`http_sessions_preserve_watches_and_shutdown_cleanly`](../../jira-rest-mcp/tests/integration/e2e_jql_watch.rs), [`replacement_cancellation_and_fresh_baselines`](../../jira-rest-mcp/tests/integration/e2e_jql_watch.rs)

#### Scenario: (JIRA-008-g) Replacement cancellation and fresh baselines
- **WHEN** a caller attempts a failed or successful replacement, cancels a watch, or creates a new generation
- **THEN** failure leaves the old watch active, success returns a fresh ID and baseline while terminating the old stream, cancellation clears the selected watch state without affecting a sibling, and a recreated watch treats its current matches as baseline
- **Implementation:** [`JqlWatchRegistry::replace`](../../jira-rest-mcp/src/jql_watch/registry.rs), [`WatchEntry`](../../jira-rest-mcp/src/jql_watch/entry.rs)
- **Tests:** [`replacement_cancellation_and_fresh_baselines`](../../jira-rest-mcp/tests/integration/e2e_jql_watch.rs)

#### Scenario: (JIRA-008-h) Lifetime seen-ID exhaustion preserves deduplication
- **WHEN** a watch starts with 16,384 seen issue IDs and later complete scans encounter unseen IDs alongside previously seen IDs
- **THEN** the lifetime seen set remains at its limit with backpressure and no eviction or redelivery, while replacement establishes a fresh baseline that can deliver subsequent new matches
- **Implementation:** [`WatchEntry::record_scan`](../../jira-rest-mcp/src/jql_watch/entry.rs), [`JqlWatchRegistry::replace`](../../jira-rest-mcp/src/jql_watch/registry.rs)
- **Tests:** none

### Requirement: JIRA-009 Runtime OpenAPI source

The administrator's `--openapi-url` SHALL be optional globally, with no default
source. Native top-level and command help SHALL work without the URL, credentials
or network access and SHALL NOT fetch or parse a document. Native `catalog` SHALL
require a source, as SHALL path-mode `get`; attachment download and `assign-self` SHALL never load, parse or fetch
one, even when a URL or internal snapshot path is supplied. Native `check-config`
SHALL validate a configured document and otherwise perform the existing
configuration checks only. The MCP parent SHALL fetch and validate a configured
source once before serving, then retain the bounded bytes in a private temporary
snapshot for the full wrapper/session lifetime. With no source it SHALL still
serve schema-free command and JQL-watch features, and catalog and path GET requests SHALL fail
clearly for lack of a source. The source URL SHALL NOT be passed in child
arguments or returned in catalog data, diagnostics or command output. The hidden
`--openapi-snapshot` companion option SHALL read only the local snapshot;
`jira-rest-mcp` SHALL reject that internal option, and MCP requests SHALL NOT
override either the URL or snapshot path. Configured-source `get`, `catalog` and
`check-config` children SHALL receive and parse the pinned snapshot without
refetching the URL. Schema-free commands, help and invalid requests SHALL NOT
receive the snapshot flag/path. Changes at the remote URL SHALL take effect only
after a new daemon starts.

The OpenAPI downloader SHALL use a separate unauthenticated client without Jira
tokens, cookies, proxies, redirects or automatic retries. HTTPS SHALL retain
normal certificate and hostname verification; plain HTTP SHALL be accepted only
for numeric loopback addresses or `localhost`. URL userinfo and fragments SHALL
be rejected; query parameters MAY be used for retrieval but SHALL NOT be echoed.
The configured `--timeout-seconds` SHALL bound connection and body retrieval.
`Content-Length` SHALL be checked before reading when present, and streamed source
bytes SHALL be limited to 8 MiB. HTTP failures, deadlines, truncation, invalid
JSON, unsupported OpenAPI versions, missing/invalid `info.version`, malformed
path structures, unresolved or nonlocal/recursive parameter references and
unusable documents SHALL fail normally without exposing source URLs, query text,
bodies or raw underlying errors.

Accepted documents SHALL be OpenAPI 3.x JSON with an object-valued `paths` map and
a bounded nonempty version string. Parameter references SHALL resolve at most one
level to a local object; the client SHALL NOT fetch remote references. Duplicate
normalized paths, excessive parameter counts/names, and an aggregate serialized
expanded-metadata projection exceeding 8 MiB SHALL fail before the catalog makes
owned copies of source parameter objects. Source parameters SHALL remain borrowed
until that aggregate bound is checked.

The document SHALL supply GET routes and permitted query names under `/rest/`,
subject to path safety checks, the known mutating-GET and mutation-verb denylist,
and more-specific non-GET route precedence. OpenAPI `servers`, defaults and
documentation-version changes SHALL NOT select/replace the Jira origin, weaken
`updateHistory`/`flush` safeguards or enable assignment. Generated query examples
SHALL use documented parameters, with the two side-effect options set to false.
The displayed `info.version` SHALL be source metadata, not live server discovery
or a supported-API promise. Administrators must choose a trustworthy source.

#### Scenario: (JIRA-009-a) Help and required OpenAPI URL
- **WHEN** a native CLI or daemon requests top-level/command help without a source URL, or a native CLI requests catalog without `--openapi-url`
- **THEN** help succeeds without fetching a document, while catalog fails clearly with the required-source diagnostic and no network request
- **Implementation:** [`Config`](../../jira-rest-mcp/src/lib.rs), [`run_native`](../../jira-rest-mcp/src/startup.rs)
- **Tests:** [`cli_first_contract`](../../jira-rest-mcp/tests/integration/cli.rs)

#### Scenario: (JIRA-009-b) MCP pins one startup document snapshot
- **WHEN** an MCP daemon starts with a query-marked source URL, serves catalog/check-config/GET/JQL actions, the remote document changes, and a new daemon starts
- **THEN** each startup makes one unauthenticated fetch, catalog/check-config do not refetch the URL, the running daemon retains its original catalog metadata until restart, the restarted daemon exposes the changed document, and exact and equals-form source/snapshot overrides fail before child execution
- **Implementation:** [`run_daemon`](../../jira-rest-mcp/src/startup.rs), [`CliWrapper::with_startup_file`](../../cmd-mcp/src/cli_wrapper.rs)
- **Tests:** [`runtime_openapi_snapshot_lifecycle`](../../jira-rest-mcp/tests/integration/e2e.rs)

#### Scenario: (JIRA-009-c) OpenAPI source validation and bounds
- **WHEN** the configured URL contains credentials/fragments or returns redirects, status failures, a stalled/truncated/oversized body, malformed/deep JSON, missing fields, unsupported versions, invalid/remote/recursive references or amplified parameters
- **THEN** unsafe URLs are rejected before contact, redirects and untrusted TLS are not bypassed, each source is requested at most once without Authorization/proxy use, invalid documents fail with bounded categorical diagnostics, and URL/query/body markers are never exposed
- **Implementation:** [`download`](../../jira-rest-mcp/src/openapi.rs), [`Catalog::from_bytes`](../../jira-rest-mcp/src/catalog.rs)
- **Tests:** [`openapi_source_security_and_validation`](../../jira-rest-mcp/tests/integration/e2e.rs)

#### Scenario: (JIRA-009-d) Hostile document cannot broaden policy
- **WHEN** the source adds unknown or writer routes, extra query names, alternate servers, methods or permissive side-effect defaults
- **THEN** documented GETs and query names may be called at the fixed origin, while denylisted actions, write-only shadows, unsafe paths and enabled side-effect options fail before Jira traffic, and assignment remains disabled without startup `--write`
- **Implementation:** [`Catalog::from_bytes`](../../jira-rest-mcp/src/catalog.rs), [`authorize_get`](../../jira-rest-mcp/src/policy.rs), [`Jira::value`](../../jira-rest-mcp/src/rest/mod.rs)
- **Tests:** [`hostile_openapi_metadata_cannot_broaden_policy`](../../jira-rest-mcp/tests/integration/e2e.rs), [`dynamic_openapi_routes_and_tools`](../../jira-rest-mcp/tests/integration/e2e.rs)

#### Scenario: (JIRA-009-e) Schema-free native commands skip OpenAPI
- **WHEN** native help, GET, download, self-assignment or `check-config` runs without a source or receives an invalid source
- **THEN** help, download and assignment do not fetch, open or parse OpenAPI; source-free `check-config` remains configuration-only; GET and catalog require a source and reject invalid documents, and GET succeeds with a valid source
- **Implementation:** [`run_native`](../../jira-rest-mcp/src/startup.rs), [`load_for_cli`](../../jira-rest-mcp/src/openapi.rs)
- **Tests:** [`schema_free_native_commands_skip_openapi`](../../jira-rest-mcp/tests/integration/e2e.rs)

#### Scenario: (JIRA-009-f) Optional daemon source and conditional snapshot forwarding
- **WHEN** a daemon starts without a source or with a valid source and clients request GET, attachment download, self-assignment, JQL, catalog/check-config, help or invalid CLI arguments
- **THEN** no-source startup serves assignment/JQL features and configuration-only checks while GET and catalog report the required source; configured startup fetches once and forwards the private snapshot to GET/catalog/check-config children, never to download/assignment/help/invalid children
- **Implementation:** [`run_daemon`](../../jira-rest-mcp/src/startup.rs), [`CliWrapper::without_startup_option`](../../cmd-mcp/src/cli_wrapper.rs)
- **Tests:** [`optional_daemon_source_and_conditional_snapshot_forwarding`](../../jira-rest-mcp/tests/integration/e2e.rs)
