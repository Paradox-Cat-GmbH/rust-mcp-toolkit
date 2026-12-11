# android-mcp and android-cli

`android-mcp` pairs a native CLI with a thin MCP adapter for installed Android
device and profiling tools. It does not install or vendor those tools.

Build both with `cargo build --release -p android-mcp`; release archives include
the pair. The adapter selects the first eligible `android-cli` on the server's
inherited `PATH`, falling back to the CLI beside the server executable only if
none qualifies. Use trusted server `PATH` entries.

## Server arguments

| Argument | Default | Purpose / restrictions |
| --- | --- | --- |
| `-h, --help` | — | Print server usage and exit. |
| `--bind [HOST:PORT]` | Not supplied: stdio; bare `--bind`: `127.0.0.1:8080` | Optional Streamable HTTP at `/mcp`; accepts numeric loopback socket addresses only. |
| `--timeout-seconds SECONDS` | `300` seconds | Maximum wall-clock time per invocation; accepts `1` through `1800`. |

See the [shared CLI/output contract](../cmd-mcp/README.md#cli-first-services)
and [HTTP trust model](../cmd-mcp/README.md#http-trust-model).

## Available commands

| Interface | Command/tool | Purpose |
| --- | --- | --- |
| MCP | `android_command` (`args: string[]`) | Run literal companion-CLI arguments, such as `["adb", "devices"]`; start with `["--help"]`. |
| Native CLI | `--help` | List the fixed entrypoints offline. |
| Native CLI | `performance-setup` | Check dependencies and show offline setup guidance without installing anything. |
| Native CLI | `adb` | Forward remaining arguments to the installed adb, for example `android-cli adb devices`. |
| Native CLI | `record_android_trace`, `java_heap_dump`, `heap_profile`, `cpu_profile`, `trace_processor` | Forward remaining arguments to the installed profiler or trace processor helper. |

Entrypoint help, such as `android-cli record_android_trace --help`, is forwarded
to the installed helper and requires that dependency.

## Android tooling

Install Android SDK Platform Tools (`adb`), Python 3 and the four profiler
scripts on `PATH`. Follow the [Android profiler skill](https://github.com/android/skills/blob/main/profilers/android-profiler/SKILL.md)
and its recording, environment and Perfetto setup references to install the
required tools. Set `SKILL_ROOT` to the absolute path of the installed skill
directory containing `SKILL.md`; put its supplied
`$SKILL_ROOT/references/perfetto/bin/trace_processor` wrapper on `PATH`.
Enable USB debugging and authorize the host on the device. Setup checks do not
inspect a device or install anything. Upstream tools may themselves download
prebuilts during ordinary invocation; the setup check does not download them.
On Windows, `adb.exe` runs directly; the profiler and trace processor helpers
are Python scripts found by their extensionless or `.py` names on `PATH` and
run with `python3.exe` or `python.exe` from `PATH`.

**Trust boundary:** adb is unrestricted, including device mutation and device
shell commands; there is no write gate. Upstream tools run with the MCP server's
host privileges. This wrapper is not a sandbox. Enable it only for trusted
clients and environments. Native helpers run noninteractively with closed stdin.
Timeout or cancellation terminates the direct helper, not necessarily device
activity, descendants, or daemonized sessions; it does not guarantee rollback.

Run `cargo test -p android-mcp` to test the crate.
