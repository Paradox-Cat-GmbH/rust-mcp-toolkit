# cmd-mcp

`cmd-mcp` is a shared Rust library that provides subprocess, output and HTTP
transport building blocks used by the workspace's command-oriented MCP servers.

## Responsibilities

- Run child processes with direct argument passing, concurrent stdout/stderr
  capture, deadlines, cancellation and optional progress reporting. Human-facing
  output uses a 64 MiB combined capture/result ceiling; overflow is explicit and
  returns available tails. Internal protocol capture is separately bounded.
- Wrap trusted companion CLIs with validated literal arguments, pinned startup
  context, real process status/streams, and cooperative cancellation/cleanup.
- Serve Streamable HTTP at `/mcp` with per-client sessions and apply the shared
  Host/Origin request policy used by the common transport, GitHub's custom
  transport and Herdr. The policy accepts `localhost`, the exact case-insensitive
  `host.docker.internal` alias, or numeric-IP authorities with an optional valid
  port; it rejects requests without an authority, duplicate/malformed/mismatched/
  invalid-port or other DNS-valued Host authorities, and every request carrying
  `Origin` before MCP dispatch.
- Serialize command output as readable text and structured results as YAML,
  without retaining completed results or presenting partial data as complete.

These are shared mechanisms, not authorization decisions. Each consuming server
owns its command/task policy, startup permissions, credentials, bind policy and
domain-specific safety checks. The HTTP checks are defense-in-depth, not
authentication; see the [HTTP trust model](#http-trust-model).

When a server launches native tools such as Cargo, Git or Gradle, they—and any
build scripts or native programs they launch—run with the server process's OS
permissions. Command allowlists and literal argument passing are invocation
controls, not an OS sandbox, so those tools and their inputs must be trusted.

## HTTP trust model

The shared request policy is used by `cmd-mcp`-based HTTP servers, GitHub's
custom transport and Herdr. The effective request authority must be `localhost`,
the exact case-insensitive `host.docker.internal` alias, or a numeric IPv4/IPv6
literal, optionally with a port from 1 through 65535. Duplicate, malformed,
mismatched, invalid-port or other DNS-valued `Host` authorities are rejected
with a 4xx before MCP dispatch; HTTP/2 and HTTP/3 may use their request authority
when the `Host` field is absent. Any request carrying an `Origin` header is also
rejected before dispatch. These checks are defense-in-depth, not authentication.
They do not change bind permissions: each server retains its own loopback,
write-mode and bind policy.

Stdio exposes no HTTP endpoint, so there is no HTTP-specific access-control
action for stdio users. For HTTP use limited to trusted local clients, bind to
loopback (`127.0.0.1` or `::1`). Loopback is not client identity: other local
processes can connect. If a server deliberately binds beyond loopback, restrict
network reachability with a firewall or private network, or put an authenticated
proxy in front of it before allowing untrusted clients to connect.

## CLI-first services

Confluence, Jira, Gerrit, Zuul, Learning and Spec expose one args-only MCP
command backed by a fixed-name trusted companion CLI. At startup, each adapter
searches the server process's `PATH` in order and selects the first candidate
that canonicalizes to a regular executable file. Empty and relative entries are
resolved against the canonical startup working directory; uninspectable,
non-executable and otherwise unusable candidates are skipped. The matching
executable beside the actual MCP binary is tried only when no `PATH` candidate
qualifies, and release archives include each server/companion pair.

A `PATH` match takes precedence, so the server's `PATH` entries and selected CLI
must be trusted. Resolution pins the selected canonical pathname, not an
immutable file identity: later `PATH` changes or symlink retargeting do not
trigger another lookup, while replacing the file at that pathname remains a
filesystem race. Selected startup-configuration or child-spawn failures do not
fall back or reselect. `CliWrapper::from_executable` is an explicit trusted
library-construction route, not a tool parameter. Arguments are passed literally
without a shell; requests cannot choose the executable or override pinned
startup configuration, including its working directory, environment,
credentials, authorization and trust material. Responses preserve the real
process exit status and readable stdout/stderr output; native CLIs own help,
catalogs and domain validation.

Cancellation, a dropped caller or a deadline requests cooperative cleanup before
a bounded five-second forced-termination fallback. Forced termination, a crash
or an uninterruptible filesystem operation can leave residual state, so the
result must not claim cleanup that was not confirmed.

## Complete tool output

Command results use readable MCP text with process status and stdout/stderr;
structured results use readable YAML. Below the safety limits, tools return the
complete requested output directly rather than previews or presentation chunks.
Completed output is not retained or fetched again automatically.

Active command capture is limited to 64 MiB combined across stdout and stderr;
the final serialized application result has its own 64 MiB ceiling, including
labels, metadata and formatting. Successful REST bodies use the same 64 MiB raw
body ceiling. Overflow is explicit and incomplete, with available recent output
retained for diagnosis rather than presenting a partial result as complete.
REST overflow diagnostics redact the configured bearer token. Smaller internal
protocol and diagnostic limits are separate safety controls. These byte/result
ceilings are not a process-RSS limit: active buffers, decoding, parsed values
and serialization scratch also use memory.

Adapters can additionally bound the result's encoded MCP text field for a
smaller client framing limit. [OpenCode MCP](../opencode-mcp/README.md#response-bounds)
uses this to stay below its client's 16 MiB message limit, accounting for JSON
escaping and response-envelope space while retaining explicit incomplete tails.
This does not lower the shared capture or other adapters' default result limits.

Build or check it through the workspace, for example `cargo check -p cmd-mcp`.

## Server arguments

| Argument | Default | Purpose / restrictions |
| --- | --- | --- |
| Not applicable | None | This library provides no server-argument interface; consuming binaries define their own arguments. |

## Available commands

| Interface | Command/tool | Purpose / restrictions |
| --- | --- | --- |
| Not applicable | None | No standalone server, CLI, or MCP tools are shipped; there is no external CLI prerequisite. This crate provides shared Rust library APIs only, and consuming servers own their native executables and runtime requirements. |
