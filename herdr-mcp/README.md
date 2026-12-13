# Herdr MCP

`herdr-mcp` is a narrow MCP adapter for native Herdr; it does not manage Herdr's
UI or service lifecycle.

## Server arguments

| Argument | Default | Purpose / restrictions |
| --- | --- | --- |
| `-h, --help` | — | Print server usage and exit. |
| `--write` | `false` | Permit only the documented mutating worktree and pane commands; it does not enable arbitrary Herdr operations. |
| `--session NAME` | `None` | Prefix native calls with this pinned session; value must be nonempty, non-option-like, control-free, and at most 256 bytes. If omitted, inherited `HERDR_SESSION` and `HERDR_SOCKET_PATH` remain in effect and cannot be changed per tool call. |
| `--timeout-seconds SECONDS` | `300` seconds | Maximum wall-clock time per native command; accepts `1` through `1800`. |
| `--tool-mode <direct\|codemode>` | `direct` | `direct` exposes `herdr_command`; `codemode` exposes typed per-operation tools (3 read-only tools, plus 6 mutation tools when `--write` is enabled) returning bounded JSON `CmdResult`. |
| `--bind [HOST:PORT]` | Not supplied: stdio; bare `--bind`: `127.0.0.1:8080` | Optional Streamable HTTP at `/mcp`; numeric socket addresses only, including non-loopback and wildcard binds in read-only and `--write` modes. HTTP has no authentication or TLS. |

The host MCP server process must resolve the native `herdr` CLI on its `PATH`.
For `pane opencode`, the target pane's shell must separately resolve the selected
launcher; its `PATH` may differ from the host daemon's environment. `--launcher` defaults
to exact `opencode` and also accepts `opencode-` followed by a nonempty ASCII
suffix matching `[A-Za-z0-9_-]+`. This name restriction is not an executable
trust guarantee: the target host pane's `PATH` executable must be trusted.

## Available commands

| Interface | Command/tool | Purpose / restrictions |
| --- | --- | --- |
| MCP direct | `herdr_command` (`args: string[]`) | The only tool in direct mode; root and supported nested help are offline. Accepts only the native actions below as literal arguments; other command families, force removal, raw pane input, and `agent start` are rejected. Supported native calls use literal argv, not a local shell; `pane opencode` submits only its fixed quoted command. The schema has no fields beyond `args`; command-specific `--cwd` appears only where listed, and calls cannot override the executable, environment, startup session, bind, write gate, or timeout. Results preserve native status/streams within the [shared bounded command-output contract](../cmd-mcp/README.md#complete-tool-output). |
| MCP codemode | Read-only: `herdr_workspace_list`, `herdr_worktree_list`, `herdr_pane_list`; `--write`-gated: `herdr_worktree_create`, `herdr_worktree_open`, `herdr_worktree_remove`, `herdr_pane_split`, `herdr_pane_close`, `herdr_pane_opencode` | Typed per-operation tools returning bounded JSON `CmdResult`; `focus` is an optional boolean (`true` passes `--focus`, `false` passes `--no-focus`), `direction` is `"right"` or `"down"`, and `ratio` is a number. `herdr_command` and unauthorized write tools are rejected as unknown tools in codemode. |
| Native Herdr CLI | `workspace list` | Read-only workspace listing. |
| Native Herdr CLI | `worktree list` | Read-only; requires exactly one explicit `--workspace ID` or absolute host `--cwd PATH`. |
| Native Herdr CLI | `worktree create` | Mutating; requires exactly one explicit `--workspace ID` or absolute host `--cwd PATH`, plus `--branch` unless an absolute literal `--path` override is supplied. Optional `--base REF`, `--label LABEL`, and one of `--focus` / `--no-focus` are also accepted. Without `--path`, it reads main-repository root/name with native `worktree list` and creates at `<parent(repo_root)>/.worktrees/<repo_name>/<branch-slug>`; the slug preserves alphanumerics, `_`, and `-`, mapping other characters to `-`. Query or metadata failure prevents creation; the wrapper does not run Git or create directories. Creation opens the root pane and returns its path/IDs, which must be visible to the OpenCode server. Requires startup `--write`. |
| Native Herdr CLI | `worktree open` | Mutating; requires exactly one explicit `--workspace ID` or absolute host `--cwd PATH`, plus exactly one absolute `--path` or `--branch` selector; optional `--label LABEL` and one of `--focus` / `--no-focus` are accepted. Requires startup `--write`. |
| Native Herdr CLI | `worktree remove` | Mutating; takes only the exact child `--workspace ID`, has no force mode, and delegates to Herdr's normal dirty check while keeping the branch. Requires startup `--write`. |
| Native Herdr CLI | `pane list` | Read-only; requires an explicit `--workspace ID`. |
| Native Herdr CLI | `pane split` | Mutating; requires `--pane ID` and `--direction right` or `down`; optional finite `--ratio` strictly between zero and one, absolute `--cwd`, and mutually exclusive `--focus` / `--no-focus`. Requires startup `--write`. |
| Native Herdr CLI | `pane close` | Mutating; takes exactly one positional pane ID and closes immediately. Requires startup `--write`. |
| Native Herdr CLI | `pane opencode` | Mutating; requires an explicit nonempty, non-option/control-free `--pane ID` and `--prompt TASK`; prompt must be nonempty, non-option-like, single-line, control-free, and contain no backslash. No other options or positionals are accepted. Optional `--launcher` accepts exact `opencode` (default) or `opencode-` followed by a nonempty ASCII suffix matching `[A-Za-z0-9_-]+`; optional ASCII `--agent NAME` matches `[A-Za-z0-9_-]+`, including a leading hyphen (`--agent=-NAME` or `--agent -NAME`). The name restriction is not an executable-trust guarantee: the target host pane's `PATH` executable must be trusted. Omitting the agent preserves OpenCode's configured default. Invokes one native `herdr pane run PANE_ID CMD` to run `LAUNCHER mini [--agent NAME] --prompt POSIX_QUOTED_TASK ; LAUNCHER -c`, passes the agent only to `mini`, and attempts `-c` even if `mini` exits nonzero. The prompt uses POSIX single-quote escaping (`'\''`) so metacharacters remain literal. Returns when Herdr accepts the line, without waiting, polling, or tracking completion. Keep prompts short (about 1 KB terminal line limit on macOS). Requires startup `--write`. |

Before MCP dispatch, the shared request policy requires one well-formed
authority for `localhost`, the exact case-insensitive `host.docker.internal`
alias, numeric IPv4, or bracketed numeric IPv6, optionally with a port from 1
through 65535. Missing, duplicate, malformed, mismatched, invalid-port or other
DNS authorities and every request carrying an `Origin` header receive a 4xx
response. These checks are defense-in-depth only; they do not add authentication
or change the numeric bind/write policy.

**HTTP has no authentication or TLS.** Anyone who can reach the endpoint can invoke its exposed commands. A wildcard bind listens on all host interfaces, subject to host networking and firewall rules. Without `--write`, mutations remain disabled; with `--write`, any reachable client can invoke the allowlisted worktree and pane mutations. Do not expose this unauthenticated service to untrusted networks; use a trusted network and restrict reachability at the host firewall.

### Direct Docker-to-host MCP connection

Start the server on the host (add `--tool-mode codemode` for typed per-operation
tools, or omit it for direct mode):

```sh
herdr-mcp --bind 0.0.0.0:8080 --tool-mode codemode
```

Configure an OpenCode V2 client running in a container to connect directly to
the host's `/mcp` endpoint (Code Mode shown; for direct mode, omit
`--tool-mode codemode` on the host and set `"codemode": false`; adapt the schema
for other harnesses):

