//! Environment-aware end-to-end coverage for the real ffmpeg-mcp stdio server.

use cmd_mcp::CmdResult;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tempfile::TempDir;
use test_support::{git::LinkedWorktree, mcp, process};

const E2E_TIMEOUT: Duration = Duration::from_secs(45);

async fn ffmpeg_is_available() -> bool {
    tokio::process::Command::new("ffmpeg")
        .arg("-version")
        .output()
        .await
        .is_ok_and(|output| output.status.success())
}

fn native_ffmpeg_path() -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|directory| directory.join("ffmpeg"))
        .find(|candidate| candidate.is_file())
}

async fn generate_synthetic_h264(output_path: &Path) {
    let output = tokio::time::timeout(
        E2E_TIMEOUT,
        tokio::process::Command::new("ffmpeg")
            .args([
                "-nostdin",
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=black:s=16x16:r=1",
                "-frames:v",
                "2",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-tune",
                "zerolatency",
                "-threads",
                "1",
                "-pix_fmt",
                "yuv420p",
                "-f",
                "h264",
            ])
            .arg(output_path)
            .output(),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(std::fs::metadata(output_path).unwrap().len() > 0);
}

async fn call_ffmpeg(client: &mcp::Client, args: &[&str]) -> CmdResult {
    mcp::call_cmd(client, "run_ffmpeg", json!({"args": args}), E2E_TIMEOUT).await
}

async fn assert_rejected_without_output(
    client: &mcp::Client,
    sandbox: &Path,
    args: &[&str],
    output_name: &str,
    expected_fragment: &str,
) {
    let response = call_ffmpeg(client, args).await;
    assert!(!response.is_success(), "{response:?}");
    assert!(
        response
            .error
            .as_deref()
            .is_some_and(|e| e.contains(expected_fragment)),
        "expected {expected_fragment:?} in {response:?}"
    );
    assert!(!sandbox.join(output_name).exists(), "created {output_name}");
}

// Requirement: (FFMPEG-001) | specs/ffmpeg/spec.md#requirement-ffmpeg-001-sandboxed-forced-argument-construction
// forces raw H264 input demuxing and MP4 output muxing
// Scenario: (FFMPEG-001-a) | specs/ffmpeg/spec.md#scenario-forced-flags-and-formats-are-prepended
// a recording proxy confirms the exact forced argv passed to real ffmpeg
// Requirement: (FFMPEG-003) | specs/ffmpeg/spec.md#requirement-ffmpeg-003-input-and-output-extension-contract
// converts both supported raw H264 extensions
// Scenario: (FFMPEG-003-a) | specs/ffmpeg/spec.md#scenario-h264-and-264-conversions-run
// converts both supported raw H264 extensions
// Scenario: (FFMPEG-003-b) | specs/ffmpeg/spec.md#scenario-selected-non-h264-inputs-and-non-mp4-outputs-are-rejected
// rejects unsupported extensions
// Requirement: (FFMPEG-002) | specs/ffmpeg/spec.md#requirement-ffmpeg-002-sandbox-relative-path-validation
// rejects paths outside the sandbox
// Scenario: (FFMPEG-002-a) | specs/ffmpeg/spec.md#scenario-parent-traversal-inputs-are-rejected
// rejects paths outside the sandbox
// Scenario: (FFMPEG-002-d) | specs/ffmpeg/spec.md#scenario-existing-regular-outputs-are-rejected
// refuses output overwrite
// Requirement: (FFMPEG-005) | specs/ffmpeg/spec.md#requirement-ffmpeg-005-caller-f-overrides-rejected
// rejects caller format overrides
// Scenario: (FFMPEG-005-a) | specs/ffmpeg/spec.md#scenario-a-caller-mp4-format-override-is-rejected
// rejects caller format overrides
// Requirement: (FFMPEG-006) | specs/ffmpeg/spec.md#requirement-ffmpeg-006-output-pattern-characters-rejected
// rejects multi-file output patterns
// Scenario: (FFMPEG-006-a) | specs/ffmpeg/spec.md#scenario-sequence-pattern-outputs-are-rejected
// rejects multi-file output patterns
// Requirement: (FFMPEG-008) | specs/ffmpeg/spec.md#requirement-ffmpeg-008-post-run-output-validation
// verifies a real MP4 output
// Scenario: (FFMPEG-008-a) | specs/ffmpeg/spec.md#scenario-successful-conversion-is-confirmed-by-a-real-output
// verifies a real MP4 output
// Requirement: (TRANS-001) | specs/transport/spec.md#requirement-trans-001-stdio-default-transport
// exercises the default stdio boundary
// Scenario: (TRANS-001-a) | specs/transport/spec.md#scenario-a-server-started-without-bind-serves-over-stdio
// exercises the default stdio boundary
// Requirement: (FFMPEG-004) | specs/ffmpeg/spec.md#requirement-ffmpeg-004-blocked-option-families
// Unsafe option families are rejected through the production stdio tool.
// Scenario: (FFMPEG-004-a) | specs/ffmpeg/spec.md#scenario-selected-blocked-controls-are-rejected-before-execution
// Blocked controls create neither requested outputs nor named encoder passlogs.
// Proves: a real linked Git checkout is retained as the launch sandbox, the recorded first argv contains the exact forced H264 demuxer and MP4 muxer before being exec'd by the proxy into native ffmpeg, h264 and 264 conversions produce verified MP4 outputs there, and selected traversal, overwrite, and blocked-option cases remain rejected over stdio
// Flow: create a local Git repository with a deterministic commit and registered linked checkout, generate neutral all-black H.264 media from lavfi and copy it into the linked checkout, install a recording PATH proxy that execs the native ffmpeg binary, launch the real ffmpeg-mcp binary as an rmcp stdio child with that checkout as its startup cwd, convert the input and a 264 copy and verify both outputs are beneath the linked checkout with exact forced argv and a detailed header check on the first, then compare the full existing output bytes and proxy record around a refused overwrite to prove no child ran; exercise selected rejected request classes and assert each fails without creating its requested output, with the two x264/x265 parameter cases additionally leaving their named passlog files absent
#[expect(clippy::too_many_lines, reason = "consolidated end-to-end scenario")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_ffmpeg_mcp_converts_fixture_without_overwrite_traversal_or_blocked_options() {
    if !ffmpeg_is_available().await {
        return;
    }
    let sandbox_temp = TempDir::new().unwrap();
    let synthetic_input = sandbox_temp.path().join("synthetic-input.h264");
    generate_synthetic_h264(&synthetic_input).await;

    let linked = LinkedWorktree::create_at(
        &sandbox_temp.path().join("main-checkout"),
        &sandbox_temp.path().join("linked-checkout"),
    );
    let sandbox = linked.linked_checkout();
    assert!(linked.main_checkout().join(".git").is_dir() && sandbox.join(".git").is_file());
    std::fs::copy(&synthetic_input, sandbox.join("example-recording.h264")).unwrap();
    std::fs::copy(&synthetic_input, sandbox.join("example-recording.264")).unwrap();
    std::fs::write(sandbox.join("notes.txt"), b"not h264").unwrap();
    std::fs::write(
        sandbox.join("playlist.m3u8"),
        b"#EXTM3U\n#EXT-X-VERSION:3\n#EXTINF:1.0,\nsegment.ts\n",
    )
    .unwrap();

    let fake_bin = sandbox_temp.path().join("recording-bin");
    let native_ffmpeg = native_ffmpeg_path().unwrap();
    let argv_record = sandbox_temp.path().join("ffmpeg-argv-record.txt");
    process::write_executable_script(
        &fake_bin.join("ffmpeg"),
        "#!/bin/sh\n{\n  printf 'invocation\\n'\n  for arg in \"$@\"; do printf 'arg=%s\\n' \"$arg\"; done\n} >> \"$FFMPEG_MCP_ARGV_RECORD\"\nexec \"$FFMPEG_MCP_REAL_BINARY\" \"$@\"\n",
    );
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_ffmpeg-mcp"));
    command
        .args(["--timeout-seconds", "30"])
        .current_dir(sandbox)
        .env(
            "PATH",
            process::prepend_path(&fake_bin, std::env::var_os("PATH")),
        )
        .env("FFMPEG_MCP_REAL_BINARY", &native_ffmpeg)
        .env("FFMPEG_MCP_ARGV_RECORD", &argv_record);
    let mut client = mcp::spawn_stdio(command).await.unwrap();

    let conversion_args = [
        "-i",
        "example-recording.h264",
        "-c:v",
        "copy",
        "converted.mp4",
    ];
    let converted = call_ffmpeg(&client, &conversion_args).await;
    assert!(
        converted.is_success() && converted.error.is_none(),
        "{converted:?}"
    );
    assert_eq!(
        std::fs::read_to_string(&argv_record).unwrap(),
        format!(
            "invocation\narg=-nostdin\narg=-n\narg=-f\narg=h264\narg=-i\narg={}\narg=-c:v\narg=copy\narg=-f\narg=mp4\narg={}\n",
            sandbox.join("example-recording.h264").display(),
            sandbox.join("converted.mp4").display(),
        )
    );
    let output = sandbox.join("converted.mp4");
    let header = std::fs::read(&output).unwrap();
    assert!(!header.is_empty() && &header[4..8] == b"ftyp");
    assert!(!linked.main_checkout().join("converted.mp4").exists());

    let dot_264 = call_ffmpeg(
        &client,
        &[
            "-i",
            "example-recording.264",
            "-c:v",
            "copy",
            "converted-264.mp4",
        ],
    )
    .await;
    assert!(dot_264.is_success() && sandbox.join("converted-264.mp4").exists());

    let invocations_before = std::fs::read(&argv_record).unwrap();
    let second = call_ffmpeg(&client, &conversion_args).await;
    assert!(
        !second.is_success()
            && second
                .error
                .as_deref()
                .is_some_and(|e| e.contains("already exists"))
    );
    assert_eq!(std::fs::read(&output).unwrap(), header);
    assert_eq!(std::fs::read(&argv_record).unwrap(), invocations_before);

    for (args, out, expected) in [
        (
            &["-i", "../example-recording.h264", "traversal-output.mp4"][..],
            "traversal-output.mp4",
            "..",
        ),
        (
            &["-y", "-i", "example-recording.h264", "overwrite.mp4"],
            "overwrite.mp4",
            "unsupported ffmpeg option -y",
        ),
        (
            &[
                "-i",
                "example-recording.h264",
                "-f",
                "mp4",
                "f-override.mp4",
            ],
            "f-override.mp4",
            "caller supplied \"mp4\"",
        ),
        (
            &["-i", "notes.txt", "notes.mp4"],
            "notes.mp4",
            ".h264 or .264",
        ),
        (
            &["-i", "playlist.m3u8", "playlist.mp4"],
            "playlist.mp4",
            ".h264 or .264",
        ),
        (
            &["-i", "example-recording.h264", "converted.mov"],
            "converted.mov",
            ".mp4",
        ),
        (
            &["-i", "example-recording.h264", "sequence-%02d.mp4"],
            "sequence-%02d.mp4",
            "pattern",
        ),
    ] {
        assert_rejected_without_output(&client, sandbox, args, out, expected).await;
    }
    assert!(!sandbox.join("sequence-00.mp4").exists());

    for (option, value, output_name) in [
        ("-pass", "1", "pass-out.mp4"),
        ("-pass:1", "1", "pass-out-2.mp4"),
        (
            "-x264-params",
            "pass=1:stats=x264-passlog.log",
            "x264-params-out.mp4",
        ),
        (
            "-x265-params",
            "pass=1:stats=x265-passlog.log",
            "x265-params-out.mp4",
        ),
        ("-hwaccel", "videotoolbox", "hw-out.mp4"),
        ("-hwaccel_output_format", "nv12", "hw-out-2.mp4"),
        ("-hwaccel_device", "/dev/dri/renderD128", "hw-out-3.mp4"),
        ("-init_hw_device", "videotoolbox=vt", "hw-out-4.mp4"),
        ("-filter_hw_device", "vt", "hw-out-5.mp4"),
        ("-vaapi_device", "/dev/dri/renderD128", "va-out.mp4"),
        ("-qsv_device", "/dev/dri/renderD128", "qsv-out.mp4"),
    ] {
        let args = ["-i", "example-recording.h264", option, value, output_name];
        assert_rejected_without_output(
            &client,
            sandbox,
            &args,
            output_name,
            &format!("unsupported ffmpeg option {option}"),
        )
        .await;
    }
    assert!(
        !sandbox.join("x264-passlog.log").exists() && !sandbox.join("x265-passlog.log").exists()
    );
    client.close().await.unwrap();
}

