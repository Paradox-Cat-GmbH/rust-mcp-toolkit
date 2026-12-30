# cargo Specification

[← All specifications](../README.md)

## Purpose

The `cargo` capability is the `cargo-mcp` MCP server that wraps the `cargo`
CLI for AI assistant use. It exposes one tool, `cargo_command`, which runs
build/check/fmt/run/bench-style cargo subcommands with optional arguments,
blocks write and dependency-modifying commands (including aliases), and
executes everything through the shared cmd-mcp bounded-capture conventions.

<!-- SPEC-MCP:CAPABILITY-OVERVIEW:START -->

## Capability overview

| Requirement | Scenarios |
| --- | ---: |
| [CARGO-001 Cargo command execution](#requirement-cargo-001-cargo-command-execution) | 8 |
| [CARGO-002 Blocked cargo commands](#requirement-cargo-002-blocked-cargo-commands) | 7 |

<!-- SPEC-MCP:CAPABILITY-OVERVIEW:END -->

## Requirements

### Requirement: CARGO-001 Cargo command execution
`cargo_command` SHALL spawn the literal `cargo` binary with `Command::new("cargo")`
plus the subcommand and each caller argument via `.arg(...)` — no shell is
involved, so shell metacharacters are literal argument characters. Requests
carry `command`, optional `args`, and optional `cwd` (canonicalized via `canonicalize_cwd`; omitted or null `cwd` leaves execution in the server process current working directory, invalid or nonexistent `cwd` returns a `CmdResult` error beginning `Invalid cwd <input>:` without spawning cargo). Preview parameters and inspection tools are not exposed.
Output follows the shared command response (plain text in direct mode, JSON in codemode per CMD-017) with concurrent stdout/stderr
capture and complete text under the shared 16 MiB capture/result ceilings,
explicit incomplete errors with output tails on overflow, progress notifications when a token is
supplied, and the hard `--timeout-seconds` deadline (default 300, range
1..=1800) under which the direct child is killed and reaped on expiry. The
non-zero cargo exit SHALL preserve both output streams while keeping a short
error summary labeled with the full cargo
invocation, such as `cargo fmt failed (exit 1)`. The safety check runs before `cwd` validation and any process is spawned, preserving blocked-command error precedence and the no-spawn invariant.

#### Scenario: (CARGO-001-a) Subcommand and arguments are forwarded directly
- **WHEN** a request calls `cargo_command(command="build", args=["--release", "--package", "my-crate"])`
- **THEN** `cargo build --release --package my-crate` is spawned directly with no shell and the captured `CmdResult` is returned
- **Implementation:** [`CargoServer::cargo_command`](../../cargo-mcp/src/main.rs)
- **Tests:** [`real_cargo_mcp_forwards_literal_arguments_and_blocks_dangerous_commands`](../../cargo-mcp/tests/integration/e2e_safety.rs)

#### Scenario: (CARGO-001-b) Shell metacharacters stay literal
- **WHEN** a caller supplies an argument containing `;`, `&&`, or `$()`
- **THEN** the argument is passed as one literal OS argument and never executed by a shell
- **Implementation:** [`CargoServer::cargo_command`](../../cargo-mcp/src/main.rs)
- **Tests:** [`real_cargo_mcp_forwards_literal_arguments_and_blocks_dangerous_commands`](../../cargo-mcp/tests/integration/e2e_safety.rs)

#### Scenario: (CARGO-001-c) Long-running commands report the configured deadline
- **WHEN** a cargo command runs longer than the startup `--timeout-seconds` value
- **THEN** the result reports the configured timeout
- **Implementation:** [`CargoServer::cargo_command`](../../cargo-mcp/src/main.rs), [`run_cmd`](../../cmd-mcp/src/lib.rs)
- **Tests:** [`real_cargo_mcp_returns_configured_timeout`](../../cargo-mcp/tests/integration/e2e_progress_timeout.rs)

#### Scenario: (CARGO-001-d) Invalid timeout values fail startup
- **WHEN** `cargo-mcp` is started with `--timeout-seconds 0` or `--timeout-seconds 1801`
- **THEN** startup fails with the shared timeout parser error
- **Implementation:** [`Cli`](../../cargo-mcp/src/main.rs), [`parse_timeout_seconds`](../../cmd-mcp/src/lib.rs)
- **Tests:** [`real_cargo_mcp_rejects_invalid_timeout_values_at_startup`](../../cargo-mcp/tests/integration/e2e_safety.rs)

#### Scenario: (CARGO-001-e) Failed fmt check reports the exact short error and preserves output
- **WHEN** the real `cargo-mcp` receives `cargo_command(command="fmt", args=["--check", "--manifest-path", "<absolute fixture manifest>"])` for a formatting-invalid standalone temporary crate and cargo exits 1
- **THEN** the plain-text result has the exact error `cargo fmt failed (exit 1)` and preserves complete labeled stdout and stderr subject to the shared safety ceiling
- **Implementation:** [`CargoServer::cargo_command`](../../cargo-mcp/src/main.rs), [`run_cmd`](../../cmd-mcp/src/command_output.rs), [`CmdResult`](../../cmd-mcp/src/lib.rs)
- **Tests:** [`real_cargo_mcp_fmt_check_preserves_failure_stdout`](../../cargo-mcp/tests/integration/e2e_fmt_failure.rs)

#### Scenario: (CARGO-001-f) Valid cwd is canonicalized and used as child working directory
- **WHEN** a request calls `cargo_command` with a valid absolute or relative `cwd` that resolves through the filesystem, including an actual registered Git linked checkout
- **THEN** the `cwd` is canonicalized via `canonicalize_cwd` and the cargo child is spawned with `Command::current_dir` set to that canonicalized path, retaining the linked checkout as the child directory
- **Implementation:** [`CargoServer::cargo_command`](../../cargo-mcp/src/main.rs), [`canonicalize_cwd`](../../cmd-mcp/src/lib.rs), [`run_cmd`](../../cmd-mcp/src/lib.rs)
- **Tests:** [`real_cargo_mcp_cwd_routes_child_and_rejects_invalid`](../../cargo-mcp/tests/integration/e2e_cwd.rs)

#### Scenario: (CARGO-001-g) Omitted cwd retains server working directory
- **WHEN** a request omits `cwd` or sends `null`
- **THEN** the cargo child is spawned without a `current_dir` override and executes in the server process current working directory
- **Implementation:** [`CargoServer::cargo_command`](../../cargo-mcp/src/main.rs), [`canonicalize_cwd`](../../cmd-mcp/src/lib.rs), [`run_cmd`](../../cmd-mcp/src/lib.rs)
- **Tests:** [`real_cargo_mcp_cwd_routes_child_and_rejects_invalid`](../../cargo-mcp/tests/integration/e2e_cwd.rs)

#### Scenario: (CARGO-001-h) Invalid cwd returns an error without spawning
- **WHEN** a request supplies a nonexistent or unresolvable `cwd`
- **THEN** the tool returns error-only text beginning `error: Invalid cwd <input>:` and no cargo process is spawned
- **Implementation:** [`CargoServer::cargo_command`](../../cargo-mcp/src/main.rs), [`canonicalize_cwd`](../../cmd-mcp/src/lib.rs)
- **Tests:** [`real_cargo_mcp_cwd_routes_child_and_rejects_invalid`](../../cargo-mcp/tests/integration/e2e_cwd.rs)

### Requirement: CARGO-002 Blocked cargo commands
The `command` value SHALL exactly match one of the 14 canonical names
`build`, `test`, `check`, `clippy`, `fmt`, `doc`, `run`, `bench`, `help`,
`metadata`, `tree`, `version`, `audit`, or `deny`. Empty names, names beginning
with `-`, aliases, abbreviations, and arbitrary Cargo plugins not listed among
the explicitly blocked write/dependency commands SHALL fail before spawn with
`Unapproved cargo command: <name>` (`<empty>` for an empty name).
The `help` command SHALL accept only no target, its `-h`/`--help` flags, or an
allowlisted target; other targets SHALL fail with
`Unapproved cargo help target: <name>`.

For an approved command, the server SHALL forward its name and accepted
arguments unchanged and in order, without shell interpretation. Before the `--`
option terminator, caller-supplied `--config` and `--config=...` arguments SHALL
be rejected before spawn with `Cargo --config overrides are blocked`. Arguments
after `--` SHALL remain literal and SHALL be forwarded unchanged, including
configuration-like text.
This gate SHALL NOT be described as a sandbox: trusted Cargo configuration,
toolchain selection, project code, and installed allowlisted plugin code remain
privileged under the server process.

Write and dependency-modifying commands SHALL be blocked before any process is
spawned, with the error `Blocked dangerous cargo command: <name>`. The blocked
names are `publish`, `clean`, `install`, `add`, `remove`, `rm`, `update`,
`login`, `logout`, `owner`, `yank`, `new`, `init`, `package`, `fetch`,
`config`, `generate-lockfile`, `fix`, `vendor`, and `uninstall`.

#### Scenario: (CARGO-002-a) Blocked command returns an error without spawning
- **WHEN** a request calls `cargo_command(command="publish", args=["--allow-dirty"])`
- **THEN** the compact result contains only the error `Blocked dangerous cargo command: publish` and no cargo process is spawned
- **Implementation:** [`check_cargo_safety`](../../cargo-mcp/src/main.rs)
- **Tests:** [`real_cargo_mcp_forwards_literal_arguments_and_blocks_dangerous_commands`](../../cargo-mcp/tests/integration/e2e_safety.rs)

#### Scenario: (CARGO-002-b) Aliases of blocked commands are blocked
- **WHEN** a request calls `cargo_command(command="rm")` or `cargo_command(command="remove")`
- **THEN** the invocation is blocked with the same `Blocked dangerous cargo command` error
- **Implementation:** [`check_cargo_safety`](../../cargo-mcp/src/main.rs)
- **Tests:** [`real_cargo_mcp_forwards_literal_arguments_and_blocks_dangerous_commands`](../../cargo-mcp/tests/integration/e2e_safety.rs)

#### Scenario: (CARGO-002-c) Allowed commands pass the safety check
- **WHEN** a request calls `cargo_command(command="clippy")` or `cargo_command(command="fmt")`
- **THEN** the safety check passes and the command runs
- **Implementation:** [`check_cargo_safety`](../../cargo-mcp/src/main.rs)
- **Tests:** [`real_cargo_mcp_forwards_literal_arguments_and_blocks_dangerous_commands`](../../cargo-mcp/tests/integration/e2e_safety.rs)

#### Scenario: (CARGO-002-d) Blocked command precedes cwd validation
- **WHEN** a request calls `cargo_command(command="publish")` with a nonexistent `cwd`
- **THEN** the tool returns `Blocked dangerous cargo command: publish` rather than an invalid-cwd error and does not spawn cargo
- **Implementation:** [`CargoServer::cargo_command`](../../cargo-mcp/src/main.rs), [`check_cargo_safety`](../../cargo-mcp/src/main.rs)
- **Tests:** [`real_cargo_mcp_cwd_routes_child_and_rejects_invalid`](../../cargo-mcp/tests/integration/e2e_cwd.rs)

#### Scenario: (CARGO-002-e) Unapproved command names fail before execution
- **WHEN** a request supplies an empty command, `--config`, `custom-alias`, or `custom-plugin`, or calls `help` with the `custom-plugin` target
- **THEN** each call returns an error-only result with its exact `Unapproved cargo command: <empty>`, `Unapproved cargo command: --config`, `Unapproved cargo command: custom-alias`, `Unapproved cargo command: custom-plugin`, or `Unapproved cargo help target: custom-plugin` message, and no Cargo process is spawned
- **Implementation:** [`check_cargo_safety`](../../cargo-mcp/src/main.rs)
- **Tests:** [`real_cargo_mcp_enforces_command_allowlist_and_config_boundary`](../../cargo-mcp/tests/integration/e2e_safety.rs)

#### Scenario: (CARGO-002-f) Cargo configuration overrides fail before execution
- **WHEN** a `build` request supplies either `--config target.x86_64-unknown-linux-gnu.runner='touch <sentinel>'` or `--config=alias.sentinel='!touch <sentinel>'` before `--`
- **THEN** each call returns only `Cargo --config overrides are blocked`, does not spawn Cargo, and leaves the configuration sentinel unchanged
- **Implementation:** [`check_cargo_safety`](../../cargo-mcp/src/main.rs)
- **Tests:** [`real_cargo_mcp_enforces_command_allowlist_and_config_boundary`](../../cargo-mcp/tests/integration/e2e_safety.rs)

#### Scenario: (CARGO-002-g) Post-separator arguments remain literal
- **WHEN** a `test` request passes `--` followed by `--config=alias.sentinel='!touch <sentinel>'`
- **THEN** the request succeeds with output `["fake-cargo-output\n"]` and no error, Cargo records exactly `test`, `--`, and the configuration-like argument in that order, and the sentinel remains untouched
- **Implementation:** [`CargoServer::cargo_command`](../../cargo-mcp/src/main.rs)
- **Tests:** [`real_cargo_mcp_enforces_command_allowlist_and_config_boundary`](../../cargo-mcp/tests/integration/e2e_safety.rs)
