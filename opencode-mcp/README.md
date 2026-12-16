# opencode-mcp

`opencode-mcp` builds a read-only MCP server for native OpenCode session
inspection. It does not launch or own workers, schedule tasks, or manage OpenCode
service/session lifecycle.

## Build and start

From the workspace:

```sh
cargo build --release --package opencode-mcp
opencode-mcp --help
```

## Server arguments

| Argument | Default | Purpose / restrictions |
| --- | --- | --- |
| `-h, --help` | — | Print server usage and exit. |
| `--timeout-seconds SECONDS` | `300` seconds | Maximum native-command wall time is `1` through `1800` seconds. No HTTP transport or `--write` mode is available. |
| `--tool-mode <direct\|codemode>` | `direct` | `direct` exposes `opencode_command`; `codemode` exposes typed `opencode_session_list` and `opencode_session_export` tools returning bounded JSON `CmdResult`. |

Register `opencode-mcp` as a local stdio server in OpenCode V2 (Code Mode shown;
for direct mode, omit `--tool-mode codemode` and set `"codemode": false`; adapt
the schema for other harnesses). The MCP server process must resolve native
`opencode` on its host `PATH` for the supported native commands; wrapper help
does not require an external call. `opencode-mcp` is the server executable, with
no separate companion CLI to install; the native process environment and OpenCode
service/config context are inherited.

```json
{
  "$schema": "https://opencode.ai/config.json",
  "mcp": {
    "servers": {
      "opencode": {
        "type": "local",
        "command": ["opencode-mcp", "--tool-mode", "codemode"],
        "codemode": true
      }
    }
  }
}
```

## Available commands

| Interface | Command/tool | Purpose / restrictions |
| --- | --- | --- |
| MCP direct | `opencode_command` (`args: string[]`, optional `cwd`) | The only tool in direct mode. Start with `args=["--help"]`; wrapper and nested help are offline. Rejects unknown fields and unsupported commands/options before launch; `cwd` is canonicalized locally and set as child cwd and `PWD` (omitted means server cwd). Uses literal native arguments without a shell and the shared [bounded output contract](../cmd-mcp/README.md#complete-tool-output); failed, timed-out, or incomplete commands are not retried. No worker control, events, or other command family is exposed. |
| MCP codemode | `opencode_session_list`, `opencode_session_export` | Typed read-only session tools returning bounded JSON `CmdResult`; `opencode_command` is rejected as an unknown tool in codemode. |
| Native OpenCode CLI | `session list [--format json] [--max-count POSITIVE_INTEGER]` | Read-only; only separate full-flag/value forms are accepted, with `--format` fixed to `json` and positive `--max-count`. No filtering or cursors. |
| Native OpenCode CLI | `session export ID [--sanitize]` | Read-only full native export for one nonempty, non-option session ID; optional `--sanitize` may appear once and is not a tail or summary mode. |

Examples:

```json
{"args":["session","list","--format","json"],"cwd":"/path/returned/by/herdr"}
{"args":["session","export","SESSION_ID","--sanitize"],"cwd":"/path/returned/by/herdr"}
```

To create a worktree or launch an OpenCode worker, use the separate
[Herdr command guide](../herdr-mcp/README.md); pass its returned directory as
`cwd` rather than calculating a path.

## Response bounds

Native capture retains the shared 64 MiB ceiling, but OpenCode's stdio client
rejects a message that reaches 16 MiB without a message boundary. Both tool
modes therefore apply a smaller response-content budget, counting the MCP JSON
text-field escaping (including the extra JSON layer in codemode) and reserving
space for the response envelope.

Exports that fit this wire budget remain complete. An oversized export returns
an explicit `output_limit_exceeded` incomplete/error result with available
UTF-8-safe stdout/stderr tails and native exit diagnostics, rather than a
successful partial export or a connection-closing message. The wrapper does not
retry the export, and the same MCP connection remains available for later calls.
Other servers' shared output limits are unchanged.

**Session exports may contain sensitive conversation and workspace data.** A
successful native export is not reduced to a safe summary or tail, even when the
optional `--sanitize` flag is used. Treat output as sensitive and expose this
tool only to a trusted client.

`cargo test --package opencode-mcp` exercises the production stdio MCP
binary with a fake native CLI. It verifies wrapper behavior, not compatibility
with every installed OpenCode CLI or backend version.
