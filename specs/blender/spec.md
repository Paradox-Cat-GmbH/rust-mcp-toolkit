# blender Specification

[← All specifications](../README.md)

## Purpose

The `blender` capability exposes the installed Blender CLI through an MCP server, scoping usage to Blender modeling, animation, rendering, asset processing, validation, and related development within the server's canonical launch directory under one default policy.
Preflight inspection and environment scrubbing are defense-in-depth, not an OS sandbox; Blender and permitted scripts run with host privileges.

<!-- SPEC-MCP:CAPABILITY-OVERVIEW:START -->

## Capability overview

| Requirement | Scenarios |
| --- | ---: |
| [BLENDER-001 Blender CLI execution](#requirement-blender-001-blender-cli-execution) | 5 |
| [BLENDER-002 Blender-scoped guidance, environment hygiene, and preflight checks](#requirement-blender-002-blender-scoped-guidance-environment-hygiene-and-preflight-checks) | 5 |

<!-- SPEC-MCP:CAPABILITY-OVERVIEW:END -->

## Requirements

### Requirement: BLENDER-001 Blender CLI execution

The server SHALL expose the installed Blender CLI through `blender_command`,
passing caller arguments literally and returning the process result. It SHALL
pin the project boundary to the server's canonical launch directory (allowing
an optional request `cwd` only to narrow to a subdirectory beneath it) and
support Blender Python execution for Blender asset and development workflows
subject to `BLENDER-002`, with permitted scripts running with host privileges.

#### Scenario: (BLENDER-001-a) Literal CLI arguments
- **WHEN** a caller supplies Blender arguments, including empty strings, spaces, shell metacharacters or permitted Python options
- **THEN** the installed `blender` receives those arguments in order without added flags or shell interpretation
- **Implementation:** [`blender_command`](../../blender-mcp/src/main.rs)
- **Tests:** [`literal_arguments_cwd_and_results_over_stdio`](../../blender-mcp/tests/e2e_stdio.rs)

#### Scenario: (BLENDER-001-b) Request working directory
- **WHEN** a caller omits `cwd`, supplies an existing subdirectory beneath the server's canonical launch directory, or supplies an invalid, non-directory, or outside-launch-directory `cwd`
- **THEN** Blender runs in the server's canonical launch directory or the narrowed subdirectory respectively, and an invalid or escaping `cwd` returns an `Invalid cwd` error without spawning Blender
- **Implementation:** [`blender_command`](../../blender-mcp/src/main.rs)
- **Tests:** [`literal_arguments_cwd_and_results_over_stdio`](../../blender-mcp/tests/e2e_stdio.rs)

#### Scenario: (BLENDER-001-c) Process output and exit status
- **WHEN** Blender exits successfully or unsuccessfully after writing to stdout and stderr
- **THEN** the caller receives its output streams and exit status
- **Implementation:** [`blender_command`](../../blender-mcp/src/main.rs)
- **Tests:** [`literal_arguments_cwd_and_results_over_stdio`](../../blender-mcp/tests/e2e_stdio.rs)

#### Scenario: (BLENDER-001-d) Headless Python
- **WHEN** a caller invokes installed Blender in background mode with permitted asset-creation and development Python workflows (including procedural scene generation, custom presets, bare temporary directories, local parallel workers, NumPy array metadata, advisory locking, atomic publication, export, and reload)
- **THEN** Blender executes the workflow and returns its output, verified artifacts, and successful exit status
- **Implementation:** [`blender_command`](../../blender-mcp/src/main.rs)
- **Tests:** [`real_blender_headless_python_when_installed`](../../blender-mcp/tests/e2e_stdio.rs) (conditional on Blender being installed on PATH)

#### Scenario: (BLENDER-001-e) Tool discovery
- **WHEN** an MCP client lists the server's tools
- **THEN** discovery exposes `blender_command` with required string-array `args` and an optional `cwd`
- **Implementation:** [`BlenderServer`](../../blender-mcp/src/main.rs)
- **Tests:** [`literal_arguments_cwd_and_results_over_stdio`](../../blender-mcp/tests/e2e_stdio.rs)

### Requirement: BLENDER-002 Blender-scoped guidance, environment hygiene, and preflight checks

The server SHALL instruct callers in the `blender_command` tool description to
use Blender only for modeling, animation, rendering, asset processing,
validation, and related Blender development, never as a shell substitute,
general-purpose scripting environment, or unrelated system administration tool.
Under one default policy with no trusted-project flags or startup snapshots, the
server SHALL scrub credential and loader-injection environment variables, isolate
per-invocation `TMPDIR`/`TEMP`/`TMP` with automatic cleanup, and run a
lightweight preflight check on `--python-expr`, `-P`/`--python` scripts, and
post-`--` arguments before spawning Blender—protecting against arbitrary
external command execution, network access, explicit native library loading,
dangerous Blender ops, and obvious outside-project path references while
preserving legitimate Blender Python workflows without disruption.

#### Scenario: (BLENDER-002-a) Tool description restricts Blender to asset and development workflows
- **WHEN** an MCP client lists the server's tools
- **THEN** `blender_command`'s description and parameter schema instruct callers to use Blender only for modeling, animation, rendering, asset processing, validation, and related development, forbid using Blender Python as a shell or general scripting substitute, document the launch-directory boundary and preflight/environment safeguards, and disclose that static inspection is defense-in-depth rather than an OS sandbox
- **Implementation:** [`BlenderServer`](../../blender-mcp/src/main.rs)
- **Tests:** [`tool_description_restricts_python_to_blender_workflows`](../../blender-mcp/tests/e2e_stdio.rs)

#### Scenario: (BLENDER-002-b) Child environment scrubs credentials and isolates temporary files
- **WHEN** the server spawns Blender while credential/secret or loader-injection environment variables are present in the server environment
- **THEN** those variables are removed from the Blender child process, non-secret runtime variables remain available, `TMPDIR`/`TEMP`/`TMP` point to a private per-invocation temporary directory, and that temporary directory is removed automatically after the invocation completes
- **Implementation:** [`prepare_blender_command`](../../blender-mcp/src/env.rs)
- **Tests:** [`scrubs_credentials_and_isolates_job_tmpdir`](../../blender-mcp/tests/e2e_stdio.rs)

#### Scenario: (BLENDER-002-c) Preflight rejects external shell execution, networking, native loaders, and dangerous ops
- **WHEN** a caller invokes `blender_command` with `--python-console`, missing Python option values, or `--python-expr`/`-P` containing external shell/command execution (`subprocess`, `pty`, `os.system`/`popen`/`exec*`/`spawn*`), network modules (`socket`, `urllib`, `http`, `requests`, `webbrowser`, `paramiko`, `boto3`, etc.), explicit native library loaders (`ctypes.CDLL`/`cdll`/`WinDLL`/`cffi`), or dangerous Blender ops (`bpy.ops.wm.url_open`, `bpy.ops.preferences.addon_install`), including via import aliases, variable aliases, wildcard imports, or f-strings
- **THEN** the server rejects the request before spawning Blender with a source/line diagnostic in both direct and codemode presentations
- **Implementation:** [`validate_blender_args`](../../blender-mcp/src/preflight.rs)
- **Tests:** [`rejects_dangerous_or_unrelated_python_before_spawning_blender`](../../blender-mcp/tests/e2e_stdio.rs)

#### Scenario: (BLENDER-002-d) Preflight confines script paths, post-separator arguments, and outside path literals
- **WHEN** a caller supplies `-P`/`--python` scripts, post-`--` arguments, or Python string literals referencing files outside the effective working directory (including outside absolute paths, `..` traversal, `~` home paths, `Path.home()`, `expanduser`/`expandvars`, `file://` URIs, Windows outside paths, escape/concatenation-obfuscated path literals, or symlink escapes)
- **THEN** the server rejects the request before spawning Blender
- **Implementation:** [`validate_and_read_python_script`](../../blender-mcp/src/path_check.rs), [`validate_post_separator_arg`](../../blender-mcp/src/path_check.rs), [`validate_string_path`](../../blender-mcp/src/path_check.rs)
- **Tests:** [`rejects_python_paths_outside_working_directory`](../../blender-mcp/tests/e2e_stdio.rs)

#### Scenario: (BLENDER-002-e) Legitimate Blender workflows run without disruption or restarts
- **WHEN** a caller runs Blender workflows using dynamic project-local imports and module management (`importlib.import_module`, `importlib.reload`, `sys.modules`, `sys.path`, `runpy.run_path`), NumPy and array metadata (`arr.ctypes.data`, `inspect`, `types`), local parallel workers (`multiprocessing`, `ProcessPoolExecutor`, `os.fork`, `os.pipe`, `os.fdopen`, `os._exit`, `pickle`), temporary files (`tempfile.TemporaryDirectory()` with or without `dir=`), file locking (`fcntl.flock`, `fcntl.lockf`), atomic publication (`os.link`, `os.replace`, `shutil.rmtree`), function dispatch and codegen/validation (`globals()`, `compile()`, `exec()`), non-secret `os.environ`, `.parent`/`.parents`, Blender `//` relative paths, Markdown links, captions, regexes, and live script edits without server restarts
- **THEN** the server forwards the literal arguments to Blender and returns its result without false positives
- **Implementation:** [`validate_blender_args`](../../blender-mcp/src/preflight.rs), [`prepare_blender_command`](../../blender-mcp/src/env.rs)
- **Tests:** [`preserves_legitimate_blender_workflows_and_live_editing`](../../blender-mcp/tests/e2e_stdio.rs)
