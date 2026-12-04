# gradlew-mcp

`gradlew-mcp` is an MCP server for project Gradle wrappers.

Built with [`rmcp`](https://github.com/modelcontextprotocol/rust-sdk), the official Rust MCP SDK.

## Server arguments

| Argument | Default | Purpose / restrictions |
| --- | --- | --- |
| `--daemon` | `false` | Omit the forced `--no-daemon` flag and allow Gradle daemon behavior. |
| `--online` | `false` | Omit the forced `--offline` flag and allow network dependency resolution. |
| `--build-cache` | `false` | Omit the forced `--no-build-cache` flag and allow use of the build cache. |
| `--bind [HOST:PORT]` | unset (stdio); bare `--bind` selects `127.0.0.1:8080` | Serve Streamable HTTP instead of stdio. The unauthenticated endpoint uses the shared Host/Origin request checks; see the [workspace HTTP trust model](../cmd-mcp/README.md#http-trust-model). |
| `--timeout-seconds SECONDS` | `300` seconds; `1..=1800` | Hard wall-clock deadline for each Gradle wrapper command, including startup/execution and output draining; the direct child is killed on timeout or cancellation, and progress does not extend the deadline. |
| `-h, --help` | not requested | Print CLI usage and exit. |

## Available commands

| Interface | Command/tool | Purpose / restrictions |
| --- | --- | --- |
| MCP tool | `gradlew_command` | Runs a task through the selected project's `gradlew` wrapper with optional literal arguments and `cwd`; no shell is used. |
| Gradle wrapper task | Any task provided by the selected project's wrapper; use `tasks` to discover available tasks | This is not a fixed task allow-list. `clean` (build-output deletion), `publish` (artifact deployment), `publishToMavenLocal` (local publishing), and `shell` (interactive code-execution REPL) are blocked; Gradle abbreviations may still resolve to a blocked task. |

## Usage

Example:
```
gradlew_command(command="test", args=["--info", "--parallel"])
```

### Stdio (default)

The MCP client spawns the binary and communicates over stdin/stdout. This uses
RMCP's `transport-io` feature; see the [version-pinned rmcp 3.12.0 documentation](https://docs.rs/rmcp/3.12.0/rmcp/).

```bash
gradlew-mcp

gradlew-mcp --timeout-seconds 900
```

OpenCode V2 local-server configuration (adapt the schema for other harnesses):
```json
{
  "$schema": "https://opencode.ai/config.json",
  "mcp": {
    "servers": {
      "gradlew": {
        "type": "local",
        "command": ["gradlew-mcp"],
        "codemode": false
      }
    }
  }
}
```

### Streamable HTTP (`--bind`)

Serves the MCP protocol over [Streamable HTTP](https://modelcontextprotocol.io/specification/2025-03-26/basic/transports#streamable-http)
for network-accessible setups (e.g., container-to-host).
Uses RMCP's `transport-streamable-http-server` feature with
[axum](https://github.com/tokio-rs/axum); see the [version-pinned rmcp 3.12.0 documentation](https://docs.rs/rmcp/3.12.0/rmcp/).

```bash
gradlew-mcp --bind

gradlew-mcp --bind 0.0.0.0:9090
```

OpenCode V2 remote-server configuration (same-host URL; adapt the schema for other harnesses):
```json
{
  "$schema": "https://opencode.ai/config.json",
  "mcp": {
    "servers": {
      "gradlew": {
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

The server resolves and invokes the project-local wrapper at the effective
working directory (`cwd`, or the server's startup directory when omitted); it
does not look up a global `gradle` executable on `PATH`. Arguments are passed
directly to the OS without a shell, so shell metacharacters are literal. The
selected project's Gradle wrapper, Java/JVM, and build requirements still
apply.

### Output size limit

Results contain complete stdout/stderr. Combined capture and serialized results
have 64 MiB ceilings; overflow returns an explicit incomplete error with output
tails. No inspection tools or completed-output storage remain.
See [shared output safety limits](../cmd-mcp/README.md#complete-tool-output).

### Build script risks

Gradle tasks can execute existing build scripts and plugin code. This wrapper
does not provide an OS sandbox or prevent that code from accessing resources
available to the process; `--offline` only prevents dependency downloads and
does not prevent local code execution. Whether other tools can modify the project
is a separate permission boundary.

**Recommendation**: Use in trusted environments only. The `--offline` flag prevents network access but does not prevent code execution through existing build scripts.
