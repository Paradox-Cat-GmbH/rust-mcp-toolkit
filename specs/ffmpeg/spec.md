# ffmpeg Specification

[← All specifications](../README.md)

## Purpose

The `ffmpeg` capability is the `ffmpeg-mcp` MCP server that runs sandboxed
`ffmpeg` conversions on files below the server startup directory. It exposes
one tool, `run_ffmpeg`, which validates a caller-supplied ffmpeg argument list
against a fixed safety contract — forced raw H.264 demuxer and MP4 muxer,
sandbox-relative `.h264`/`.264` inputs and not-yet-existing `.mp4` outputs,
rejected option families, and rejected ambiguous or pattern forms — and then
executes only the literal `ffmpeg` binary with `-nostdin -n` prepended and no
shell. Validation is snapshot-based, not a race-proof OS sandbox.

<!-- SPEC-MCP:CAPABILITY-OVERVIEW:START -->

## Capability overview

| Requirement | Scenarios |
| --- | ---: |
| [FFMPEG-001 Sandboxed forced argument construction](#requirement-ffmpeg-001-sandboxed-forced-argument-construction) | 3 |
| [FFMPEG-002 Sandbox-relative path validation](#requirement-ffmpeg-002-sandbox-relative-path-validation) | 5 |
| [FFMPEG-003 Input and output extension contract](#requirement-ffmpeg-003-input-and-output-extension-contract) | 3 |
| [FFMPEG-004 Blocked option families](#requirement-ffmpeg-004-blocked-option-families) | 2 |
| [FFMPEG-005 Caller -f overrides rejected](#requirement-ffmpeg-005-caller-f-overrides-rejected) | 1 |
| [FFMPEG-006 Output pattern characters rejected](#requirement-ffmpeg-006-output-pattern-characters-rejected) | 1 |
| [FFMPEG-007 Ambiguous argument forms rejected](#requirement-ffmpeg-007-ambiguous-argument-forms-rejected) | 2 |
| [FFMPEG-008 Post-run output validation](#requirement-ffmpeg-008-post-run-output-validation) | 2 |
| [FFMPEG-009 Loopback-only HTTP](#requirement-ffmpeg-009-loopback-only-http) | 2 |

<!-- SPEC-MCP:CAPABILITY-OVERVIEW:END -->

## Requirements

### Requirement: FFMPEG-001 Sandboxed forced argument construction
The server captures and canonicalizes its startup current directory once as
the sandbox root; a registered Git linked checkout remains the root rather than
being redirected to its main checkout or common Git directory. There SHALL be no
request `cwd`. Before validating input paths or spawning ffmpeg for each request,
the canonical process working directory SHALL still match the captured root;
if the root pathname changed or became unavailable, the request SHALL fail with
`Server root pathname changed` and advise reconnecting or restarting only this
server, rather than following a replacement at the old pathname. This identity
check detects a changed root between requests and does not make the snapshot-based
path checks race-proof during a request. Each call builds the effective
command `ffmpeg -nostdin -n ... -f h264 -i <absolute input> ... -f mp4
<absolute output>`: `-nostdin` prevents ffmpeg from consuming MCP transport
input, `-n` prevents overwrite, and the raw H.264 demuxer and MP4 muxer are
forced so playlists cannot be auto-detected and the muxer cannot be redirected.
Only the literal `ffmpeg` binary is spawned via `Command::new("ffmpeg")` with
`.arg(...)` and no shell.

#### Scenario: (FFMPEG-001-a) Forced flags and formats are prepended
- **WHEN** a valid request supplies `args: ["-i", "recording.h264", "-c:v", "copy", "converted.mp4"]`
- **THEN** the spawned command is `ffmpeg -nostdin -n -f h264 -i <sandbox>/recording.h264 -c:v copy -f mp4 <sandbox>/converted.mp4` with absolute sandbox paths
- **Implementation:** [`validate_run_ffmpeg`](../../ffmpeg-mcp/src/ffmpeg/policy.rs), [`build_ffmpeg_command`](../../ffmpeg-mcp/src/ffmpeg/policy.rs)
- **Tests:** [`real_ffmpeg_mcp_converts_fixture_without_overwrite_traversal_or_blocked_options`](../../ffmpeg-mcp/tests/integration/e2e_stdio.rs)

#### Scenario: (FFMPEG-001-b) No shell and no other program are involved
- **WHEN** any request runs
- **THEN** only the literal `ffmpeg` binary is spawned with direct argument passing and shell metacharacters stay literal
- **Implementation:** [`build_ffmpeg_command`](../../ffmpeg-mcp/src/ffmpeg/policy.rs)
- **Tests:** none

#### Scenario: (FFMPEG-001-c) Moved startup root fails closed
- **WHEN** the server's startup directory is moved or becomes unavailable before a request, including when a replacement directory appears at the old pathname
- **THEN** the request fails before path validation or ffmpeg spawn with an actionable `Server root pathname changed` error, and does not read from or write to the replacement directory
- **Implementation:** [`FfmpegServer::run_ffmpeg`](../../ffmpeg-mcp/src/ffmpeg/server.rs)
- **Tests:** [`real_ffmpeg_mcp_rejects_replaced_startup_root`](../../ffmpeg-mcp/tests/integration/e2e_stdio.rs)

### Requirement: FFMPEG-002 Sandbox-relative path validation
Input and output paths MUST be relative to the sandbox root. Empty paths,
absolute paths, `.`/`..` components, NUL bytes, `-`-prefixed leaf names, and
the bare `-` name are rejected. The input must be an existing regular file
whose canonical path resolves inside the sandbox (a symlink resolving outside
is rejected). The output parent must already exist and canonicalize inside the
sandbox, and the output itself must not exist (including as a symlink).

#### Scenario: (FFMPEG-002-a) Parent traversal inputs are rejected
- **WHEN** an input names `../example-recording.h264`
- **THEN** the request fails with a path-validation error and no file is created
- **Implementation:** [`validate_relative_path`](../../ffmpeg-mcp/src/ffmpeg/sandbox.rs)
- **Tests:** [`real_ffmpeg_mcp_converts_fixture_without_overwrite_traversal_or_blocked_options`](../../ffmpeg-mcp/tests/integration/e2e_stdio.rs)

#### Scenario: (FFMPEG-002-b) Missing and non-regular inputs are rejected
- **WHEN** the input does not exist or names a directory
- **THEN** the request fails with a does-not-exist or regular-file error
- **Implementation:** [`resolve_input`](../../ffmpeg-mcp/src/ffmpeg/sandbox.rs)
- **Tests:** none

#### Scenario: (FFMPEG-002-c) Symlinks resolving outside the sandbox are rejected
- **WHEN** the input is a symlink whose target lies outside the sandbox
- **THEN** the request fails with an outside-the-sandbox error
- **Implementation:** [`resolve_input`](../../ffmpeg-mcp/src/ffmpeg/sandbox.rs)
- **Tests:** none

#### Scenario: (FFMPEG-002-d) Existing regular outputs are rejected
- **WHEN** the output path already exists as a regular file
- **THEN** the request fails with an already-exists error and nothing is overwritten
- **Implementation:** [`resolve_output`](../../ffmpeg-mcp/src/ffmpeg/sandbox.rs)
- **Tests:** [`real_ffmpeg_mcp_converts_fixture_without_overwrite_traversal_or_blocked_options`](../../ffmpeg-mcp/tests/integration/e2e_stdio.rs)

#### Scenario: (FFMPEG-002-e) Missing or non-directory output parents are rejected
- **WHEN** the output's parent does not exist or is not a directory
- **THEN** the request fails with a parent-resolution error
- **Implementation:** [`resolve_output`](../../ffmpeg-mcp/src/ffmpeg/sandbox.rs)
- **Tests:** none

### Requirement: FFMPEG-003 Input and output extension contract
The `-i` input MUST end in `.h264` or `.264` and the final output in `.mp4`
(case-insensitive), matching the forced demuxer and muxer. Exactly one `-i`
input and exactly one final output path are required; a missing input, missing
output, second `-i`, or any positional argument after the output is rejected.
Inputs that would exercise format auto-detection (for example HLS playlists)
are unreachable because only `.h264`/`.264` names are accepted.

#### Scenario: (FFMPEG-003-a) H264 and 264 conversions run
- **WHEN** valid `.h264` and `.264` fixtures are converted to `.mp4` outputs
- **THEN** both invocations are accepted and create outputs
- **Implementation:** [`resolve_input`](../../ffmpeg-mcp/src/ffmpeg/sandbox.rs), [`resolve_output`](../../ffmpeg-mcp/src/ffmpeg/sandbox.rs)
- **Tests:** [`real_ffmpeg_mcp_converts_fixture_without_overwrite_traversal_or_blocked_options`](../../ffmpeg-mcp/tests/integration/e2e_stdio.rs)

#### Scenario: (FFMPEG-003-b) Selected non-H264 inputs and non-MP4 outputs are rejected
- **WHEN** the input is `notes.txt` or `playlist.m3u8`, or the output is `converted.mov`
- **THEN** each request fails with the extension error
- **Implementation:** [`resolve_input`](../../ffmpeg-mcp/src/ffmpeg/sandbox.rs), [`resolve_output`](../../ffmpeg-mcp/src/ffmpeg/sandbox.rs)
- **Tests:** [`real_ffmpeg_mcp_converts_fixture_without_overwrite_traversal_or_blocked_options`](../../ffmpeg-mcp/tests/integration/e2e_stdio.rs)

#### Scenario: (FFMPEG-003-c) Exactly one input and one final output are required
- **WHEN** a request has no `-i`, two `-i` arguments, no output, or a positional after the output
- **THEN** the request fails with the corresponding exact-one or final-argument error
- **Implementation:** [`validate_run_ffmpeg`](../../ffmpeg-mcp/src/ffmpeg/policy.rs)
- **Tests:** none

### Requirement: FFMPEG-004 Blocked option families
These option families SHALL always be rejected before ffmpeg runs: overwrite
(`-y`); network/protocol control (`-protocol_whitelist`, `-protocol_blacklist`,
`-cookies`, `-user_agent`, `-rtsp_transport`, `-listen`, `-rw_timeout`,
`-timeout`); filters and the lavfi virtual device (`-vf`, `-af`, `-lavfi`, and
any `-filter*` form); two-pass encoding (`-pass*`, `-passlogfile`); x264/x265
encoder parameter lists (`-x264-params*`, `-x265-params*`), whose `pass=` /
`stats=` keys would write caller-named passlog files; hardware/device selectors
(`-hwaccel*`, `-init_hw_device`, `-filter_hw_device`, `-vaapi_device`,
`-qsv_device`); progress, passlog, and attachment options (`-progress`,
`-attach`, `-dump_attachment*`); and other file-reading/writing options
(`-sdp_file`, `-segment_list`). Prefix matching covers per-stream variants
such as `-filter:v`, `-pass:1`, `-hwaccel:v`, and `-x264-params:v`.

#### Scenario: (FFMPEG-004-a) Selected blocked controls are rejected before execution
- **WHEN** a request includes the tested overwrite, two-pass, x264/x265 parameter, or hardware/device controls
- **THEN** each request fails with the blocked-option error and no requested output is created; the tested x264/x265 parameter cases also leave their named passlog files absent
- **Implementation:** [`BLOCKED_OPTIONS`](../../ffmpeg-mcp/src/ffmpeg/policy.rs), [`is_blocked_option`](../../ffmpeg-mcp/src/ffmpeg/policy.rs)
- **Tests:** [`real_ffmpeg_mcp_converts_fixture_without_overwrite_traversal_or_blocked_options`](../../ffmpeg-mcp/tests/integration/e2e_stdio.rs)

#### Scenario: (FFMPEG-004-b) Per-stream variants are covered
- **WHEN** a request includes `-filter:v`, `-pass:v`, `-hwaccel:v`, `-x264-params:v`, or `-dump_attachment:t`
- **THEN** the request fails with the blocked-option error
- **Implementation:** [`is_blocked_option`](../../ffmpeg-mcp/src/ffmpeg/policy.rs)
- **Tests:** none

### Requirement: FFMPEG-005 Caller -f overrides rejected
Any caller-supplied `-f` token SHALL be rejected outright, with an error naming the
supplied value: the server owns both format choices (raw H.264 input demuxer,
MP4 output muxer), so every caller `-f` is an override attempt. Even the forced
format names (`h264`, `mp4`) are rejected as caller-supplied values.

#### Scenario: (FFMPEG-005-a) A caller MP4 format override is rejected
- **WHEN** a request includes the caller-supplied `-f mp4` token
- **THEN** the request fails with the `-f is not allowed` error naming the supplied value
- **Implementation:** [`validate_run_ffmpeg`](../../ffmpeg-mcp/src/ffmpeg/policy.rs)
- **Tests:** [`real_ffmpeg_mcp_converts_fixture_without_overwrite_traversal_or_blocked_options`](../../ffmpeg-mcp/tests/integration/e2e_stdio.rs)

### Requirement: FFMPEG-006 Output pattern characters rejected
Output paths MUST NOT contain sequence (`%`), glob, or multi-file pattern
characters (`%`, `*`, `?`, `[`, `]`), so a request can never expand into
multiple output files.

#### Scenario: (FFMPEG-006-a) Sequence pattern outputs are rejected
- **WHEN** the output is `sequence-%02d.mp4`
- **THEN** the request fails with the pattern error and no file is created
- **Implementation:** [`resolve_output`](../../ffmpeg-mcp/src/ffmpeg/sandbox.rs)
- **Tests:** [`real_ffmpeg_mcp_converts_fixture_without_overwrite_traversal_or_blocked_options`](../../ffmpeg-mcp/tests/integration/e2e_stdio.rs)

### Requirement: FFMPEG-007 Ambiguous argument forms rejected
Ambiguous forms fail closed: `-` (stdin/stdout) as an argument; GNU-style `--`
tokens; option tokens containing `=` (options and values MUST be separate
elements); option values starting with `-` except the legitimate negative forms
`-map -1` and `-sseof -N`; stray positional arguments; an output that is not
the final argument; and a known value-taking option without its value. Options
outside the known value-taking list are treated as flags — if such an option
actually needs a value, the request is rejected rather than guessed at.

#### Scenario: (FFMPEG-007-a) Each ambiguous form is rejected
- **WHEN** a request includes `-` as an argument, `--`, `-c:v=copy`, `-c:v -copy`, `-c:v` with no value, or an output followed by another token
- **THEN** the request fails with the specific ambiguity error
- **Implementation:** [`validate_run_ffmpeg`](../../ffmpeg-mcp/src/ffmpeg/policy.rs)
- **Tests:** none

#### Scenario: (FFMPEG-007-b) Negative map and sseof values are allowed
- **WHEN** a request includes `-map -1` or `-sseof -2`
- **THEN** the invocation is accepted
- **Implementation:** [`validate_run_ffmpeg`](../../ffmpeg-mcp/src/ffmpeg/policy.rs)
- **Tests:** none

### Requirement: FFMPEG-008 Post-run output validation
A successful ffmpeg exit SHALL be accepted only when a non-empty regular file exists
at the validated output path inside the sandbox. If ffmpeg reports success but
the output is missing, not a regular file, empty, or resolves outside the
sandbox, the request fails with the corresponding error. This post-run check is
a consistency check on ffmpeg's reported success, not retroactive containment;
it shares the snapshot-based concurrent-modification assumption with
validation.

#### Scenario: (FFMPEG-008-a) Successful conversion is confirmed by a real output
- **WHEN** ffmpeg exits zero and the produced file is a non-empty regular MP4 below the sandbox, including when the startup directory is an actual registered Git linked checkout
- **THEN** the request succeeds and the output exists below that sandbox checkout rather than being redirected to the main repository
- **Implementation:** [`validate_created_output`](../../ffmpeg-mcp/src/ffmpeg/sandbox.rs)
- **Tests:** [`real_ffmpeg_mcp_converts_fixture_without_overwrite_traversal_or_blocked_options`](../../ffmpeg-mcp/tests/integration/e2e_stdio.rs)

#### Scenario: (FFMPEG-008-b) Reported success without a valid output fails
- **WHEN** ffmpeg exits zero but the output is missing, empty, not a regular file, or outside the sandbox
- **THEN** the request fails with an `ffmpeg reported success but ...` error
- **Implementation:** [`validate_created_output`](../../ffmpeg-mcp/src/ffmpeg/sandbox.rs)
- **Tests:** [`missing_output_preserves_diagnostics`](../../ffmpeg-mcp/tests/integration/complete_output.rs), [`reported_success_requires_a_valid_output`](../../ffmpeg-mcp/tests/integration/complete_output.rs)

### Requirement: FFMPEG-009 Loopback-only HTTP
`--bind` SHALL accept only numeric loopback addresses (IPv4 or IPv6); hostnames and
wildcard binds are rejected at startup because the tool writes files and has no
authentication layer.

#### Scenario: (FFMPEG-009-a) Loopback binds are accepted
- **WHEN** `ffmpeg-mcp --bind` or `ffmpeg-mcp --bind 127.0.0.1:9090` (or `[::1]:9090`) is started
- **THEN** startup succeeds
- **Implementation:** [`validate_bind_addr`](../../ffmpeg-mcp/src/ffmpeg/server.rs)
- **Tests:** none

#### Scenario: (FFMPEG-009-b) Non-loopback and hostname binds are refused
- **WHEN** `ffmpeg-mcp --bind 0.0.0.0:8080` or `ffmpeg-mcp --bind localhost:8080` is started
- **THEN** startup fails with the loopback-only error
- **Implementation:** [`validate_bind_addr`](../../ffmpeg-mcp/src/ffmpeg/server.rs)
- **Tests:** none