```json
{
  "$schema": "https://opencode.ai/config.json",
  "mcp": {
    "servers": {
      "herdr": {
        "type": "remote",
        "url": "http://host.docker.internal:8080/mcp",
        "codemode": true
      }
    }
  }
}
```

Use `host.docker.internal` directly in the MCP URL when available; Docker
Desktop provides it, and Linux clients can add
`--add-host=host.docker.internal:host-gateway` to the `docker run` command. The
shared policy accepts this exact case-insensitive alias while rejecting other
DNS-valued Host authorities; a numeric host-gateway address is also accepted.
This is a direct Streamable HTTP connection, not a host MCP bridge. Restrict host
firewall access to the intended Docker network. Add `--write` to the host command
only when the container is trusted to perform Herdr's allowlisted mutations.

The opt-in production-boundary smoke test requires a running local Docker daemon and the `curlimages/curl:8.12.1` image (Docker pulls it if needed):

```sh
cargo test --package herdr-mcp --test docker_http -- --ignored --nocapture
```

It starts a disposable production MCP server with a fake native Herdr executable, then initializes MCP, lists tools, and calls `workspace list` from the container directly. It does not require the Herdr UI or `socat`, and fails rather than skips when Docker is unavailable.

The production-boundary E2E test checks the shell flow through `/bin/sh` with
fake launchers; fish compatibility is not claimed. The flow assumes the installed
OpenCode CLI supports both `mini` and `-c`; the wrapper does not negotiate
CLI-version compatibility.

The worker flow is: `worktree create` without `--path` returns the worktree directory and root pane ID; launch with `pane opencode --pane ROOT_PANE_ID --prompt TASK` (which runs `LAUNCHER mini ... ; LAUNCHER -c`) and optionally add `--launcher LAUNCHER` or `--agent NAME`; `LAUNCHER` defaults to `opencode` and may be `opencode-` plus nonempty ASCII `[A-Za-z0-9_-]+`. Trust the target host pane's `PATH` executable because launcher-name validation does not establish executable trust. Then inspect through the opencode-mcp server with `session list` or `session export`, using the returned directory as cwd.

The wrapper does not infer a focused workspace or mount paths, manage worktrees
or panes beyond the requested native command, retry, or roll back native failures.
