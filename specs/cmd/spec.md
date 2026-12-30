# cmd Specification

[← All specifications](../README.md)

## Purpose

Shared subprocess execution, complete response serialization, bounded internal
protocol capture, request-directory resolution, deadlines, progress and HTTP
transport for the command and REST MCP servers. The shared Host/Origin policy is
also reused by GitHub's custom HTTP transport and Herdr.

<!-- SPEC-MCP:CAPABILITY-OVERVIEW:START -->

## Capability overview

| Requirement | Scenarios |
| --- | ---: |
| [CMD-001 Bounded timeout parser](#requirement-cmd-001-bounded-timeout-parser) | 3 |
| [CMD-002 Canonical cwd resolution](#requirement-cmd-002-canonical-cwd-resolution) | 4 |
| [CMD-003 CmdResult envelope and concurrent capture](#requirement-cmd-003-cmdresult-envelope-and-concurrent-capture) | 5 |
| [CMD-004 Complete public tool surface](#requirement-cmd-004-complete-public-tool-surface) | 1 |
| [CMD-005 Finite response limits with tail](#requirement-cmd-005-finite-response-limits-with-tail) | 7 |
| [CMD-006 Unmodified text output](#requirement-cmd-006-unmodified-text-output) | 1 |
| [CMD-007 Nonblocking progress notifications](#requirement-cmd-007-nonblocking-progress-notifications) | 3 |
| [CMD-008 Timeout kill and reap](#requirement-cmd-008-timeout-kill-and-reap) | 3 |
| [CMD-009 Bounded protocol capture](#requirement-cmd-009-bounded-protocol-capture) | 3 |
| [CMD-010 Bounded stdin-fed protocol](#requirement-cmd-010-bounded-stdin-fed-protocol) | 3 |
| [CMD-011 Streamable HTTP serving](#requirement-cmd-011-streamable-http-serving) | 3 |
| [CMD-012 Sensitive attachment diagnostics](#requirement-cmd-012-sensitive-attachment-diagnostics) | 1 |
| [CMD-013 Readable command responses](#requirement-cmd-013-readable-command-responses) | 1 |
| [CMD-014 Readable structured responses](#requirement-cmd-014-readable-structured-responses) | 2 |
| [CMD-015 CLI-first MCP adapters](#requirement-cmd-015-cli-first-mcp-adapters) | 9 |
| [CMD-016 Sensitive caller arguments in diagnostics](#requirement-cmd-016-sensitive-caller-arguments-in-diagnostics) | 1 |
| [CMD-017 Dual-mode MCP tool exposure](#requirement-cmd-017-dual-mode-mcp-tool-exposure) | 3 |

<!-- SPEC-MCP:CAPABILITY-OVERVIEW:END -->

## Requirements

### Requirement: CMD-001 Bounded timeout parser
All command-executing servers parse `--timeout-seconds` through the shared
`parse_timeout_seconds` helper so the five-plus CLIs cannot drift apart. A
value MUST be at least 1 and at most 1800 seconds (`MAX_TIMEOUT_SECONDS`); the
CLI default is 300 seconds (`COMMAND_TIMEOUT`).

#### Scenario: (CMD-001-a) Valid timeout values are accepted
- **WHEN** a server starts with a valid timeout
- **THEN** the requested deadline is used
- **Implementation:** [`parse_timeout_seconds`](../../cmd-mcp/src/lib.rs)
- **Tests:** [`response_limits_and_guidance`](../../jira-rest-mcp/tests/integration/e2e.rs), [`transport_and_secret_protection`](../../zuul-rest-mcp/tests/integration/e2e.rs), [`transport_framing_and_secrets`](../../gerrit-rest-mcp/tests/integration/e2e.rs), [`real_cargo_mcp_returns_configured_timeout`](../../cargo-mcp/tests/integration/e2e_progress_timeout.rs), [`transport_secrets_and_response_bounds`](../../confluence-rest-mcp/tests/integration/e2e.rs), [`uncertain_execution_is_bounded`](../../github-mcp/tests/integration/native_attachments.rs)

#### Scenario: (CMD-001-b) Out-of-range values are rejected
- **WHEN** a timeout is zero, greater than 1800 or overflows
- **THEN** startup fails with the shared range diagnostic
- **Implementation:** [`parse_timeout_seconds`](../../cmd-mcp/src/lib.rs)
- **Tests:** [`real_cargo_mcp_rejects_invalid_timeout_values_at_startup`](../../cargo-mcp/tests/integration/e2e_safety.rs)

#### Scenario: (CMD-001-c) Non-numeric values are rejected
- **WHEN** a timeout is not numeric
- **THEN** startup fails with the shared invalid-timeout diagnostic
- **Implementation:** [`parse_timeout_seconds`](../../cmd-mcp/src/lib.rs)
- **Tests:** [`real_cargo_mcp_rejects_invalid_timeout_values_at_startup`](../../cargo-mcp/tests/integration/e2e_safety.rs)

### Requirement: CMD-002 Canonical cwd resolution
The shared `canonicalize_cwd` helper resolves an optional request `cwd` to an
absolute filesystem path; cargo-mcp, git-mcp, github-mcp and gradlew-mcp resolve
`cwd` through this helper. Gradle also uses the resolved directory to locate
that project's `gradlew` wrapper. A missing `cwd` maps to `None`; a present `cwd` MUST
resolve through the filesystem, and an invalid path is rejected with the exact
shared error wording before any command runs, so every consumer behaves
identically. The shared `resolve_effective_directory` helper (rm-mcp) wraps
`canonicalize_cwd` and falls back to the canonicalized process
current working directory when the request omits `cwd`.

#### Scenario: (CMD-002-a) Missing cwd maps to None
- **WHEN** a request omits cwd
- **THEN** the command uses the server process directory
- **Implementation:** [`canonicalize_cwd`](../../cmd-mcp/src/lib.rs)
- **Tests:** [`real_cargo_mcp_cwd_routes_child_and_rejects_invalid`](../../cargo-mcp/tests/integration/e2e_cwd.rs), [`release_listing_and_discovery`](../../github-mcp/tests/integration/e2e_stdio.rs)

#### Scenario: (CMD-002-b) Relative cwd resolves to an absolute path
- **WHEN** a request supplies a valid relative directory
- **THEN** the child uses its canonical absolute path
- **Implementation:** [`canonicalize_cwd`](../../cmd-mcp/src/lib.rs)
- **Tests:** [`real_cargo_mcp_cwd_routes_child_and_rejects_invalid`](../../cargo-mcp/tests/integration/e2e_cwd.rs)

#### Scenario: (CMD-002-c) Invalid cwd is rejected before execution
- **WHEN** a request supplies an unresolvable directory
- **THEN** it fails with the shared diagnostic before spawning
- **Implementation:** [`canonicalize_cwd`](../../cmd-mcp/src/lib.rs)
- **Tests:** [`real_cargo_mcp_cwd_routes_child_and_rejects_invalid`](../../cargo-mcp/tests/integration/e2e_cwd.rs), [`real_git_mcp_isolates_rebase_state_between_linked_worktrees`](../../git-mcp/tests/e2e_rebase_lease.rs), [`real_rm_mcp_request_gate_fails_closed`](../../rm-mcp/tests/integration/e2e.rs)

#### Scenario: (CMD-002-d) Effective directory falls back to the process cwd
- **WHEN** effective-directory resolution receives no cwd
- **THEN** it returns the canonical process directory
- **Implementation:** [`resolve_effective_directory`](../../cmd-mcp/src/lib.rs)
- **Tests:** [`real_rm_mcp_uses_linked_startup_worktree_when_cwd_is_omitted`](../../rm-mcp/tests/integration/e2e.rs)

### Requirement: CMD-003 CmdResult envelope and concurrent capture
The plain-text presentation in this requirement applies in default `--tool-mode direct`; codemode presentation is governed by CMD-017.
Executed commands SHALL return plain MCP text with available `exit_code:`,
`error:` on failure and abnormal `status:` metadata when applicable, followed
by nonempty `stdout:` and `stderr:` sections separated by a blank line. Streams
SHALL be raw text, not JSON strings or arrays, preserving line endings and final
unterminated text. Empty sections SHALL be omitted. Invalid UTF-8
uses replacement characters. No run handle, omission metadata or completed
transcript exists. Rejected requests and spawn failures fabricate no exit code.
Both pipes SHALL be drained concurrently. Nonzero exits retain both streams;
the error summary does not duplicate their contents. Adapter postconditions
may fail after a zero process exit.

#### Scenario: (CMD-003-a) Successful command returns full envelope
- **WHEN** a child exits zero after writing both streams
- **THEN** the result contains its exit code and both complete text streams
- **Implementation:** [`run_cmd`](../../cmd-mcp/src/command_output.rs)
- **Tests:** [`complete_concurrent_text`](../../cmd-mcp/tests/integration/complete_output.rs), [`complete_output`](../../git-mcp/tests/integration/complete_output.rs), [`complete_output`](../../github-mcp/tests/integration/complete_output.rs)

#### Scenario: (CMD-003-b) Concurrent streams do not deadlock
- **WHEN** a child writes more than pipe capacity to both streams
- **THEN** execution completes and both streams are captured
- **Implementation:** [`run_cmd`](../../cmd-mcp/src/command_output.rs)
- **Tests:** [`complete_concurrent_text`](../../cmd-mcp/tests/integration/complete_output.rs)

#### Scenario: (CMD-003-c) Non-zero exit keeps stderr out of the error string
- **WHEN** a child writes both streams and exits 42
- **THEN** the result preserves both streams and a short exit summary
- **Implementation:** [`run_cmd`](../../cmd-mcp/src/command_output.rs)
- **Tests:** [`process_errors`](../../cmd-mcp/tests/integration/complete_output.rs)

#### Scenario: (CMD-003-d) Spawn failure is reported
- **WHEN** the executable cannot be spawned
- **THEN** the result has an explicit error without an exit code
- **Implementation:** [`run_cmd`](../../cmd-mcp/src/command_output.rs)
- **Tests:** [`process_errors`](../../cmd-mcp/tests/integration/complete_output.rs)

#### Scenario: (CMD-003-e) Failed stdout-only command preserves stdout
- **WHEN** a child writes stdout only and exits nonzero
- **THEN** stdout remains complete and empty stderr is omitted
- **Implementation:** [`run_cmd`](../../cmd-mcp/src/command_output.rs)
- **Tests:** [`real_cargo_mcp_fmt_check_preserves_failure_stdout`](../../cargo-mcp/tests/integration/e2e_fmt_failure.rs)

### Requirement: CMD-004 Complete public tool surface
Public tools SHALL return complete redacted results for the requested operation
or remote page, subject only to explicit safety failures. No presentation-only
line cap, preview parameters, output inspection tools, retrieval IDs, cursors,
retention configuration or compatibility mode SHALL be exposed. Completed
output SHALL NOT be stored. Remote and catalog pagination remain explicit;
returning a result SHALL NOT repeat a command or automatically fetch another
remote page. Intentionally scoped summary endpoints retain their scope.

#### Scenario: (CMD-004-a) Product tools return complete output directly
- **WHEN** a client discovers and invokes an affected command tool
- **THEN** only the product tools are exposed and complete output is returned without inspection or reexecution
- **Implementation:** [`CargoServer`](../../cargo-mcp/src/main.rs)
- **Tests:** [`complete_output`](../../cargo-mcp/tests/integration/complete_output.rs), [`complete_output`](../../git-mcp/tests/integration/complete_output.rs), [`complete_output`](../../github-mcp/tests/integration/complete_output.rs), [`complete_output`](../../gradlew-mcp/tests/integration/complete_output.rs), [`complete_output`](../../ffmpeg-mcp/tests/integration/complete_output.rs)

### Requirement: CMD-005 Finite response limits with tail
Active command capture SHALL keep at most 16 MiB of combined stdout/stderr
bytes, discarding oldest bytes only on overflow while continuing to drain.
Standalone CLI application-result text SHALL fit 16 MiB including section
labels, formatting whitespace, applicable scalar escaping and metadata.
MCP tool responses SHALL additionally fit beneath the 16 MiB stdio message-boundary
ceiling after JSON encoding inside the MCP text field—including both JSON
escaping layers in codemode—while reserving space for the JSON-RPC and
`CallToolResult` envelope. Overflow SHALL return
an explicit incomplete/error result containing the most recent available
output, never an empty error merely because output exceeded the limit and
never partial output represented as complete success. Separate streams remain
identified and text truncation is on UTF-8 boundaries. Available capacity is
shared between streams, retaining both tails when both are busy. Deadline,
exit and capture-failure information remains honest. The ceiling is not a
process-RSS limit: active ring capacity, decoding, parsed JSON and serialization
scratch memory are additional but finite; completed output is not retained.
Successful REST bodies use the same 16 MiB raw-byte ceiling and return a
redacted diagnostic tail on overflow. Smaller internal protocol/error-body
bounds remain security controls, not presentation limits.

#### Scenario: (CMD-005-a) Capture overflow includes the tail
- **WHEN** a child emits more than 16 MiB
- **THEN** the drained result is explicitly incomplete and contains its output tail
- **Implementation:** [`Capture`](../../cmd-mcp/src/output.rs)
- **Tests:** none

#### Scenario: (CMD-005-b) Structured escaping and metadata count toward the limit
- **WHEN** scalar escaping or adapter metadata pushes the structured application result over 16 MiB
- **THEN** final serialization preserves diagnostic tails in a valid bounded YAML error result
- **Implementation:** [`serialize_structured`](../../cmd-mcp/src/output.rs)
- **Tests:** none

#### Scenario: (CMD-005-c) Busy streams retain both tails
- **WHEN** both stdout and stderr exceed their shared capture budget
- **THEN** the incomplete result retains both streams' tails within the combined raw and serialized ceilings
- **Implementation:** [`Capture`](../../cmd-mcp/src/output.rs)
- **Tests:** none

#### Scenario: (CMD-005-d) Raw tail starts at a UTF-8 boundary
- **WHEN** raw eviction cuts through a valid multibyte scalar
- **THEN** its remaining continuation bytes are discarded rather than represented as corrupted text
- **Implementation:** [`Capture`](../../cmd-mcp/src/output.rs)
- **Tests:** none

#### Scenario: (CMD-005-e) Structured whitespace counts toward the limit
- **WHEN** a REST payload fits the raw-body ceiling but exceeds 16 MiB after readable formatting
- **THEN** the returned structured text is bounded and explicitly incomplete, preserving the available diagnostic tail rather than presenting a partial payload as success
- **Implementation:** [`serialize_structured`](../../cmd-mcp/src/output.rs)
- **Tests:** none

#### Scenario: (CMD-005-f) Plain text response metadata counts toward the limit
- **WHEN** captured command text fits the raw-byte ceiling but metadata and section labels push the response over 16 MiB
- **THEN** the complete formatted response fits the ceiling with an explicit incomplete error and the available UTF-8 tail
- **Implementation:** [`serialize_execution`](../../cmd-mcp/src/output.rs)
- **Tests:** none

#### Scenario: (CMD-005-g) Adapter transport framing limits count encoding layers
- **WHEN** a command or companion-CLI result fits the 16 MiB raw capture ceiling but its direct or codemode MCP response exceeds the 16 MiB framing budget after JSON escaping and envelope overhead
- **THEN** shared serialization returns a bounded incomplete error with available stream tails and honest exit diagnostics, fitting results remain intact, and a subsequent request succeeds on the same connection
- **Implementation:** [bounded result serialization](../../cmd-mcp/src/output.rs), [companion CLI wrapper](../../cmd-mcp/src/cli_wrapper.rs), [OpenCode MCP adapter](../../opencode-mcp/src/mcp.rs)
- **Tests:** [`json_escape_overflow_returns_bounded_error_with_tail`](../../cmd-mcp/tests/integration/complete_output.rs), [`mcp_frame_limit_returns_incomplete_and_keeps_connection`](../../opencode-mcp/tests/e2e.rs), [`mcp_frame_limit_bounds_escape_heavy_response_in_both_modes`](../../sonarqube-rest-mcp/tests/integration/e2e.rs)

### Requirement: CMD-006 Unmodified text output
Below the safety ceiling, text SHALL NOT be split into presentation chunks,
reformatted, shortened, or decorated with part markers. Unicode, control
characters and long lines SHALL survive MCP transport encoding and decoding.

#### Scenario: (CMD-006-a) Long Unicode and escaped lines remain complete
- **WHEN** a child emits long Unicode lines and escape-heavy text
- **THEN** decoded output equals the original text without chunk markers
- **Implementation:** [`run_cmd`](../../cmd-mcp/src/command_output.rs)
- **Tests:** [`complete_concurrent_text`](../../cmd-mcp/tests/integration/complete_output.rs), [`complete_output`](../../github-mcp/tests/integration/complete_output.rs)

### Requirement: CMD-007 Nonblocking progress notifications
Requests carrying progress tokens SHALL receive best-effort increasing progress
updates with bounded text messages during capture. A bounded queue of eight
messages and nonblocking producers SHALL prevent slow peers from stalling
capture or extending the deadline. Without a token no notifications are sent.

#### Scenario: (CMD-007-a) Progress notifications arrive before the result
- **WHEN** a long-running child emits output with a progress token
- **THEN** increasing meaningful updates arrive before the result
- **Implementation:** [`run_cmd`](../../cmd-mcp/src/command_output.rs)
- **Tests:** [`real_cargo_mcp_reports_progress_before_success`](../../cargo-mcp/tests/integration/e2e_progress_timeout.rs)

#### Scenario: (CMD-007-b) Stalled peer does not stall capture
- **WHEN** delivery blocks while output is produced
- **THEN** capture continues without waiting for delivery
- **Implementation:** [`run_cmd`](../../cmd-mcp/src/command_output.rs)
- **Tests:** none

#### Scenario: (CMD-007-c) No token means no notifications
- **WHEN** the request has no progress token
- **THEN** no progress reporter is constructed
- **Implementation:** [`progress_reporter`](../../cmd-mcp/src/lib.rs)
- **Tests:** none

### Requirement: CMD-008 Timeout kill and reap
One monotonic deadline SHALL cover child startup, execution and output draining.
Expiry kills and reaps the direct child with a bounded cleanup wait and returns
available partial output directly with explicit incomplete timeout status.
If only inherited pipes remain open, the error identifies the draining phase.
Cancellation kills the direct child via kill-on-drop.

#### Scenario: (CMD-008-a) Deadline expiry reports the configured timeout
- **WHEN** a child exceeds its deadline
- **THEN** the result reports timed_out and includes available partial text
- **Implementation:** [`run_cmd`](../../cmd-mcp/src/command_output.rs)
- **Tests:** [`timeout_includes_partial_text`](../../cmd-mcp/tests/integration/complete_output.rs), [`real_cargo_mcp_returns_configured_timeout`](../../cargo-mcp/tests/integration/e2e_progress_timeout.rs)

#### Scenario: (CMD-008-b) Drain-phase deadline is separate
- **WHEN** a descendant keeps a pipe open after the child exits
- **THEN** deadline expiry identifies output draining and preserves partial text
- **Implementation:** [`run_cmd`](../../cmd-mcp/src/command_output.rs)
- **Tests:** none

#### Scenario: (CMD-008-c) Cancellation kills the child
- **WHEN** an active request is cancelled
- **THEN** the direct child is killed
- **Implementation:** [`run_cmd`](../../cmd-mcp/src/command_output.rs)
- **Tests:** none

### Requirement: CMD-009 Bounded protocol capture
`run_cmd_bounded` SHALL be the beginning-preserving capture used for commands whose
stdout is a protocol rather than human-facing output. Unlike the tail capture,
it keeps the start of stdout and reports overflow explicitly via per-stream
`stdout_overflow`/`stderr_overflow` flags, so callers cannot mistake a
valid-looking tail for a complete response. The caller's byte bound is capped
at the shared 1 MiB ceiling, the deadline covers execution and draining with
kill/reap on expiry, and a reader failure is treated as overflow. Consumers
(git-mcp, github-mcp, rm-mcp) use it for preflight reads with a
64 KiB bound and reject any overflow as an error.

#### Scenario: (CMD-009-a) Overflow is reported explicitly
- **WHEN** protocol output exceeds its requested bound
- **THEN** the prefix and explicit stream overflow flag are returned
- **Implementation:** [`run_cmd_bounded`](../../cmd-mcp/src/lib.rs)
- **Tests:** none

#### Scenario: (CMD-009-b) Timeout kills and reaps like the tail capture
- **WHEN** a protocol command exceeds its deadline
- **THEN** the child is killed and reaped with a timeout error
- **Implementation:** [`run_cmd_bounded`](../../cmd-mcp/src/lib.rs)
- **Tests:** none

#### Scenario: (CMD-009-c) Caller cannot disable the hard ceiling
- **WHEN** a caller requests more than 1 MiB
- **THEN** protocol capture remains capped at 1 MiB
- **Implementation:** [`run_cmd_bounded`](../../cmd-mcp/src/lib.rs)
- **Tests:** none

### Requirement: CMD-010 Bounded stdin-fed protocol
`run_cmd_bounded_with_stdin` feeds a caller-supplied byte payload to a child on
piped stdin before draining output, for parsers that must consume
configuration bytes without re-opening a mutable path (for example rm-mcp
feeding pinned repository `config` bytes to `git config --file -`).
The payload itself MUST already be bounded by the caller (consumers cap it at
64 KiB). One wall-clock deadline covers feeding, execution, and draining; a
feed-phase expiry kills and reaps the child and reports `timed out while
feeding input after N seconds`. A broken stdin pipe from a child that exits
before reading its input is not a protocol failure — the child's own exit
status is reported. Dropping the pipe delivers EOF to a child that reads until
end of input.

#### Scenario: (CMD-010-a) Payload round-trips through the child
- **WHEN** a child echoes its bounded input
- **THEN** captured stdout equals the input
- **Implementation:** [`run_cmd_bounded_with_stdin`](../../cmd-mcp/src/lib.rs)
- **Tests:** none

#### Scenario: (CMD-010-b) Early child exit does not mask its status
- **WHEN** a child exits nonzero without reading input
- **THEN** the child's own exit status is reported
- **Implementation:** [`run_cmd_bounded_with_stdin`](../../cmd-mcp/src/lib.rs)
- **Tests:** none

#### Scenario: (CMD-010-c) Stalled stdin consumer is killed at the deadline
- **WHEN** a child never drains piped input
- **THEN** the deadline kills/reaps it and identifies feeding input
- **Implementation:** [`run_cmd_bounded_with_stdin`](../../cmd-mcp/src/lib.rs)
- **Tests:** none

### Requirement: CMD-011 Streamable HTTP serving
`serve_http` SHALL serve the MCP protocol over Streamable HTTP (HTTP requests with
SSE-formatted responses) at the `/mcp` endpoint on the bound address, using
rmcp's `StreamableHttpService` mounted on an axum router. Each connecting
client gets its own session via the `LocalSessionManager`. The server shuts
down gracefully on Ctrl+C via a cancellation token. Before MCP dispatch, the
shared request policy SHALL require exactly one well-formed `Host` authority
whose host is `localhost`, the exact case-insensitive `host.docker.internal`
alias, or a numeric IPv4/IPv6 literal, with an optional port from 1 through
65535; missing, duplicate, malformed, URI-mismatched, invalid-port and other
DNS Host values SHALL receive a 4xx response. Any request with an `Origin`
header SHALL receive a 4xx response before MCP dispatch. RMCP's built-in
allowed-host check remains disabled only so existing explicit numeric
non-loopback and wildcard binds continue to work; the outer shared middleware
provides the Host enforcement.
Host and Origin checks are defense-in-depth, not authentication. Per-server
bind restrictions remain in force.

#### Scenario: (CMD-011-a) Client connects and gets a private session
- **WHEN** clients connect at /mcp
- **THEN** they can independently drive product tools
- **Implementation:** [`serve_http`](../../cmd-mcp/src/lib.rs)
- **Tests:** [`http_complete_results`](../../jira-rest-mcp/tests/integration/e2e.rs), [`http_private_sessions`](../../confluence-rest-mcp/tests/integration/e2e.rs), [`http_client_sessions`](../../zuul-rest-mcp/tests/integration/e2e.rs), [`http_client_sessions`](../../gerrit-rest-mcp/tests/integration/e2e.rs)

#### Scenario: (CMD-011-b) Graceful shutdown on Ctrl+C
- **WHEN** SIGINT is received
- **THEN** the shared cancellation token shuts serving down gracefully
- **Implementation:** [`serve_http`](../../cmd-mcp/src/lib.rs)
- **Tests:** none

#### Scenario: (CMD-011-c) Host and Origin headers fail closed
- **WHEN** a request has a missing, duplicate, malformed, URI-mismatched,
  invalid-port or other DNS `Host`, or any `Origin` header
- **THEN** the shared server returns 4xx before creating an MCP session or
  reaching the server handler, while localhost, the exact case-insensitive
  `host.docker.internal` alias and numeric-IP authorities can initialize sessions
- **Implementation:** [Shared request policy](../../cmd-mcp/src/http.rs), [`serve_http`](../../cmd-mcp/src/lib.rs)
- **Tests:** [`shared_http_host_and_origin_policy_precedes_session_creation`](../../cmd-mcp/tests/integration/http_transport.rs)

### Requirement: CMD-012 Sensitive attachment diagnostics
Native GitHub attachment-write output SHALL use its dedicated sanitized result
path. Returning complete ordinary output SHALL NOT expose raw sensitive native
diagnostics. Internal protocol and diagnostic safety bounds remain separate.

#### Scenario: (CMD-012-i) Attachment diagnostics remain sanitized
- **WHEN** a native attachment write succeeds or fails
- **THEN** only the sanitized result is returned, never raw native diagnostics
- **Implementation:** [`run_attachment_write`](../../github-mcp/src/attachments.rs)
- **Tests:** [`native_attachments_on_all_writes_and_agent_discovery`](../../github-mcp/tests/integration/native_attachments.rs), [`reports_partial_writes_and_sanitizes_native_failures`](../../github-mcp/tests/integration/native_attachments.rs)

### Requirement: CMD-013 Readable command responses
This readable presentation applies in default `--tool-mode direct`; codemode is governed by CMD-017.
Command metadata and labeled stdout/stderr SHALL be readable plain MCP text,
with physical log newlines rather than JSON escape sequences or line arrays.
Formatting SHALL NOT change captured stream text, including JSON-looking text,
blank lines, control characters or final unterminated lines. MCP transport framing
is unchanged. Section labels are presentation, not an unambiguous machine protocol;
child output is untrusted text and may itself contain header-like lines.

#### Scenario: (CMD-013-a) Plain command metadata with unchanged streams
- **WHEN** a command tool returns captured stdout and stderr
- **THEN** the response contains status metadata and raw labeled stream sections with physical newlines and exact stream text, without a JSON wrapper or arrays
- **Implementation:** [`serialize_execution`](../../cmd-mcp/src/output.rs)
- **Tests:** [`raw_multiline_response`](../../cmd-mcp/tests/integration/complete_output.rs), [`complete_output`](../../cargo-mcp/tests/integration/complete_output.rs), [`real_cargo_readable_preview`](../../cargo-mcp/tests/integration/complete_output.rs), [`complete_output`](../../git-mcp/tests/integration/complete_output.rs), [`complete_output`](../../github-mcp/tests/integration/complete_output.rs), [`complete_output`](../../gradlew-mcp/tests/integration/complete_output.rs), [`complete_output`](../../ffmpeg-mcp/tests/integration/complete_output.rs), [`missing_output_preserves_diagnostics`](../../ffmpeg-mcp/tests/integration/complete_output.rs)

### Requirement: CMD-014 Readable structured responses
This readable YAML contract applies in default `--tool-mode direct` and to standalone CLIs; `--tool-mode codemode` is governed by CMD-017.
Every repository MCP server SHALL return readable text content, not a JSON
document embedded in MCP text. Structured REST, catalog, removal, learning and specification
results SHALL use shared YAML presentation with indented fields and lists. For
CLI-first services these values SHALL be carried unchanged in native stdout
inside real command status/stdout/stderr presentation; removal outcomes remain
direct structured text.
Multiline scalar fields SHALL use physical literal-block lines when representable;
quoting/escaping SHALL preserve ambiguous strings, control characters, empty
collections and scalar types. Genuine strings SHALL NOT be recursively interpreted
as JSON. MCP request schemas and transport JSON framing remain unchanged.
Complete values and security postconditions remain authoritative; formatting is
subject to the shared finite response ceiling.

#### Scenario: (CMD-014-a) Typed values and multiline fields
- **WHEN** a structured result contains nested lists, typed scalars, ambiguous strings and multiline text
- **THEN** its readable text preserves the exact value tree and exposes normal multiline text as physical lines
- **Implementation:** [`serialize_structured`](../../cmd-mcp/src/output.rs)
- **Tests:** [`complete_response_output`](../../confluence-rest-mcp/tests/integration/e2e.rs) (real MCP command response asserts typed structured values and physical multiline text)

#### Scenario: (CMD-014-b) Structured tools return readable fields
- **WHEN** clients call REST, catalog, removal, learning or specification tools
- **THEN** returned MCP text uses readable structured fields rather than a JSON document or an encoded payload string, preserving the respective data and failure semantics
- **Implementation:** [`serialize_structured`](../../cmd-mcp/src/output.rs), [`serialize`](../../spec-mcp/src/main.rs), [`serialize_response`](../../rm-mcp/src/rm/server.rs)
- **Tests:** [`complete_response_output`](../../jira-rest-mcp/tests/integration/e2e.rs), [`catalog_progressive_disclosure`](../../jira-rest-mcp/tests/integration/e2e.rs), [`attachment_mode_safety`](../../jira-rest-mcp/tests/integration/e2e.rs), [`complete_response_output`](../../confluence-rest-mcp/tests/integration/e2e.rs), [`offline_progressive_catalog`](../../confluence-rest-mcp/tests/integration/e2e.rs), [`real_rm_mcp_removes_contents_in_the_request_directory`](../../rm-mcp/tests/integration/e2e.rs), [`readable_authority_text`](../../spec-mcp/tests/e2e_stdio.rs), [`complete_readable_payloads`](../../zuul-rest-mcp/tests/integration/e2e.rs), [`progressive_offline_discovery`](../../zuul-rest-mcp/tests/integration/e2e.rs), [`complete_readable_payloads`](../../gerrit-rest-mcp/tests/integration/e2e.rs), [`progressive_offline_discovery`](../../gerrit-rest-mcp/tests/integration/e2e.rs), [`discover_empty_repository`](../../learning-mcp/tests/stdio.rs)

### Requirement: CMD-015 CLI-first MCP adapters

The single-command adapter contract applies in default `--tool-mode direct`; standalone CLIs retain their native interface. `--tool-mode codemode` is governed by CMD-017.
Confluence, Jira, Gerrit, Zuul, Learning and Spec SHALL expose one lean args-only MCP command adapter per service invoking its fixed trusted companion CLI without a shell. Native top-level/subcommand help SHALL work offline; catalogs SHALL remain native progressive discovery, with Jira's configured runtime OpenAPI source as the explicit catalog-network exception. Native commands SHALL own domain validation. Adapters SHALL retain actual process exit status/stdout/stderr and the shared response ceiling, preserving native YAML payloads rather than JSON-encoding them. Startup executable, working directory, environment, credentials, authorization, CA/document snapshots and inherited directory capabilities SHALL not be request-overridable. Each adapter SHALL support a stable genuine Git linked worktree as its exact canonical startup directory; it SHALL not assume `.git` is a directory or retarget to a main/sibling checkout or universal path. Before each execution, the adapter SHALL verify that the process's current canonical directory still matches that pinned startup path. If its pathname has changed or become unavailable, it SHALL fail before child execution rather than reopening or retargeting the path. The diagnostic SHALL retain the `Server root pathname changed` prefix, identify that the startup directory was moved or is unavailable, and direct clients to reconnect or restart only the affected MCP server. Arguments exceeding 256 entries/64 KiB, containing NUL or malformed schema fields SHALL fail before execution. Native output under MCP SHALL reserve space for the total command and MCP envelope; standalone output retains the 16 MiB ceiling.

Writer cancellation, caller-future drop and process deadline SHALL request cooperative cleanup before a bounded five-second forced-termination fallback. Async writers SHALL unwind owned cleanup; synchronous writers SHALL check cancellation between bounded writes/publication. Forced termination, crashes or uninterruptible filesystem operations MAY leave residual state and SHALL be reported without claiming successful cleanup. Existing external CLI wrappers SHALL retain their original execution contract.

At startup, a shared resolver SHALL scan the server process's `PATH` entries in
order for the fixed companion basename and select the first candidate that can
be canonicalized to a regular executable file. Empty and relative entries SHALL
be resolved against the canonical startup working directory. Candidates that
cannot be inspected/canonicalized or are not regular executable files SHALL be
skipped. Only when no `PATH` candidate qualifies SHALL the resolver try the
matching executable beside the actual MCP binary; if neither location yields
one, startup SHALL fail with an actionable diagnostic. The selected canonical
pathname, not an immutable file identity, SHALL be pinned for the server
lifetime. Later `PATH` changes, selected CLI configuration failures, and child
spawn failures SHALL NOT trigger relookup or fallback.

#### Scenario: (CMD-015-a) Native CLI discovery
- **WHEN** users request top-level/subcommand help and offline discovery through native binaries
- **THEN** native help works without credentials/network; Jira catalog discovery requires its configured OpenAPI source but no Jira credentials, while other catalogs remain offline; discovery returns complete structured values without writing repository records
- **Implementation:** [Shared args](../../cmd-mcp/src/cli_args.rs), [CLI example](../../confluence-rest-mcp/src/bin/confluence-cli.rs)
- **Tests:** [Confluence](../../confluence-rest-mcp/tests/integration/cli.rs), [Jira](../../jira-rest-mcp/tests/integration/cli.rs), [Gerrit](../../gerrit-rest-mcp/tests/integration/cli.rs), [Zuul](../../zuul-rest-mcp/tests/integration/cli.rs), [Learning](../../learning-mcp/tests/cli.rs), [Spec](../../spec-mcp/tests/cli.rs)

#### Scenario: (CMD-015-b) Literal MCP forwarding
- **WHEN** clients discover an adapter and invoke native help/discovery, unknown commands or shell-metacharacter arguments
- **THEN** one lean args-only tool reports real CLI streams/exit codes, preserves successful native output and never interprets arguments as shell commands
- **Implementation:** [Wrapper](../../cmd-mcp/src/cli_wrapper.rs), [Capture](../../cmd-mcp/src/output.rs)
- **Tests:** [Confluence CLI contract](../../confluence-rest-mcp/tests/integration/cli.rs), [Jira CLI contract](../../jira-rest-mcp/tests/integration/cli.rs), [Gerrit CLI contract](../../gerrit-rest-mcp/tests/integration/cli.rs), [Zuul CLI contract](../../zuul-rest-mcp/tests/integration/cli.rs), [Learning CLI contract](../../learning-mcp/tests/cli.rs), [Spec CLI contract](../../spec-mcp/tests/cli.rs)

#### Scenario: (CMD-015-c) Pinned startup configuration
- **WHEN** requests attempt startup flag overrides, malformed schemas, oversized/NUL arguments, the configured CA file changes, or the remote Jira OpenAPI source changes after startup
- **THEN** invalid requests fail without execution/writes and a configured adapter retains its pinned trust material and Jira document snapshot
- **Implementation:** [Pinned CLI state](../../cmd-mcp/src/cli_wrapper.rs)
- **Tests:** [Confluence CLI contract](../../confluence-rest-mcp/tests/integration/cli.rs), [Jira CLI contract](../../jira-rest-mcp/tests/integration/cli.rs), [Gerrit CLI contract](../../gerrit-rest-mcp/tests/integration/cli.rs), [Zuul CLI contract](../../zuul-rest-mcp/tests/integration/cli.rs), [Learning CLI contract](../../learning-mcp/tests/cli.rs), [Spec CLI contract](../../spec-mcp/tests/cli.rs), [CA snapshot](../../confluence-rest-mcp/tests/integration/e2e.rs), [Jira OpenAPI snapshot](../../jira-rest-mcp/tests/integration/e2e.rs)

#### Scenario: (CMD-015-d) Companion executable dependency
- **WHEN** a copied production MCP binary has no eligible fixed-name companion on startup `PATH` and none beside the MCP binary
- **THEN** startup fails with an actionable missing-companion diagnostic before serving or modifying records
- **Implementation:** [Companion resolution](../../cmd-mcp/src/cli_wrapper.rs)
- **Tests:** [Confluence CLI contract](../../confluence-rest-mcp/tests/integration/cli.rs), [Jira CLI contract](../../jira-rest-mcp/tests/integration/cli.rs), [Gerrit CLI contract](../../gerrit-rest-mcp/tests/integration/cli.rs), [Zuul CLI contract](../../zuul-rest-mcp/tests/integration/cli.rs), [Learning CLI contract](../../learning-mcp/tests/cli.rs), [Spec CLI contract](../../spec-mcp/tests/cli.rs)

#### Scenario: (CMD-015-e) Cooperative writer cancellation
- **WHEN** actual MCP cancellation notifications interrupt active native downloads or generated repair
- **THEN** owned partial/lock/temp state is cleaned without deleting known replacements or altering authored sources, and subsequent operations remain usable
- **Implementation:** [Cooperative lifecycle](../../cmd-mcp/src/cli_cancel.rs), [Repair cleanup](../../learning-mcp/src/storage.rs), [Download cleanup](../../jira-rest-mcp/src/download.rs)
- **Tests:** [Download cancellation](../../jira-rest-mcp/tests/integration/e2e.rs)

#### Scenario: (CMD-015-f) Dropped callers and parent deadlines
- **WHEN** the actual wrapper caller future is dropped or its independent process deadline expires while a native writer remains active
- **THEN** cooperative cancellation removes the owned partial destination, returns an honest timeout for the deadline case without forced termination when responsive, and leaves subsequent commands usable
- **Implementation:** [Execution ownership](../../cmd-mcp/src/cli_cancel.rs), [CLI wrapper](../../cmd-mcp/src/cli_wrapper.rs)
- **Tests:** [External writer lifecycle](../../jira-rest-mcp/tests/integration/e2e.rs)

#### Scenario: (CMD-015-g) Stable linked worktree startup
- **WHEN** an adapter starts from a genuine linked worktree whose `.git` entry is a file and receives normal native CLI requests
- **THEN** requests run with that exact linked-worktree startup root while the args-only schema and pinned startup options remain unchanged
- **Implementation:** [Pinned CLI working directory](../../cmd-mcp/src/cli_wrapper.rs)
- **Tests:** [Confluence](../../confluence-rest-mcp/tests/integration/cli.rs), [Jira](../../jira-rest-mcp/tests/integration/cli.rs), [Gerrit](../../gerrit-rest-mcp/tests/integration/cli.rs), [Zuul](../../zuul-rest-mcp/tests/integration/cli.rs), [Learning](../../learning-mcp/tests/cli.rs), [Spec](../../spec-mcp/tests/cli.rs)

#### Scenario: (CMD-015-h) Changed startup root fails closed
- **WHEN** the startup worktree pathname is renamed while an adapter remains alive and a client requests native help
- **THEN** the request fails before child execution with the actionable root-change diagnostic and cannot write into or retarget to a replacement or sibling root
- **Implementation:** [Pinned CLI working directory](../../cmd-mcp/src/cli_wrapper.rs)
- **Tests:** [Confluence](../../confluence-rest-mcp/tests/integration/cli.rs), [Jira](../../jira-rest-mcp/tests/integration/cli.rs), [Gerrit](../../gerrit-rest-mcp/tests/integration/cli.rs), [Zuul](../../zuul-rest-mcp/tests/integration/cli.rs), [Learning](../../learning-mcp/tests/cli.rs), [Spec](../../spec-mcp/tests/cli.rs)

#### Scenario: (CMD-015-i) PATH-first companion resolution
- **WHEN** startup `PATH` contains ordered missing, unusable and eligible fixed-name candidates, or no eligible candidate
- **THEN** selection uses the first eligible canonical regular executable on `PATH`, anchors empty/relative entries at the canonical startup cwd, and skips unusable candidates; the sibling is tried only when no `PATH` candidate qualifies, startup fails actionably if neither location has one, the selected canonical pathname remains pinned, and a selected CLI configuration failure does not retry another candidate
- **Implementation:** [Companion resolution](../../cmd-mcp/src/cli_wrapper.rs)
- **Tests:** [Confluence CLI contract](../../confluence-rest-mcp/tests/integration/cli.rs), [Jira CLI contract](../../jira-rest-mcp/tests/integration/cli.rs), [Gerrit CLI contract](../../gerrit-rest-mcp/tests/integration/cli.rs), [Zuul CLI contract](../../zuul-rest-mcp/tests/integration/cli.rs), [Learning CLI contract](../../learning-mcp/tests/cli.rs), [Spec CLI contract](../../spec-mcp/tests/cli.rs)

### Requirement: CMD-016 Sensitive caller arguments in diagnostics
The compatibility `CallTimer::new_with_args` entry point SHALL retain its API
without formatting or logging caller-supplied arguments, which may contain
credentials or private paths. It MAY log only the fixed tool name and timing
metadata. This diagnostic change SHALL NOT suppress or redirect the command
runner's ordinary stdout contract.

#### Scenario: (CMD-016-a) Caller arguments stay out of stderr diagnostics
- **WHEN** the production `cargo-mcp` stdio server receives a blocked `publish` request containing synthetic credential and private-path arguments, followed by an allowed native `build`
- **THEN** captured server stderr contains timing metadata but not the request markers, and the native build stdout remains unchanged in the MCP result
- **Implementation:** [`CallTimer::new_with_args`](../../cmd-mcp/src/lib.rs)
- **Tests:** [`real_cargo_mcp_does_not_log_caller_arguments`](../../cargo-mcp/tests/integration/e2e_safety.rs)

### Requirement: CMD-017 Dual-mode MCP tool exposure

All 17 MCP servers SHALL accept the standardized startup flag `--tool-mode <direct|codemode>`, defaulting to `direct`. Startup MUST reject invalid values and `--help` SHALL document the flag. Mode SHALL be fixed at startup: no model-callable mode switch or client auto-detection SHALL be exposed.

The external native-tool wrappers `git-mcp`, `github-mcp`, `cargo-mcp`, `gradlew-mcp`, `android-mcp`, `ffmpeg-mcp` and `blender-mcp` SHALL preserve their existing command tool or tools and their schemas in both modes. In codemode they SHALL return bounded JSON `CmdResult` values, and `pr_merge_watch` SHALL return bounded watch JSON.

The repository-owned domain servers `rm-mcp`, `spec-mcp`, `learning-mcp`, `herdr-mcp`, `opencode-mcp`, `confluence-rest-mcp`, `gerrit-rest-mcp`, `zuul-rest-mcp`, `sonarqube-rest-mcp` and `jira-rest-mcp` SHALL expose only typed semantic operations in codemode, preserving `jira_jql_watch` in both modes and omitting write-gated `jira_assign_self` and Herdr mutation tools when started without `--write`. Confluence, Gerrit and Zuul SHALL dynamically expose one tool per curated GET endpoint; SonarQube SHALL expose tools from its pinned startup metadata snapshot, or no endpoint tools without metadata. Their endpoint tools SHALL expose path and query parameters with native JSON scalar schemas (`string`, `integer`, `number`, `boolean`, plus applicable `enum`, numeric `minimum`/`maximum`, `default`, and `description` metadata) instead of generic `*_catalog` and `*_get` tools, serialize native JSON numbers and booleans to path/query values while rejecting mismatched primitive types, and enforce unknown-field and required-parameter checks. Discovery SHALL NOT grant execution authority: SonarQube GETs SHALL still verify live metadata. All domain servers MUST reject calls to tools outside the selected mode and return bounded JSON directly from native values without parsing YAML. Validation and authorization boundaries MUST be identical in both modes.

#### Scenario: (CMD-017-a) Startup tool mode selection and validation
- **WHEN** a client starts any server with default, explicit valid or invalid tool modes, or requests startup help
- **THEN** direct is the default, valid modes are fixed for the server lifetime, invalid modes fail before serving, and help documents the selection without a model-callable switch or client auto-detection
- **Implementation:** [Shared mode](../../cmd-mcp/src/lib.rs), [CLI adapter](../../cmd-mcp/src/cli_wrapper.rs), [Cargo startup](../../cargo-mcp/src/main.rs), [Jira startup](../../jira-rest-mcp/src/startup.rs)
- **Tests:** [`tool_mode_stdio`](../../git-mcp/tests/integration/tool_mode.rs), [`tool_mode_stdio`](../../github-mcp/tests/integration/tool_mode.rs), [`tool_mode_stdio`](../../cargo-mcp/tests/integration/tool_mode.rs), [`tool_mode_stdio`](../../gradlew-mcp/tests/integration/tool_mode.rs), [`tool_mode_stdio`](../../android-mcp/tests/integration/tool_mode.rs), [`startup_tool_modes_preserve_tool_and_present_results`](../../ffmpeg-mcp/tests/integration/complete_output.rs), [`tool_mode_startup_and_result_presentation`](../../herdr-mcp/tests/e2e.rs), [`tool_mode_startup_and_result_presentation`](../../opencode-mcp/tests/e2e.rs), [`tool_mode_startup_and_result_presentation`](../../blender-mcp/tests/e2e_stdio.rs), [`mode_isolation_and_approval`](../../rm-mcp/tests/integration/tool_mode.rs), [`tool_modes_and_repository_gate`](../../spec-mcp/tests/tool_mode.rs), [`tool_modes_and_pinned_repository`](../../learning-mcp/tests/tool_mode.rs), [`tool_modes`](../../confluence-rest-mcp/tests/integration/e2e.rs), [`tool_modes`](../../gerrit-rest-mcp/tests/integration/e2e.rs), [`tool_modes`](../../zuul-rest-mcp/tests/integration/e2e.rs), [`semantic_tool_mode_and_live_policy`](../../sonarqube-rest-mcp/tests/integration/e2e.rs), [`semantic_tool_mode_and_policies`](../../jira-rest-mcp/tests/integration/e2e.rs)

#### Scenario: (CMD-017-b) Native-tool wrappers preserve command interfaces and emit JSON in codemode
- **WHEN** a client discovers and invokes an external native-tool wrapper or the GitHub merge watch in either mode
- **THEN** existing tools and schemas remain unchanged, and codemode returns bounded JSON command results or watch JSON without changing execution boundaries
- **Implementation:** [Response serialization](../../cmd-mcp/src/output.rs), [Git handler](../../git-mcp/src/git_command/handler.rs), [GitHub handler](../../github-mcp/src/github/handler.rs)
- **Tests:** [`wrapper_mode_and_domain_json_responses`](../../cmd-mcp/tests/integration/complete_output.rs), [`json_escape_overflow_returns_bounded_error_with_tail`](../../cmd-mcp/tests/integration/complete_output.rs), [`tool_mode_stdio`](../../git-mcp/tests/integration/tool_mode.rs), [`tool_mode_stdio`](../../github-mcp/tests/integration/tool_mode.rs), [`tool_mode_stdio`](../../cargo-mcp/tests/integration/tool_mode.rs), [`tool_mode_stdio`](../../gradlew-mcp/tests/integration/tool_mode.rs), [`tool_mode_stdio`](../../android-mcp/tests/integration/tool_mode.rs), [`startup_tool_modes_preserve_tool_and_present_results`](../../ffmpeg-mcp/tests/integration/complete_output.rs), [`tool_mode_startup_and_result_presentation`](../../blender-mcp/tests/e2e_stdio.rs)

#### Scenario: (CMD-017-c) Repository-owned domain servers expose typed JSON operations and enforce identical authorization in codemode
- **WHEN** a client discovers and invokes domain tools in either mode, including REST endpoint tools, Herdr and OpenCode typed operations, out-of-mode tools and write-gated tools without startup write authorization
- **THEN** codemode exposes dynamic per-endpoint REST tools instead of generic catalog/get tools and typed semantic operations with directly serialized bounded JSON, retains Jira watch, omits unauthorized write-gated tools, rejects out-of-mode calls and enforces the same validation and authorization as direct mode
- **Implementation:** [CLI adapter](../../cmd-mcp/src/cli_wrapper.rs), [Removal server](../../rm-mcp/src/rm/server.rs), [Specification server](../../spec-mcp/src/main.rs), [Learning server](../../learning-mcp/src/server.rs), [Herdr server](../../herdr-mcp/src/server.rs), [OpenCode server](../../opencode-mcp/src/mcp.rs), [Jira server](../../jira-rest-mcp/src/lib.rs), [Confluence server](../../confluence-rest-mcp/src/lib.rs)
- **Tests:** [`wrapper_mode_and_domain_json_responses`](../../cmd-mcp/tests/integration/complete_output.rs), [`json_escape_overflow_returns_bounded_error_with_tail`](../../cmd-mcp/tests/integration/complete_output.rs), [`mode_isolation_and_approval`](../../rm-mcp/tests/integration/tool_mode.rs), [`tool_modes_and_repository_gate`](../../spec-mcp/tests/tool_mode.rs), [`tool_modes_and_pinned_repository`](../../learning-mcp/tests/tool_mode.rs), [`tool_mode_startup_and_result_presentation`](../../herdr-mcp/tests/e2e.rs), [`tool_mode_startup_and_result_presentation`](../../opencode-mcp/tests/e2e.rs), [`tool_modes`](../../confluence-rest-mcp/tests/integration/e2e.rs), [`tool_modes`](../../gerrit-rest-mcp/tests/integration/e2e.rs), [`tool_modes`](../../zuul-rest-mcp/tests/integration/e2e.rs), [`semantic_tool_mode_and_live_policy`](../../sonarqube-rest-mcp/tests/integration/e2e.rs), [`semantic_tool_mode_and_policies`](../../jira-rest-mcp/tests/integration/e2e.rs)
