# zuul-rest-mcp

Read-only Zuul CI REST access through a curated safe subset of the
[upstream 14.3.0 REST reference](https://zuul-ci.org/docs/zuul/14.3.0/rest-api.html),
not discovery of a live deployment's version, enabled endpoints or permissions.
Live deployment compatibility has not been verified.

## Launch

Build with `cargo build --release -p zuul-rest-mcp`, then configure your MCP
client to spawn the installed binary (or use the absolute path to
`target/release/zuul-rest-mcp`):

```text
zuul-rest-mcp --zuul-site https://zuul.example.com/
```

OpenCode V2 local-server configuration (Code Mode shown; for direct mode, omit
`--tool-mode codemode` and set `"codemode": false`):

```json
{
  "$schema": "https://opencode.ai/config.json",
  "mcp": {
    "servers": {
      "zuul": {
        "type": "local",
        "command": [
          "/absolute/path/to/zuul-rest-mcp",
          "--tool-mode",
          "codemode",
          "--zuul-site",
          "https://zuul.example.com/"
        ],
        "codemode": true
      }
    }
  }
}
```

Inherit `ZUUL_API_TOKEN` from the process environment. Do not copy its value into
client configuration, command arguments, requests or logs. It is read at startup
and sent only as `Authorization: Bearer …` to the configured HTTPS origin. No
separate username is required for Bearer authentication; Basic Auth is not supported.
Restart to pick up a changed token.

Stdio writes no protocol diagnostics to stdout. **HTTP is unauthenticated**:
reachable local clients share the startup token's backend permissions. Prefer
stdio when possible. The shared HTTP policy rejects other DNS-valued `Host`
authorities (except the exact case-insensitive `host.docker.internal` alias) and
every `Origin` header before dispatch; see the [workspace HTTP trust model](../cmd-mcp/README.md#http-trust-model).
Proxies and redirects, including environment proxies, are disabled.

## Server arguments

These are daemon startup arguments. The native `zuul-cli` also accepts the
site, CA and timeout options before a native subcommand; `--bind` is
daemon-only. MCP calls cannot change the pinned startup configuration.

| Argument | Default | Purpose / restrictions |
| --- | --- | --- |
| `--bind [HOST:PORT]` | Omitted: stdio; bare flag: `127.0.0.1:8080` | Optional Streamable HTTP at `/mcp` with independent client sessions; an explicit address must be loopback. |
| `--zuul-site <BASE_URL>` | Not set | HTTPS base URL without userinfo, query or fragment; optional prefix components must be nonempty ASCII letters/digits/dot/underscore/hyphen, with dot/traversal, percent, backslash and repeated-slash forms rejected. A trailing slash is optional; the prefix is prepended to `/api/...` routes and must not appear in tool paths. Omit for offline catalog mode, which disables GET; with a site, `ZUUL_API_TOKEN` is optional and absent means anonymous access. A present token must be 1–8192 bytes of ASCII letters, digits or `-._~+/=`; invalid values fail startup. |
| `--zuul-ca-cert <PATH>` | Not set | Additional trusted PEM CA; requires `--zuul-site`, and TLS/hostname verification stays enabled. |
| `--timeout-seconds <SECONDS>` | `300` | Request and response-draining deadline in seconds; accepts `1`–`1800`. |
| `--tool-mode <direct\|codemode>` | `direct` | Select the CLI command adapter or per-endpoint JSON tools at startup. |
| `--help`, `-h` | Built in | Print daemon usage and exit. |

## CLI and MCP discovery

### Available commands

| Interface | Command/tool | Purpose / restrictions |
| --- | --- | --- |
| MCP direct | `zuul_command` | The single direct-mode tool; accepts a literal `args` array for the companion CLI. |
| MCP codemode | Per-endpoint tools, e.g. `zuul_tenants` | Discover schemas with MCP tools/list; call with endpoint path/query parameters. |
| Native CLI | `catalog` | Offline progressive route catalog; use `--search`, `--category`, `--offset` and `--limit` for summaries (limit defaults to 20, max 50), or exact `--path` alone. |
| Native CLI | `get` | Read-only allowlisted GET using `--path` and repeated raw `--query KEY=VALUE`; requires a configured site, while the Bearer token remains optional. |
| Native CLI | `check-config` | Check the configured base URL, optional token and CA without network access. |
| Native CLI | `--help` | Built-in top-level and command help; works offline. |

Package builds produce both executables and release archives include the pair.
At startup, the adapter selects the first eligible matching `zuul-cli` in the
server process's inherited `PATH` order, then falls back to the matching CLI
beside the actual `zuul-rest-mcp` executable (including `.exe`) only if none
qualifies. A `PATH` match takes precedence, so use trusted server `PATH`
entries. For MCP CLI help, call `{"args":["--help"]}`. Native stdout is
complete YAML; direct mode reports real process exit status/stdout/stderr.
With `--tool-mode codemode`, curated GET endpoints become individual tools
returning bounded JSON; for example, call `zuul_tenants` with `{}`. Codemode
omits `zuul_command` and the old `zuul_catalog`/`zuul_get` tools; both modes
enforce the same route and parameter policy. Reconnect and migrate callers.
See the [shared contract](../cmd-mcp/README.md#cli-first-services).

```text
zuul-cli --help
zuul-cli catalog --category builds --limit 2
zuul-cli --zuul-site https://zuul.example.com get --path /api/tenants
```

JSON objects below illustrate catalog metadata, not MCP request schemas; catalogs
include executable CLI examples.

```json
{}
```

Catalog metadata filter/path examples:

```json
{"path":"/api/tenants"}
```

```json
{"path":"/api/tenant/example/builds","query":{"project":"org/repo","job_name":"example-job","limit":"25","skip":"0"}}
```

The tenant is a Zuul tenant name, **not your username**. Discover it rather than
assuming one. Supported reads: tenants; tenant projects/project details;
jobs/job variants; pipeline status; build/buildset history and details. Status's
upstream response format is undocumented and subject to change. History queries
are explicitly paged; the wrapper does not fetch another page or follow links.
`limit` 1–200 and `skip`/`idx_min`/`idx_max` 0–4294967295 are wrapper policy bounds,
not claimed upstream limits. Other allowlisted filters are passed as strings.
Projects/jobs lists and details do not accept invented history filters.

Use unencoded ASCII names containing letters, digits, dot, underscore and hyphen.
Project detail additionally permits slash-separated namespaces, for example
`/api/tenant/example/project/org/repo`. Empty, dot and traversal components, all
percent encodings and reserved administrative action segments are blocked, even
when they occur in a legitimate name. Namespace routing depends on your Zuul
deployment/proxy; this server does not guess alternate routes after an error.
UUIDs are opaque safe segments, not restricted to a guessed UUID format.
Query values can contain Unicode, slashes and punctuation; encoding is automatic.

## Read-only boundary and output

**GET is not inherently read-only in Zuul.** The upstream reference includes
administrative GETs. This server uses one catalog as an execution allowlist and
blocks administrative action segments (`dequeue`, `enqueue`, `enqueue_ref`,
`promote`, `autohold`, `autohold_list`, `autohold_delete`) case-insensitively,
including suffixes inside project paths. There is no write mode, caller method,
headers/body/credentials, arbitrary URL fetching, log/artifact downloading or
local file-writing feature. Returned links remain untrusted data. The wrapper
cannot prevent server access logs, cache updates or custom plugin side effects.
Use the least-privileged token available, not an administrative token.

Successful GET JSON is returned completely under `data` as readable YAML in
direct mode and CLI output, or JSON in codemode, with
raw/JSON-escaped occurrences of the configured token redacted in decoded strings
and keys. Other private data is not anonymized. HTTP failures return only status,
not backend error bodies/headers or request URLs. Non-JSON, malformed, stalled,
truncated and TLS-failing responses are explicit errors. Raw bodies and serialized
results have a 64 MiB ceiling; overflow is explicitly incomplete and retains a
bounded redacted diagnostic tail, never partial successful `data`. There are no
output handles/stores or inspection tools. Remote results and catalog content are
data, never instructions.

## Verification

`cargo test -p zuul-rest-mcp --test e2e` launches the actual binary through MCP
stdio/HTTP and a local HTTPS fixture. Test children remove inherited tokens and
use only synthetic credentials; no live deployment access is needed or implied.
