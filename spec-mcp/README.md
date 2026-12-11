# spec-mcp and spec-cli

`spec-mcp` pairs a native CLI with a thin MCP adapter for repository
specification/roadmap discovery, setup, and validation.

Build both with `cargo build --release -p spec-mcp`; release archives include the
pair. At startup, the adapter selects the first eligible matching `spec-cli` in
the server process's inherited `PATH` order, then falls back to the matching CLI
beside the actual `spec-mcp` executable (including `.exe`) only if none
qualifies. A `PATH` match takes precedence, so use trusted server `PATH`
entries.

## Server arguments

| Argument | Default | Purpose / restrictions |
| --- | --- | --- |
| `-h, --help` | — | Print server usage and exit. |
| `--bind [HOST:PORT]` | Not supplied: stdio; bare `--bind`: `127.0.0.1:8080` | Optional Streamable HTTP at `/mcp`; accepts numeric loopback socket addresses only and refuses non-loopback binds. |
| `--allow-repo IDENTITY` | No identities (no origin gate) | Repeatable startup-only host-aware allowlist. `OWNER/REPO` defaults to `github.com`; `HOST/OWNER/REPO` and supported Git URL/SCP forms preserve the host. When configured, each selected repository's `origin` must match; callers cannot add or override values. An installed `git` is needed only for repository-authorizing commands. |
| `--timeout-seconds SECONDS` | `300` seconds | Maximum wall-clock time per `spec-cli` invocation; accepts `1` through `1800`. |

See the [shared CLI/output contract](../cmd-mcp/README.md#cli-first-services).
Its optional HTTP transport uses the shared Host/Origin checks described in the
[workspace HTTP trust model](../cmd-mcp/README.md#http-trust-model).

## Available commands

| Interface | Command/tool | Purpose / restrictions |
| --- | --- | --- |
| MCP | `spec_command` (`args: string[]`) | The only tool; runs literal companion-CLI arguments, beginning with `args=["--help"]`. Replaces removed operation-specific tools; server bind, allowlist, and timeout settings are startup-only and cannot be changed in a request. |
| Native CLI | `--help` / `-h` / `help` | Print standard CLI usage and discover commands; use `<command> --help` for command usage. |
| Native CLI | `spec-auth` | Complete versioned specification authoring, evidence, and validation guide. |
| Native CLI | `task-auth` | Complete versioned optional roadmap authoring and task-blocker guide. |
| Native CLI | `reconcile` | On-demand marker-aware audit procedure, only when explicitly requested by the user; does not inspect Git or mutate files. |
| Native CLI | `list-capabilities` / `list` | Read-only compact capability inventory with coverage; `list` is an alias, not another MCP tool. |
| Native CLI | `list-requirements --capability-code CODE` | Read-only requirements and coverage for one exact capability code. |
| Native CLI | `list-scenarios --requirement-code CODE` | Read-only direct scenario evidence for one exact, unambiguous requirement code. |
| Native CLI | `list-milestones` | Ordered milestones from the optional roadmap. |
| Native CLI | `list-tasks --milestone-id ID` | Ordered tasks under one exact milestone ID. |
| Native CLI | `next-task` | All unblocked (and external-only blocked) unfinished tasks in authored order; no reservation or mutation. |
| Native CLI | `validate` | Validate authored sources/evidence and repair only generated surfaces; may write generated files and returns aggregate totals, not the detailed hierarchy. It does not run product tests, author requirements, judge implementation, or advance the reconcile marker. |
| Native CLI | `setup` | Idempotently ensure only the exact root activation marker. |
| Native CLI | `check-config` | Check startup allowlist syntax without repository access, Git lookup, or writes. |
| Native CLI option | `--cwd DIR` | Select a request repository; omitted means the process working directory, and invalid paths never fall back. It is not a daemon flag; a configured server allowlist still checks each selected repository's `origin`. |

```sh
spec-cli --help
spec-cli spec-auth
spec-cli task-auth
spec-cli reconcile # only when explicitly requested by the user
spec-cli list-capabilities --cwd /path/to/checkout
spec-cli list-requirements --capability-code learning --cwd /path/to/checkout
spec-cli list-scenarios --requirement-code LEARN-001 --cwd /path/to/checkout
```

Each repository operation pins a capability-scoped root handle. Reads and writes
resolve parent directories without following symlinks, reject symlinked inputs,
and use no-follow leaf opens. Traversal is limited to 100,000 entries and 128
directory levels; reads are limited to 16 MiB per file and 64 MiB total per
operation. Generated files use exclusive, unpredictable same-directory
temporaries and atomic rename. Repair is atomic per file, not transactional as a
batch; if a later publication fails after an earlier one succeeded, `validate`
reports `repaired:true` with the failure. Authorization removes inherited
`GIT_*` overrides but preserves unrelated environment such as `PATH` and `HOME`;
invalid-origin diagnostics do not echo raw URLs or Git stderr.

On Unix, `setup`/`validate` preserve an existing target's permission mode and
request mode `0600` for newly created generated files. The process umask may
further restrict their effective permissions, so `0600` is a maximum; the
permissions E2E verifies exact `0600` with umask zero. Other platforms retain
native default/inherited ACL behavior; the Unix mode guarantee does not apply
there. The writer checks cancellation before and during staging and again before
rename, syncs temporary file contents, and then atomically renames the target.
This is implementation detail: the public cancellation guarantee is only that
cancellation before the first publication preserves existing generated outputs.
The writer does not sync the containing directory after rename, so atomic
per-file publication is not a complete power-loss durability guarantee. A later
write or cancellation does not roll back already-published files.

Guide commands are repository-independent and need no local mirror. If a client
clips its display, read its saved tool output.

During normal code authoring, agents update affected specs, test coverage linkages
and optional roadmap sources directly and run `validate` without running
`reconcile`. `setup` writes only the exact root activation marker, preserving
unrelated bytes. `validate` checks sources/evidence before repairing only generated
tables, backlinks/dashboard and optional roadmap layout. `reconcile` is an
on-demand audit procedure run only when explicitly requested by the user to
reconcile implied spec changes or test coverage linkages since the last
reconciliation; it returns an ordered procedure, not an audit result. Repository
task state, execution plans and task DoD remain distinct.

Native stdout is complete YAML; failures have nonzero exit status and diagnostics.
MCP returns the real process result with stdout/stderr labels.
Run `cargo test -p spec-mcp` and the repository specification-validation gate.
