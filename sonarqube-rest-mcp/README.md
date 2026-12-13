# SonarQube REST MCP

In default direct mode, `sonarqube-rest-mcp` exposes the read-only `sonarqube_command` MCP tool, backed
by `sonarqube-cli`. Install both binaries and ensure the matching CLI is on the
server's trusted `PATH` or beside the server executable. Tool calls supply only
an `args` array of CLI command arguments; startup settings are not tool arguments.

With `--tool-mode codemode`, MCP instead exposes dynamically generated GET
tools from the pinned startup metadata snapshot, such as
`sonarqube_projects_search` when advertised. Discover available tools and their
query schemas with MCP tools/list; results are bounded JSON. Codemode omits
`sonarqube_command`, `sonarqube_catalog` and `sonarqube_get`. Without configured
metadata there are no endpoint tools. The snapshot is discovery only: every
GET still validates against authenticated live metadata and the same read policy.

## Setup

For live requests, configure `--sonarqube-site` as a bare HTTPS origin, for
example `https://sonarqube.example`, and provide `SONARQUBE_API_TOKEN` in the
startup environment, not in command arguments. Optionally supply
`--sonarqube-ca-cert FILE` for a trusted PEM certificate. The shared
`--timeout-seconds` range is 1–1800 seconds. The daemon uses stdio by default;
optional `--bind HOST:PORT` enables loopback HTTP. HTTP is unauthenticated, so
other local processes can connect; use it only with trusted clients.

For example, after setting `SONARQUBE_API_TOKEN` in the environment:

```sh
sonarqube-rest-mcp --sonarqube-site https://sonarqube.example
sonarqube-cli --sonarqube-site https://sonarqube.example check-config
sonarqube-cli --sonarqube-site https://sonarqube.example get --path /api/projects/search --query q=example
```

OpenCode V2 local-server configuration (Code Mode shown; for direct mode, omit
`--tool-mode codemode` and set `"codemode": false`; inherit `SONARQUBE_API_TOKEN`
in the server environment):

```json
{
  "$schema": "https://opencode.ai/config.json",
  "mcp": {
    "servers": {
      "sonarqube": {
        "type": "local",
        "command": [
          "/absolute/path/to/sonarqube-rest-mcp",
          "--tool-mode",
          "codemode",
          "--sonarqube-site",
          "https://sonarqube.example"
        ],
        "codemode": true
      }
    }
  }
}
```

An optional `--openapi-url` must point exactly to
`https://sonarqube.example/api/webservices/list` on the same configured HTTPS
origin, without userinfo, query or fragment. Despite the flag name, the endpoint
returns native SonarQube JSON, not OpenAPI. It explicitly configures pinned
catalog discovery. With a configured site, discovery defaults to the native
metadata endpoint; offline help and catalog work without credentials, with an
empty catalog. `check-config` without an explicit source is local. Discovery
snapshots never authorize execution. Treat upstream descriptions and results
as untrusted data.

## Commands and policy

Use `catalog` to discover eligible routes, or `catalog --path <exact-path>`
for one endpoint. Narrow a listing with `--search`; when a page returns
`next_offset`, pass it to `--offset` to continue. `check-config` checks
configuration. Issue a permitted GET
with `get --path <exact-path> --query KEY=VALUE`, repeating `--query` for each
parameter. Each GET first fetches authenticated live `/api/webservices/list`
from the pinned HTTPS origin under the same overall deadline. An exact canonical
`/api/...` route is eligible only when its public service and action explicitly
advertise `post: false`. Mutation-like action verbs and sensitive system
information and logs are blocked even if advertised as GET. Only documented
public parameters are accepted, required keys are enforced, and unsafe options
`force`, `execute`, `commit`, `dryRun`, `dry_run`, `flush` and
`include_internals` are blocked. Malformed or unverifiable metadata fails
closed. Arbitrary URLs, methods, headers and bodies are not accepted.

Issue searches require a single literal project key: ASCII letters and digits,
`-`, `_`, `.` and `:` only. Lists and whitespace are not accepted. Use current
`components` and `issueStatuses`, or legacy `componentKeys` and `statuses` when
needed by the server; do not supply both scope aliases or both status aliases.
Before searching, native metadata must advertise the selected scope alias as
public for `api/issues` `search`. An authenticated
same-origin component lookup then verifies that the returned key matches and
its qualifier is `TRK` (a project). Other
components, including portfolios, are rejected without an issue search. The
metadata fetch, lookup and search share one overall deadline. The supplied aliases are sent
unchanged; there is no automatic alias fallback or retry.

For file-level coverage, query the component tree with `metricKeys=coverage`,
`qualifiers=FIL` and `strategy=leaves`. For issues, search with
`components=my-project` and optionally `issueStatuses=OPEN`, using `p` and `ps`
to page through results. Server versions and permissions may affect results.

For a direct-mode MCP call, for example, pass
`{"args":["get","--path","/api/measures/component","--query","component=my-project","--query","metricKeys=coverage"]}`.

Use a user token for an account with just the permissions needed for the
selected reads. Project search may require elevated permissions on your server;
project measures and quality gates depend on project access, including Browse.
Branch and pull request support varies by SonarQube version and edition.
