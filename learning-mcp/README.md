# learning-mcp

A repository-bound CLI with a thin MCP adapter for version-1 Markdown learning records.
It validates declared structure/evidence relationships and generates navigation
and summaries. It does **not** teach, assess actual understanding, select a
learning process, verify conversational approval, edit authored evidence, run
arbitrary commands, commit or push. Calling agents own those policies. No installed skill
or dedicated tutor agent is required to use the server.

## Build and start

From the rust-mcp-tools workspace (Rust 1.88+):

```text
cargo build --release --locked --package learning-mcp
```

Start OpenCode in the learning checkout and register the built binary through
this OpenCode V2 local-server configuration (adapt the schema for other
harnesses; substitute the binary path):

```json
{
  "$schema": "https://opencode.ai/config.json",
  "mcp": {
    "servers": {
      "learning": {
        "type": "local",
        "command": ["/absolute/path/to/rust-mcp-tools/target/release/learning-mcp"],
        "codemode": false
      }
    }
  }
}
```

## Server arguments

| Argument | Default | Purpose / restrictions |
| --- | --- | --- |
| `-h, --help` | — | Print server usage and exit. |
| `--bind [HOST:PORT]` | Not supplied: stdio; bare `--bind`: `127.0.0.1:8080` | Optional Streamable HTTP at `/mcp`; accepts numeric loopback socket addresses only and refuses non-loopback binds. |
| `--timeout-seconds SECONDS` | `300` seconds | Maximum wall-clock time per `learning-cli` invocation; accepts `1` through `1800`. |
| Unsupported: `--root`, `--cwd`, positional paths | Rejected | These are not server arguments; the process working directory is the fixed repository root. |

The process working directory must be an existing Git checkout (`.git` directory
or worktree file) with a UTF-8 canonical path, so its identity can be reported
without lossy conversion. Non-UTF-8 paths are rejected before serving or repair.
No Git executable, remote, credentials, or learner records are needed to start.
Only that checkout's `subjects/` directory is scanned/repaired. The executable's
directory is not the learning checkout, and stdout contains MCP frames only.

Client integrations should compare the reported canonical `repository` path with
their canonical workspace. Matching paths need no learner/operator confirmation;
on mismatch, the client should block its own local record access/saving and
explain rather than retargeting. This is client policy: the server cannot inspect
the external workspace or enforce local access/save behavior. To switch projects,
launch a new server in the new checkout; changing an agent/MCP registration does
not necessarily restart an already-running server.

For optional Streamable HTTP at `/mcp`, start the server with:

```text
learning-mcp --bind 127.0.0.1:8080
```

