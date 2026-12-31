# Rust MCP Toolkit

Opinionated Rust [MCP](https://modelcontextprotocol.io/) tools for trusted agent
harnesses. Server-specific boundaries such as repository allow-lists and narrow
command policies let a harness deny general shell access while allowing chosen
tools. They can reduce per-request approvals only within those limits; these
wrappers are not OS sandboxes and do not make autonomous execution
unconditionally safe.

All 17 servers support `--tool-mode <direct|codemode>`, selected at startup.
Existing users need no configuration changes: the default is `direct`.

- **Direct mode** (`--tool-mode direct`, or omit the flag) uses minimal tool
  schemas and progressive offline `--help`/catalog discovery, with YAML or
  human-readable responses. Pair it with OpenCode `"codemode": false`.
- **Code Mode** (`--tool-mode codemode`) returns JSON directly from native
  data. Repository-owned domain servers (`rm-mcp`, `spec-mcp`, `learning-mcp`,
  `herdr-mcp`, `opencode-mcp` and the REST servers) expose typed semantic
  operations; external native-tool wrappers (`git-mcp`, `github-mcp`,
  `cargo-mcp`, `gradlew-mcp`, `android-mcp`, `ffmpeg-mcp` and `blender-mcp`)
  retain their existing command tool or tools. Pair it with OpenCode
  `"codemode": true`, which requires `execute` permission.

Both modes retain the same validation and authorization boundaries. See the
[OpenCode MCP server documentation](https://opencode.ai/docs/mcp-servers/).

Built with [`rmcp`](https://github.com/modelcontextprotocol/rust-sdk), the
official Rust MCP SDK.

## Specifications

See the [specifications overview](specs/README.md).

## Crates and capability specs

Package READMEs document setup, server-specific prerequisites, and executable
discovery; capability specs are the behavioral contracts.

| Crate | Purpose | Capability spec | README |
| --- | --- | --- | --- |
| `gerrit-rest-mcp` | Allowlisted read-only Gerrit REST access and endpoint catalog | [gerrit](specs/gerrit/spec.md) | [README](gerrit-rest-mcp/README.md) |
| `zuul-rest-mcp` | Allowlisted read-only Zuul REST access and endpoint catalog | [zuul](specs/zuul/spec.md) | [README](zuul-rest-mcp/README.md) |
| `confluence-rest-mcp` | Read-only Confluence Data Center REST access and endpoint catalog | [confluence](specs/confluence/spec.md) | [README](confluence-rest-mcp/README.md) |
| `jira-rest-mcp` | Read-only REST GET/downloads, catalog, gated self-assignment, and JQL watches | [jira](specs/jira/spec.md) | [README](jira-rest-mcp/README.md) |
| `sonarqube-rest-mcp` | Catalog-verified read-only SonarQube REST access | [sonarqube](specs/sonarqube/spec.md) | [README](sonarqube-rest-mcp/README.md) |
| `git-mcp` | Read-only-by-default Git CLI wrapper with constrained, startup-gated writes | [git-mcp](specs/git-mcp/spec.md) | [README](git-mcp/README.md) |
| `github-mcp` | GitHub CLI reads/writes, read-only release inspection, and PR merge watches | [github-mcp](specs/github-mcp/spec.md) | [README](github-mcp/README.md) |
| `git-support` | Shared Git identity library, not an MCP server | [git-support](specs/git-support/spec.md) | [README](git-support/README.md) |
| `watch-support` | Shared GitHub and Jira Events library, not an MCP server | [GitHub watches](specs/github-mcp/spec.md#requirement-ghmcp-013-pr-merge-watches-and-mcp-events); [Jira watches](specs/jira/spec.md#requirement-jira-008-jql-watches-and-mcp-events) | [README](watch-support/README.md) |
| `cargo-mcp` | Bounded Cargo build, check, and test commands | [cargo](specs/cargo/spec.md) | [README](cargo-mcp/README.md) |
| `gradlew-mcp` | Project-local Gradle wrapper with default restrictions and a narrow task blocklist | [gradlew](specs/gradlew/spec.md) | [README](gradlew-mcp/README.md) |
| `android-mcp` | Literal Android tooling and profiler entrypoint forwarding | [android-mcp](specs/android-mcp/spec.md) | [README](android-mcp/README.md) |
| `blender-mcp` | Literal Blender CLI forwarding with Blender-scoped Python filtering and working-directory path checks | [blender](specs/blender/spec.md) | [README](blender-mcp/README.md) |
| `rm-mcp` | Filesystem removal with two-phase approval | [rm-mcp](specs/rm-mcp/spec.md) | [README](rm-mcp/README.md) |
| `ffmpeg-mcp` | FFmpeg conversion with startup-root path validation and fixed arguments | [ffmpeg](specs/ffmpeg/spec.md) | [README](ffmpeg-mcp/README.md) |
| `spec-mcp` | Specification discovery, task selection, and validation | [spec-mcp](specs/spec-mcp/spec.md) | [README](spec-mcp/README.md) |
| `learning-mcp` | Confined learning-record discovery, validation, and generated overviews | [learning](specs/learning/spec.md) | [README](learning-mcp/README.md) |
| `cmd-mcp` | Shared subprocess and transport library, not an MCP server | [cmd](specs/cmd/spec.md) | [README](cmd-mcp/README.md) |
| `opencode-mcp` | Read-only native OpenCode session inspection | [opencode-mcp](specs/opencode-mcp/spec.md) | [README](opencode-mcp/README.md) |
| `herdr-mcp` | Allowlisted native workspace, worktree, and pane operations | [herdr](specs/herdr/spec.md) | [README](herdr-mcp/README.md) |
| — | Cross-cutting MCP transport and loopback policy | [transport](specs/transport/spec.md) | — |

## Install and build

Use a platform-matched release archive or build from the workspace root with
Rust/Cargo:

```sh
cargo build --release --workspace
```

Build outputs go to `target/release/` (`.exe` on Windows). Release archives
contain 25 workspace executables plus the root `README.md` and `LICENSE`, not
crate READMEs or specifications. Choose a matching OS/architecture archive;
OpenCode itself is separate.

Eight CLI-backed servers ship as matching pairs: `confluence-rest-mcp`/
`confluence-cli`, `jira-rest-mcp`/`jira-cli`, `gerrit-rest-mcp`/`gerrit-cli`,
`zuul-rest-mcp`/`zuul-cli`, `sonarqube-rest-mcp`/`sonarqube-cli`,
`learning-mcp`/`learning-cli`, `spec-mcp`/`spec-cli`, and `android-mcp`/
`android-cli`. Release archives
include each pair. At startup, adapters select the
first eligible matching CLI on the MCP process's `PATH`, falling back to the
sibling beside the server binary only when none qualifies; trust the server's
`PATH` entries. See each guide for platform constraints; `rm-mcp` is Unix-only.

## Runtime prerequisites

Install only the native tools needed by the servers you use and make them
available on the server process's inherited `PATH`:

| Server | Additional runtime requirement |
| --- | --- |
| `cargo-mcp` | `cargo` on the server process's `PATH`. |
| `git-mcp` | `git` on the server process's `PATH`. |
| `github-mcp` | `gh` with configured authentication; optional `git` for repository target inference. |
| `rm-mcp`, `spec-mcp` | `git` is needed only when `--allow-repo` requests repository-origin authorization. |
| `ffmpeg-mcp` | `ffmpeg` on `PATH`; `ffprobe` is not required. |
| `gradlew-mcp` | An executable project-local `gradlew` wrapper and that project's JVM/build requirements. No global Gradle install is needed. |
| `android-mcp` | Installed `adb`, Python and Android profiler scripts and the skills `trace_processor` wrapper as needed; run `android-cli performance-setup` for checks and setup links. |
| `blender-mcp` | Installed `blender` on the server process's `PATH`. |
| `herdr-mcp` | The native `herdr` CLI; for `pane opencode`, the target pane's shell must separately resolve `opencode`. |
| `opencode-mcp` | The native `opencode` CLI for session reads. |

`gradlew-mcp` runs only `cwd/gradlew` (or `./gradlew` if `cwd` is omitted), not
`gradlew.bat`; set the local server's OpenCode `cwd` to select a project. REST
services have server-specific site, credential, and TLS options; see their crate
guides. Jira's `--openapi-url` is optional at startup and fetched only when
supplied; catalog requires it, while GET/download, self-assignment and JQL-watch
use do not. It is separate from optional `--jira-site`.

## Configure and start

See OpenCode's [configuration](https://opencode.ai/docs/config/) and
[MCP server](https://opencode.ai/docs/mcp-servers/) documentation. V2 reads user
configuration from `~/.config/opencode/opencode.json` or
`~/.config/opencode/opencode.jsonc`, and project configuration from
`opencode.json`/`opencode.jsonc` or `.opencode/opencode.json`/
`.opencode/opencode.jsonc`. The example at the end configures all 17
servers; remove entries you do not use. Bare command names resolve on the
inherited `PATH`, and local MCP processes use stdio by default.

Each `command` is an executable followed by literal arguments, not a shell
string. `{env:NAME}` interpolates server-process environment values (`$NAME` is
not substitution); per-server `environment` entries add or replace values. Set
`cwd` in the server entry, not as a tool-call startup argument. After saving,
run `opencode mcp list`; `connected` means the server is ready.

## Security and transport

Stdio runs as a local child process and exposes no HTTP endpoint. Optional
Streamable HTTP support and bind rules vary by server; HTTP is unauthenticated,
and loopback still allows other local processes to connect. Limit direct access
to trusted clients with a firewall/private network, or put an authenticated
proxy in front before allowing untrusted clients. Shared `Host`/`Origin` checks
are defense-in-depth, not authentication;
see the [HTTP trust model](cmd-mcp/README.md#http-trust-model) and
[transport policy](specs/transport/spec.md).

Native commands, project scripts, hooks, and configuration run with the server
process's OS permissions; arguments and allow-lists constrain invocations, not
OS access. Use least privilege and enable documented write modes only when
needed, with the narrowest applicable repository allow-lists, roots, and
credentials—there is no universal `--write` policy. Treat repository,
conversation, and service output as sensitive; byte ceilings limit response
size, not privacy or general process memory. Filesystem checks and two-phase
removal approval do not prevent hostile concurrent mutation or guarantee
atomicity; see the [removal guide](rm-mcp/README.md).

## Licensing

Workspace code and project-authored documentation are licensed under the MIT
License; see [LICENSE](LICENSE).

## OpenCode V2 examples

The Direct mode JSONC example below configures all 17 executable servers as local stdio
processes. Every entry starts when loaded; remove servers you have not installed
or do not intend to use. Optional flags are comments only; add flags and values
as separate `command` array items. `cwd` sets the OpenCode child-process
directory; tool-call `cwd` values such as filesystem roots are not startup
arguments. Credentials come from environment variables, never `argv`.

Set required `{env:NAME}` values in the OpenCode server environment; unset
references expand to empty strings. Path and site names below are
example-defined substitutions; credential names must be supported by the
server or native CLI. Omit optional site flags for catalog-only use and remove
unused optional credential mappings.

`--tool-mode direct` is explicit in the first entry and omitted elsewhere,
where it has the same default effect. To use Code Mode instead, add
`"--tool-mode", "codemode"` to each desired server's `command` array and set
that entry's `"codemode": true`; keep its other startup arguments, environment
and `cwd` as needed. For example, this is a standalone Code Mode configuration
for a catalog-only server (and requires OpenCode `execute` permission):

```jsonc
{
  "$schema": "https://opencode.ai/config.json",
  "mcp": {
    "servers": {
      "confluence-rest-mcp": {
        "type": "local",
        "command": ["confluence-rest-mcp", "--tool-mode", "codemode"],
        "codemode": true
      }
    }
  }
}
```

### Direct mode: all 17 servers

| Group | Variables and purpose |
| --- | --- |
| Working directories | `GRADLE_PROJECT` must contain an executable `gradlew`; `LEARNING_CHECKOUT` must be a Git checkout; `FFMPEG_ROOT` is the trusted ffmpeg startup root. |
| Sites and source | `JIRA_OPENAPI_URL` is optional; add `--openapi-url` when Jira catalog access is needed, and the daemon fetches that selected source once at startup. `GERRIT_SITE`, `ZUUL_SITE`, `CONFLUENCE_SITE`, `JIRA_SITE`, and `SONARQUBE_SITE` are optional; add their site flags only for live use. SonarQube uses `/api/webservices/list` on the configured HTTPS origin; optional `--openapi-url` pins a discovery snapshot at daemon startup. |
| Credentials | Gerrit live use requires `GERRIT_USERNAME` and `GERRIT_HTTP_PASSWORD` (generated HTTP password/token, not the login password); `ZUUL_API_TOKEN` is optional (anonymous if absent); Confluence, Jira and SonarQube live use require `CONFLUENCE_API_TOKEN`, `JIRA_API_TOKEN` and `SONARQUBE_API_TOKEN`, respectively. GitHub CLI accepts `GH_TOKEN` or `GITHUB_TOKEN`; Enterprise accepts `GH_ENTERPRISE_TOKEN` or `GITHUB_ENTERPRISE_TOKEN`. `gh auth login --hostname HOST` is an alternative. |

```jsonc
{
  "$schema": "https://opencode.ai/config.json",
  "mcp": {
    "servers": {
      "gerrit-rest-mcp": {
        "type": "local",
        // Optional: --timeout-seconds SECONDS, --bind HOST:PORT,
        // --gerrit-site "{env:GERRIT_SITE}" (catalog only when omitted),
        // --gerrit-ca-cert FILE (requires --gerrit-site).
        // Direct mode (default): omit --tool-mode (or use "direct") with "codemode": false.
        // Code Mode: pass ["--tool-mode", "codemode"] with "codemode": true.
        "command": ["gerrit-rest-mcp", "--tool-mode", "codemode"],
        "codemode": true,
        "environment": {
          "GERRIT_USERNAME": "{env:GERRIT_USERNAME}",
          "GERRIT_HTTP_PASSWORD": "{env:GERRIT_HTTP_PASSWORD}"
        }
      },
      "zuul-rest-mcp": {
        "type": "local",
        // Optional: --timeout-seconds SECONDS, --bind HOST:PORT,
        // --zuul-site "{env:ZUUL_SITE}" (catalog only when omitted),
        // --zuul-ca-cert FILE (requires --zuul-site); ZUUL_API_TOKEN is optional (anonymous if absent).
        // For direct mode instead of Code Mode, omit --tool-mode and set "codemode": false.
        "command": ["zuul-rest-mcp", "--tool-mode", "codemode"],
        "codemode": true,
        "environment": {
          "ZUUL_API_TOKEN": "{env:ZUUL_API_TOKEN}"
        }
      },
      "confluence-rest-mcp": {
        "type": "local",
        // Optional: --timeout-seconds SECONDS, --bind HOST:PORT,
        // --confluence-site "{env:CONFLUENCE_SITE}" (catalog only when omitted; live use requires CONFLUENCE_API_TOKEN),
        // --confluence-ca-cert FILE (requires --confluence-site).
        // For direct mode instead of Code Mode, omit --tool-mode and set "codemode": false.
        "command": ["confluence-rest-mcp", "--tool-mode", "codemode"],
        "codemode": true,
        "environment": {
          "CONFLUENCE_API_TOKEN": "{env:CONFLUENCE_API_TOKEN}"
        }
      },
      "jira-rest-mcp": {
        "type": "local",
        // Optional for catalog: add --openapi-url "{env:JIRA_OPENAPI_URL}"; when supplied,
        // the selected source is fetched once at startup. Optional: --timeout-seconds SECONDS, --bind HOST:PORT,
        // --jira-site "{env:JIRA_SITE}" (requires JIRA_API_TOKEN), --write (off by default;
        // requires a site), --jira-ca-cert FILE and --download-root DIR (require a site;
        // download root defaults to the server startup cwd), --jql-poll-seconds SECONDS
        // (default 60; range 1 to 3600).
        // For direct mode instead of Code Mode, omit --tool-mode and set "codemode": false.
        "command": ["jira-rest-mcp", "--tool-mode", "codemode"],
        "codemode": true,
        "environment": {
          "JIRA_API_TOKEN": "{env:JIRA_API_TOKEN}"
        }
      },
      "sonarqube-rest-mcp": {
        "type": "local",
        // Optional: --sonarqube-site "{env:SONARQUBE_SITE}", --sonarqube-ca-cert FILE,
        // --openapi-url URL, --timeout-seconds SECONDS, --bind HOST:PORT.
        // For direct mode instead of Code Mode, omit --tool-mode and set "codemode": false.
        "command": ["sonarqube-rest-mcp", "--tool-mode", "codemode"],
        "codemode": true,
        "environment": {
          "SONARQUBE_API_TOKEN": "{env:SONARQUBE_API_TOKEN}"
        }
      },
      "git-mcp": {
        "type": "local",
        // Optional: --timeout-seconds SECONDS, --bind HOST:PORT,
        // --write (off by default; requires one or more --allow-repo IDENTITY values).
        "command": ["git-mcp"],
        "codemode": false
      },
      "github-mcp": {
        "type": "local",
        // Optional: --timeout-seconds SECONDS, --bind HOST:PORT,
        // --write (off by default), repeat --allow-repo IDENTITY to constrain writes,
        // --fixed-repo IDENTITY, --upload-root DIR (default .),
        // --merge-poll-seconds SECONDS (default 60; range 1 to 3600).
        "command": ["github-mcp"],
        "codemode": false,
        "environment": {
          "GH_TOKEN": "{env:GH_TOKEN}",
          "GITHUB_TOKEN": "{env:GITHUB_TOKEN}",
          "GH_ENTERPRISE_TOKEN": "{env:GH_ENTERPRISE_TOKEN}",
          "GITHUB_ENTERPRISE_TOKEN": "{env:GITHUB_ENTERPRISE_TOKEN}"
        }
      },
      "cargo-mcp": {
        "type": "local",
        // Optional: --timeout-seconds SECONDS, --bind HOST:PORT.
        "command": ["cargo-mcp"],
        "codemode": false
      },
      "gradlew-mcp": {
        "type": "local",
        // Optional: --timeout-seconds SECONDS, --bind HOST:PORT,
        // --daemon, --online, and --build-cache (all off by default).
        "command": ["gradlew-mcp"],
        "cwd": "{env:GRADLE_PROJECT}",
        "codemode": false
      },
      "android-mcp": {
        "type": "local",
        // Optional: --timeout-seconds SECONDS, --bind HOST:PORT (loopback only).
        "command": ["android-mcp"],
        "codemode": false
      },
      "blender-mcp": {
        "type": "local",
        // Optional: --timeout-seconds SECONDS, --bind HOST:PORT (loopback only).
        "command": ["blender-mcp"],
        "codemode": false
      },
      "rm-mcp": {
        "type": "local",
        // Optional: --timeout-seconds SECONDS, --bind HOST:PORT,
        // repeat --allow-repo IDENTITY for origin authorization (requires git when set),
        // and repeat --protect NAME (the default already protects .git).
        // The request removal root is chosen by tool-call cwd, not a startup flag.
        "command": ["rm-mcp"],
        "codemode": false
      },
      "ffmpeg-mcp": {
        "type": "local",
        // Optional: --timeout-seconds SECONDS, --bind HOST:PORT.
        "command": ["ffmpeg-mcp"],
        "cwd": "{env:FFMPEG_ROOT}",
        "codemode": false
      },
      "spec-mcp": {
        "type": "local",
        // Optional: --timeout-seconds SECONDS, --bind HOST:PORT,
        // repeat --allow-repo IDENTITY for repository-origin authorization (requires git when set).
        "command": ["spec-mcp"],
        "codemode": false
      },
      "learning-mcp": {
        "type": "local",
        // Optional: --timeout-seconds SECONDS, --bind HOST:PORT.
        "command": ["learning-mcp"],
        "cwd": "{env:LEARNING_CHECKOUT}",
        "codemode": false
      },
      "opencode-mcp": {
        "type": "local",
        // Optional: --timeout-seconds SECONDS. This server has no --bind option.
        // For direct mode instead of Code Mode, omit --tool-mode and set "codemode": false.
        "command": ["opencode-mcp", "--tool-mode", "codemode"],
        "codemode": true
      },
      "herdr-mcp": {
        "type": "local",
        // Optional: --timeout-seconds SECONDS, --bind HOST:PORT,
        // --write (off by default), and --session NAME.
        // For direct mode instead of Code Mode, omit --tool-mode and set "codemode": false.
        "command": ["herdr-mcp", "--tool-mode", "codemode"],
        "codemode": true
      }
    }
  }
}
```
