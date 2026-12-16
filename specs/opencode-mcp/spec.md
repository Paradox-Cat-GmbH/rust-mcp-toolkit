# opencode-mcp Specification

[← All specifications](../README.md)

## Purpose

The capability is `opencode-mcp`, a read-only stdio MCP wrapper for the native
`opencode` executable. It exposes explicit session listing and full export
without an HTTP API client, separate wrapper CLI, background manager or custom
session state. It does not own worker launch; Herdr does. Full exports can
contain sensitive conversation and workspace data, so clients must be trusted.

<!-- SPEC-MCP:CAPABILITY-OVERVIEW:START -->

## Capability overview

| Requirement | Scenarios |
| --- | ---: |
| [DISPATCH-001 Controller-driven MCP boundary](#requirement-dispatch-001-controller-driven-mcp-boundary) | 3 |
| [DISPATCH-005 Native session inspection](#requirement-dispatch-005-native-session-inspection) | 2 |
| [DISPATCH-008 No client orchestration or custom persistence](#requirement-dispatch-008-no-client-orchestration-or-custom-persistence) | 2 |
| [DISPATCH-011 Closed synchronous native command boundary](#requirement-dispatch-011-closed-synchronous-native-command-boundary) | 7 |

<!-- SPEC-MCP:CAPABILITY-OVERVIEW:END -->

## Requirements

### Requirement: DISPATCH-001 Controller-driven MCP boundary

The product SHALL provide one `opencode-mcp` stdio server. In direct mode it SHALL expose exactly one `opencode_command` tool requiring `args: string[]`, optionally accepting `cwd: string`, and rejecting unknown fields. In codemode it SHALL expose typed read-only session tools (`opencode_session_list` and `opencode_session_export`) with closed object schemas and reject `opencode_command` as an unknown tool, returning bounded JSON `CmdResult` responses as governed by CMD-017. The server SHALL not launch native work during startup, MCP initialization, tool listing, or offline wrapper help. Tool calls SHALL use the bounded native command grammar defined in DISPATCH-011; the product SHALL not expose a separate `opencode-cli` binary or custom event/extension surface.

#### Scenario: (DISPATCH-001-a) Server start does not launch work
- **WHEN** the MCP server starts while OpenCode is installed or sessions/work are available
- **THEN** it exposes its tool boundary without starting the native executable until an allowed command is explicitly requested
- **Implementation:** [MCP adapter](../../opencode-mcp/src/mcp.rs), [native command wrapper](../../opencode-mcp/src/command.rs)
- **Tests:** [`session_reads_forward_native_argv_and_full_export`](../../opencode-mcp/tests/e2e.rs)

#### Scenario: (DISPATCH-001-c) MCP publishes one native command tool in direct mode
- **WHEN** a caller initializes the server in direct mode, lists tools, or requests supported wrapper help
- **THEN** MCP advertises only `opencode_command` with required `args`, optional `cwd`, and no unknown fields; root and allowed nested help return offline and describe only supported commands
- **Implementation:** [tool schema and command help](../../opencode-mcp/src/command.rs), [MCP adapter](../../opencode-mcp/src/mcp.rs)
- **Tests:** [`startup_help_and_tool_schema_are_offline`](../../opencode-mcp/tests/e2e.rs)

#### Scenario: (DISPATCH-001-d) Tool guidance delegates worktree and worker launch to Herdr
- **WHEN** a caller inspects the tool description or root offline help
- **THEN** the guidance directs worktree creation and worker launch to Herdr (`worktree create`, then `pane opencode`), instructs callers to use Herdr's returned worktree directory as `cwd`, and documents that the launcher defaults to exact `opencode` or may be `opencode-` followed by a nonempty ASCII suffix matching `[A-Za-z0-9_-]+`; the name restriction is not executable trust, so the target host pane's `PATH` executable must be trusted; optional agent syntax is also documented
- **Implementation:** [Offline command guidance](../../opencode-mcp/src/command.rs)
- **Tests:** [`startup_help_and_tool_schema_are_offline`](../../opencode-mcp/tests/e2e.rs)

### Requirement: DISPATCH-005 Native session inspection

Session inspection SHALL consist only of native `session list [--format json] [--max-count POSITIVE_INTEGER]` and `session export ID [--sanitize]`. The wrapper SHALL pass the accepted arguments to the native executable literally and in caller order, without adding defaults, server-side filters, cursors, or project scoping. Export SHALL return the native full export subject to the shared bounded command-result response; it SHALL NOT synthesize a filtered session tail.

#### Scenario: (DISPATCH-005-e) Read commands preserve native arguments and output
- **WHEN** a caller invokes native session listing or export with supported options
- **THEN** the executable receives only the supplied arguments in their supplied order, and native output is returned subject to the shared bounded command-result response
- **Implementation:** [native command wrapper](../../opencode-mcp/src/command.rs)
- **Tests:** [`oversized_session_export_reports_incomplete_without_retry`](../../opencode-mcp/tests/e2e.rs), [`session_reads_forward_native_argv_and_full_export`](../../opencode-mcp/tests/e2e.rs)

#### Scenario: (DISPATCH-005-f) Session export retains native full content
- **WHEN** the native export command returns content spanning the session history
- **THEN** the wrapper returns that native output intact within the shared response bound rather than rendering a tail or dropping earlier content
- **Implementation:** [native command wrapper](../../opencode-mcp/src/command.rs)
- **Tests:** [`session_reads_forward_native_argv_and_full_export`](../../opencode-mcp/tests/e2e.rs)

### Requirement: DISPATCH-008 No client orchestration or custom persistence

The wrapper SHALL perform work only in response to an explicit command request. It SHALL NOT schedule or poll task sources, create worktrees, choose or dispatch tasks, detach native runs, maintain a worker/job manager, infer completion, or persist custom session, cursor, or dispatch state. Native OpenCode retains ownership of its own service/configuration context and behavior.

#### Scenario: (DISPATCH-008-a) Autonomous watcher is replaced rather than paired
- **WHEN** the MCP server starts or a caller requests offline help
- **THEN** the wrapper does not poll, schedule, launch a worker, or infer completion; it waits for an explicit allowed command request
- **Implementation:** [MCP startup](../../opencode-mcp/src/mcp.rs), [native command wrapper](../../opencode-mcp/src/command.rs)
- **Tests:** [`startup_help_and_tool_schema_are_offline`](../../opencode-mcp/tests/e2e.rs)

#### Scenario: (DISPATCH-008-c) Dispatcher creates no persistent state or controller directory
- **WHEN** the MCP server starts or serves help and tool-list requests
- **THEN** the wrapper creates no custom state directory, background job record, or session ledger
- **Implementation:** [MCP startup](../../opencode-mcp/src/mcp.rs), [native command wrapper](../../opencode-mcp/src/command.rs)
- **Tests:** [`startup_help_and_tool_schema_are_offline`](../../opencode-mcp/tests/e2e.rs)

### Requirement: DISPATCH-011 Closed synchronous native command boundary

The startup product options SHALL be `--timeout-seconds` (default 300 seconds, range 1 through 1800) and `--tool-mode <direct|codemode>` as specified by CMD-017; `--write` and other unknown startup arguments SHALL be rejected. The wrapper SHALL invoke the fixed `opencode` executable from `PATH` directly with a process argument vector, inherit its environment, and SHALL NOT use a shell, direct HTTP API, custom server URL/password handling, or sibling CLI resolution. The optional request `cwd` SHALL be canonicalized and used for both the child's working directory and `PWD`. The command grammar SHALL allow only offline `--help` and native session listing/export as defined in DISPATCH-005. Unknown commands and options (including `run`), short/combined/equals forms, missing or flag-like scalar values, extra positionals, and NUL bytes SHALL be rejected before process launch. Accepted native commands SHALL return the shared bounded `CmdResult` with exit status and diagnostics. Native output exceeding the shared command-result limit SHALL produce an incomplete error response within the response ceiling. In both tool modes, the wrapper SHALL additionally bound response content for the client's 16 MiB MCP framing limit, counting JSON escaping and reserving response-envelope space. Oversized responses SHALL report a transport output-limit error with available UTF-8-safe stream tails and honest native diagnostics, never partial successful exports, while keeping the connection usable. Fitting results SHALL remain intact. The wrapper SHALL never retry a failed, timed-out, or output-limited command.

#### Scenario: (DISPATCH-011-a) Forbidden and malformed commands are rejected before spawn
- **WHEN** a caller supplies an empty, unknown, legacy, retired `run`, malformed, option-like, oversized, or NUL-containing command request
- **THEN** the MCP tool returns an error without launching `opencode`
- **Implementation:** [request validation and closed grammar](../../opencode-mcp/src/command.rs)
- **Tests:** [`forbidden_and_malformed_commands_are_rejected_before_spawn`](../../opencode-mcp/tests/e2e.rs)

#### Scenario: (DISPATCH-011-b) Request cwd and child PWD match
- **WHEN** a caller supplies a valid request cwd, including an actual registered Git linked checkout at a Herdr-managed path
- **THEN** the wrapper canonicalizes it and launches native OpenCode with that same linked checkout directory as its actual working directory and `PWD`
- **Implementation:** [native process setup](../../opencode-mcp/src/command.rs)
- **Tests:** [`session_reads_forward_native_argv_and_full_export`](../../opencode-mcp/tests/e2e.rs)

#### Scenario: (DISPATCH-011-d) Startup has only a timeout control
- **WHEN** the MCP binary starts, a caller requests its startup help, or `--write` is passed at startup
- **THEN** product options are bounded `--timeout-seconds` and `--tool-mode`; `--write` fails as an unknown argument before the stdio server starts, and no server URL or wrapper-managed password is required
- **Implementation:** [startup options](../../opencode-mcp/src/cli.rs)
- **Tests:** [`startup_help_and_tool_schema_are_offline`](../../opencode-mcp/tests/e2e.rs), [`startup_rejects_write_flag`](../../opencode-mcp/tests/e2e.rs), [`startup_timeout_range_and_unknown_options_are_enforced`](../../opencode-mcp/tests/e2e.rs)

#### Scenario: (DISPATCH-011-e) Execution failures preserve diagnostics without retry
- **WHEN** the native executable is missing, cwd is invalid, a native command exits unsuccessfully, or a native command times out
- **THEN** execution and exit diagnostics are preserved, and no command is retried
- **Implementation:** [native process execution](../../opencode-mcp/src/command.rs)
- **Tests:** [`execution_failures_preserve_diagnostics_without_retries`](../../opencode-mcp/tests/e2e.rs), [`native_timeout_is_returned_once_without_retry`](../../opencode-mcp/tests/e2e.rs)

#### Scenario: (DISPATCH-011-f) Native reads inherit the server environment
- **WHEN** a supported native read executes
- **THEN** its child process retains the server process environment
- **Implementation:** [native process execution](../../opencode-mcp/src/command.rs)
- **Tests:** [`session_reads_forward_native_argv_and_full_export`](../../opencode-mcp/tests/e2e.rs)

#### Scenario: (DISPATCH-011-g) Oversized session export reports incomplete without retry
- **WHEN** a supported `session export` produces native output exceeding the shared 64 MiB command-result limit
- **THEN** the MCP call reports an output-limit failure and incomplete result within the shared response bound, and the native export is invoked exactly once
- **Implementation:** [native process execution](../../opencode-mcp/src/command.rs)
- **Tests:** [`oversized_session_export_reports_incomplete_without_retry`](../../opencode-mcp/tests/e2e.rs)

#### Scenario: (DISPATCH-011-h) MCP response framing limit preserves the connection
- **WHEN** a direct or codemode session export produces a response exceeding the client's 16 MiB MCP framing limit, including a native result below 16 MiB that expands during JSON escaping
- **THEN** the actual response frame remains below the limit with an explicit incomplete error, available UTF-8-safe stdout/stderr tails and native exit diagnostics; fitting exports remain intact, no export is retried, and subsequent requests succeed on the same connection
- **Implementation:** [bounded result serialization](../../cmd-mcp/src/output.rs), [MCP response adapter](../../opencode-mcp/src/mcp.rs)
- **Tests:** [`mcp_frame_limit_returns_incomplete_and_keeps_connection`](../../opencode-mcp/tests/e2e.rs)

## Retired behavior

The following former contracts are intentionally removed rather than emulated by native CLI calls:

- `DISPATCH-001-b` (paired `opencode-cli` interface) is retired because the separate wrapper CLI was removed; `opencode-mcp` is the only wrapper binary.
- `DISPATCH-005-b`, `DISPATCH-005-c`, and `DISPATCH-005-d` (HTTP message-tail rendering, server-side directory/project filters and cursors, and active-session map) are retired. The native wrapper does not claim an active-session or filtered-tail interface.
- `DISPATCH-007` (fixed HTTP server URL and wrapper-managed Basic credentials) is retired because the native OpenCode CLI owns service and credential configuration.
- `DISPATCH-009` (create-session) and `DISPATCH-010` (send-prompt to existing session), including their scenarios, are retired. Launching a worker through herdr-mcp `pane opencode` is not a create-session or follow-up-prompt compatibility alias.
- `DISPATCH-011-c` (foreground `run` gated by startup `--write`) is retired because worker launch moved to herdr-mcp `pane opencode`; opencode-mcp starts no native runs.

Worktree creation and worker launch remain the responsibility of Herdr MCP (`worktree create`, then `pane opencode`). Callers pass Herdr's returned worktree directory as `cwd` for session reads; this specification does not define or calculate a worktree destination.