Each HTTP client has its own protocol session but all clients use the same
startup repository and see the same saved files. HTTP is not an authentication
boundary: do not expose or proxy the service to untrusted users. Ctrl+C invokes
the shared graceful shutdown. Stdio remains the simplest local-client setup.
The shared HTTP policy also rejects other DNS-valued `Host` authorities
(except the exact case-insensitive `host.docker.internal` alias) and every
`Origin` header before MCP dispatch; see the [workspace HTTP trust model](../cmd-mcp/README.md#http-trust-model).

## CLI and MCP discovery

The package build produces both executables and release archives include the
pair. At startup, the adapter selects the first eligible matching `learning-cli`
in the server process's inherited `PATH` order, then falls back to the matching
CLI beside the actual `learning-mcp` executable (including `.exe`) only if none
qualifies. A `PATH` match takes precedence, so use trusted server `PATH`
entries. See the [shared CLI/output contract](../cmd-mcp/README.md#cli-first-services).

```text
learning-cli guide --section train
learning-cli validate --repair
```

## Available commands

| Interface | Command/tool | Purpose / restrictions |
| --- | --- | --- |
| MCP | `learning_command` (`args: string[]`) | The only tool; begin with `args=["--help"]`, then pass literal CLI arguments. Calls use the pinned startup repository and cannot supply root/`cwd` parameters or override server transport/timeout settings; guide and dated results include its canonical path, and unknown fields/types fail closed. Former `learning_auth` and interim `help` tools are removed. |
| Native CLI | `--help` | Print `learning-cli` usage. |
| Native CLI | `guide [--section SECTION] [--offset N] [--limit N]` | Index or selected guide, independent of learning-record validity; sections are `plan`, `train`, `assess`, `review`, and `record_format`. Pages use zero-based Unicode `offset` and `limit` 1–2000 (default 2000); only selected sections can be paged, and callers follow `next_offset` until null. `total_chars` marks completeness. Unknown sections/ranges return `help.query` issues; retry a truncated page with a smaller limit. Guide results include the canonical repository path. |
| Native CLI | `list-subjects [--as-of YYYY-MM-DD]` | Compact subject summaries, selected plans, and optional evidence-backed ability. |
| Native CLI | `list-topics --subject-id ID [--as-of YYYY-MM-DD]` | Objectives, prerequisites, judgments, and evidence for an exact discovered subject ID; IDs are not paths, and failed discovery is not an empty inventory. |
| Native CLI | `due-reviews [--as-of YYYY-MM-DD]` | Review candidates, not permission to resume a session. |
| Native CLI | `validate [--repair] [--as-of YYYY-MM-DD]` | Read-only by default; explicit repair changes generated sections only. Use one explicit date across check, repair, and final check for reproducibility. |
| Native CLI | `check-config` | Check the pinned repository startup without scanning or writing learning records. |
| Native CLI option | `--as-of YYYY-MM-DD` | Optional for the four dated commands above; exact ISO date, defaulting to current UTC. Invalid dates produce `query.date`, never an implicit fallback. |

```sh
learning-cli list-topics --subject-id software-architecture
learning-cli due-reviews --as-of 2026-11-10
```

Structured command stdout is **readable YAML**, using the shared bounded serializer;
standard CLI help is plain text. MCP
returns real command exit status/stdout/stderr, not direct domain YAML or typed
`structuredContent`. Native stdout consumers decode YAML; domain field names
and scalar types are preserved. MCP framing/schemas remain JSON.
There are no output handles, inspection tools or alternate response modes.

## Authoring and safe repair

Before authoring, read the relevant embedded process guide and shared record
reference: [succinct common rules](docs/help.md) and
[record_format](docs/learning-format.md) own shared schemas and navigation.
Process guides cover only the selected task. They are embedded at build time;
rebuild/restart after changes. No local mirror or access to this source checkout
is needed. Update client instructions and reconnect after deployment. The server
does not install agents, skills, mirrors, or configuration into the learning
repository.

1. Write only actual learning evidence within the caller's approved scope.
2. Call `validate` read-only. Authored errors block all generated writes.
3. If only generated drift remains, inspect every `pending_paths` entry.
    Obtain approval for all generated paths before running `validate --repair`.
   Validation is repository-wide, not a subject-scoped write operation.
4. Require a final read-only `valid: true` for the saved snapshot before any
   client-managed learning-record commit. Revalidate after further edits.

Generated targets are `subjects/README.md` and each subject's `progress.md`.
Only their documented marker-delimited sections may change; authored wrappers
and record bytes stay intact. Canonical authored navigation is mandatory and
never inserted/repaired automatically. Existing malformed targets fail closed.
No tool invents missing topic records, responses, acceptance or ability ratings.
Validation is not proof of understanding, rubric quality or genuine novelty.

On Unix, repair preserves the existing permission mode of each generated target.
New generated targets and repair temporaries are created with at most `0600`
(owner read/write); the process umask may restrict them further. Other platforms
retain their native default or inherited ACL behavior, without a Unix
mode-bit guarantee.

Filesystem safety retains the original capability-directory implementation:
no symlinks/special files in learning content, no request roots, bounded scans
(1 MiB/file, 32 MiB Markdown total, 8192 entries, 16 levels), snapshot checks,
create-new cooperative repair lock and per-file temporary-write/rename. This is
**not** a multi-file transaction or protection against hostile concurrent
filesystem renames. A partial I/O repair reports actual changed paths and failure;
inspect them before retrying. A crash may leave `.learning-mcp.lock`; an operator
must inspect it before removal. Never broaden agent permissions to bypass it.

## Verification

```text
cargo test --locked --package learning-mcp
cargo check --all-targets
cargo clippy --all-targets --all-features -- -D warnings
cargo fmt --all -- --check
```

Tests spawn the production binary and communicate through real stdio or HTTP
in disposable checkouts; they never use real learner records. They cover the
original learning behaviors, strict wire inputs, readable output, startup
refusals and two independent HTTP clients. Run `spec-mcp validate` as the
repository specification gate. Model/UI teaching and approval behavior must be
verified separately by the consuming tutor project, not inferred from MCP tests.

## Integration and compatibility

The server is bound to the repository selected at startup and operates only on
the documented version-1 record layout. It does not migrate external records,
alter client or agent configuration, or guarantee compatibility with other
learning tools or schemas; verify existing data and client integration before use.
