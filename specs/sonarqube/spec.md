# sonarqube Specification

[← All specifications](../README.md)

## Purpose

The `sonarqube` capability provides metadata-verified read-only access and discovery through a native CLI and a thin MCP adapter. Compatibility with live deployments is not asserted; tests use synthetic credentials and local fixtures.

<!-- SPEC-MCP:CAPABILITY-OVERVIEW:START -->

## Capability overview

| Requirement | Scenarios |
| --- | ---: |
| [SONAR-001 Safe read access](#requirement-sonar-001-safe-read-access) | 9 |
| [SONAR-002 Catalog snapshot](#requirement-sonar-002-catalog-snapshot) | 4 |
| [SONAR-003 CLI and transports](#requirement-sonar-003-cli-and-transports) | 4 |

<!-- SPEC-MCP:CAPABILITY-OVERVIEW:END -->

## Requirements

### Requirement: SONAR-001 Safe read access

The `get` command SHALL accept canonical exact `/api/...` paths and repeated `--query KEY=VALUE` arguments. Every GET SHALL first fetch authenticated native `/api/webservices/list` from the pinned HTTPS origin and require a public service and action explicitly advertising boolean `post: false`. Mutation-like action verbs and the exact sensitive system information and log routes SHALL remain blocked regardless of metadata. Only documented public parameters SHALL be accepted and required parameters SHALL be enforced; `force`, `execute`, `commit`, `dryRun`, `dry_run`, `flush` and `include_internals` SHALL be blocked. Missing, malformed, internal or unverified metadata SHALL fail closed. Authorization SHALL use original metadata without credential redaction altering control fields, and contradictory duplicate authorization fields SHALL be rejected. No local or startup catalog snapshot SHALL authorize execution.

The issue scope SHALL be exactly one of `components` or `componentKeys`, containing one nonempty literal project key of ASCII letters, digits, dash, underscore, dot or colon. Lists and whitespace SHALL be rejected. The selected scope alias SHALL be public in live metadata. Before issue search, an authenticated same-origin `/api/components/show` GET SHALL verify that `component.key` matches exactly and `component.qualifier` equals `TRK`. The response envelope and component identity SHALL be JSON objects, not positional arrays. Failed verification SHALL prevent issue HTTP; aliases SHALL be preserved without fallback. `issueStatuses` and `statuses` SHALL be mutually exclusive. Unknown paths or queries, duplicates, arbitrary URLs, methods, headers, bodies and per-call configuration overrides SHALL fail before target HTTP.

Requests SHALL use GET over verified HTTPS against the startup bare origin, with startup `SONARQUBE_API_TOKEN` authentication, optional additional CA trust, and redirects, proxies and retries disabled. Successful complete JSON and supported UTF-8 text including XML SHALL be returned under `data`; decoded string values and keys SHALL have the token redacted and redaction collisions SHALL fail closed. HTTP failures SHALL NOT disclose upstream error bodies. A shared bounded deadline SHALL cover request and body processing, including metadata fetch, project preflight and target request under one overall deadline, and response size SHALL be bounded; incomplete or oversized responses SHALL fail rather than return partial success.

Documented public parameter names containing ASCII dots SHALL be preserved exactly in discovery and forwarded queries. This parameter-name support SHALL NOT permit dotted route segments or authorize parameters absent from live metadata.

#### Scenario: (SONAR-001-a) Authenticated encoded reads
- **WHEN** a client invokes approved reads with structured query values
- **THEN** the fixture observes each authenticated GET with exact parameter names including dotted names and correctly encoded query values, including nested routes, metadata verification and project preflight before each issue search, and the client receives complete JSON or inert XML text without the token
- **Implementation:** [`native`](../../sonarqube-rest-mcp/src/lib.rs), [`Client::get`](../../sonarqube-rest-mcp/src/rest.rs)
- **Tests:** [`authenticated_encoded_reads`](../../sonarqube-rest-mcp/tests/integration/e2e.rs)

#### Scenario: (SONAR-001-b) Unsafe requests rejected
- **WHEN** a client requests unknown routes or queries including dotted keys absent from metadata, dotted route segments, malformed keys, conflicting or duplicate parameters, or per-call overrides
- **THEN** the request fails before target HTTP; obvious unsafe inputs fail before metadata HTTP
- **Implementation:** [`authorize`](../../sonarqube-rest-mcp/src/catalog/mod.rs), [`native`](../../sonarqube-rest-mcp/src/lib.rs)
- **Tests:** [`unsafe_requests_rejected`](../../sonarqube-rest-mcp/tests/integration/e2e.rs)

#### Scenario: (SONAR-001-c) Transport failures and secrets
- **WHEN** responses echo the token in decoded keys or values, fail, redirect, or use an untrusted certificate
- **THEN** token and error bodies are withheld, redirects are not followed, and invalid or incomplete responses fail
- **Implementation:** [`Client::fetch`](../../sonarqube-rest-mcp/src/rest.rs), [`redact`](../../sonarqube-rest-mcp/src/rest.rs)
- **Tests:** [`transport_failures_and_secrets`](../../sonarqube-rest-mcp/tests/integration/e2e.rs)

#### Scenario: (SONAR-001-d) Deadline bounds a stalled body
- **WHEN** the server holds a partial response open past the configured deadline, or delays metadata and target individually less than the budget but collectively longer
- **THEN** the client returns an error before the fixture releases the response; in the combined case the target has been attempted
- **Implementation:** [`Client::fetch`](../../sonarqube-rest-mcp/src/rest.rs), [`Client::new`](../../sonarqube-rest-mcp/src/rest.rs)
- **Tests:** [`deadline_bounds_a_stalled_body`](../../sonarqube-rest-mcp/tests/integration/e2e.rs), [`deadline_spans_metadata_and_target`](../../sonarqube-rest-mcp/tests/integration/e2e.rs)

#### Scenario: (SONAR-001-e) Issue search failure does not retry
- **WHEN** an issue search using current aliases receives an HTTP failure
- **THEN** after authenticated metadata verification and project preflight exactly one issue request is sent with the original scope and status aliases, without fallback
- **Implementation:** [`Client::fetch`](../../sonarqube-rest-mcp/src/rest.rs)
- **Tests:** [`issue_search_failure_does_not_retry_with_another_alias`](../../sonarqube-rest-mcp/tests/integration/e2e.rs)

#### Scenario: (SONAR-001-f) Issue search requires project preflight
- **WHEN** an issue search scope resolves to a non-project component, a different key, or a positional array in the response envelope or component record
- **THEN** the authenticated preflight is sent but no issue search request is made
- **Implementation:** [`Client::get`](../../sonarqube-rest-mcp/src/rest.rs)
- **Tests:** [`issue_search_requires_project_preflight`](../../sonarqube-rest-mcp/tests/integration/e2e.rs)

#### Scenario: (SONAR-001-g) Issue search requires supported scope alias
- **WHEN** issue search selects a legacy scope alias that live target metadata omits or marks internal, or a standalone client supplies a forged catalog snapshot advertising extra routes or parameters
- **THEN** authenticated live metadata is fetched but no component preflight or target request is made
- **Implementation:** [`Client::get`](../../sonarqube-rest-mcp/src/rest.rs)
- **Tests:** [`issue_search_requires_supported_scope_alias`](../../sonarqube-rest-mcp/tests/integration/e2e.rs)

#### Scenario: (SONAR-001-h) Authorization metadata preserves control fields
- **WHEN** credentials equal metadata field names `internal` or `required` and the target metadata marks an action internal or a parameter required
- **THEN** authenticated metadata is fetched, credentials are withheld from output, and no target request is made
- **Implementation:** [`Client::get`](../../sonarqube-rest-mcp/src/rest.rs), [`project`](../../sonarqube-rest-mcp/src/catalog/mod.rs)
- **Tests:** [`authorization_metadata_preserves_control_fields`](../../sonarqube-rest-mcp/tests/integration/e2e.rs)

#### Scenario: (SONAR-001-i) Duplicate authorization fields rejected
- **WHEN** native metadata contains contradictory duplicate `post` or `internal` fields in either order
- **THEN** metadata is rejected and no target request is made
- **Implementation:** [`project`](../../sonarqube-rest-mcp/src/catalog/mod.rs)
- **Tests:** [`duplicate_authorization_fields_rejected`](../../sonarqube-rest-mcp/tests/integration/e2e.rs)

### Requirement: SONAR-002 Catalog snapshot

Offline catalog SHALL work without a site or token and return empty discovery. A configured site SHALL use native metadata for discovery by default. An optional `--openapi-url` SHALL name exactly `/api/webservices/list` on the configured HTTPS origin without query, fragment or userinfo. It SHALL be authenticated, validated and bounded. A daemon MAY pin a private snapshot for discovery; standalone catalog and explicitly configured check-config may fetch metadata. Check-config without an explicit source SHALL be local. Every GET SHALL fetch live metadata independent of any snapshot. The additional trusted CA used for startup metadata and companion reads SHALL be pinned to the same startup bytes. A snapshot SHALL never grant execution capabilities.

#### Scenario: (SONAR-002-a) Snapshot cannot grant routes
- **WHEN** a daemon starts with a native metadata source advertising approved and unapproved actions and parameters, the CA pathname changes during the metadata response, and clients call catalog and get or attempt snapshot overrides
- **THEN** the authenticated source is fetched for discovery and live for each GET, descriptions and dotted public parameter names are available for discovery, and permitted GETs succeed using pinned CA bytes while forbidden operations, dotted routes and snapshot overrides are rejected
- **Implementation:** [`daemon`](../../sonarqube-rest-mcp/src/lib.rs), [`respond`](../../sonarqube-rest-mcp/src/catalog/mod.rs)
- **Tests:** [`snapshot_cannot_grant_routes`](../../sonarqube-rest-mcp/tests/integration/e2e.rs)

#### Scenario: (SONAR-002-b) Source origin and standalone behavior
- **WHEN** clients use an off-origin metadata URL, malformed metadata, or invoke a standalone get with a configured metadata source
- **THEN** the off-origin source fails before HTTP, malformed metadata fails validation, and the get fetches live metadata
- **Implementation:** [`Client::source_url`](../../sonarqube-rest-mcp/src/rest.rs), [`native`](../../sonarqube-rest-mcp/src/lib.rs)
- **Tests:** [`source_origin_and_standalone_behavior`](../../sonarqube-rest-mcp/tests/integration/e2e.rs)

#### Scenario: (SONAR-002-c) Malformed nested metadata
- **WHEN** native metadata contains null service or action entries, a non-string approved action description, invalid or duplicate parameter keys, or positional arrays instead of envelope, service, action or parameter objects
- **THEN** malformed metadata is rejected without panic, token disclosure, or target HTTP
- **Implementation:** [`project`](../../sonarqube-rest-mcp/src/catalog/mod.rs), [`document`](../../sonarqube-rest-mcp/src/lib.rs)
- **Tests:** [`malformed_nested_metadata`](../../sonarqube-rest-mcp/tests/integration/e2e.rs), [`positional_native_metadata_rejected`](../../sonarqube-rest-mcp/tests/integration/e2e.rs)

#### Scenario: (SONAR-002-d) Offline reviewed catalog
- **WHEN** an unconfigured client requests the offline catalog
- **THEN** it lists no routes without metadata
- **Implementation:** [`respond`](../../sonarqube-rest-mcp/src/catalog/mod.rs)
- **Tests:** [`offline_catalog_describes_reviewed_reads`](../../sonarqube-rest-mcp/tests/integration/e2e.rs)

### Requirement: SONAR-003 CLI and transports

The package SHALL expose `sonarqube-cli` and, in direct mode, one args-only `sonarqube_command` MCP tool through stdio or optional loopback-only HTTP. In codemode MCP SHALL dynamically expose per-endpoint GET tools with query parameters from pinned startup metadata (projecting native scalar types, enums for single-value `possibleValues`, comma-separated value hints in descriptions, numeric `maximumValue`, `defaultValue`, and redacted parameter descriptions), or no endpoint tools without metadata, rather than `sonarqube_command`, `sonarqube_catalog` or `sonarqube_get`. Their JSON results and authorization follow CMD-017; every GET still requires live metadata authorization. Startup configuration and token SHALL be pinned to child invocations. Parser diagnostics SHALL NOT disclose the configured token, including when it appears in invalid arguments. Public binds, unsafe origin configuration and invalid deadlines SHALL fail before serving. The shared deadline range is 1–1800 seconds.

#### Scenario: (SONAR-003-a) Offline CLI and MCP contract
- **WHEN** an unconfigured client uses native help and catalog and the MCP adapter
- **THEN** discovery works offline and the adapter forwards literal CLI arguments without permitting startup overrides
- **Implementation:** [`Wrapper`](../../sonarqube-rest-mcp/src/lib.rs), [`CliWrapper`](../../cmd-mcp/src/cli_wrapper.rs)
- **Tests:** [`cli_first_contract`](../../sonarqube-rest-mcp/tests/integration/cli.rs)

#### Scenario: (SONAR-003-b) Bind and configuration safety
- **WHEN** startup specifies a public bind or invalid origin or deadline
- **THEN** startup fails without exposing the token
- **Implementation:** [`daemon`](../../sonarqube-rest-mcp/src/lib.rs), [`Client::new`](../../sonarqube-rest-mcp/src/rest.rs)
- **Tests:** [`bind_and_configuration_safety`](../../sonarqube-rest-mcp/tests/integration/e2e.rs)

#### Scenario: (SONAR-003-c) Loopback HTTP parity
- **WHEN** a client connects to the optional loopback HTTP transport in direct and codemode and invokes discovery and an approved read
- **THEN** direct mode receives the command adapter and complete data as stdio using pinned startup authentication, while codemode exposes endpoint tools with JSON results and omits the generic catalog/get tools
- **Implementation:** [`daemon`](../../sonarqube-rest-mcp/src/lib.rs), [`serve_http`](../../cmd-mcp/src/lib.rs)
- **Tests:** [`loopback_http_parity`](../../sonarqube-rest-mcp/tests/integration/e2e.rs)

#### Scenario: (SONAR-003-d) Parser errors withhold token
- **WHEN** the configured token is supplied as an unexpected CLI, daemon, or MCP argument
- **THEN** each request fails without disclosing the token in its output
- **Implementation:** [`run`](../../sonarqube-rest-mcp/src/lib.rs), [`Wrapper`](../../sonarqube-rest-mcp/src/lib.rs)
- **Tests:** [`parser_errors_withhold_token`](../../sonarqube-rest-mcp/tests/integration/e2e.rs)
