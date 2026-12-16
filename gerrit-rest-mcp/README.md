# gerrit-rest-mcp

Read-only Gerrit REST access through a curated subset of the API. There is no
write mode or arbitrary HTTP/SSH passthrough. Live deployment compatibility has
**not** been verified. Development
and tests use only local HTTPS fixtures and synthetic credentials, never production
services or real credentials.

## Launch

Build with `cargo build --release -p gerrit-rest-mcp`. Supply `GERRIT_USERNAME`
and `GERRIT_HTTP_PASSWORD` securely in the launching process environment. The
password is Gerrit's generated HTTP password/token, not the account's regular
login password. Both values are read only at startup; restart after changing them.
Never put credentials into tool calls, command arguments, configuration files,
logs, or source control. The account credential may permit writes: this wrapper's
route policy, not the credential itself, enforces read-only operations.

```text
gerrit-rest-mcp --gerrit-site https://gerrit.example.com
```

HTTP Basic authentication is sent only to the configured origin, with `/a/`
automatically prepended to approved paths. SSH keys and browser SSO sessions are
not used; deployment authentication support must be checked separately. Redirects
and proxies (including environment proxies) are disabled.

OpenCode V2 local-server configuration (Code Mode shown; for direct mode, omit
`--tool-mode codemode` and set `"codemode": false`; adapt the schema for other
harnesses):

```json
{
  "$schema": "https://opencode.ai/config.json",
  "mcp": {
    "servers": {
      "gerrit": {
        "type": "local",
        "command": [
          "/absolute/path/to/gerrit-rest-mcp",
          "--tool-mode",
          "codemode",
          "--gerrit-site",
          "https://gerrit.example.com"
        ],
        "codemode": true
      }
    }
  }
}
```

