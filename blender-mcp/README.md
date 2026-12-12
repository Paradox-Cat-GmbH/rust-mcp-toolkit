# blender-mcp

`blender-mcp` exposes the installed Blender CLI as one MCP tool,
`blender_command`. Install Blender separately and make `blender` available on
the server process's inherited `PATH`. Build the server with
`cargo build --release -p blender-mcp`; release archives include the executable.

The tool accepts `args: string[]` and an optional `cwd: string`. Arguments are
passed literally to Blender, without a shell or injected flags. If `cwd` is
omitted, the server's working directory is used. For example, a headless version
query is:

```json
{"args": ["--background", "--version"]}
```

For server startup options, run `blender-mcp --help`. Stdio is the default
transport; `--bind` enables HTTP on a numeric loopback address only. The default
command timeout is 300 seconds; `--timeout-seconds` accepts 1 through 1800.
Results are text containing `exit_code:`, `stdout:`, and `stderr:` fields. See the
[shared HTTP trust model](../cmd-mcp/README.md#http-trust-model) before exposing
an HTTP endpoint.

**Trust boundary:** Blender arguments are unrestricted. In particular, Blender
can execute Python with the MCP server's host privileges and read or modify
accessible files. There is no write gate or OS sandbox. Enable this server only
for trusted clients and environments, and trust the executable found on `PATH`.
