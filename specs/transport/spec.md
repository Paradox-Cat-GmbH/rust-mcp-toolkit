# transport Specification

[← All specifications](../README.md)

## Purpose

The `transport` capability captures the cross-cutting MCP transport behavior
shared by every server in the workspace: stdio as the default transport,
Streamable HTTP with per-client sessions, the shared Host/Origin checks used by
cmd-mcp-based transports, GitHub's custom HTTP transport and Herdr, the
per-server loopback policies that apply to HTTP binds, and the no-shell
direct-execution model used for every child process.

<!-- SPEC-MCP:CAPABILITY-OVERVIEW:START -->

## Capability overview

| Requirement | Scenarios |
| --- | ---: |
| [TRANS-001 Stdio default transport](#requirement-trans-001-stdio-default-transport) | 3 |
| [TRANS-002 Streamable HTTP sessions at /mcp](#requirement-trans-002-streamable-http-sessions-at-mcp) | 4 |
| [TRANS-003 Per-server HTTP loopback policies](#requirement-trans-003-per-server-http-loopback-policies) | 4 |
| [TRANS-004 No-shell command execution](#requirement-trans-004-no-shell-command-execution) | 4 |

<!-- SPEC-MCP:CAPABILITY-OVERVIEW:END -->

## Requirements

### Requirement: TRANS-001 Stdio default transport
Every server (cargo-mcp, git-mcp, gradlew-mcp, github-mcp,
ffmpeg-mcp, rm-mcp, spec-mcp, learning-mcp, jira-rest-mcp, confluence-rest-mcp, zuul-rest-mcp, gerrit-rest-mcp, sonarqube-rest-mcp, herdr-mcp, opencode-mcp, android-mcp, blender-mcp) SHALL communicate over stdin/stdout by default:
the MCP client spawns the binary as a child process and speaks the MCP protocol
over its standard streams. No `--bind` flag is required.

#### Scenario: (TRANS-001-a) A server started without --bind serves over stdio
- **WHEN** an MCP client spawns `git-mcp` (or any other server) as a child without `--bind`
- **THEN** the server speaks the MCP protocol over the child's stdin/stdout
- **Implementation:** [`main`](../../git-mcp/src/main.rs), [`main`](../../jira-rest-mcp/src/main.rs), [`main`](../../confluence-rest-mcp/src/main.rs), [`main`](../../zuul-rest-mcp/src/main.rs), [`main`](../../gerrit-rest-mcp/src/main.rs), [`main`](../../sonarqube-rest-mcp/src/main.rs), [`main`](../../android-mcp/src/main.rs), [`main`](../../blender-mcp/src/main.rs)
- **Tests:** [`real_cargo_mcp_reports_progress_before_success`](../../cargo-mcp/tests/integration/e2e_progress_timeout.rs), [`real_cargo_mcp_returns_configured_timeout`](../../cargo-mcp/tests/integration/e2e_progress_timeout.rs), [`real_ffmpeg_mcp_converts_fixture_without_overwrite_traversal_or_blocked_options`](../../ffmpeg-mcp/tests/integration/e2e_stdio.rs), [`real_git_mcp_pushes_and_applies_stash_in_allowed_repository`](../../git-mcp/tests/integration/e2e_stash_apply.rs), [`real_git_mcp_pulls_clean_main_before_branch_setup`](../../git-mcp/tests/integration/e2e_stash_apply.rs), [`real_gradlew_mcp_forwards_safe_arguments_and_blocks_clean`](../../gradlew-mcp/tests/integration/e2e_stdio.rs), [`native_read_commands_and_discovery`](../../github-mcp/tests/integration/e2e_stdio.rs), [`legacy_client_receives_progress_before_gh_command_result`](../../github-mcp/tests/integration/e2e_progress.rs), [`discover_empty_repository`](../../learning-mcp/tests/stdio.rs), [`startup_directory_is_only_learning_repository`](../../learning-mcp/tests/stdio.rs), [`real_rm_mcp_removes_contents_in_the_request_directory`](../../rm-mcp/tests/integration/e2e.rs), [`stdio_discovery_and_allowlisted_commands`](../../herdr-mcp/tests/e2e.rs), [`startup_help_and_tool_schema_are_offline`](../../opencode-mcp/tests/e2e.rs), [`spec_mcp_validates_actual_repository_over_stdio`](../../spec-mcp/tests/e2e_stdio.rs), [`get_isolation_and_authentication`](../../jira-rest-mcp/tests/integration/e2e.rs), [`supported_reads_and_encoding`](../../confluence-rest-mcp/tests/integration/e2e.rs), [`allowed_reads_and_authentication`](../../zuul-rest-mcp/tests/integration/e2e.rs), [`allowed_reads_and_encoding`](../../gerrit-rest-mcp/tests/integration/e2e.rs), [`authenticated_encoded_reads`](../../sonarqube-rest-mcp/tests/integration/e2e.rs), [`mcp_stdio_contract`](../../android-mcp/tests/integration/e2e.rs), [`literal_arguments_cwd_and_results_over_stdio`](../../blender-mcp/tests/e2e_stdio.rs)

#### Scenario: (TRANS-001-b) Client configuration is a local command
- **WHEN** a client is configured with `"type": "local"` and a `command` array naming the server binary
- **THEN** the client spawns the binary and communicates over stdio
- **Implementation:** [`main`](../../git-mcp/src/main.rs)
- **Tests:** none (the adjacent Git E2E cases exercise MCP stdio but do not assert local JSON client configuration)

#### Scenario: (TRANS-001-c) Lifecycle diagnostics never use protocol stdout and never leak repository data
- **WHEN** a spec-mcp server starts, serves a list or validation request, and quits over the stdio transport
- **THEN** stdout carries only MCP protocol frames and lifecycle messages stay on stderr without dumping repository contents
- **Implementation:** [`main`](../../spec-mcp/src/main.rs), [`SpecServer::list`](../../spec-mcp/src/main.rs), [`SpecServer::validate`](../../spec-mcp/src/main.rs)
- **Tests:** none

### Requirement: TRANS-002 Streamable HTTP sessions at /mcp
With `--bind`, an HTTP-capable server listens on the given TCP address and
SHALL serve the MCP protocol over Streamable HTTP (HTTP requests with
SSE-formatted responses) at `/mcp`, using rmcp's `StreamableHttpService`
mounted on an axum router. Each connecting client gets its own session via the
`LocalSessionManager`, and the server shuts down gracefully on Ctrl+C. The
shared `cmd-mcp` transport, GitHub's custom HTTP transport and Herdr SHALL accept
only a single `Host` authority for `localhost`, the exact case-insensitive
`host.docker.internal` alias, or a numeric IPv4/IPv6 literal, with an optional
port from 1 through 65535; requests without an authority or with duplicate,
malformed, URI-mismatched, invalid-port or other DNS-valued Host authorities
SHALL receive a 4xx response before MCP dispatch. Every request carrying an
`Origin` header SHALL likewise receive a 4xx response before dispatch. Their
shared outer middleware replaces RMCP's loopback-only built-in host check so
numeric non-loopback and wildcard binds remain available where each server
permits them. These checks are defense-in-depth, not authentication; existing
bind and per-server write-mode policies remain unchanged. Other server-specific
HTTP transports keep their separately defined policies.

#### Scenario: (TRANS-002-a) Clients connect to /mcp and get private sessions
- **WHEN** a server is started with `--bind 127.0.0.1:9090` and two clients connect to `http://127.0.0.1:9090/mcp`
- **THEN** each client drives its own fresh server instance over the MCP protocol
- **Implementation:** [`serve_http`](../../cmd-mcp/src/lib.rs), [Herdr Streamable HTTP service](../../herdr-mcp/src/transport.rs), [Android server](../../android-mcp/src/lib.rs)
- **Tests:** [`http_complete_results`](../../jira-rest-mcp/tests/integration/e2e.rs), [`http_private_sessions`](../../confluence-rest-mcp/tests/integration/e2e.rs), [`http_client_sessions`](../../zuul-rest-mcp/tests/integration/e2e.rs), [`http_client_sessions`](../../gerrit-rest-mcp/tests/integration/e2e.rs), [`legacy_http_clients_keep_independent_sessions_in_both_modes`](../../github-mcp/tests/integration/e2e_http.rs), [`http_learning_tools_and_private_sessions`](../../learning-mcp/tests/transport.rs), [Spec HTTP adapter](../../spec-mcp/tests/http.rs), [`mcp_loopback_http_sessions`](../../android-mcp/tests/integration/e2e.rs)

#### Scenario: (TRANS-002-b) Remote client configuration points at /mcp
- **WHEN** a client is configured with `"type": "remote"` and a URL of the bound address
- **THEN** the client connects to the Streamable HTTP endpoint at `/mcp`
- **Implementation:** [`serve_http`](../../cmd-mcp/src/lib.rs)
- **Tests:** none

#### Scenario: (TRANS-002-c) Ctrl+C shuts the server down gracefully
- **WHEN** the server process receives SIGINT
- **THEN** the cancellation token cancels in-flight sessions and the server exits cleanly
- **Implementation:** [`serve_http`](../../cmd-mcp/src/lib.rs), [`serve_http`](../../github-mcp/src/transport.rs)
- **Tests:** [`modern_http_streams_are_isolated_abortable_and_shutdown_cleanly`](../../github-mcp/tests/integration/e2e_merge_events.rs)

#### Scenario: (TRANS-002-d) Host and Origin headers fail before MCP dispatch
- **WHEN** a Streamable HTTP request uses a missing, duplicate, malformed,
  URI-mismatched, invalid-port or other DNS Host authority, or includes any
  Origin header
- **THEN** the server returns 4xx before creating a session or reaching the MCP
  handler, while localhost, the exact case-insensitive `host.docker.internal`
  alias and numeric-IP authorities still initialize sessions
- **Implementation:** [Shared request policy](../../cmd-mcp/src/http.rs), [`serve_http`](../../cmd-mcp/src/lib.rs), [GitHub custom transport](../../github-mcp/src/transport.rs)
- **Tests:** [`shared_http_host_and_origin_policy_precedes_session_creation`](../../cmd-mcp/tests/integration/http_transport.rs), [`http_host_and_origin_policy_rejects_before_gh_execution`](../../github-mcp/tests/integration/e2e_http.rs) (related GitHub-specific evidence carries only its GHMCP scenario marker), [`http_host_and_origin_policy_rejects_before_native_execution`](../../herdr-mcp/tests/e2e.rs)

### Requirement: TRANS-003 Per-server HTTP loopback policies
Loopback policy differs by server and mode. `github-mcp`, `rm-mcp`,
`ffmpeg-mcp`, `jira-rest-mcp`, `confluence-rest-mcp`, `zuul-rest-mcp`,
`gerrit-rest-mcp`, `sonarqube-rest-mcp`, `learning-mcp`, `spec-mcp`, `android-mcp`, and `blender-mcp` SHALL
reject non-loopback HTTP binds at startup in every mode. HTTP is not an
authentication boundary: these servers can expose configured backend data,
write files, or mutate repositories. `git-mcp` rejects non-loopback binds only when
started with `--write`; read-only git-mcp accepts any bind. `cargo-mcp`,
and `gradlew-mcp` accept any bind address. `herdr-mcp` accepts any valid numeric
`SocketAddr`, including non-loopback addresses, independently of `--write`;
its HTTP endpoint has no authentication, and `--write` continues to gate its
allowlisted mutations.

#### Scenario: (TRANS-003-a) Always-loopback servers refuse non-loopback binds
- **WHEN** `github-mcp`, `rm-mcp`, `ffmpeg-mcp`, `jira-rest-mcp`, `confluence-rest-mcp`, `zuul-rest-mcp`, `gerrit-rest-mcp`, `sonarqube-rest-mcp`, `learning-mcp`, `spec-mcp`, `android-mcp`, or `blender-mcp` is started with `--bind 0.0.0.0:8080`
- **THEN** startup fails with a loopback-only refusal
- **Implementation:** [`validate_bind_loopback`](../../github-mcp/src/github/startup.rs), [`validate_bind_addr`](../../rm-mcp/src/rm/server.rs), [`validate_bind_addr`](../../ffmpeg-mcp/src/ffmpeg/server.rs), [`validate_bind_addr`](../../spec-mcp/src/main.rs), [`main`](../../jira-rest-mcp/src/main.rs), [`main`](../../confluence-rest-mcp/src/main.rs), [`main`](../../zuul-rest-mcp/src/main.rs), [`main`](../../gerrit-rest-mcp/src/main.rs), [`main`](../../sonarqube-rest-mcp/src/main.rs), [`main`](../../learning-mcp/src/main.rs), [Android server](../../android-mcp/src/lib.rs), [`main`](../../blender-mcp/src/main.rs)
- **Tests:** [`startup_rejections`](../../jira-rest-mcp/tests/integration/e2e.rs), [`startup_validation`](../../confluence-rest-mcp/tests/integration/e2e.rs), [`startup_validation`](../../zuul-rest-mcp/tests/integration/e2e.rs), [`startup_validation`](../../gerrit-rest-mcp/tests/integration/e2e.rs), [`bind_and_configuration_safety`](../../sonarqube-rest-mcp/tests/integration/e2e.rs), [`startup_rejections`](../../learning-mcp/tests/transport.rs), [Spec bind policy](../../spec-mcp/tests/http.rs), [`non_loopback_binds_are_refused_in_both_modes`](../../github-mcp/tests/integration/e2e_http.rs), [`mcp_rejects_non_loopback_bind`](../../android-mcp/tests/integration/e2e.rs), [`rejects_non_loopback_bind`](../../blender-mcp/tests/e2e_stdio.rs)
  (direct markers cover 10 of the 12 named services; rm and FFmpeg have no credited direct test evidence)

#### Scenario: (TRANS-003-b) git-mcp restricts binds only in write mode
- **WHEN** `git-mcp --write --bind 0.0.0.0:9090` is started
- **THEN** startup fails with the write-mode loopback refusal; without `--write` the same bind starts successfully
- **Implementation:** [`validate_bind_for_write`](../../git-mcp/src/main.rs)
- **Tests:** none

#### Scenario: (TRANS-003-c) Unrestricted servers accept any bind
- **WHEN** `cargo-mcp` or `gradlew-mcp` is started with `--bind 0.0.0.0:9090`
- **THEN** startup succeeds and the server listens on the address
- **Implementation:** [`main`](../../cargo-mcp/src/main.rs), [`main`](../../gradlew-mcp/src/main.rs)
- **Tests:** none

#### Scenario: (TRANS-003-d) Herdr serves numeric non-loopback binds in either write mode
- **WHEN** `herdr-mcp` is started with a numeric non-loopback bind such as `0.0.0.0:8080`, with or without `--write`
- **THEN** startup succeeds and the server serves MCP requests; the bind does not change the `--write` mutation gate
- **Implementation:** [`validate_bind`](../../herdr-mcp/src/transport.rs), [`serve_http`](../../herdr-mcp/src/transport.rs)
- **Tests:** [Production wildcard HTTP smoke](../../herdr-mcp/tests/e2e.rs)

### Requirement: TRANS-004 No-shell command execution
Every command-executing server SHALL spawn only its documented base binary (`git`, `gh`, `cargo`,
`gradlew`, `ffmpeg`, the fixed companion `confluence-cli`, `jira-cli`, `gerrit-cli`,
`zuul-cli`, `sonarqube-cli`, `learning-cli`, `spec-cli`, `android-cli`, `blender`, the native Herdr `herdr` CLI, the native OpenCode `opencode` CLI, or the bounded Git authorization
subprocess; rm-mcp spawns no shell at all and deletes filesystem-only) via
`Command::new(...)` with `.arg(...)`, which passes arguments directly to the OS
via `execve` semantics — the wrapper SHALL NOT spawn a shell as its direct child.
Shell metacharacters such as `;`, `&&`, `|`, and `$()` remain literal arguments
at that boundary. `android-cli` in turn invokes the fixed installed helper selected
by its entrypoint, as specified by [Android](../android-mcp/spec.md); adb itself
may execute device shell commands. Herdr's constrained `pane opencode` operation delegates a fixed
command to the existing pane shell through native `herdr pane run`; only its
allowlisted launcher and validated options are used, and the task is POSIX-quoted
as specified by HERDR-004. This delegation SHALL NOT expose arbitrary shell
commands or caller-selected executables. Children
that do not require input are spawned with closed (`null`) stdin: they see
immediate EOF and can never read or consume the MCP transport's stdin in stdio
mode (the bounded stdin-fed subprocess variant pipes input explicitly and is
unchanged). Server-owned CLIs needing a pinned directory capability MAY receive
that trusted directory through their stdin handle; they SHALL not consume user
input or the MCP protocol stream through it. Per-call cooperative cancellation
uses only a private server-owned marker, never caller-selected executable/input.

#### Scenario: (TRANS-004-a) Gradlew arguments preserve literal values
- **WHEN** a `gradlew` tool request supplies arguments containing shell metacharacters
- **THEN** those characters are passed as literal argument bytes and never interpreted by a shell
- **Implementation:** [`run_cmd`](../../cmd-mcp/src/lib.rs)
- **Tests:** [`real_gradlew_mcp_forwards_safe_arguments_and_blocks_clean`](../../gradlew-mcp/tests/integration/e2e_stdio.rs)

#### Scenario: (TRANS-004-c) Only the base binary can be spawned
- **WHEN** any tool call runs
- **THEN** the server's direct child executable is its documented base binary, never a shell or another program
- **Implementation:** [`CargoServer::cargo_command`](../../cargo-mcp/src/main.rs), [`GitServer::git_command`](../../git-mcp/src/git_command/handler.rs), [`GradlewServer::gradlew_command`](../../gradlew-mcp/src/main.rs), [`GitHubServer::gh_command`](../../github-mcp/src/github/handler.rs), [`build_ffmpeg_command`](../../ffmpeg-mcp/src/ffmpeg/policy.rs), [`git_command`](../../rm-mcp/src/rm/repository.rs), [Fixed companion CLI](../../cmd-mcp/src/cli_wrapper.rs), [Herdr command adapter](../../herdr-mcp/src/server.rs), [`blender_command`](../../blender-mcp/src/main.rs)
- **Tests:** none

#### Scenario: (TRANS-004-d) Children that do not require input receive closed stdin
- **WHEN** a tool call spawns a command that does not require input while the server is serving over the stdio transport
- **THEN** the child's stdin is closed (immediate EOF, zero readable bytes), so it can never read or consume the MCP transport's stdin
- **Implementation:** [`run_cmd`](../../cmd-mcp/src/lib.rs), [`run_bounded_capture`](../../cmd-mcp/src/lib.rs)
- **Tests:** [`run_cmd_children_receive_closed_stdin`](../../cmd-mcp/tests/integration/stdin_isolation.rs)

#### Scenario: (TRANS-004-e) Companion CLI arguments remain literal
- **WHEN** clients pass a shell-metacharacter-bearing unknown command through a companion CLI adapter
- **THEN** the native parser rejects that literal command, reports a real nonzero process result and does not execute the injected shell fragment
- **Implementation:** [Literal CLI forwarding](../../cmd-mcp/src/cli_wrapper.rs)
- **Tests:** [Confluence](../../confluence-rest-mcp/tests/integration/cli.rs), [Jira](../../jira-rest-mcp/tests/integration/cli.rs), [Gerrit](../../gerrit-rest-mcp/tests/integration/cli.rs), [Zuul](../../zuul-rest-mcp/tests/integration/cli.rs), [SonarQube](../../sonarqube-rest-mcp/tests/integration/cli.rs), [Learning](../../learning-mcp/tests/cli.rs), [Spec](../../spec-mcp/tests/cli.rs)
