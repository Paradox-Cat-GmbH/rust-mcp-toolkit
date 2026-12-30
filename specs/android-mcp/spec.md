# android-mcp Specification

[← All specifications](../README.md)

## Purpose

The Android capability provides a native CLI and thin MCP adapter for installed
Android device and profiling tools. It does not install or vendor those tools.

<!-- SPEC-MCP:CAPABILITY-OVERVIEW:START -->

## Capability overview

| Requirement | Scenarios |
| --- | ---: |
| [ANDROID-001 Entrypoint forwarding](#requirement-android-001-entrypoint-forwarding) | 2 |
| [ANDROID-002 Help and setup](#requirement-android-002-help-and-setup) | 2 |
| [ANDROID-003 Adapter contract](#requirement-android-003-adapter-contract) | 5 |

<!-- SPEC-MCP:CAPABILITY-OVERVIEW:END -->

## Requirements

### Requirement: ANDROID-001 Entrypoint forwarding

`android-cli` SHALL accept exactly the fixed external entrypoints `adb`,
`record_android_trace`, `java_heap_dump`, `heap_profile`, `cpu_profile`, and
`trace_processor` as its first argument. It SHALL invoke the installed matching
entrypoint directly on Unix, forwarding subsequent arguments unchanged without
host-shell evaluation, filtering, quoting changes, or an adb write gate. On Windows it SHALL
invoke `adb.exe` directly and invoke each profiler or trace processor script through
`python3.exe` or `python.exe` with the selected extensionless or `.py` script path
followed by unchanged caller arguments. Unknown entrypoints
SHALL be rejected without spawning a helper. Native stdout, stderr and exit status
SHALL be preserved. External failures SHALL retain native diagnostics and include
a generic setup hint without falsely classifying the failure as a missing dependency.

#### Scenario: (ANDROID-001-a) Literal native forwarding
- **WHEN** a caller invokes each supported external entrypoint with literal arguments including adb mutation and shell metacharacters
- **THEN** the matching installed entrypoint receives the exact argument boundaries, no host shell interprets them, and native stdout, stderr and status are preserved
- **Implementation:** [Android CLI](../../android-mcp/src/lib.rs)
- **Tests:** [`cli_forwards_native_entrypoints`](../../android-mcp/tests/integration/e2e.rs)

#### Scenario: (ANDROID-001-b) Unknown entrypoint is rejected
- **WHEN** a caller supplies an unknown first argument
- **THEN** the CLI fails without invoking an external helper
- **Implementation:** [Android CLI](../../android-mcp/src/lib.rs)
- **Tests:** [`cli_forwards_native_entrypoints`](../../android-mcp/tests/integration/e2e.rs)

### Requirement: ANDROID-002 Help and setup

Root help SHALL list the six entrypoints and `performance-setup` offline without
requiring helpers. Native entrypoint help SHALL be forwarded to the installed
entrypoint. `performance-setup` SHALL work offline and show dependency checks for
adb, Python, the four profiler scripts and the skills trace processor wrapper,
with setup guidance links to the Android profiler skill and its recording,
environment and Perfetto setup references. It SHALL NOT install dependencies.
Missing-dependency diagnostics SHALL point to `performance-setup`.
Checks SHALL inspect PATH without running external commands or querying devices;
on Windows the Python check SHALL accept either `python3.exe` or `python.exe`, and
script checks SHALL accept extensionless or `.py` names.
An unrelated missing helper SHALL NOT prevent adb use. The installed skill root
is an absolute directory containing `SKILL.md`, and its supplied wrapper is at
`$SKILL_ROOT/references/perfetto/bin/trace_processor`. Upstream tools may download
prebuilts during ordinary forwarding; setup itself SHALL NOT download anything.

#### Scenario: (ANDROID-002-a) Offline discovery and missing dependencies
- **WHEN** a caller requests root help and performance setup without the installed helpers, and then requests a missing entrypoint
- **THEN** root help lists the entrypoints, setup reports dependency checks and links, and the missing-dependency error directs the caller to performance-setup
- **Implementation:** [Android CLI](../../android-mcp/src/lib.rs)
- **Tests:** [`cli_discovery_and_missing_dependencies`](../../android-mcp/tests/integration/e2e.rs)

#### Scenario: (ANDROID-002-b) Native help is forwarded
- **WHEN** a caller supplies `--help` after a supported entrypoint
- **THEN** the installed entrypoint receives it unchanged rather than static wrapper help
- **Implementation:** [Android CLI](../../android-mcp/src/lib.rs)
- **Tests:** [`cli_forwards_native_entrypoints`](../../android-mcp/tests/integration/e2e.rs)

### Requirement: ANDROID-003 Adapter contract

`android-mcp` SHALL use the shared CLI wrapper to expose exactly one
`android_command` tool with only required `args: string[]`, using stdio by
default and optional numeric loopback-only HTTP. Its description SHALL warn that
adb is unrestricted including device shell and that upstream tools run with host
privileges. Command responses SHALL use the shared bounded output, timeout and
cancellation behavior. Native failures SHALL preserve diagnostics and include a
generic setup hint; missing dependencies SHALL point to `performance-setup`.
Timeout and cancellation terminate the direct helper, not necessarily its
descendants, device activity, or daemonized sessions, and do not guarantee rollback.

#### Scenario: (ANDROID-003-a) Stdio tool contract and execution
- **WHEN** a client starts the production server over stdio, lists tools and invokes Android commands
- **THEN** it sees only the args-only tool and its trust warning, and observes literal native results and failure guidance
- **Implementation:** [Android MCP adapter](../../android-mcp/src/lib.rs), [shared CLI wrapper](../../cmd-mcp/src/cli_wrapper.rs)
- **Tests:** [`mcp_stdio_contract`](../../android-mcp/tests/integration/e2e.rs)

#### Scenario: (ANDROID-003-b) HTTP bind rejects non-loopback
- **WHEN** the server starts with a non-loopback HTTP bind
- **THEN** it fails before serving
- **Implementation:** [Android MCP adapter](../../android-mcp/src/lib.rs)
- **Tests:** [`mcp_rejects_non_loopback_bind`](../../android-mcp/tests/integration/e2e.rs)

#### Scenario: (ANDROID-003-c) Deadline terminates a long command
- **WHEN** a command exceeds the configured server timeout
- **THEN** the server returns a timeout rather than waiting for the native command to complete
- **Implementation:** [Android MCP adapter](../../android-mcp/src/lib.rs), [shared CLI wrapper](../../cmd-mcp/src/cli_wrapper.rs)
- **Tests:** [`mcp_stdio_contract`](../../android-mcp/tests/integration/e2e.rs)

#### Scenario: (ANDROID-003-d) Cancellation terminates the direct helper
- **WHEN** an MCP client cancels an active command
- **THEN** the direct helper is terminated and the server remains available
- **Implementation:** [Android MCP adapter](../../android-mcp/src/lib.rs), [shared CLI wrapper](../../cmd-mcp/src/cli_wrapper.rs)
- **Tests:** [`mcp_cancellation_reaps_helper`](../../android-mcp/tests/integration/e2e.rs)

#### Scenario: (ANDROID-003-e) Loopback HTTP serves independent sessions
- **WHEN** two clients initialize independently at `/mcp` on a numeric loopback bind and one disconnects
- **THEN** both discover the Android tool and execute native commands, and the remaining client continues to execute commands after the first closes
- **Implementation:** [Android MCP adapter](../../android-mcp/src/lib.rs), [shared HTTP transport](../../cmd-mcp/src/http.rs)
- **Tests:** [`mcp_loopback_http_sessions`](../../android-mcp/tests/integration/e2e.rs)
