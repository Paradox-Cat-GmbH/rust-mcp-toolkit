# System Specifications

The authoritative specification of every capability is linked from the dashboard below.



<!-- SPEC-MCP:GENERATED:START -->

## Capability dashboard

| Capability | Purpose summary | Requirements | Scenarios |
| --- | --- | ---: | ---: |
| [android-mcp](android-mcp/spec.md) | The Android capability provides a native CLI and thin MCP adapter for installed Android device and profiling tools. | 3 | 9 |
| [blender](blender/spec.md) | The `blender` capability exposes the installed Blender CLI through an MCP server, scoping usage to Blender modeling, animation, rendering, asset processing, validation, and related development within the server's canonical launch directory under one default policy. | 2 | 10 |
| [cargo](cargo/spec.md) | The `cargo` capability is the `cargo-mcp` MCP server that wraps the `cargo` CLI for AI assistant use. | 2 | 15 |
| [cmd](cmd/spec.md) | Shared subprocess execution, complete response serialization, bounded internal protocol capture, request-directory resolution, deadlines, progress and HTTP transport for the command and REST MCP servers. | 17 | 53 |
| [confluence](confluence/spec.md) | The `confluence` capability provides allowlisted read-only Confluence Data Center REST access and offline progressive endpoint documentation through a native CLI and one thin MCP command adapter. | 5 | 13 |
| [ffmpeg](ffmpeg/spec.md) | The `ffmpeg` capability is the `ffmpeg-mcp` MCP server that runs sandboxed `ffmpeg` conversions on files below the server startup directory. | 9 | 21 |
| [gerrit](gerrit/spec.md) | The `gerrit` capability provides curated read-only Gerrit REST access and offline endpoint discovery through a native CLI and one thin MCP command adapter. | 5 | 9 |
| [git-mcp](git-mcp/spec.md) | The `git-mcp` capability is the MCP server that wraps the `git` CLI for AI assistant use. | 12 | 93 |
| [git-support](git-support/spec.md) | The `git-support` capability is the shared host-aware Git repository identity domain used by the git-family MCP servers (git-mcp, github-mcp, and rm-mcp): the canonical `(host, owner, repo)` identity value plus the two input parsers — `parse_allow_list` for CLI `--allow-repo` values and `parse_origin` for configured remote/origin URLs — and the shared allow-list startup normalizer `normalize_allowed_repos`. | 4 | 16 |
| [github-mcp](github-mcp/spec.md) | The `github-mcp` capability exposes the authenticated GitHub CLI through `gh_command` and read-only explicit-PR/repository-wide `pr_merge_watch` scopes. | 14 | 79 |
| [gradlew](gradlew/spec.md) | The `gradlew` capability is the `gradlew-mcp` MCP server that wraps a project's Gradle wrapper (`gradlew`) for AI assistant use. | 2 | 7 |
| [herdr](herdr/spec.md) | The `herdr` capability provides one narrow MCP boundary that invokes the installed native Herdr CLI for allowlisted workspace, worktree and pane operations. | 4 | 15 |
| [jira](jira/spec.md) | The `jira` capability provides fixed-origin OpenAPI-derived REST GET (including safe attachment downloads), a progressive catalog backed by an administrator-configured OpenAPI startup snapshot, and one startup-gated self-assignment operation through a native CLI and one MCP command adapter, returning complete redacted results for self-hosted Jira Server/Data Center; it also exposes process-owned read-only JQL watches and Events through a separate `jira_jql_watch` MCP tool. | 9 | 42 |
| [learning](learning/spec.md) | Validate versioned Markdown learning records and generate inspectable evidence-linked overviews through a repository-bound Rust MCP server. | 9 | 25 |
| [opencode-mcp](opencode-mcp/spec.md) | The capability is `opencode-mcp`, a read-only stdio MCP wrapper for the native `opencode` executable. | 4 | 14 |
| [release](release/spec.md) | The public release workflow validates release tags and packages the published executables with their public documentation into operating-system-specific release archives. | 1 | 3 |
| [rm-mcp](rm-mcp/spec.md) | The `rm-mcp` capability is a Unix-only MCP server for safe filesystem removal. | 12 | 65 |
| [sonarqube](sonarqube/spec.md) | The `sonarqube` capability provides metadata-verified read-only access and discovery through a native CLI and a thin MCP adapter. | 3 | 17 |
| [spec-mcp](spec-mcp/spec.md) | The `spec-mcp` capability provides a self-describing specification workflow with server-owned authorities, read-only discovery/selection, marker setup and overview-repairing validation commands through a native CLI and thin MCP adapter over the MCP boundary. | 11 | 59 |
| [transport](transport/spec.md) | The `transport` capability captures the cross-cutting MCP transport behavior shared by every server in the workspace: stdio as the default transport, Streamable HTTP with per-client sessions, the shared Host/Origin checks used by cmd-mcp-based transports, GitHub's custom HTTP transport and Herdr, the per-server loopback policies that apply to HTTP binds, and the no-shell direct-execution model used for every child process. | 4 | 15 |
| [zuul](zuul/spec.md) | The `zuul` capability provides allowlisted safe read-only Zuul CI REST access and offline progressive endpoint discovery through a native CLI and one thin MCP command adapter. | 5 | 10 |

<!-- SPEC-MCP:GENERATED:END -->