// Requirement: (FFMPEG-001) | specs/ffmpeg/spec.md#requirement-ffmpeg-001-sandboxed-forced-argument-construction
// Each request refuses a changed startup-root pathname before validation or process creation.
// Scenario: (FFMPEG-001-c) | specs/ffmpeg/spec.md#scenario-moved-startup-root-fails-closed
// Renaming the linked startup root and replacing its old pathname cannot redirect a conversion.
// Requirement: (TRANS-001) | specs/transport/spec.md#requirement-trans-001-stdio-default-transport
// The production FFmpeg server is exercised over its default stdio boundary.
// Scenario: (TRANS-001-a) | specs/transport/spec.md#scenario-a-server-started-without-bind-serves-over-stdio
// A client invokes the production tool over stdio without an HTTP bind.
// Proves: after its actual linked startup checkout is moved, the production server returns restart guidance without invoking ffmpeg or creating output under either pathname.
// Flow: create a local Git repository with a deterministic commit and registered linked checkout, generate neutral all-black H.264 media from lavfi and copy it into the checkout, put a marker-writing fake ffmpeg first on the spawned server's PATH, start the production ffmpeg-mcp stdio server from that checkout, rename the live checkout and create a replacement directory at its old pathname with a valid H.264 input, call run_ffmpeg with that input and a new MP4 output, assert the root-change and restart guidance, absent child status/streams, no invocation marker, and no output in either directory, then close stdio.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_ffmpeg_mcp_rejects_replaced_startup_root() {
    if !ffmpeg_is_available().await {
        return;
    }
    let sandbox_temp = TempDir::new().unwrap();
    let synthetic_input = sandbox_temp.path().join("synthetic-input.h264");
    generate_synthetic_h264(&synthetic_input).await;

    let linked = LinkedWorktree::create_at(
        &sandbox_temp.path().join("main-checkout"),
        &sandbox_temp.path().join("linked-checkout"),
    );
    let startup_root = linked.linked_checkout().to_path_buf();
    assert!(startup_root.join(".git").is_file());
    std::fs::copy(&synthetic_input, startup_root.join("startup.h264")).unwrap();

    let fake_bin = sandbox_temp.path().join("fake-bin");
    process::write_executable_script(
        &fake_bin.join("ffmpeg"),
        "#!/bin/sh\nprintf 'invoked\\n' >> \"$FFMPEG_MCP_SPAWN_MARKER\"\nexit 99\n",
    );
    let marker = sandbox_temp.path().join("ffmpeg-spawned");
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_ffmpeg-mcp"));
    command
        .args(["--timeout-seconds", "30"])
        .current_dir(&startup_root)
        .env(
            "PATH",
            process::prepend_path(&fake_bin, std::env::var_os("PATH")),
        )
        .env("FFMPEG_MCP_SPAWN_MARKER", &marker);
    let mut client = mcp::spawn_stdio(command).await.unwrap();

    let moved_root = sandbox_temp.path().join("moved-linked-checkout");
    std::fs::rename(&startup_root, &moved_root).unwrap();
    std::fs::create_dir(&startup_root).unwrap();
    std::fs::copy(&synthetic_input, startup_root.join("replacement.h264")).unwrap();

    let output_name = "after-root-move.mp4";
    let response = call_ffmpeg(
        &client,
        &["-i", "replacement.h264", "-c:v", "copy", output_name],
    )
    .await;
    assert!(!response.is_success());
    let error = response.error.as_deref().unwrap();
    assert!(
        error.contains("Server root pathname changed")
            && error.contains("Reconnect or restart only this MCP server"),
        "{response:?}"
    );
    assert!(
        response.exit_code.is_none() && response.output.is_empty() && response.stderr.is_empty()
    );
    assert!(
        !marker.exists()
            && !startup_root.join(output_name).exists()
            && !moved_root.join(output_name).exists()
    );
    client.close().await.unwrap();
}
