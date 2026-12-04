# ffmpeg-mcp

Small [MCP](https://modelcontextprotocol.io/) server for sandboxed `ffmpeg`
conversions.

The MCP server process must resolve `ffmpeg` on its host `PATH`; this wrapper
does not require a separate `ffprobe` executable.

Results contain complete stdout/stderr up to the shared 64 MiB capture/result
ceilings; overflow returns an explicit incomplete error with output tails.
There are no inspection tools or completed-output stores.
See [shared output safety limits](../cmd-mcp/README.md#complete-tool-output).

## Server arguments

| Argument | Default | Purpose / restrictions |
| --- | --- | --- |
| `--bind [HOST:PORT]` | unset (stdio); bare `--bind` selects `127.0.0.1:8080` | Serve Streamable HTTP instead of stdio. HTTP binds must be numeric IPv4/IPv6 loopback addresses because the endpoint is unauthenticated; see the [workspace HTTP trust model](../cmd-mcp/README.md#http-trust-model). |
| `--timeout-seconds SECONDS` | `300` seconds; `1..=1800` | Hard wall-clock deadline for each ffmpeg command, including startup, execution, and output draining; the child is killed on timeout or cancellation. |
| `-h, --help` | not requested | Print CLI usage and exit. |

## Available commands

| Interface | Command/tool | Purpose / restrictions |
| --- | --- | --- |
| MCP tool | `run_ffmpeg` | Accepts one `args` array for conversion below the startup-directory sandbox; there is no request `cwd`. Exactly one `-i` existing regular `.h264`/`.264` input and one final, not-yet-existing `.mp4` output are required; output parents must already exist. The server forces `-nostdin -n`, raw H.264 input, and MP4 output; unsafe option families and ambiguous forms are rejected. See the [argument contract](#argument-contract) and [security model](#security-model). |

## Usage

Example request:

```json
{ "args": ["-i", "recordings/example.h264", "-c:v", "copy", "converted/example.mp4"] }
```

### Argument contract

| Status | Arguments / form | Purpose / restrictions |
| --- | --- | --- |
| Required | Exactly one `-i <input>` and one final `<output>` path | Input names must end in `.h264` or `.264`; output names must end in `.mp4` (both case-insensitive). The output is the final argument. |
| Path syntax | `<input>` and `<output>` | Paths must be relative to the startup sandbox. Empty, absolute, `.`/`..`-containing, NUL-containing, or paths whose final component begins with `-` are rejected. |
| Input validation | `-i <input>` | Input must be an existing regular file whose resolved path stays inside the sandbox; final-component input symlinks are rejected. |
| Output validation | Final `<output>` path | Output must not exist (including as a symlink); its parent must already exist and resolve inside the sandbox. |
| Server-owned formats | `-f h264 -i <input>`; `-f mp4 <output>` | The server forces the raw H.264 demuxer and MP4 muxer and substitutes absolute sandbox paths. Any caller-supplied `-f` is rejected, preventing playlist/demuxer auto-detection and muxer redirection. |
| Rejected: overwrite | `-y` | The server forces `-n`; caller overwrite is blocked. |
| Rejected: network/protocol | `-protocol_whitelist`, `-protocol_blacklist`, `-cookies`, `-user_agent`, `-rtsp_transport`, `-listen`, `-rw_timeout`, `-timeout` | These protocol and network controls are blocked. |
| Rejected: filters and virtual devices | `-vf`, `-af`, `-lavfi`, any `-filter*` | Blocks ffmpeg's scriptable filter/lavfi surface. |
| Rejected: two-pass/passlog | `-pass*`, including `-pass:*` and `-passlogfile` | Prevents two-pass controls from writing caller-named passlog files. |
| Rejected: encoder parameter files | `-x264-params*`, `-x265-params*` | Their `pass=`/`stats=` keys could bypass the `-pass` guard and write caller-named files. |
| Rejected: hardware/device selectors | `-hwaccel*`, `-init_hw_device*`, `-filter_hw_device*`, `-vaapi_device*`, `-qsv_device*` | Prefix matching also rejects per-stream variants. |
| Rejected: progress and attachments | `-progress`, `-attach`, `-dump_attachment*` | Caller-selected progress or attachment files are not allowed. |
| Rejected: other file I/O | `-sdp_file`, `-segment_list` | Caller-named file-reading/writing options are blocked. |
| Rejected: output patterns | `%`, `*`, `?`, `[`, `]` in the output path | Prevents sequence, glob, and multi-file output such as `out-%02d.mp4`. |
| Rejected: ambiguous tokens | `-` (stdin/stdout); tokens beginning `--`; `=`-containing option tokens | Options and values must be separate arguments. |
| Rejected: ambiguous values | Values beginning `-` except after `-map*` or `-sseof` (for example `-map -1`, `-sseof -N`) | Negative option values are accepted only in the listed positions. |
| Rejected: ambiguous positions | Stray positional arguments; non-final output | The required output must be the final argument. |
| Value handling | Known value-taking options need a value; ordinary options such as `-c`, `-crf`, `-preset`, `-ss`, `-t`, `-map`, `-metadata`, `-movflags`, and `-loglevel` are supported | Options outside the known value-taking list are treated as flags; a request that needs an unrecognized value is rejected rather than guessed at. |

### Stdio (default)

The MCP client spawns the binary and communicates over stdin/stdout. This uses
RMCP's `transport-io` feature; see the [version-pinned rmcp 3.12.0 documentation](https://docs.rs/rmcp/3.12.0/rmcp/).

```bash
ffmpeg-mcp
ffmpeg-mcp --timeout-seconds 900
```

OpenCode V2 local-server configuration (adapt the schema for other harnesses):

```json
{
  "$schema": "https://opencode.ai/config.json",
  "mcp": {
    "servers": {
      "ffmpeg": {
        "type": "local",
        "command": ["ffmpeg-mcp"],
        "codemode": false
      }
    }
  }
}
```

### Streamable HTTP (`--bind`)

HTTP uses RMCP's `transport-streamable-http-server` feature. The endpoint is
unauthenticated because the tool writes files. The shared
Host/Origin checks also reject other DNS Host authorities (except the exact
case-insensitive `host.docker.internal` alias) and every `Origin` header before
MCP dispatch; see the [workspace HTTP trust model](../cmd-mcp/README.md#http-trust-model).

```bash
ffmpeg-mcp --bind
ffmpeg-mcp --bind 127.0.0.1:9090
```

The endpoint is `/mcp`. OpenCode V2 remote-server configuration (same-host URL;
adapt the schema for other harnesses):

```json
{
  "$schema": "https://opencode.ai/config.json",
  "mcp": {
    "servers": {
      "ffmpeg": {
        "type": "remote",
        "url": "http://127.0.0.1:9090/mcp",
        "codemode": false
      }
    }
  }
}
```

## Security model

Protection covers untrusted MCP arguments, normal path traversal (absolute
paths, `.`/`..` components), symlinks present during validation, indirect
protocols/formats (playlists and protocol/device names from the input or
output position, caller `-f` redirection), and overwrite hazards. This is not
a race-proof OS filesystem sandbox: paths are validated and canonicalized
before ffmpeg runs and then reopened by pathname, so the guarantees assume
the sandbox directory is not concurrently renamed, replaced, or modified by
another actor during a single call.

- The startup directory is canonicalized once and is the only sandbox. There
  is no request `cwd`.
- Path checks confine requests to this root and reject symlink escapes or
  existing outputs, as detailed in the [argument contract](#argument-contract).
  These checks remain snapshot-based and do not close concurrent rename or
  replacement races.
- The fixed extension, format, and output-pattern rules in the
  [argument contract](#argument-contract) prevent playlist auto-detection,
  caller-selected muxer redirection, and multi-file output.
- The only child process is the literal `ffmpeg` binary, spawned directly with
  `Command::new("ffmpeg")` and `.arg(...)`; no shell is involved and no other
  program can be spawned. `-nostdin` prevents ffmpeg from consuming MCP
  transport input and `-n` prevents overwrite; both are forced ahead of the
  caller's arguments and cannot be removed.
- Command output uses the shared `cmd-mcp` timeout, capture, progress, and
  readable plain-text metadata and raw stdout/stderr sections. A successful command is accepted only when a
  non-empty regular output file exists at the validated path inside the
  sandbox; this post-run check is a consistency check on ffmpeg's reported
  success, not retroactive containment of writes made while the call ran.

## Verification

```bash
cargo fmt -p ffmpeg-mcp --check
cargo test -p ffmpeg-mcp
cargo test -p ffmpeg-mcp --test e2e_stdio -- --nocapture
cargo clippy -p ffmpeg-mcp --all-targets --no-deps -- -D warnings
cargo build -p ffmpeg-mcp
```

The stdio e2e tests run by default with `cargo test -p ffmpeg-mcp` (they are not
marked `#[ignore]`; they report when skipped because `ffmpeg` is
unavailable). They launch the real binary as an rmcp stdio child, generate a
deterministic all-black H.264 input at runtime with ffmpeg's lavfi color source,
and copy it into a temporary sandbox. The test converts it (and a `.264` copy)
with `run_ffmpeg` requests and verifies that the forced demuxer/muxer produce
real MP4 files; that
non-`.h264`/`.264` inputs, HLS playlists, non-`.mp4` outputs, `%` patterns,
and caller `-f` are rejected without creating files; and that overwrite,
traversal, `-pass`, `-x264-params`/`-x265-params`, and hardware-selector
options are rejected. Run the case from the workspace root.
