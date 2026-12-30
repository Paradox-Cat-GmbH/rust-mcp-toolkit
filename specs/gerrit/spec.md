# gerrit Specification

[← All specifications](../README.md)

## Purpose

The `gerrit` capability provides curated read-only Gerrit REST access and offline endpoint discovery through a native CLI and one thin MCP command adapter. Compatibility with specific deployments remains unverified; verification uses only local fixtures and synthetic credentials.

<!-- SPEC-MCP:CAPABILITY-OVERVIEW:START -->

## Capability overview

| Requirement | Scenarios |
| --- | ---: |
| [GERRIT-001 Safe read access](#requirement-gerrit-001-safe-read-access) | 3 |
| [GERRIT-002 Offline catalog](#requirement-gerrit-002-offline-catalog) | 1 |
| [GERRIT-003 Complete bounded output](#requirement-gerrit-003-complete-bounded-output) | 2 |
| [GERRIT-004 Startup and transports](#requirement-gerrit-004-startup-and-transports) | 2 |
| [GERRIT-005 CLI frontends](#requirement-gerrit-005-cli-frontends) | 1 |

<!-- SPEC-MCP:CAPABILITY-OVERVIEW:END -->

## Requirements

### Requirement: GERRIT-001 Safe read access

The CLI `get` command SHALL accept only exact catalog templates (`--path`) with separate raw path parameters (repeated `--path-parameter KEY=VALUE`) and allowlisted string-valued queries (repeated `--query KEY=VALUE`). Supported reads SHALL include version, change search/details, review messages, published comments, revision file lists/structured diffs and project/branch discovery. Exactly the template's placeholders SHALL be supplied. IDs SHALL be encoded once as individual URL segments, never interpolated into routing syntax. Change IDs SHALL be positive numbers or `I` plus 40 hex digits; revisions SHALL be current, positive patch numbers or 4–40 hex commit IDs, excluding edits. Project/file names SHALL refuse empty/dot/traversal/control/percent/backslash/query/fragment and reserved action components; explicit `/COMMIT_MSG` and `/MERGE_LIST` file IDs SHALL work.

GET SHALL use a fixed startup bare HTTPS origin and Basic authentication through `/a/`, using only startup `GERRIT_USERNAME` and `GERRIT_HTTP_PASSWORD`. TLS verification SHALL remain enabled with optional additional trusted CA support. Redirects/proxies SHALL be disabled. Unsupported routes, arbitrary URLs, method/header/body/credential overrides and unknown parameters SHALL fail before HTTP. Writes, plugins, drafts, downloads, link fetching and automatic paging SHALL not be exposed. List reads SHALL default omitted pagination to `n=25` and `S=0` and SHALL enforce decimal `n=1–200` and `S=0–4294967295` (wrapper bounds) whenever supplied; change search SHALL require nonempty `q`. Diff SHALL accept only vetted whitespace values and mutually exclusive positive numeric base/parent. Codemode endpoint tools SHALL expose bounded integer schemas for `n`, `S`, `base` and `parent` (with defaults on `n`/`S`), an enum schema for `whitespace`, and concise parameter descriptions across all path and query parameters. The wrapper does not control server logs/cache updates or custom server-side effects.

XSSI JSON with the Gerrit magic line and LF/CRLF, and plain JSON, SHALL be decoded. Non-JSON, malformed, truncated or stalled responses SHALL fail explicitly. HTTP failures SHALL expose status without backend error bodies/headers/URLs. Credentials and Basic authentication representations SHALL be redacted from decoded strings and keys, including JSON-escaped echoes. Redaction key collisions SHALL fail rather than silently lose data. No live deployment compatibility SHALL be claimed.

#### Scenario: (GERRIT-001-a) Allowed reads and encoding
- **WHEN** a client executes supported catalog examples and paged reads with raw project/file identifiers and query strings
- **THEN** one authenticated fixed-origin HTTPS GET is emitted per call, identifiers and query values are encoded once, pagination metadata is preserved and known credentials are redacted
- **Implementation:** [`Gerrit::value`](../../gerrit-rest-mcp/src/rest.rs), [`authorize_get`](../../gerrit-rest-mcp/src/catalog.rs)
- **Tests:** [`allowed_reads_and_encoding`](../../gerrit-rest-mcp/tests/integration/e2e.rs), [`credential_byte_boundaries`](../../gerrit-rest-mcp/tests/integration/e2e.rs)

#### Scenario: (GERRIT-001-b) Rejection before network
- **WHEN** callers use the registered `gerrit_command` adapter with unsafe routes, path identifiers, query options, pagination or method/header/body/credential/download overrides
- **THEN** each request returns an error before backend HTTP and the fixture records no requests
- **Implementation:** [`GetRequest`](../../gerrit-rest-mcp/src/lib.rs), [`authorize_get`](../../gerrit-rest-mcp/src/catalog.rs)
- **Tests:** [`rejection_before_network`](../../gerrit-rest-mcp/tests/integration/e2e.rs)

#### Scenario: (GERRIT-001-c) Transport framing and secrets
- **WHEN** responses use XSSI/plain JSON, echo raw or escaped credentials, collide redacted keys, redirect, return invalid/private bodies, truncate/stall or use untrusted certificates/hostnames
- **THEN** valid framing decodes, known credential representations are withheld, redaction collisions and invalid responses return explicit errors, and redirects/unverified TLS are not followed
- **Implementation:** [`Gerrit`](../../gerrit-rest-mcp/src/rest.rs), [`Server::get`](../../gerrit-rest-mcp/src/lib.rs)
- **Tests:** [`transport_framing_and_secrets`](../../gerrit-rest-mcp/tests/integration/e2e.rs)

### Requirement: GERRIT-002 Offline catalog

In direct mode the server SHALL expose exactly `gerrit_command`, forwarding literal CLI arguments; `catalog` and `get` SHALL be CLI commands, not separate MCP tools. Codemode is governed by CMD-017. Without a site the catalog SHALL work without reading credentials and GET SHALL be disabled. Overview SHALL disclose provenance/reference limitations, categories, authentication/read-only constraints and output/pagination guidance. Case-insensitive search/category filters and offset/limit SHALL provide bounded summaries (default 20, range 1–50; search at most 256 bytes). Exact path SHALL be exclusive with filters/paging and return the executable template/example, allowed query names and primary upstream reference. Invalid categories, modes and offsets SHALL fail. Guidance SHALL disclose identifier restrictions, wrapper pagination bounds, unsupported branch header tokens and inconsistent upstream branch skip documentation; it SHALL not claim compatibility with a specific live deployment.

#### Scenario: (GERRIT-002-a) Progressive offline discovery
- **WHEN** an unconfigured client discovers tools and requests overview, filtered/paged summaries, exact details or invalid modes
- **THEN** all nine supported routes are discoverable without a site/credentials, valid pages are bounded, invalid inputs fail and GET remains disabled
- **Implementation:** [`respond`](../../gerrit-rest-mcp/src/catalog.rs), [`main`](../../gerrit-rest-mcp/src/main.rs)
- **Tests:** [`progressive_offline_discovery`](../../gerrit-rest-mcp/tests/integration/e2e.rs)

### Requirement: GERRIT-003 Complete bounded output

In direct mode and standalone CLI output, GET/catalog payloads SHALL return complete readable YAML fields/lists/multiline values; codemode follows CMD-017. GET remains under data and no output stores, handles or inspection tools exist. Raw successful bodies and serialized application results SHALL have 16 MiB ceilings. Overflow SHALL return an explicitly incomplete bounded error with available redacted diagnostic tail, never partial successful data; raw overflow disconnects/deadlines SHALL retain their failure cause and escaped credential redaction.

Native stdout SHALL carry those YAML values; in direct mode MCP SHALL present real process status and labeled stdout/stderr. Structured response/data assertions refer to that unchanged payload inside stdout, with space reserved for the shared total-response envelope. Codemode output follows CMD-017.

#### Scenario: (GERRIT-003-a) Complete readable payloads
- **WHEN** a remote result contains long Unicode strings and result arrays
- **THEN** complete readable values are returned under data from one request without refetching
- **Implementation:** [`Server::get`](../../gerrit-rest-mcp/src/lib.rs), [`serialize_cli_structured`](../../cmd-mcp/src/output.rs)
- **Tests:** [`complete_readable_payloads`](../../gerrit-rest-mcp/tests/integration/e2e.rs)

#### Scenario: (GERRIT-003-b) Overflow and interrupted tails
- **WHEN** raw or formatted content exceeds 16 MiB, including raw overflows followed by EOF, disconnect or deadline expiry
- **THEN** an incomplete error retains the failure cause and available redacted final tail within the rendered ceiling, never successful partial data or refetches
- **Implementation:** [`Gerrit::response_error`](../../gerrit-rest-mcp/src/rest.rs), [`serialize_structured`](../../cmd-mcp/src/output.rs)
- **Tests:** none

### Requirement: GERRIT-004 Startup and transports

Default MCP stdio and optional loopback-only unauthenticated Streamable HTTP at /mcp SHALL provide the same tools with independent sessions; HTTP clients share startup backend permissions. Unsafe origins, missing/invalid configured credentials, public binds, deadlines outside 1–1800 seconds, CA without site and unsupported write/credential flags SHALL fail startup without credential disclosure. A configured username SHALL be 1–1024 printable non-space ASCII bytes without colon and password 1–8192 printable non-space ASCII bytes. Offline mode SHALL need no site or credentials and SHALL ignore credential environment variables. Deadline SHALL default to 300 seconds and bound request/body draining.

#### Scenario: (GERRIT-004-a) Startup validation
- **WHEN** invalid CLI/origin/credential configuration is supplied, or offline mode receives invalid credential variables
- **THEN** configured invalid modes fail secret-free before serving, and offline catalog remains available without credentials
- **Implementation:** [`main`](../../gerrit-rest-mcp/src/main.rs), [`Gerrit::new`](../../gerrit-rest-mcp/src/rest.rs)
- **Tests:** [`startup_validation`](../../gerrit-rest-mcp/tests/integration/e2e.rs), [`credential_byte_boundaries`](../../gerrit-rest-mcp/tests/integration/e2e.rs)

#### Scenario: (GERRIT-004-b) HTTP client sessions
- **WHEN** clients connect to loopback /mcp in direct and codemode, and a direct client closes
- **THEN** direct clients receive the command adapter and complete CLI results and the remaining independent session stays usable; codemode exposes endpoint tools with JSON results and rejects the command, generic catalog/get and unapproved operations
- **Implementation:** [`main`](../../gerrit-rest-mcp/src/main.rs), [`serve_http`](../../cmd-mcp/src/lib.rs)
- **Tests:** [`http_client_sessions`](../../gerrit-rest-mcp/tests/integration/e2e.rs)

### Requirement: GERRIT-005 CLI frontends

The package SHALL ship `gerrit-cli` beside `gerrit-rest-mcp`, exposing offline top-level/command help, progressive catalog and allowlisted GET commands. In direct mode MCP SHALL expose one lean `gerrit_command` args-only wrapper invoking its trusted companion with real process streams/status and immutable startup configuration. In codemode MCP SHALL expose dynamically generated per-endpoint GET tools with path and query parameters, not `gerrit_command`, `gerrit_catalog` or `gerrit_get`; their JSON results and authorization follow CMD-017.

#### Scenario: (GERRIT-005-a) CLI and MCP command interfaces
- **WHEN** clients use native help/catalog and the MCP command adapter without credentials
- **THEN** discovery works offline, native/MCP results agree, malformed/oversized/NUL arguments and startup overrides fail without writes, and a companion absent from both startup `PATH` and beside the MCP binary fails startup
- **Implementation:** [CLI and adapter](../../gerrit-rest-mcp/src/lib.rs), [Shared wrapper](../../cmd-mcp/src/cli_wrapper.rs)
- **Tests:** [CLI contract](../../gerrit-rest-mcp/tests/integration/cli.rs)
