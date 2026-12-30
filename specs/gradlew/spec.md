# gradlew Specification

[← All specifications](../README.md)

## Purpose

The `gradlew` capability is the `gradlew-mcp` MCP server that wraps a project's
Gradle wrapper (`gradlew`) for AI assistant use. It exposes one tool,
`gradlew_command`, which runs a wrapper task with optional arguments. By
default the forced safety flags disable the Gradle daemon, require offline
mode, and disable the build cache; each forced flag is omitted when the
matching startup flag is given. It blocks destructive tasks and executes
through the shared cmd-mcp bounded-capture conventions.

<!-- SPEC-MCP:CAPABILITY-OVERVIEW:START -->

## Capability overview

| Requirement | Scenarios |
| --- | ---: |
| [GRADLEW-001 Wrapper invocation with forced default safety flags](#requirement-gradlew-001-wrapper-invocation-with-forced-default-safety-flags) | 4 |
| [GRADLEW-002 Blocked gradlew tasks](#requirement-gradlew-002-blocked-gradlew-tasks) | 3 |

<!-- SPEC-MCP:CAPABILITY-OVERVIEW:END -->

## Requirements

### Requirement: GRADLEW-001 Wrapper invocation with forced default safety flags
`gradlew_command` SHALL run the project's Gradle wrapper: `cwd/gradlew` when a
request `cwd` is supplied, resolving relative paths from the server process
directory, otherwise `./gradlew` relative to the server process directory. A
supplied `cwd` that does not resolve SHALL return an `Invalid cwd` error without
falling back to the server process wrapper. A registered Git linked checkout is
a valid request directory whether specified with an absolute path or a path
relative to the server process directory, and its own `gradlew` SHALL be selected.
The wrapper is spawned directly with `.arg(...)` and no shell. By
default the server forces `--no-daemon --offline --no-build-cache`; each
forced flag is omitted when the corresponding startup CLI flag is given
(`--daemon`, `--online`, `--build-cache`). The task and additional arguments
follow the forced flags. Output follows the shared command response (plain text in direct mode, JSON in codemode per CMD-017) with
the shared 16 MiB combined capture/result ceilings with explicit incomplete tails on overflow, progress notifications, and the hard
`--timeout-seconds` deadline (default 300, range 1..=1800) with kill/reap on
expiry.

#### Scenario: (GRADLEW-001-a) Default invocation forces all safety flags
- **WHEN** a server started without `--daemon`, `--online`, or `--build-cache` runs `gradlew_command(command="build", args=["--info"])`
- **THEN** `./gradlew --no-daemon --offline --no-build-cache build --info` is spawned directly with no shell
- **Implementation:** [`GradlewServer::gradlew_command`](../../gradlew-mcp/src/main.rs)
- **Tests:** [`real_gradlew_mcp_forwards_safe_arguments_and_blocks_clean`](../../gradlew-mcp/tests/integration/e2e_stdio.rs)

#### Scenario: (GRADLEW-001-b) Startup flags disable the corresponding forced flags
- **WHEN** a server is started with `--daemon --online --build-cache`
- **THEN** the corresponding forced flags (`--no-daemon`, `--offline`, `--no-build-cache`) are omitted from every invocation
- **Implementation:** [`GradlewServer::gradlew_command`](../../gradlew-mcp/src/main.rs)
- **Tests:** [`real_gradlew_mcp_omits_startup_disabled_safety_flags`](../../gradlew-mcp/tests/integration/e2e_stdio.rs)

#### Scenario: (GRADLEW-001-c) Request cwd selects the wrapper
- **WHEN** a request supplies an absolute or server-process-relative path to a valid project `cwd`, including an actual registered Git linked checkout, or supplies a `cwd` that does not resolve
- **THEN** the selected project's wrapper is spawned with its canonical directory as the working directory; a `cwd` that does not resolve returns an `Invalid cwd` error without selecting the server process wrapper
- **Implementation:** [`GradlewServer::gradlew_command`](../../gradlew-mcp/src/main.rs)
- **Tests:** [`real_gradlew_mcp_forwards_safe_arguments_and_blocks_clean`](../../gradlew-mcp/tests/integration/e2e_stdio.rs)

#### Scenario: (GRADLEW-001-d) Long-running tasks hit the configured deadline
- **WHEN** a wrapper task runs longer than the startup `--timeout-seconds` value
- **THEN** the direct child is killed and reaped and the result reports the timeout
- **Implementation:** [`GradlewServer::gradlew_command`](../../gradlew-mcp/src/main.rs), [`run_cmd`](../../cmd-mcp/src/lib.rs)
- **Tests:** [`real_gradlew_mcp_kills_and_reaps_timed_out_child`](../../gradlew-mcp/tests/integration/e2e_stdio.rs)

### Requirement: GRADLEW-002 Blocked gradlew tasks
The tasks `clean`, `publish`, `publishToMavenLocal`, and `shell` SHALL be blocked
before any process is spawned, each with its own error message. `clean`,
`publish`, and `shell` name why the task is dangerous (build-output deletion,
artifact deployment, interactive code-execution REPL); `publishToMavenLocal`
is blocked with the plain `Blocked dangerous gradlew publishToMavenLocal`
message, which does not explain why. Gradle supports abbreviated task names,
which may match a blocked task depending on project configuration.

#### Scenario: (GRADLEW-002-a) Blocked task returns an error without spawning
- **WHEN** a request calls `gradlew_command(command="clean")`
- **THEN** the compact result contains only the error `Blocked dangerous gradlew clean (deletes build outputs)` and no wrapper process is spawned
- **Implementation:** [`check_gradlew_safety`](../../gradlew-mcp/src/main.rs)
- **Tests:** [`real_gradlew_mcp_forwards_safe_arguments_and_blocks_clean`](../../gradlew-mcp/tests/integration/e2e_stdio.rs)

#### Scenario: (GRADLEW-002-b) Each blocked task has its own message
- **WHEN** requests name `publish`, `publishToMavenLocal`, or `shell`
- **THEN** each is blocked with its own error message; `publish` and `shell` name why they are dangerous, while `publishToMavenLocal` returns the plain `Blocked dangerous gradlew publishToMavenLocal` without an explanation
- **Implementation:** [`check_gradlew_safety`](../../gradlew-mcp/src/main.rs)
- **Tests:** [`real_gradlew_mcp_forwards_safe_arguments_and_blocks_clean`](../../gradlew-mcp/tests/integration/e2e_stdio.rs)

#### Scenario: (GRADLEW-002-c) Unlisted tasks are not blocked by the task check
- **WHEN** a request calls `gradlew_command(command="build")` or `gradlew_command(command="tasks")`
- **THEN** the task passes the safety check and runs (abbreviated task names may still match a blocked task via Gradle's own abbreviation rules)
- **Implementation:** [`check_gradlew_safety`](../../gradlew-mcp/src/main.rs)
- **Tests:** [`real_gradlew_mcp_forwards_safe_arguments_and_blocks_clean`](../../gradlew-mcp/tests/integration/e2e_stdio.rs)
