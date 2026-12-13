# herdr Specification

[← All specifications](../README.md)

## Purpose

The `herdr` capability provides one narrow MCP boundary that invokes the
installed native Herdr CLI for allowlisted workspace, worktree and pane
operations. The wrapper does not manage Herdr's UI or service lifecycle; native
Herdr owns session, worktree-creation and Git-safety behavior. The wrapper
supplies a deterministic fallback destination only when `worktree create`
omits `--path`.

<!-- SPEC-MCP:CAPABILITY-OVERVIEW:START -->

## Capability overview

| Requirement | Scenarios |
| --- | ---: |
| [HERDR-001 Fixed native command boundary](#requirement-herdr-001-fixed-native-command-boundary) | 2 |
| [HERDR-002 Explicit context and mutation gate](#requirement-herdr-002-explicit-context-and-mutation-gate) | 2 |
| [HERDR-003 Stdio and numeric HTTP](#requirement-herdr-003-stdio-and-numeric-http) | 9 |
| [HERDR-004 OpenCode pane launch](#requirement-herdr-004-opencode-pane-launch) | 2 |

<!-- SPEC-MCP:CAPABILITY-OVERVIEW:END -->

## Requirements

### Requirement: HERDR-001 Fixed native command boundary

In direct mode the server SHALL expose exactly one `herdr_command` MCP tool whose only required input is `args: string[]`, and its tool and `args`-property descriptions SHALL advertise only `workspace list`, `worktree list/create/open/remove`, `pane list/split/close`, and `pane opencode`, and summarize their explicit targeting and startup write constraints. In codemode the server SHALL expose typed per-operation MCP tools (`herdr_workspace_list`, `herdr_worktree_list`, and `herdr_pane_list`, plus `herdr_worktree_create`, `herdr_worktree_open`, `herdr_worktree_remove`, `herdr_pane_split`, `herdr_pane_close`, and `herdr_pane_opencode` only when started with `--write`) and reject `herdr_command` and unauthorized write tools as unknown tools. Root and supported subcommand help SHALL be static and available without the native Herdr executable. Every non-help request SHALL directly invoke only the installed `herdr` executable with a literal argument array, never a shell or caller-selected executable, environment, working directory, socket, remote or global native mode. The constrained `pane opencode` operation MAY delegate its fixed, quoted command to the existing pane shell through native `herdr pane run` as specified by HERDR-004; it SHALL NOT expose raw shell input. The server SHALL return the bounded command result with native exit status, stdout and stderr: plain text in direct mode and JSON in codemode as specified by CMD-017. Native failures SHALL be marked as MCP tool errors without retries.

#### Scenario: (HERDR-001-a) Offline command discovery
- **WHEN** a client lists tools and requests root or supported subcommand help in direct mode while native Herdr is unavailable
- **THEN** it sees only the args-array `herdr_command` tool, its descriptions and static help identify only the supported operation families and summarize their target/write boundaries, and no native process is invoked
- **Implementation:** [MCP adapter](../../herdr-mcp/src/server.rs), [static CLI help](../../herdr-mcp/src/cli.rs)
- **Tests:** [Production stdio smoke](../../herdr-mcp/tests/e2e.rs)

#### Scenario: (HERDR-001-b) Native arguments remain literal
- **WHEN** a client requests a supported operation with values containing Unicode, spaces or shell metacharacters
- **THEN** only the native `herdr` executable receives those values as literal arguments and the response preserves the bounded native status and streams
- **Implementation:** [Fixed command execution](../../herdr-mcp/src/server.rs)
- **Tests:** [Production stdio smoke](../../herdr-mcp/tests/e2e.rs)

### Requirement: HERDR-002 Explicit context and mutation gate

`workspace list` SHALL be read-only. `worktree list`, `create` and `open` SHALL require exactly one explicit `--workspace ID` or absolute host `--cwd`; `open` SHALL also require exactly one `--path ABSOLUTE_HOST_PATH` or `--branch NAME`. `worktree remove` SHALL require only the exact child `--workspace ID` and SHALL NOT expose a force mode. `pane list` SHALL require `--workspace ID`; `pane split` SHALL require `--pane ID` and `--direction right|down`, MAY accept a finite ratio strictly between zero and one, MAY accept an absolute host `--cwd`, and MAY accept either `--focus` or `--no-focus`, but not both; `pane close` SHALL take exactly one positional pane ID; `pane opencode` SHALL take the explicit options defined by HERDR-004. `worktree create --path` SHALL remain an optional absolute literal native override, and its branch SHALL remain optional when that override is supplied. Without `--path`, `worktree create` SHALL require an explicit `--branch`, run read-only native `worktree list` with the caller's explicit context, and derive `<parent(repo_root)>/.worktrees/<repo_name>/<branch-slug>` from the returned `result.source.repo_root` and `result.source.repo_name`. The slug SHALL preserve alphanumeric characters, `_` and `-`, replacing all other characters with `-`. The wrapper SHALL re-anchor native create with `--cwd repo_root`; a failed query or invalid/missing main-root/name metadata SHALL prevent create. The wrapper SHALL NOT invoke Git or create directories, and SHALL NOT infer the main root from its process cwd, a selected linked checkout, or native relative worktree-directory configuration. Mutations (`worktree create/open/remove`, `pane split/close`, and `pane opencode`) SHALL be disabled unless `--write` is selected at server startup. Unknown flags and unsupported operations, including force removal, pane creation/removal aliases, raw pane input (`pane run`, `pane send-text`, `pane send-keys`), and `agent start`, SHALL fail before native execution. The wrapper SHALL delegate removal and pane behavior to native Herdr and SHALL NOT retry, roll back or maintain worktree/pane state. Native worktree creation SHALL open the resulting workspace/root pane, and the wrapper SHALL NOT issue an additional pane split automatically.

#### Scenario: (HERDR-002-a) Implicit targets and unsafe arguments are rejected
- **WHEN** a caller omits or combines required contexts, supplies relative host paths or option-like values, or requests an unknown flag or unsupported operation
- **THEN** the tool returns an error before invoking native Herdr and never selects the focused workspace or pane
- **Implementation:** [Native CLI grammar](../../herdr-mcp/src/cli.rs), [operation validation](../../herdr-mcp/src/native/validation.rs)
- **Tests:** [Read-only and unsafe-input smoke](../../herdr-mcp/tests/e2e.rs)

#### Scenario: (HERDR-002-b) Write-enabled actions use only the allowlist
- **WHEN** a read-only server receives a mutation, a write-enabled server receives an unsupported mutation, or a write-enabled server started inside a registered linked checkout receives an explicit-context `worktree create` with an explicit branch and no path
- **THEN** read-only startup rejects mutations and the write-enabled server rejects unsupported operations before native execution; supported create queries main-repository metadata through the caller's explicit workspace/host cwd, uses the deterministic sibling path anchored to the returned main root rather than the linked-checkout process cwd, returns the full native result, and invokes no Git command or directory creation. Query failure or invalid metadata prevents create, while an explicit absolute `--path` remains a literal native override
- **Implementation:** [Request preparation and mutation gate](../../herdr-mcp/src/native/mod.rs), [operation validation](../../herdr-mcp/src/native/validation.rs)
- **Tests:** [`explicit_wildcard_http_serves_read_only_commands_with_and_without_write`](../../herdr-mcp/tests/e2e.rs), [`read_only_gate_unsafe_inputs_and_bind_policy`](../../herdr-mcp/tests/e2e.rs), [`stdio_discovery_and_allowlisted_commands`](../../herdr-mcp/tests/e2e.rs), [`write_enabled_allowlist_rejects_unsupported_commands`](../../herdr-mcp/tests/e2e.rs)

### Requirement: HERDR-003 Stdio and numeric HTTP

The server SHALL use stdio when started without `--bind`. With `--bind`, it
SHALL serve the standard RMCP Streamable HTTP service at `/mcp` with a local
session manager and the shared Host/Origin request policy. Before MCP dispatch,
the policy SHALL require one well-formed `Host` authority for `localhost`, the
exact case-insensitive `host.docker.internal` alias, or a numeric IPv4/IPv6
literal, with an optional port from 1 through 65535; missing, duplicate,
malformed, URI-mismatched, invalid-port and other DNS Host values SHALL receive
a 4xx response. Any request with an `Origin` header SHALL receive a 4xx response
before MCP dispatch. RMCP's built-in allowed-host check remains disabled only so
numeric non-loopback and wildcard bind modes continue to work; shared middleware
replaces that enforcement. These checks are defense-in-depth, not authentication.
The bind SHALL parse as a numeric `SocketAddr`; hostnames and invalid addresses
SHALL be rejected before serving. Any valid numeric address, including
non-loopback addresses, SHALL be accepted independently of `--write`. A bare
`--bind` SHALL default to `127.0.0.1:8080`. HTTP SHALL NOT add authentication;
binding is not authorization, and `--write` SHALL remain the gate for mutations.
The optional startup `--session` SHALL pin a native Herdr session name for that
server process, while the native `HERDR_SOCKET_PATH` and `HERDR_SESSION`
environment settings MAY remain inherited and SHALL never be changeable per tool
call. `--timeout-seconds` SHALL default to the shared 300-second command timeout
and accept only 1 through 1800 seconds.

#### Scenario: (HERDR-003-a) Stdio is the default transport
- **WHEN** a client starts `herdr-mcp` in default direct mode without `--bind`
- **THEN** the server exposes the single Herdr command tool over the child's stdio streams
- **Implementation:** [Transport startup](../../herdr-mcp/src/main.rs)
- **Tests:** [`startup_timeout_defaults_and_bounds_are_validated`](../../herdr-mcp/tests/e2e.rs), [`stdio_discovery_and_allowlisted_commands`](../../herdr-mcp/tests/e2e.rs)

#### Scenario: (HERDR-003-b) Hostname and invalid HTTP binds fail
- **WHEN** the server starts with a hostname or malformed HTTP bind in read-only or `--write` mode
- **THEN** startup fails before serving because the bind must be a numeric socket address
- **Implementation:** [Numeric socket-address validation](../../herdr-mcp/src/transport.rs)
- **Tests:** [Bind-policy smoke](../../herdr-mcp/tests/e2e.rs)

#### Scenario: (HERDR-003-c) Loopback HTTP serves MCP requests
- **WHEN** a client connects to `/mcp` on a direct-mode server started with an explicit numeric loopback bind
- **THEN** it completes MCP initialization, discovers the single command tool, and receives a successful result from an allowlisted read-only command
- **Implementation:** [HTTP server startup](../../herdr-mcp/src/transport.rs)
- **Tests:** [Production stdio and HTTP smoke](../../herdr-mcp/tests/e2e.rs)

#### Scenario: (HERDR-003-d) Explicit numeric non-loopback HTTP binds serve MCP requests in either write mode
- **WHEN** the server starts in direct mode with a numeric non-loopback bind such as `0.0.0.0:8080`, with or without `--write`, and a client connects to `/mcp`
- **THEN** it completes MCP initialization, discovers the single command tool, and receives a successful result from an allowlisted read-only command; `--write` continues to control mutations
- **Implementation:** [HTTP server startup and numeric socket-address validation](../../herdr-mcp/src/transport.rs)
- **Tests:** [Production wildcard HTTP smoke](../../herdr-mcp/tests/e2e.rs)

#### Scenario: (HERDR-003-e) Bare --bind resolves to the loopback default address
- **WHEN** a production server starts with bare `--bind` while `127.0.0.1:8080` is occupied
- **THEN** startup fails before serving and reports that exact address with the underlying bind error
- **Implementation:** [Bare-bind parsing](../../herdr-mcp/src/main.rs), [HTTP bind diagnostics](../../herdr-mcp/src/transport.rs)
- **Tests:** [Bare-bind occupied-address smoke](../../herdr-mcp/tests/e2e.rs)

#### Scenario: (HERDR-003-f) Docker clients use host HTTP directly without a relay
- **WHEN** a host server starts read-only with an explicit numeric non-loopback
  HTTP bind and a Docker client connects directly to `/mcp` using
  `host.docker.internal` as the URL hostname
- **THEN** the client uses the exact case-insensitive `host.docker.internal`
  Host authority, completes MCP initialization, discovers the single command
  tool, and receives a successful result from `workspace list` without a relay
  such as `socat`
- **Implementation:** [HTTP server startup](../../herdr-mcp/src/transport.rs)
- **Tests:** [Opt-in Docker HTTP smoke](../../herdr-mcp/tests/docker_http.rs) (direct marker present; the test is `#[ignore]` and requires a Docker daemon plus curl image)

#### Scenario: (HERDR-003-g) Startup session prefixes native calls
- **WHEN** a server starts with `--session NAME` and receives a supported native command
- **THEN** the native invocation forwards `--session NAME` before that command's arguments
- **Implementation:** [Native request execution](../../herdr-mcp/src/server.rs)
- **Tests:** [Production stdio smoke](../../herdr-mcp/tests/e2e.rs)

#### Scenario: (HERDR-003-h) Hostile HTTP headers fail before native execution
- **WHEN** an initialized HTTP session receives a tool call with a missing,
  duplicate, malformed, invalid-port or other DNS Host, or any Origin header
- **THEN** the server returns 4xx before native Herdr runs, while localhost, the
  exact case-insensitive `host.docker.internal` alias and numeric-IP Host values
  can initialize sessions
- **Implementation:** [Shared request policy](../../cmd-mcp/src/http.rs), [Herdr HTTP startup](../../herdr-mcp/src/transport.rs)
- **Tests:** [`http_host_and_origin_policy_rejects_before_native_execution`](../../herdr-mcp/tests/e2e.rs)

#### Scenario: (HERDR-003-i) Startup timeout defaults and bounds are validated
- **WHEN** a client starts the server without `--timeout-seconds` or with values at either accepted endpoint, zero, an out-of-range value, or a nonnumeric value
- **THEN** startup help reports the 300-second default, the default and accepted endpoints serve stdio MCP requests and run an allowed native command, and invalid timeout values fail before native execution
- **Implementation:** [`main`](../../herdr-mcp/src/main.rs), [`parse_timeout_seconds`](../../cmd-mcp/src/cli_args.rs)
- **Tests:** [`startup_timeout_defaults_and_bounds_are_validated`](../../herdr-mcp/tests/e2e.rs)

### Requirement: HERDR-004 OpenCode pane launch

`pane opencode` SHALL require exactly one explicit `--pane ID` and exactly one
`--prompt TASK`. It SHALL accept an optional `--launcher LAUNCHER`, whose value
SHALL be exactly `opencode` or `opencode-` followed by a nonempty ASCII suffix
matching `[A-Za-z0-9_-]+`, and whose default SHALL be `opencode`. It SHALL also
accept an optional `--agent NAME`, which SHALL be nonempty ASCII matching
`[A-Za-z0-9_-]+`. A leading-hyphen agent SHALL be accepted with either
`--agent=-name` or `--agent -name`. No other option or positional argument SHALL
be accepted. `--pane` SHALL use the same nonempty, non-option, control-free value
rule as `pane split --pane`. `--prompt` SHALL use the same value rule as
`--pane`, so it SHALL be a single line and SHALL NOT contain a backslash. The
operation SHALL be mutating and SHALL be rejected before native execution unless
the server was started with `--write`. A valid request SHALL invoke the native
`herdr` executable exactly once, with the configured `--session` prefix when
present, using the argument vector `pane run PANE_ID CMD`. `CMD` SHALL be one
argument with the exact command text
`LAUNCHER mini [--agent NAME] --prompt POSIX_QUOTED_TASK ; LAUNCHER -c`, with no
trailing command punctuation. The selected launcher SHALL be used in both
command positions. The optional agent SHALL be included only on `mini`, with
ordinary agents emitted as `--agent NAME` and leading-hyphen agents encoded as
`--agent=-NAME` so each remains one literal CLI value. Omitting `--agent` SHALL
leave OpenCode's configured default agent unchanged; the wrapper SHALL NOT
select an agent by default. TASK SHALL be single-quoted so every embedded `'` is
written as `'\''`. The semicolon SHALL unconditionally attempt `LAUNCHER -c`
even when `mini` exits nonzero and SHALL NOT be replaced with a success-dependent
separator such as `&&`. With no launcher or agent option, the command SHALL
remain exactly `opencode mini --prompt POSIX_QUOTED_TASK ; opencode -c`. Because
`--prompt` SHALL NOT contain a backslash and the launcher and agent values are
restricted to shell-word-safe ASCII, the encoding SHALL evaluate literally in
POSIX-compatible shells; the production-boundary E2E test SHALL verify this
through `/bin/sh`, and no fish compatibility is claimed. The wrapper SHALL
invoke only the specified native argument array; it SHALL NOT start an auxiliary
shell or accept a raw pane command, and SHALL NOT wait for, poll, retry, track,
or roll back OpenCode or pane state. The native result SHALL be returned as the
bounded command result; a successful `pane run` result SHALL mean that Herdr
accepted the typed line, not that either OpenCode command completed. No live
compatibility claim is made for `mini` or `-c`. Safe-name validation SHALL NOT
be described as a guarantee of executable identity; documentation SHALL
instruct operators to trust the target host pane's `PATH` executable.

#### Scenario: (HERDR-004-a) Write-enabled launch types one quoted OpenCode command into the pane
- **WHEN** a write-enabled server receives `pane opencode` with an explicit pane and a single-line prompt, using no launcher option, `--launcher opencode`, or an allowed `opencode-` suffix, with no agent or an allowed optional agent, including an agent beginning with `-`
- **THEN** native Herdr receives exactly one `pane run PANE_ID CMD` invocation with the configured session prefix; `CMD` uses the selected launcher for both `mini` and `-c` (defaulting to `opencode`), passes any optional agent only to `mini`, preserves the configured default agent when omitted, and evaluates in a POSIX shell to the exact two launcher argv calls with the prompt literal and unexpanded; `-c` is attempted after a nonzero `mini` exit; the tool returns one bounded native result
- **Implementation:** [Pane launch argument builder](../../herdr-mcp/src/native/argv.rs)
- **Tests:** [Production stdio launch smoke](../../herdr-mcp/tests/e2e.rs)

#### Scenario: (HERDR-004-b) Invalid or read-only launches are rejected before native execution
- **WHEN** a read-only server receives `pane opencode`, or a write-enabled server receives a malformed request with a missing required value, duplicate or unknown option, extra positional argument, an empty launcher, `opencode-` without a suffix, a launcher outside exact `opencode` or `opencode-` plus nonempty ASCII `[A-Za-z0-9_-]+`, an empty agent or agent outside `[A-Za-z0-9_-]+`, an invalid pane/prompt value (including empty or option-like values), or a prompt containing a newline, a backslash, or other control character
- **THEN** the tool returns an error before invoking native Herdr, and no native process is started
- **Implementation:** [Pane launch grammar](../../herdr-mcp/src/cli.rs), [operation validation](../../herdr-mcp/src/native/validation.rs), [write gate](../../herdr-mcp/src/native/mod.rs)
- **Tests:** [Production stdio launch rejection smoke](../../herdr-mcp/tests/e2e.rs)
