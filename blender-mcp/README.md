# blender-mcp

`blender-mcp` exposes the installed Blender CLI as one MCP tool,
`blender_command`. Install Blender separately and make `blender` available on
the server process's inherited `PATH`. Build the server with
`cargo build --release -p blender-mcp`; release archives include the executable.

The tool accepts `args: string[]` and an optional `cwd: string`. Arguments are
passed literally to Blender, without a shell or injected flags. The server's
canonical launch directory is the project boundary: if `cwd` is omitted, the
launch directory is used; if `cwd` is provided, it may narrow to an existing
subdirectory beneath the launch directory and cannot move outside it. For
example, a headless version query is:

```json
{"args": ["--background", "--version"]}
```

For server startup options, run `blender-mcp --help`. Stdio is the default
transport; `--bind` enables HTTP on a numeric loopback address only. The default
command timeout is 300 seconds; `--timeout-seconds` accepts 1 through 1800.
Results are text containing `exit_code:`, `stdout:`, and `stderr:` fields. See the
[shared HTTP trust model](../cmd-mcp/README.md#http-trust-model) before exposing
an HTTP endpoint.

**Intended use & default safeguards:** `blender_command` is intended strictly
for Blender modeling, animation, rendering, asset processing, validation, and
related Blender development—never as a substitute for a shell, general-purpose
scripting environment, networking tool, or unrelated system administration. One
default policy applies to all new, edited, and unchanged scripts without startup
trust flags, snapshots, or restarts:

- **Environment hygiene:** Before spawning Blender, the server scrubs
  credential, secret, cloud, VCS, AI-provider, SSH, and loader-injection
  environment variables (`*_TOKEN`, `*_SECRET`, `*_API_KEY`, `*_ACCESS_KEY`,
  `*_PRIVATE_KEY`, `*_PASSWORD`, `AWS_*`, `GITHUB_*`, `GH_*`, `OPENAI_*`,
  `ANTHROPIC_*`, `SSH_*`, `KUBE*`, `LD_PRELOAD`, `DYLD_INSERT_LIBRARIES`, etc.) and points `TMPDIR`/`TEMP`/`TMP` to a private
  per-invocation temporary directory removed automatically on exit.
- **Lightweight preflight check:** Rejects `--python-console`, `-P`/`--python`
  scripts or post-`--` arguments outside the effective working directory,
  external shell/command execution (`subprocess`, `pty`, `os.system`/`popen`/
  `exec*`/`spawn*`), network modules (`socket`, `urllib`, `http`, `requests`,
  `webbrowser`, `paramiko`, `boto3`, etc.), explicit native library loaders
  (`ctypes.CDLL`/`cdll`/`WinDLL`/`cffi`), dangerous Blender ops
  (`bpy.ops.wm.url_open`, `bpy.ops.preferences.addon_install`), and obvious
  outside-project path literals (`~/` home paths, `Path.home()`, `expanduser`,
  outside absolute paths, `..` traversal, and escaping symlinks).
- **Workflows preserved without disruption:** Dynamic project-local imports and
  module management (`importlib.import_module`, `importlib.reload`,
  `sys.modules`, `sys.path`, `runpy.run_path`), NumPy and ordinary array
  metadata (`arr.ctypes`), local parallel workers (`multiprocessing`,
  `ProcessPoolExecutor`, `os.fork`/`pipe`/`fdopen`/`_exit`, `pickle`),
  temporary files (`tempfile.TemporaryDirectory()` with or without `dir=`),
  advisory file locking (`fcntl.flock`/`lockf`), atomic publication
  (`os.link`/`os.replace`), function dispatch and codegen/validation
  (`globals()`, `compile()`, `exec()`), Blender `//` paths, `.parent`/`.parents`,
  Markdown/captions, regexes, and live editing without server restarts.

Preflight inspection and environment scrubbing are defense-in-depth, not an OS
sandbox: Blender and permitted scripts still run with the MCP server's host
privileges. Enable this server only for trusted clients and environments, and
use an OS container or VM if running untrusted `.blend` files or scripts.
