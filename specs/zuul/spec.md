# zuul Specification

[← All specifications](../README.md)

## Purpose

The `zuul` capability provides allowlisted safe read-only Zuul CI REST access and offline progressive endpoint discovery through a native CLI and one thin MCP command adapter. Its curated upstream 14.3.0 reference is not live deployment-version or permission discovery.

<!-- SPEC-MCP:CAPABILITY-OVERVIEW:START -->

## Capability overview

| Requirement | Scenarios |
| --- | ---: |
| [ZUUL-001 Safe read access](#requirement-zuul-001-safe-read-access) | 4 |
| [ZUUL-002 Offline catalog](#requirement-zuul-002-offline-catalog) | 1 |
| [ZUUL-003 Complete bounded output](#requirement-zuul-003-complete-bounded-output) | 2 |
| [ZUUL-004 Startup and transports](#requirement-zuul-004-startup-and-transports) | 2 |
| [ZUUL-005 CLI frontends](#requirement-zuul-005-cli-frontends) | 1 |

<!-- SPEC-MCP:CAPABILITY-OVERVIEW:END -->

## Requirements

### Requirement: ZUUL-001 Safe read access

The CLI `get` command SHALL accept only a catalogued unencoded `/api/` path (`--path`) and optional string query values (repeated `--query KEY=VALUE`), issuing GET to a startup-configured HTTPS base URL with an optional deployment prefix. Prefixes SHALL support either trailing-slash form and preserve all catalog routes beneath the configured prefix on the fixed origin. Prefixes SHALL use nonempty ASCII letters/digits/dot/underscore/hyphen components and refuse dot/traversal components, percent encodings, backslashes, repeated slashes, credentials, query and fragment. Tool paths SHALL remain `/api/...` without the prefix. Supported reads SHALL include tenants, projects and project details, jobs and job variants, pipeline status, and build/buildset history and details. Optional `ZUUL_API_TOKEN` SHALL be read at startup and used only as Bearer authentication; no username is required. Without a token, reads SHALL be anonymous. Query values SHALL be encoded as data once; no automatic paging, returned-link fetching, downloads or filesystem writes SHALL occur.

Only catalogued endpoint-specific query names SHALL be accepted. History limit SHALL be decimal 1–200; skip/idx_min/idx_max SHALL be decimal 0–4294967295 as wrapper bounds. Paths SHALL permit ASCII letters, digits, dot, underscore and hyphen, with slash-separated project namespaces; empty/dot/traversal components and all percent encodings SHALL be refused. Administrative action segments SHALL be blocked case-insensitively even inside names, including promote, dequeue, enqueue, enqueue_ref, autohold, autohold_list and autohold_delete. Unsupported routes, arbitrary URLs, caller methods/headers/bodies/credentials and query overrides SHALL fail before HTTP. The wrapper does not control server logs/caches or custom plugin side effects.

Redirects and proxies SHALL be disabled. TLS certificate/hostname verification SHALL remain enabled, with optional additional trusted CA support. HTTP failures SHALL expose status only, withholding error bodies, headers and request URLs. Non-JSON, malformed, truncated or stalled responses SHALL fail explicitly. A 300-second default deadline, configurable in 1–1800 seconds, SHALL bound request and response draining. Known startup token values SHALL be redacted from successful decoded JSON strings and keys, including JSON-escaped occurrences; unrelated private content is not anonymized. If token redaction would make two object keys identical, the whole response SHALL fail closed without partial data or diagnostics containing the token, conflicting keys or their values.

#### Scenario: (ZUUL-001-a) Allowed reads and authentication
- **WHEN** a client executes supported catalog examples and history filters, with or without a startup token
- **THEN** exactly one fixed-origin verified HTTPS GET is emitted per call, queries are encoded once, lists are preserved, and authentication uses only the configured Bearer token or no Authorization header in anonymous mode
- **Implementation:** [`Zuul::value`](../../zuul-rest-mcp/src/rest.rs), [`authorize_get`](../../zuul-rest-mcp/src/catalog.rs)
- **Tests:** [`allowed_reads_and_authentication`](../../zuul-rest-mcp/tests/integration/e2e.rs)

#### Scenario: (ZUUL-001-b) Rejection before network
- **WHEN** callers use the registered `zuul_command` adapter with administrative GET paths, unsafe/unknown routes, URL/encoding tricks, unknown queries, invalid pagination or method/header/body/credential/download overrides
- **THEN** each request returns an error before backend HTTP and the fixture records no requests
- **Implementation:** [`GetRequest`](../../zuul-rest-mcp/src/lib.rs), [`authorize_get`](../../zuul-rest-mcp/src/catalog.rs)
- **Tests:** [`rejection_before_network`](../../zuul-rest-mcp/tests/integration/e2e.rs)

#### Scenario: (ZUUL-001-c) Transport and secret protection
- **WHEN** responses redirect, contain private errors or raw/escaped tokens or token-bearing keys that collide after redaction, are malformed/non-JSON/truncated/stalled, or use untrusted certificates/hostnames
- **THEN** redirects are not followed, known tokens and private error bodies are withheld, colliding-key responses fail without partial data or sensitive diagnostics, and invalid responses and TLS failures return explicit errors
- **Implementation:** [`Zuul`](../../zuul-rest-mcp/src/rest.rs), [`Server::get`](../../zuul-rest-mcp/src/lib.rs)
- **Tests:** [`transport_and_secret_protection`](../../zuul-rest-mcp/tests/integration/e2e.rs)

#### Scenario: (ZUUL-001-d) Deployment prefix routing
- **WHEN** a configured HTTPS base URL has a deployment prefix, with or without a trailing slash
- **THEN** every catalog route is appended beneath that prefix with unchanged GET authentication and pre-network rejection of unsafe tool paths
- **Implementation:** [`Zuul::new`](../../zuul-rest-mcp/src/rest.rs), [`Zuul::value`](../../zuul-rest-mcp/src/rest.rs)
- **Tests:** [`deployment_prefix_routing`](../../zuul-rest-mcp/tests/integration/e2e.rs)

### Requirement: ZUUL-002 Offline catalog

In direct mode the server SHALL expose exactly `zuul_command`, forwarding literal CLI arguments; `catalog` and `get` SHALL be CLI commands, not separate MCP tools. Codemode is governed by CMD-017. Without a site, catalog SHALL work offline and GET SHALL be disabled. The catalog SHALL disclose provenance/reference limitations, categories, authentication/read-only constraints and response/pagination guidance. Case-insensitive search and exact category filters with offset/limit SHALL return bounded summaries, and exact templates SHALL return the execution route/query allowlist and executable examples. Exact path and filter modes SHALL be exclusive. Summary limit SHALL default to 20 with range 1–50, search SHALL be at most 256 bytes and offsets beyond the matching collection SHALL fail. Guidance SHALL distinguish wrapper bounds from upstream contracts and warn that status format and project namespace routing depend on upstream/deployment compatibility. No live deployment compatibility SHALL be claimed.

#### Scenario: (ZUUL-002-a) Progressive offline discovery
- **WHEN** an unconfigured client discovers tools and requests overview, filtered/paged summaries, exact details or invalid modes
- **THEN** the complete curated subset is discoverable without a site/token, valid pages are bounded, invalid inputs fail and GET remains disabled
- **Implementation:** [`respond`](../../zuul-rest-mcp/src/catalog.rs), [`main`](../../zuul-rest-mcp/src/main.rs)
- **Tests:** [`progressive_offline_discovery`](../../zuul-rest-mcp/tests/integration/e2e.rs)

### Requirement: ZUUL-003 Complete bounded output

In direct mode and standalone CLI output, GET and catalog payloads SHALL return complete readable YAML fields/lists/multiline values, not JSON embedded in text or an output string; codemode follows CMD-017. GET SHALL retain `data`. No output stores, retrieval handles or inspection tools SHALL exist. Both raw successful bodies and serialized application results SHALL have a 16 MiB ceiling. Oversized responses SHALL return explicitly incomplete bounded errors with diagnostic tails, not partial successful data; known startup tokens SHALL be redacted in overflow tails, including JSON-escaped occurrences and interrupted transfers. Anonymous overflow SHALL not perform empty-token replacement.

Native stdout SHALL carry those YAML values; in direct mode MCP SHALL present real process status and labeled stdout/stderr. Structured response/data assertions refer to that unchanged payload inside stdout, with space reserved for the shared total-response envelope. Codemode output follows CMD-017.

#### Scenario: (ZUUL-003-a) Complete readable payloads
- **WHEN** a successful remote result contains long Unicode strings and result arrays
- **THEN** complete readable values are returned under data from one request, without refetching
- **Implementation:** [`Server::get`](../../zuul-rest-mcp/src/lib.rs), [`serialize_cli_structured`](../../cmd-mcp/src/output.rs)
- **Tests:** [`complete_readable_payloads`](../../zuul-rest-mcp/tests/integration/e2e.rs)

#### Scenario: (ZUUL-003-b) Overflow and interrupted tails
- **WHEN** raw or formatted content exceeds 16 MiB, including raw overflows followed by EOF, disconnect or deadline expiry, with or without a token
- **THEN** the result reports incompleteness and its failure cause, retains the final available diagnostic tail within the serialized ceiling, redacts configured tokens and never returns partial successful data or refetches
- **Implementation:** [`Zuul::response_error`](../../zuul-rest-mcp/src/rest.rs), [`serialize_structured`](../../cmd-mcp/src/output.rs)
- **Tests:** none

### Requirement: ZUUL-004 Startup and transports

The server SHALL support default MCP stdio and optional loopback-only unauthenticated Streamable HTTP at `/mcp` with independent client sessions. HTTP clients share startup backend permissions; loopback is not authentication. Unsafe origins, invalid present tokens, public binds, deadlines outside 1–1800 seconds, CA without site and unsupported write/username flags SHALL fail startup without printing credentials. Catalog-only mode SHALL require neither site nor token.

#### Scenario: (ZUUL-004-a) Startup validation
- **WHEN** startup receives unsafe origins, invalid present tokens, public IPv4/IPv6 binds, invalid deadlines, CA without site or unsupported write/username flags
- **THEN** it fails before serving without exposing credentials
- **Implementation:** [`main`](../../zuul-rest-mcp/src/main.rs), [`Zuul::new`](../../zuul-rest-mcp/src/rest.rs)
- **Tests:** [`startup_validation`](../../zuul-rest-mcp/tests/integration/e2e.rs)

#### Scenario: (ZUUL-004-b) HTTP client sessions
- **WHEN** clients connect to loopback `/mcp` in direct and codemode, and a direct client closes
- **THEN** direct clients receive the command adapter and complete CLI results and the remaining independent session stays usable; codemode exposes endpoint tools with JSON results and rejects the command, generic catalog/get and unapproved operations
- **Implementation:** [`main`](../../zuul-rest-mcp/src/main.rs), [`serve_http`](../../cmd-mcp/src/lib.rs)
- **Tests:** [`http_client_sessions`](../../zuul-rest-mcp/tests/integration/e2e.rs)

### Requirement: ZUUL-005 CLI frontends

The package SHALL ship `zuul-cli` beside `zuul-rest-mcp`, exposing offline top-level/command help, progressive catalog and allowlisted GET commands. In direct mode MCP SHALL expose one lean `zuul_command` args-only wrapper invoking its trusted companion with real process streams/status and immutable startup configuration. In codemode MCP SHALL expose dynamically generated per-endpoint GET tools with typed path and query parameter schemas (bounded integers for `limit`, `skip`, `idx_min`, and `idx_max`, booleans for `complete`, `final`, `held`, and `voting`, and concise parameter descriptions), not `zuul_command`, `zuul_catalog` or `zuul_get`; their JSON results and authorization follow CMD-017.

#### Scenario: (ZUUL-005-a) CLI and MCP command interfaces
- **WHEN** clients use native help/catalog and the MCP command adapter without credentials
- **THEN** discovery works offline, native/MCP results agree, malformed/oversized/NUL arguments and startup overrides fail without writes, and a companion absent from both startup `PATH` and beside the MCP binary fails startup
- **Implementation:** [CLI and adapter](../../zuul-rest-mcp/src/lib.rs), [Shared wrapper](../../cmd-mcp/src/cli_wrapper.rs)
- **Tests:** [CLI contract](../../zuul-rest-mcp/tests/integration/cli.rs)
