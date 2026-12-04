use super::{resolve_input, resolve_output};
use std::path::{Path, PathBuf};
use tokio::process::Command;

/// A validated ffmpeg invocation: the caller's arguments with the raw H.264
/// demuxer (`-f h264`) forced on the `-i` input and the MP4 muxer (`-f mp4`)
/// forced on the final output, both substituted by absolute paths inside the
/// sandbox.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Invocation {
    pub(crate) output: PathBuf,
    pub(crate) args: Vec<String>,
}

/// ffmpeg options that are always rejected, regardless of value.
///
/// The categories are: overwrite (`-y`), network/protocol control, filters and
/// virtual devices (ffmpeg's scriptable, shell-like surface), two-pass
/// encoding control, x264/x265 encoder parameter lists, hardware/device
/// selectors, and options that read or write caller-named files (progress,
/// passlog, attachments, ...).
const BLOCKED_OPTIONS: &[&str] = &[
    // Overwrite control; the server forces -n, so -y would fight it.
    "-y",
    // Network and protocol control. Network URLs are unreachable anyway because
    // inputs/outputs are substituted with absolute local paths, but these
    // options are rejected for defense in depth.
    "-protocol_whitelist",
    "-protocol_blacklist",
    "-cookies",
    "-user_agent",
    "-rtsp_transport",
    "-listen",
    "-rw_timeout",
    "-timeout",
    // Filters and the lavfi virtual device can read/write files and evaluate
    // arbitrary expressions.
    "-vf",
    "-af",
    "-lavfi",
    // Two-pass encoding control; `-pass` and per-stream `-pass:` forms write
    // caller-named passlog files.
    "-pass",
    "-passlogfile",
    // x264/x265 encoder parameter lists: `pass=...` and `stats=...` keys
    // inside the value bypass the top-level `-pass` guard and can write
    // passlog/stats files at caller-named paths.
    "-x264-params",
    "-x265-params",
    // Hardware/device selectors can redirect decoding to GPU or device stacks
    // outside the sandbox; per-stream variants are covered by prefixes in
    // `is_blocked_option`.
    "-hwaccel",
    "-hwaccel_output_format",
    "-hwaccel_device",
    "-init_hw_device",
    "-filter_hw_device",
    "-vaapi_device",
    "-qsv_device",
    // Options that read or write caller-named files.
    "-progress",
    "-attach",
    "-sdp_file",
    "-segment_list",
];

fn is_blocked_option(option: &str) -> bool {
    BLOCKED_OPTIONS.contains(&option)
        || option.starts_with("-filter")
        || option.starts_with("-dump_attachment")
        // Two-pass encoding: `-pass` and per-stream `-pass:` variants write
        // caller-named passlog files.
        || option.starts_with("-pass")
        // x264/x265 encoder parameter lists: `pass=`/`stats=` keys inside the
        // value write caller-named passlog files, bypassing the `-pass` guard.
        || option.starts_with("-x264-params")
        || option.starts_with("-x265-params")
        // Hardware/device selectors; prefixes cover per-stream variants such
        // as `-hwaccel:v`. `-filter_hw_device` is also caught by the
        // `-filter` prefix above.
        || option.starts_with("-hwaccel")
        || option.starts_with("-init_hw_device")
        || option.starts_with("-filter_hw_device")
        || option.starts_with("-vaapi_device")
        || option.starts_with("-qsv_device")
}

/// Whether an ffmpeg option consumes a value token.
///
/// Known value-taking options are listed explicitly; per-stream forms such as
/// `-c:v` or `-metadata:s:v` are covered by prefixes. Unknown options are
/// treated as flags: if one actually needs a value, the request is rejected
/// (fail closed) instead of guessed at.
fn option_takes_value(option: &str) -> bool {
    const VALUE_OPTIONS: &[&str] = &[
        "-i",
        "-c",
        "-codec",
        "-vcodec",
        "-acodec",
        "-scodec",
        "-dcodec",
        "-ss",
        "-t",
        "-to",
        "-sseof",
        "-itsoffset",
        "-frames",
        "-r",
        "-fps",
        "-framerate",
        "-s",
        "-aspect",
        "-sar",
        "-dar",
        "-b",
        "-minrate",
        "-maxrate",
        "-bufsize",
        "-crf",
        "-qp",
        "-q",
        "-preset",
        "-tune",
        "-profile",
        "-level",
        "-pix_fmt",
        "-ar",
        "-ac",
        "-ch_layout",
        "-sample_fmt",
        "-g",
        "-keyint_min",
        "-sc_threshold",
        "-bf",
        "-flags",
        "-flags2",
        "-vtag",
        "-atag",
        "-metadata",
        "-map",
        "-map_chapters",
        "-map_metadata",
        "-disposition",
        "-movflags",
        "-fps_mode",
        "-vsync",
        "-async",
        "-threads",
        "-loglevel",
        "-v",
        "-timecode",
        "-stats_period",
        "-max_muxing_queue_size",
        "-muxdelay",
        "-muxpreload",
        "-start_number",
        "-shortest_buf_duration",
        "-loop",
        "-force_key_frames",
    ];
    const VALUE_OPTION_PREFIXES: &[&str] = &[
        "-c:",
        "-codec:",
        "-b:",
        "-q:",
        "-s:",
        "-r:",
        "-ar:",
        "-ac:",
        "-g:",
        "-metadata:",
        "-map",
        "-disposition:",
        "-profile:",
        "-level:",
        "-threads:",
        "-fps_mode:",
        "-frames:",
    ];
    VALUE_OPTIONS.contains(&option)
        || VALUE_OPTION_PREFIXES
            .iter()
            .any(|prefix| option.starts_with(prefix))
}

