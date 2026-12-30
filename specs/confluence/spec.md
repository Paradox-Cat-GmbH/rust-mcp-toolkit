# confluence Specification

[← All specifications](../README.md)

## Purpose

The `confluence` capability provides allowlisted read-only Confluence Data Center REST access and offline progressive endpoint documentation through a native CLI and one thin MCP command adapter. It targets 9.2.26 using a curated subset of the public Data Center 9.0+ reference, not live API or permission discovery.

<!-- SPEC-MCP:CAPABILITY-OVERVIEW:START -->

## Capability overview

| Requirement | Scenarios |
| --- | ---: |
| [CONF-001 Read-only content access](#requirement-conf-001-read-only-content-access) | 3 |
| [CONF-002 Offline progressive catalog](#requirement-conf-002-offline-progressive-catalog) | 2 |
| [CONF-003 Complete response output](#requirement-conf-003-complete-response-output) | 4 |
| [CONF-004 Startup and transports](#requirement-conf-004-startup-and-transports) | 2 |
| [CONF-005 CLI frontends](#requirement-conf-005-cli-frontends) | 2 |

<!-- SPEC-MCP:CAPABILITY-OVERVIEW:END -->

## Requirements

### Requirement: CONF-001 Read-only content access

The CLI `get` command SHALL accept only a catalogued unencoded `/rest/api/` path and string query values (`--path`, repeated `--query KEY=VALUE`), issuing GET to a startup-configured bare HTTPS origin with Bearer authentication from `CONFLUENCE_API_TOKEN`. Supported reads SHALL include page lookup/full stored bodies, CQL search, spaces, child pages, child comments and attachment metadata. Result lists SHALL be preserved without selecting a match or automatically following pagination/attachment links. Content IDs SHALL be positive decimal `u64` values. Queries SHALL be encoded as data, and unknown routes/queries, unsafe paths/URLs, caller methods/headers/bodies/credentials, downloads and file writes SHALL fail closed. Only safe catalogued expansions SHALL be accepted; rendered bodies/macros and caller history/render options SHALL be blocked. Content-by-ID/search SHALL explicitly send `updateHistory=false`. Start SHALL be decimal 0–4294967295, limit 1–200 and version positive decimal where exposed. CQL search SHALL require nonempty CQL. The wrapper cannot control server logs/caches or plugin effects.

Redirects/proxies SHALL be disabled and certificate/hostname verification preserved, with optional trusted CA support. Successful JSON bodies and serialized application results SHALL have a 16 MiB ceiling. Invalid, stalled, truncated, non-JSON and oversized responses SHALL fail explicitly; overflow SHALL include an explicitly incomplete redacted tail. A default 300-second deadline, configurable in 1–1800 seconds, SHALL bound the operation. HTTP errors SHALL expose status only, not response bodies/headers or request URLs. Known raw token values SHALL be redacted from decoded successful JSON strings and keys before returning output; other content is not anonymized.
If token redaction would make two object keys identical, the complete response SHALL fail closed without partial `data`; the diagnostic SHALL NOT include the token, conflicting keys or their values.

#### Scenario: (CONF-001-a) Supported reads and query encoding
- **WHEN** a client requests page lookup/body, CQL search, spaces, children, comments and attachment metadata with structured query values
- **THEN** authenticated GETs reach only the configured TLS origin, preserve lookup result lists/stored content and encode query values once, with history explicitly false on content-by-ID/search
- **Implementation:** [`Confluence::value`](../../confluence-rest-mcp/src/rest.rs), [`authorize_get`](../../confluence-rest-mcp/src/catalog.rs)
- **Tests:** [`supported_reads_and_encoding`](../../confluence-rest-mcp/tests/integration/e2e.rs)

#### Scenario: (CONF-001-b) Policy rejections before network
- **WHEN** callers provide unsafe/unknown routes, nonnumeric IDs, method/header/body/credential/download overrides, unknown or history/render queries, unsafe expansions, invalid pagination/version or missing CQL
- **THEN** calls fail before any Confluence HTTP request is sent
- **Implementation:** [`GetRequest`](../../confluence-rest-mcp/src/lib.rs), [`authorize_get`](../../confluence-rest-mcp/src/catalog.rs)
- **Tests:** [`policy_rejections_before_network`](../../confluence-rest-mcp/tests/integration/e2e.rs)

#### Scenario: (CONF-001-c) Transport secrets and response bounds
- **WHEN** responses redirect, use untrusted certificates/hostnames, contain raw/escaped tokens or token-bearing keys that collide after redaction, fail with private error bodies, or are non-JSON/malformed/oversized/stalled/truncated
- **THEN** redirect targets are not contacted, TLS failures are explicit, known tokens/private error bodies are withheld, colliding-key responses fail without partial success data or sensitive diagnostics, and invalid/oversized/stalled responses fail safely
- **Implementation:** [`Confluence`](../../confluence-rest-mcp/src/rest.rs), [`Server::get`](../../confluence-rest-mcp/src/lib.rs)
- **Tests:** [`transport_secrets_and_response_bounds`](../../confluence-rest-mcp/tests/integration/e2e.rs)

### Requirement: CONF-002 Offline progressive catalog

In direct mode the server SHALL expose exactly `confluence_command`, forwarding literal CLI arguments; `catalog` and `get` SHALL be CLI commands, not separate MCP tools. Codemode is governed by CMD-017. Without a site/token, the catalog SHALL work offline and GET SHALL be disabled. Overview SHALL disclose target version, public reference provenance/limitations, categories, authentication/read-only constraints, usage and pagination/response limits. Search/category plus offset/limit SHALL return scoped summaries, and exact endpoint templates SHALL return the same route/query/expansion allowlist used for authorization, with examples and stored-body/CQL guidance. Exact path and filter modes SHALL be exclusive; invalid modes/limits SHALL fail. The catalog SHALL NOT claim patch-specific or live permission/API verification.
CLI/catalog guidance and overview SHALL recommend identifying pages through search
or metadata before fetching bodies. Endpoint-specific guidance SHALL explain
only needed supported expansions (not Jira-style fields), body-on-demand,
excerpt/full-content distinctions, bounded pagination, content reuse and
relevance-based comments/attachments/history/child traversal. Lookup/search
examples SHALL omit requested body expansions; body retrieval SHALL demonstrate
only body.storage. Guidance SHALL NOT alter query/expansion allowlists or inject
new response projections/defaults.

#### Scenario: (CONF-002-a) Offline overview and exact details
- **WHEN** a catalog-only client discovers tools and requests overview and all exact endpoint templates
- **THEN** one lean command tool routes to CLI help/catalog with complete source-labeled route/query/expansion/example guidance without credentials, distinguishing metadata identification from body retrieval, while GET is disabled
- **Implementation:** [`respond`](../../confluence-rest-mcp/src/catalog.rs), [`main`](../../confluence-rest-mcp/src/main.rs)
- **Tests:** [`offline_progressive_catalog`](../../confluence-rest-mcp/tests/integration/e2e.rs)

#### Scenario: (CONF-002-b) Filtered pagination and invalid catalog inputs
- **WHEN** clients paginate/filter summaries or supply invalid mode/limit/search/offset/path arguments
- **THEN** valid calls return bounded matching pages across the complete curated subset and invalid calls fail explicitly
- **Implementation:** [`respond`](../../confluence-rest-mcp/src/catalog.rs)
- **Tests:** [`offline_progressive_catalog`](../../confluence-rest-mcp/tests/integration/e2e.rs)

### Requirement: CONF-003 Complete response output

In direct mode and standalone CLI output, Confluence/catalog payloads SHALL return complete redacted values as readable YAML text with indented fields, lists and literal multiline values, not JSON or JSON encoded inside an `output` string; codemode follows CMD-017. GET retains its `data` field and catalog retains its own payload fields; genuine string fields remain unchanged apart from redaction and reversible scalar quoting. There are no retrieval handles, completed-output storage or inspection tools. Data shall be complete for the requested remote page; no automatic refetch or pagination occurs. The shared 16 MiB application-result ceiling includes escaping, formatting whitespace and metadata; overflow returns an explicit incomplete error containing a redacted tail. Safe errors remain explicit without exposing withheld HTTP error bodies.

Native CLI stdout SHALL carry those YAML values; in direct mode MCP SHALL present real process status and labeled stdout/stderr. The domain payload SHALL remain unchanged inside stdout, with space reserved for the shared total-response envelope rather than successful partial data. Codemode output follows CMD-017.

#### Scenario: (CONF-003-a) Complete JSON without refetching
- **WHEN** a successful Unicode JSON result contains many rows or a long stored body
- **THEN** the complete expected row array and stored-body value are returned with known secrets redacted, from one request without inspection tools
- **Implementation:** [`Server`](../../confluence-rest-mcp/src/lib.rs), [`serialize_cli_structured`](../../cmd-mcp/src/output.rs)
- **Tests:** [`complete_response_output`](../../confluence-rest-mcp/tests/integration/e2e.rs)

#### Scenario: (CONF-003-b) Overflow returns a redacted tail
- **WHEN** a successful remote body exceeds 16 MiB and then reaches EOF, disconnects or stalls until its deadline
- **THEN** the result explicitly reports incompleteness and the actual failure cause, and includes the redacted tail within the serialized ceiling without another remote request
- **Implementation:** [`Confluence::value`](../../confluence-rest-mcp/src/rest.rs), [`serialize_structured`](../../cmd-mcp/src/output.rs)
- **Tests:** [`transport_secrets_and_response_bounds`](../../confluence-rest-mcp/tests/integration/e2e.rs) (the >16 MiB overflow case exercises EOF through the production CLI; interrupted-overflow variants are not exercised)

#### Scenario: (CONF-003-c) Direct readable structured text
- **WHEN** a client successfully requests a REST result or catalog page
- **THEN** the response uses readable YAML fields and lists rather than JSON or an encoded `output` string, preserving redaction and genuine string content
- **Implementation:** [`Server`](../../confluence-rest-mcp/src/lib.rs), [`serialize_cli_structured`](../../cmd-mcp/src/output.rs)
- **Tests:** [`complete_response_output`](../../confluence-rest-mcp/tests/integration/e2e.rs), [`offline_progressive_catalog`](../../confluence-rest-mcp/tests/integration/e2e.rs)

#### Scenario: (CONF-003-d) Formatted payload overflow
- **WHEN** a remote body fits the raw-byte ceiling but its readable structured representation exceeds the application-result ceiling
- **THEN** a bounded structured error contains an explicitly incomplete redacted diagnostic tail, not partial successful `data`, without refetching
- **Implementation:** [`serialize_structured`](../../cmd-mcp/src/output.rs)
- **Tests:** none

### Requirement: CONF-004 Startup and transports

The server SHALL support default MCP stdio and loopback-only unauthenticated Streamable HTTP at `/mcp`, with independent MCP client sessions. Public binds, unsafe origins, invalid/missing tokens when a site is configured, invalid deadlines, CA without site and write options SHALL fail before serving without printing the token. Catalog-only mode SHALL require neither site nor token. HTTP clients share configured account permissions; loopback is not authentication.

#### Scenario: (CONF-004-a) Startup validation
- **WHEN** startup receives public binds, unsafe origins, missing/invalid tokens for a configured site, invalid deadlines, CA without site or a write option
- **THEN** startup fails without exposing the token
- **Implementation:** [`main`](../../confluence-rest-mcp/src/main.rs), [`Confluence::new`](../../confluence-rest-mcp/src/rest.rs)
- **Tests:** [`startup_validation`](../../confluence-rest-mcp/tests/integration/e2e.rs)

#### Scenario: (CONF-004-b) HTTP tools and private sessions
- **WHEN** clients connect to loopback `/mcp` in direct and codemode
- **THEN** direct clients receive the command adapter and complete CLI GET/catalog results in independent sessions, while codemode exposes endpoint tools with JSON results and rejects the command, generic catalog/get and unapproved operations
- **Implementation:** [`main`](../../confluence-rest-mcp/src/main.rs), [`serve_http`](../../cmd-mcp/src/lib.rs)
- **Tests:** [`http_private_sessions`](../../confluence-rest-mcp/tests/integration/e2e.rs)

### Requirement: CONF-005 CLI frontends

The package SHALL ship `confluence-cli` beside `confluence-rest-mcp`, with offline top-level/command help, progressive catalog and allowlisted GET commands. In direct mode MCP SHALL expose one lean `confluence_command` args-only wrapper invoking the trusted companion, with real process streams/status and immutable startup configuration. In codemode MCP SHALL expose dynamically generated per-endpoint GET tools with typed path and query parameter schemas (bounded integers for `id`, `start`, `limit`, and `version`, required `cql` on search, and concise parameter descriptions including allowed `expand` values), not `confluence_command`, `confluence_catalog` or `confluence_get`; their JSON results and authorization follow CMD-017. Original CA material SHALL be snapshotted for the server lifetime.

#### Scenario: (CONF-005-a) CLI and MCP command interfaces
- **WHEN** clients use native help/catalog and the MCP command adapter without credentials
- **THEN** discovery works offline, native/MCP results agree, malformed/oversized/NUL arguments and startup overrides fail without writes, and a companion absent from both startup `PATH` and beside the MCP binary fails startup
- **Implementation:** [CLI and adapter](../../confluence-rest-mcp/src/lib.rs), [Shared wrapper](../../cmd-mcp/src/cli_wrapper.rs)
- **Tests:** [CLI contract](../../confluence-rest-mcp/tests/integration/cli.rs)

#### Scenario: (CONF-005-b) Preserve startup CA snapshots
- **WHEN** a configured server's original CA file changes after startup and clients execute published catalog CLI arguments
- **THEN** the MCP adapter retains its startup TLS trust after the original CA path changes, and a direct native CLI GET preserves the exact Bearer header, redaction and complete expected structured payload
- **Implementation:** [CLI and adapter](../../confluence-rest-mcp/src/lib.rs), [CA snapshot](../../cmd-mcp/src/cli_wrapper.rs)
- **Tests:** [Native read and CA snapshot](../../confluence-rest-mcp/tests/integration/e2e.rs)
