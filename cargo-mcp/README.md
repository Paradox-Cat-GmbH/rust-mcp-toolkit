# cargo-mcp

`cargo-mcp` is an MCP server for invoking Cargo directly.

Built with [`rmcp`](https://github.com/modelcontextprotocol/rust-sdk), the official Rust MCP SDK.

The MCP server process needs a `cargo` executable on its host `PATH` for accepted
Cargo commands; the target project's Rust/Cargo toolchain requirements apply.

## Server arguments

| Argument | Default | Purpose / restrictions |
| --- | --- | --- |
| `--bind [HOST:PORT]` | unset (stdio); bare `--bind` selects `127.0.0.1:8080` | Serve Streamable HTTP instead of stdio. The unauthenticated endpoint uses the shared Host/Origin request checks; see the [workspace HTTP trust model](../cmd-mcp/README.md#http-trust-model). |
| `--timeout-seconds SECONDS` | `300` seconds; `1..=1800` | Hard wall-clock deadline for each external Cargo command, including startup/execution and output draining; the direct child is killed on timeout or cancellation, and progress does not extend the deadline. |
| `-h, --help` | not requested | Print CLI usage and exit. |

## Available commands

| Interface | Command/tool | Purpose / restrictions |
| --- | --- | --- |
| MCP tool | `cargo_command` | Runs one exact approved Cargo command with optional literal arguments and `cwd`; `cwd` is canonicalized, invalid paths fail without spawning Cargo, and omission uses the server working directory. No shell is used. |
| Cargo command | `build`, `test`, `check`, `clippy`, `fmt`, `doc`, `run`, `bench`, `help`, `metadata`, `tree`, `version`, `audit`, `deny` | These exact names are accepted; `audit` and `deny` are optional operator-installed plugins. `help` supports root discovery (`-h`/`--help`) or an approved target only. Aliases and other plugin commands are rejected. See [command allowlist and argument boundary](#command-allowlist-and-argument-boundary). |
| Blocked Cargo commands | `publish`, `clean`, `install`, `add`, `remove`, `rm`, `update`, `login`, `logout`, `owner`, `yank`, `new`, `init`, `package`, `fetch`, `config`, `generate-lockfile`, `fix`, `vendor`, `uninstall` | Write and dependency-modifying command names are rejected before spawn; caller-supplied `--config` overrides before `--` are also blocked. |

## Usage

Example:
```
cargo_command(command="build", args=["--release", "--package", "my-crate"])
cargo_command(command="build", args=["--release"], cwd="/path/to/project")
```

### Stdio (default)

The MCP client spawns the binary and communicates over stdin/stdout. This uses
RMCP's `transport-io` feature; see the [version-pinned rmcp 3.12.0 documentation](https://docs.rs/rmcp/3.12.0/rmcp/).

```bash
cargo-mcp

cargo-mcp --timeout-seconds 900
```

OpenCode V2 local-server configuration (adapt the schema for other harnesses):
```json
{
  "$schema": "https://opencode.ai/config.json",
  "mcp": {
    "servers": {
      "cargo": {
        "type": "local",
        "command": ["cargo-mcp"],
        "codemode": false
      }
    }
  }
}
```

### Progress and timeout verification

The end-to-end cases below run by default with the crate's ordinary tests
(`cargo test -p cargo-mcp`): they launch the real `cargo-mcp` binary as an
rmcp stdio child, call `cargo_command` through MCP, and use
`send_cancellable_request` so the request carries a unique
`_meta.progressToken`. Run them from the workspace root.

#### Successful command with in-flight progress

```bash
cargo test -p cargo-mcp --test e2e_progress_timeout \
  real_cargo_mcp_reports_progress_before_success -- --nocapture
```

Expected test output:

```text
test real_cargo_mcp_reports_progress_before_success ... ok
```

This case starts `cargo-mcp --timeout-seconds 20`, records real
`notifications/progress` while the tool call is pending, and requires meaningful
notifications before the successful MCP result. The local fixture at
`cargo-mcp/tests/fixtures/progress-fixture/` runs with `cargo test --offline
-- --nocapture`, emits one flushed line every 100 ms for about two
seconds, and needs no network or external project. Its outer test harness is
30 seconds. The fixture target directory is isolated per case and removed on
completion, including error paths.

#### Short configured timeout

```bash
cargo test -p cargo-mcp --test e2e_progress_timeout \
  real_cargo_mcp_returns_configured_timeout -- --nocapture
```

Expected test output:

```text
test real_cargo_mcp_returns_configured_timeout ... ok
```

This case starts the same real stdio/MCP path with
`--timeout-seconds 1`. It requires an unsuccessful plain-text command result
whose error contains `timed out after 1 seconds`, returned under its 10-second
harness. Both cases run under ordinary `cargo test -p cargo-mcp`; neither
requires a minute-scale sleep.

For an agent exercising this manually, start `cargo-mcp` as the MCP client's
stdio child with the repository root as its working directory (do not run the
fixture directly), then issue a `tools/call` for `cargo_command` with the same
`test` arguments above. Include a request `_meta` such as
`{"progressToken":"cargo-timeout-e2e"}`; with rmcp's client API,
`send_cancellable_request` supplies this token automatically. Read
`notifications/progress` concurrently with the pending tool call and verify
that at least one meaningful notification carrying that token arrives before
the final tool result, whose decoded `exit_code` is `0` with no error or abnormal status. Notifications are
informational; the startup timeout remains a hard wall-clock cap.

### Streamable HTTP (`--bind`)

Serves the MCP protocol over [Streamable HTTP](https://modelcontextprotocol.io/specification/2025-03-26/basic/transports#streamable-http)
for network-accessible setups (e.g., container-to-host).
Uses RMCP's `transport-streamable-http-server` feature with
[axum](https://github.com/tokio-rs/axum); see the [version-pinned rmcp 3.12.0 documentation](https://docs.rs/rmcp/3.12.0/rmcp/).

```bash
cargo-mcp --bind

cargo-mcp --bind 0.0.0.0:9090
```

OpenCode V2 remote-server configuration (same-host URL; adapt the schema for other harnesses):
```json
{
  "$schema": "https://opencode.ai/config.json",
  "mcp": {
    "servers": {
      "cargo": {
        "type": "remote",
        "url": "http://127.0.0.1:9090/mcp",
        "codemode": false
      }
    }
  }
}
```

## Safety

The `127.0.0.1` client URL above is for a client on the same host. A container
client can use `host.docker.internal` directly in its URL; Docker Desktop
provides it, while Linux clients can map it with
`--add-host=host.docker.internal:host-gateway`. A numeric host-gateway address
also works, subject to the server's bind policy. The shared HTTP
policy accepts only `localhost`, the exact case-insensitive
`host.docker.internal` alias, or numeric-IP Host authorities with an optional
valid port; other DNS authorities and every request carrying `Origin` are
rejected before MCP dispatch. These checks are not authentication; only trusted
clients should reach the unauthenticated endpoint.
See the [workspace HTTP trust model](../cmd-mcp/README.md#http-trust-model).

### Direct command execution

Commands are spawned via `Command::new("cargo").arg(...)` which does **not** invoke a shell. Arguments are passed directly to the OS via `execve`, so shell metacharacters are treated as literal characters.

### Output size limit

Results contain complete stdout/stderr. Combined capture and serialized results
have 64 MiB ceilings; overflow returns an explicit incomplete error with output
tails. No inspection tools or completed-output storage remain.
See [shared output safety limits](../cmd-mcp/README.md#complete-tool-output).

### Command allowlist and argument boundary

For an approved command, its name and accepted arguments are forwarded unchanged
and in order, without shell interpretation. A caller-supplied `--config` or
`--config=...` before the `--` separator is rejected before spawn. After `--`,
arguments are forwarded literally, including values that look like Cargo
configuration overrides.

This command gate is not a sandbox. Cargo continues to use trusted Cargo
configuration and toolchain selection, and approved build, test, run or plugin
commands can execute project or plugin code with the server process's
privileges. Blocking caller-supplied `--config` does not disable trusted
repository configuration or make an untrusted workspace safe.

### Build script risks

Cargo build/check/test commands can execute project `build.rs` scripts and other
build-time code already present in the checkout. `run` executes the selected
program, and allowed plugins execute their own code. The wrapper does not provide
an OS sandbox or prevent that code from accessing resources available to the
process; whether other tools can modify the project is a separate permission
boundary.

### Logged-in user risks

When run with an authenticated user:
- The process can read any files the user has access to (credential files, secrets)
- Environment variables are accessible
- Private crates are accessible if the user has access

**Recommendation**: Use in trusted environments only.