/// Validates a full `run_ffmpeg` argument list against the sandbox.
///
/// Requires exactly one `-i <input>` (which must end in `.h264` or `.264`) and
/// one final output path (which must end in `.mp4`), forces the raw H.264
/// demuxer and the MP4 muxer, rejects blocked options, caller `-f` overrides,
/// output pattern characters, and ambiguous forms, and returns the invocation
/// with the input and output replaced by absolute sandbox paths.
///
/// Validation is snapshot-based: paths are canonicalized here and then
/// reopened by pathname when ffmpeg runs. This is not a race-proof OS
/// sandbox; the checks cover symlinks and directory state as observed during
/// validation, and assume the sandbox directory is not concurrently renamed,
/// replaced, or modified by another actor during a single call.
pub(crate) fn validate_run_ffmpeg(
    sandbox_root: &Path,
    args: &[String],
) -> Result<Invocation, String> {
    let mut iter = args.iter().peekable();
    let mut validated = Vec::with_capacity(args.len() + 4);
    let mut input_count = 0usize;
    let mut expecting_input = false;
    let mut output = None;

    while let Some(token) = iter.next() {
        if expecting_input {
            // Force the raw H.264 demuxer so ffmpeg can never auto-detect
            // HLS/DASH/concat playlists or any other input format.
            validated.push("-f".to_string());
            validated.push("h264".to_string());
            validated.push("-i".to_string());
            validated.push(resolve_input(sandbox_root, token)?);
            expecting_input = false;
            continue;
        }
        if token == "-i" {
            input_count += 1;
            if input_count > 1 {
                return Err(format!(
                    "exactly one -i input is allowed, but -i appeared {input_count} times"
                ));
            }
            expecting_input = true;
            continue;
        }
        if token.starts_with('-') {
            if token == "-" {
                return Err("'-' (standard input/output) is not allowed as an argument".to_string());
            }
            if token.starts_with("--") {
                return Err(format!(
                    "unsupported argument {token:?}: ffmpeg options use a single dash and '--' forms are not allowed"
                ));
            }
            if token.contains('=') {
                return Err(format!(
                    "unsupported argument {token:?}: option tokens must not contain '='; pass the option and its value as separate arguments"
                ));
            }
            if token == "-f" {
                return Err(match iter.peek() {
                    Some(value) => format!(
                        "-f is not allowed (caller supplied {value:?}): the server forces the raw H.264 input demuxer (-f h264) and the MP4 output muxer (-f mp4)"
                    ),
                    None => "-f is not allowed: the server forces the raw H.264 input demuxer (-f h264) and the MP4 output muxer (-f mp4)".to_string(),
                });
            }
            if is_blocked_option(token) {
                return Err(format!(
                    "unsupported ffmpeg option {token}: overwrite, network/protocol, device, pipe, concat, tee, script, filter, two-pass, x264/x265-params, hardware-selector, progress, passlog, attachment, and shell-control options are rejected"
                ));
            }
            if option_takes_value(token) {
                let value = iter
                    .next()
                    .ok_or_else(|| format!("ffmpeg option {token} requires a value"))?;
                if value.starts_with('-') && !(token.starts_with("-map") || token == "-sseof") {
                    return Err(format!(
                        "ambiguous value {value:?} for {token}: option values must not start with '-'; pass the option and its value as separate arguments"
                    ));
                }
                validated.push(token.clone());
                validated.push(value.clone());
            } else {
                validated.push(token.clone());
            }
            continue;
        }
        if iter.peek().is_some() {
            return Err(format!(
                "unexpected positional argument {token:?}: the single output path must be the final argument"
            ));
        }
        output = Some(token.clone());
    }

    if expecting_input {
        return Err("missing input path after -i".to_string());
    }
    if input_count == 0 {
        return Err("exactly one -i input is required".to_string());
    }
    let raw_output = output.ok_or_else(|| "a final output path is required".to_string())?;
    let output_path = resolve_output(sandbox_root, &raw_output)?;
    // Force the MP4 muxer on the final output so the caller cannot redirect
    // the container; the muxer flag must be the token immediately before it.
    validated.push("-f".to_string());
    validated.push("mp4".to_string());
    validated.push(output_path.clone());

    Ok(Invocation {
        output: PathBuf::from(output_path),
        args: validated,
    })
}

pub(crate) fn build_ffmpeg_command(invocation: &Invocation, sandbox_root: &Path) -> Command {
    let mut command = Command::new("ffmpeg");
    command.current_dir(sandbox_root).arg("-nostdin").arg("-n");
    for arg in &invocation.args {
        command.arg(arg);
    }
    command
}
