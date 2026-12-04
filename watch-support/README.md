# watch-support

`watch-support` is a shared Rust library providing transport-agnostic MCP Events
negotiation, stream handling and bounded delivery primitives used by GitHub PR
and Jira JQL watch services.

## Responsibilities

- Validate Events stream requests against a service-provided event catalog and
  use the negotiated stream request for correlated active, event, heartbeat and
  terminal notifications.
- Acquire one service-owned stream lease at a time and acknowledge a queued item
  only after its notification send is accepted by the transport.
- Bound pending delivery to 256 events. Enqueue operations accept new keys only
  while the whole seen-key set has fewer than 16,384 entries; `WatchBuffer::new`
  imports caller-provided baseline keys without bounding or truncating them, so a
  service that needs a total 16,384-key cap must keep its baseline within it.

The service owns its polling, watch state, cancellation and lifecycle policy;
this crate does not select work or manage workers. Transport acceptance is not a
client acknowledgement. Cursors/replay and durable delivery are not provided,
and the shared protocol path makes no exactly-once receipt guarantee. See the
[GitHub watch contract](../github-mcp/README.md#pr-merge-watches) and
[Jira watch contract](../jira-rest-mcp/README.md#jql-watches-and-mcp-events).

## Server arguments

| Argument | Default | Purpose / restrictions |
| --- | --- | --- |
| Not applicable | None | This library provides no server-argument interface; consuming services define their own arguments. |

## Available commands

| Interface | Command/tool | Purpose / restrictions |
| --- | --- | --- |
| Not applicable | None | No standalone server, CLI, or MCP tools are shipped; this crate provides Rust library APIs and has no external CLI prerequisite. Consuming services provide their own native executables and runtime requirements. |

Build or check it through the workspace, for example
`cargo check -p watch-support`.