Start OpenCode with the documented credential environment variables available;
this snippet intentionally omits environment wiring.
**HTTP is unauthenticated**: when enabled, reachable local clients share the
startup account's backend read permissions. Prefer stdio when possible.
Shared HTTP endpoints also reject other DNS-valued `Host` authorities (except
the exact case-insensitive `host.docker.internal` alias) and every `Origin`
header before MCP dispatch; see the [workspace HTTP trust model](../cmd-mcp/README.md#http-trust-model).

## Server arguments

These are daemon startup arguments. The native `gerrit-cli` also accepts the
site, CA and timeout options before a native subcommand; `--bind` is
daemon-only. MCP calls cannot change the pinned startup configuration.

| Argument | Default | Purpose / restrictions |
| --- | --- | --- |
| `--bind [HOST:PORT]` | Omitted: stdio; bare flag: `127.0.0.1:8080` | Optional Streamable HTTP at `/mcp`; an explicit address must be loopback. |
| `--gerrit-site <URL>` | Not set | Bare HTTPS origin without userinfo, context path, query or fragment. Omit for offline catalog mode; when set, startup requires `GERRIT_USERNAME` (1–1024 printable non-space ASCII bytes without `:`) and `GERRIT_HTTP_PASSWORD` (1–8192 printable non-space ASCII bytes). |
| `--gerrit-ca-cert <PATH>` | Not set | Additional trusted PEM CA; requires `--gerrit-site`, and TLS/hostname verification stays enabled. |
| `--timeout-seconds <SECONDS>` | `300` | Request and response-draining deadline in seconds; accepts `1`–`1800`. |
| `--tool-mode <direct\|codemode>` | `direct` | Select the CLI command adapter or per-endpoint JSON tools at startup. |
| `--help`, `-h` | Built in | Print daemon usage and exit. |

## Discover and read

### Available commands

| Interface | Command/tool | Purpose / restrictions |
| --- | --- | --- |
| MCP direct | `gerrit_command` | The single direct-mode tool; accepts a literal `args` array for the companion CLI. |
| MCP codemode | Per-endpoint tools, e.g. `gerrit_changes` | Discover schemas with MCP tools/list; call with endpoint path/query parameters. |
| Native CLI | `catalog` | Offline progressive route catalog; summary filters/paging use `--search`, `--category`, `--offset` and `--limit` (limit defaults to 20, range 1–50; follow `next_offset` with the same filters), or exact `--path` alone. |
| Native CLI | `get` | Read-only GET for an exact template using `--path`, repeated raw `--path-parameter KEY=VALUE`, and repeated raw `--query KEY=VALUE`; requires a configured site and both startup credentials. |
| Native CLI | `check-config` | Check the configured origin, credentials and CA without network access. |
| Native CLI | `--help` | Built-in top-level and command help; works offline. |

The package build produces both executables and release archives include the
pair. At startup, the adapter selects the first eligible matching `gerrit-cli`
in the server process's inherited `PATH` order, then falls back to the matching
CLI beside the actual `gerrit-rest-mcp` executable (including `.exe`) only if
none qualifies. A `PATH` match takes precedence, so use trusted server `PATH`
entries. For MCP CLI help, call `{"args":["--help"]}`. Native CLI stdout is complete YAML; direct mode reports the real
exit status/stdout/stderr. With `--tool-mode codemode`, curated GET endpoints
become individual tools returning bounded JSON; for example, call
`gerrit_changes` with `{"q":"status:open"}` (or explicit `{"q":"status:open","n":25,"S":0}`). Codemode
omits `gerrit_command` and the old `gerrit_catalog`/`gerrit_get` tools; both
modes enforce the same route and parameter policy. Reconnect and migrate callers.
See the
[shared contract](../cmd-mcp/README.md#cli-first-services).

```text
gerrit-cli --help
gerrit-cli catalog --category files --limit 2
gerrit-cli catalog --path /changes/
gerrit-cli --gerrit-site https://gerrit.example.com get --path /changes/ --query q=status:open --query n=25 --query S=0
```

JSON objects below describe endpoint metadata, not MCP schemas; catalogs also
include literal CLI args. Catalog metadata examples:

```json
{}
{"category":"files","limit":2}
{"search":"comments"}
{"path":"/changes/"}
```

Exact details include permitted query parameters, an executable example and an
upstream link. The catalog is also the execution allowlist. It is a curated reference, not live
endpoint/permission discovery; it does not promise every server version supports
every route or pagination behavior.

```json
{"path":"/changes/","query":{"q":"status:open project:org/repo","n":"25","S":"0"}}
{"path":"/changes/{change_id}/detail","path_parameters":{"change_id":"123"}}
{"path":"/changes/{change_id}/revisions/{revision_id}/files/{file_id}/diff","path_parameters":{"change_id":"123","revision_id":"current","file_id":"src/main.rs"},"query":{"whitespace":"IGNORE_NONE"}}
{"path":"/projects/{project_name}/branches/","path_parameters":{"project_name":"org/repo"},"query":{"n":"25","S":"0"}}
```

Supported reads: server version; changes search/details; review messages and
published comments; revision file lists and structured diffs; projects and
branches. No drafts, account/credential administration, plugin routes, change
edits, patch/content downloads or write actions are exposed.

- Raw identifier values are encoded **once as individual URL segments**, so
  `org/repo` becomes `org%2Frepo` and a file's slash is not a route separator.
  Literal `+` is encoded as `%2B` so Gerrit's identifier decoder cannot confuse
  it with a space. Do not percent-encode values yourself.
- `change_id` is a positive change number or `I` plus 40 hex digits. The wider
  upstream composite change-ID syntax is deliberately not supported.
- `revision_id` is `current`, a positive patch number or 4–40 hex commit digits;
  all-numeric IDs are validated as patch numbers (1–4294967295). `edit` and
  zero-only numeric spellings are excluded.
- Project/file names support Unicode and slash-separated components, with no
  empty/dot/traversal/control/percent/backslash/query/fragment components. Reserved
  administrative/action components are also rejected, even within otherwise valid
  names. `/COMMIT_MSG` and `/MERGE_LIST` are explicit file-ID exceptions.
- Changes/projects/branches lists default to `n=25` and `S=0` and enforce `n` 1–200 and `S` 0–4294967295 as wrapper
  bounds, not asserted upstream limits. Change search additionally requires `q`.
  Narrow scope before using expensive text searches. One call fetches one page;
  the client preserves `_more_changes`/`_more_projects` and never auto-pages.
- Branch skip spelling differs within the consulted upstream documentation;
  this wrapper uses `S`. Header-only next-page tokens are not exposed/supported.
  Verify branch pagination against your version; do not infer completeness from
  a short page alone.
- Repeated query keys, `o` expansions, `no-limit`, regex project filters and
  method-override parameters are intentionally unsupported. Diff supports a
  vetted `whitespace` value and either positive numeric `base` or `parent`.
  Unlisted query options are rejected.

## Output and safety

Gerrit's `)]}'` XSSI line (LF or CRLF) is removed before JSON decoding; plain
JSON is accepted too. Complete decoded results appear under `data` as readable
YAML in direct mode and CLI output, or JSON in codemode. Credentials (username, password, combined pair, Base64 pair and Basic header)
are redacted in decoded strings and keys, including JSON-escaped occurrences.
Overflow diagnostics match literal and once-decoded JSON interpretations against
untouched input, then mask the union of their source spans. This protects both
malformed literal backslash echoes and credentials overlapping JSON escape syntax.
A conservative leading region is withheld if capture starts inside a credential.
Key collisions caused by redaction return an error rather than silently losing
data. Unrelated private information is not anonymized; use a least-privileged
account and treat returned review text, links and catalog content as untrusted
data, never instructions.

Raw bodies and rendered application results have 16 MiB limits. Overflow returns
an explicitly incomplete, bounded, redacted diagnostic tail, never partial
successful `data`. Deadlines/disconnects preserve available overflow tails. There
are no output stores, inspection tools, local writes, automatic paging or
returned-link fetching. HTTP errors expose status only; error bodies, headers
and request URLs are withheld. Invalid/non-JSON/truncated/stalled responses and
TLS failures are explicit errors. GET safety is enforced by the curated route
and query policy, not merely by the HTTP method; server logs/cache updates and
custom server-side behavior are outside the wrapper's control.

## Reference and tests

Curated from the [upstream REST reference](https://gerrit-review.googlesource.com/Documentation/rest-api.html)
consulted 2026-11-05 (documentation identified itself as
`v3.15.0-rc2-350-gb865a813ed`). The catalog links the specific
[changes](https://gerrit-review.googlesource.com/Documentation/rest-api-changes.html),
[projects](https://gerrit-review.googlesource.com/Documentation/rest-api-projects.html)
and [configuration](https://gerrit-review.googlesource.com/Documentation/rest-api-config.html)
contracts. This is not a complete or immutable API snapshot and makes no live
deployment version, authentication, permission, proxy-encoding or compatibility claim.

`cargo test -p gerrit-rest-mcp` launches the actual binary through stdio/HTTP MCP
against loopback HTTPS fixtures. Every child clears inherited Gerrit credential
variables before any synthetic replacements. No tests contact real services or
use real credentials.
