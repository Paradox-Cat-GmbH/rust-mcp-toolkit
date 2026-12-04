//! Environment-aware end-to-end coverage for the real ffmpeg-mcp stdio server.
#![expect(
    clippy::too_many_lines,
    reason = "consolidated end-to-end scenarios are long by design"
)]
#![cfg(unix)]

use std::future::Future;
use std::path::Path;
#[cfg(unix)]
use std::path::PathBuf;
use std::time::Duration;

#[path = "../../cmd-mcp/tests/support/command_response.rs"]
mod command_response;
#[path = "../../cmd-mcp/tests/support/linked_worktree.rs"]
mod linked_worktree;
use cmd_mcp::CmdResult;
use linked_worktree::LinkedWorktree;
use rmcp::handler::client::ClientHandler;
use rmcp::model::{
    CallToolRequest, CallToolRequestParams, ClientRequest, ProgressNotificationParam, ServerResult,
};
use rmcp::service::{NotificationContext, RoleClient, RunningService, ServiceExt};
use rmcp::transport::{ConfigureCommandExt, TokioChildProcess};
use tempfile::TempDir;

const SERVER_TIMEOUT_SECONDS: u64 = 30;
const E2E_TIMEOUT: Duration = Duration::from_secs(45);
const CLEANUP_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Default)]
struct TestClient;

impl ClientHandler for TestClient {
    fn on_progress(
        &self,
        _params: ProgressNotificationParam,
        _context: NotificationContext<RoleClient>,
    ) -> impl Future<Output = ()> + Send + '_ {
        std::future::ready(())
    }
}

async fn ffmpeg_is_available() -> bool {
    match tokio::process::Command::new("ffmpeg")
        .arg("-version")
        .output()
        .await
    {
        Ok(output) if output.status.success() => {
            let version = String::from_utf8_lossy(&output.stdout);
            eprintln!(
                "ffmpeg-mcp e2e executing with {}",
                version.lines().next().unwrap_or("ffmpeg")
            );
            true
        }
        Ok(output) => {
            eprintln!(
                "ffmpeg-mcp e2e skipped: ffmpeg is installed but `ffmpeg -version` failed ({})",
                output.status
            );
            false
        }
        Err(error) => {
            eprintln!("ffmpeg-mcp e2e skipped: ffmpeg is not installed or not executable: {error}");
            false
        }
    }
}

#[cfg(unix)]
fn native_ffmpeg_path() -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|directory| directory.join("ffmpeg"))
        .find(|candidate| candidate.is_file())
}

#[cfg(unix)]
fn install_executable(path: &Path, script: &str) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    std::fs::write(path, script)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
}

#[cfg(unix)]
fn path_with_fake(fake_bin: &Path) -> String {
    format!(
        "{}:{}",
        fake_bin.display(),
        std::env::var("PATH").unwrap_or_default()
    )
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
    .expect("timed out generating synthetic H.264 input")
    .expect("run ffmpeg to generate synthetic H.264 input");
    assert!(
        output.status.success(),
        "synthetic H.264 generation failed with {}: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    let size = std::fs::metadata(output_path)
        .expect("synthetic H.264 input must be present")
        .len();
    assert!(size > 0, "synthetic H.264 input must not be empty");
    eprintln!("ffmpeg-mcp e2e generated {size}-byte all-black H.264 input from lavfi");
}

async fn call_run_ffmpeg(
    client: &RunningService<RoleClient, TestClient>,
    args: &[&str],
) -> Result<CmdResult, Box<dyn std::error::Error>> {
    let args: Vec<String> = args.iter().map(|value| value.to_string()).collect();
    let request = CallToolRequestParams::new("run_ffmpeg").with_arguments(
        serde_json::json!({ "args": args })
            .as_object()
            .expect("run_ffmpeg arguments should be a JSON object")
            .clone(),
    );
    let request_handle = client
        .peer()
        .send_cancellable_request(
            ClientRequest::CallToolRequest(CallToolRequest::new(request)),
            Default::default(),
        )
        .await?;
    let response = tokio::time::timeout(E2E_TIMEOUT, request_handle.await_response()).await??;
    let tool_result = match response {
        ServerResult::CallToolResult(result) => result,
        other => return Err(format!("unexpected MCP response: {other:?}").into()),
    };
    command_response::decode_text(&tool_result.content[0].as_text().unwrap().text)
}

async fn assert_rejected_without_output(
    client: &RunningService<RoleClient, TestClient>,
    sandbox: &Path,
    args: &[&str],
    output_name: &str,
    expected_error_fragment: &str,
) {
    let response = call_run_ffmpeg(client, args)
        .await
        .unwrap_or_else(|error| panic!("request {args:?} failed: {error}"));
    assert!(
        !response.is_success(),
        "request {args:?} must be rejected: {response:?}"
    );
    assert!(
        response
            .error
            .as_deref()
            .is_some_and(|error| error.contains(expected_error_fragment)),
        "unexpected rejection error for {args:?} (expected fragment {expected_error_fragment:?}): {response:?}"
    );
    assert!(
        !sandbox.join(output_name).exists(),
        "rejected request {args:?} must not create {output_name}"
    );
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
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_ffmpeg_mcp_converts_fixture_without_overwrite_traversal_or_blocked_options() {
    if !ffmpeg_is_available().await {
        return;
    }

    let sandbox_temp = TempDir::new().expect("temporary sandbox");
    let synthetic_input = sandbox_temp.path().join("synthetic-input.h264");
    generate_synthetic_h264(&synthetic_input).await;
    let synthetic_size = std::fs::metadata(&synthetic_input)
        .expect("synthetic input must be present")
        .len();
    assert!(synthetic_size > 0, "synthetic input must not be empty");
    eprintln!("ffmpeg-mcp e2e synthetic input: {synthetic_size} bytes");

    let main_checkout = sandbox_temp.path().join("main-checkout");
    let linked_checkout = sandbox_temp.path().join("linked-checkout");
    let linked = LinkedWorktree::create_at(&main_checkout, &linked_checkout);
    let sandbox = linked.linked_checkout();
    assert!(linked.main_checkout().join(".git").is_dir());
    assert!(sandbox.join(".git").is_file());
    std::fs::copy(&synthetic_input, sandbox.join("example-recording.h264"))
        .expect("copy synthetic H.264 input into sandbox");
    std::fs::copy(&synthetic_input, sandbox.join("example-recording.264"))
        .expect("copy synthetic H.264 input under a .264 name");
    std::fs::write(sandbox.join("notes.txt"), b"not h264").unwrap();
    std::fs::write(
        sandbox.join("playlist.m3u8"),
        b"#EXTM3U\n#EXT-X-VERSION:3\n#EXTINF:1.0,\nsegment.ts\n",
    )
    .unwrap();

    let fake_bin = sandbox_temp.path().join("recording-bin");
    std::fs::create_dir(&fake_bin).expect("create ffmpeg proxy directory");
    let native_ffmpeg = native_ffmpeg_path().expect("resolve native ffmpeg from PATH");
    let argv_record = sandbox_temp.path().join("ffmpeg-argv-record.txt");
    let ffmpeg_proxy = "#!/bin/sh\n\
{
  printf 'invocation\\n'
  for arg in \"$@\"; do printf 'arg=%s\\n' \"$arg\"; done
} >> \"$FFMPEG_MCP_ARGV_RECORD\"
exec \"$FFMPEG_MCP_REAL_BINARY\" \"$@\"
";
    install_executable(&fake_bin.join("ffmpeg"), ffmpeg_proxy)
        .expect("install recording proxy that execs native ffmpeg");
    let child_path = path_with_fake(&fake_bin);

    let server_command =
        tokio::process::Command::new(env!("CARGO_BIN_EXE_ffmpeg-mcp")).configure(|command| {
            command
                .arg("--timeout-seconds")
                .arg(SERVER_TIMEOUT_SECONDS.to_string())
                .current_dir(sandbox)
                .env("PATH", &child_path)
                .env("FFMPEG_MCP_REAL_BINARY", &native_ffmpeg)
                .env("FFMPEG_MCP_ARGV_RECORD", &argv_record);
        });
    let transport = TokioChildProcess::new(server_command).expect("start ffmpeg-mcp child");
    let mut client = TestClient
        .serve(transport)
        .await
        .expect("connect to ffmpeg-mcp stdio server");

    // The server forces the raw H.264 demuxer and the MP4 muxer; the caller
    // supplies no `-f` at all.
    let conversion_args = [
        "-i",
        "example-recording.h264",
        "-c:v",
        "copy",
        "converted.mp4",
    ];

    let converted = call_run_ffmpeg(&client, &conversion_args)
        .await
        .expect("first conversion request");
    assert!(
        converted.is_success(),
        "first conversion failed: {converted:?}"
    );
    assert!(converted.error.is_none());

    assert_eq!(
        std::fs::read_to_string(&argv_record).expect("proxy must record real ffmpeg argv"),
        format!(
            "invocation\narg=-nostdin\narg=-n\narg=-f\narg=h264\narg=-i\narg={}\narg=-c:v\narg=copy\narg=-f\narg=mp4\narg={}\n",
            sandbox.join("example-recording.h264").display(),
            sandbox.join("converted.mp4").display(),
        ),
        "server must pass forced raw-H264 and MP4 arguments to native ffmpeg"
    );

    let output = sandbox.join("converted.mp4");
    let first_size = std::fs::metadata(&output)
        .expect("successful conversion must create output")
        .len();
    assert!(
        first_size > 0,
        "successful conversion must create a non-empty MP4"
    );
    assert!(
        output.starts_with(sandbox),
        "conversion output must remain in the linked-worktree sandbox"
    );
    assert!(
        !linked.main_checkout().join("converted.mp4").exists(),
        "conversion must not be redirected to the main checkout"
    );
    let header = std::fs::read(&output).expect("read converted output");
    assert_eq!(
        &header[4..8],
        b"ftyp",
        "forced MP4 muxer must produce a real MP4 container"
    );

    let dot_264 = call_run_ffmpeg(
        &client,
        &[
            "-i",
            "example-recording.264",
            "-c:v",
            "copy",
            "converted-264.mp4",
        ],
    )
    .await
    .expect(".264 input conversion request");
    assert!(
        dot_264.is_success(),
        ".264 input conversion failed: {dot_264:?}"
    );
    assert!(
        sandbox.join("converted-264.mp4").exists(),
        ".264 input conversion must create output"
    );

    let output_bytes_before_overwrite = std::fs::read(&output).expect("read MP4 before overwrite");
    let invocations_before_overwrite =
        std::fs::read(&argv_record).expect("read proxy records before overwrite");

    let second = call_run_ffmpeg(&client, &conversion_args)
        .await
        .expect("second conversion request");
    assert!(
        !second.is_success(),
        "existing output must be rejected: {second:?}"
    );
    assert!(
        second
            .error
            .as_deref()
            .is_some_and(|error| error.contains("already exists")),
        "unexpected existing-output error: {second:?}"
    );
    assert_eq!(
        std::fs::read(&output).expect("read MP4 after refused overwrite"),
        output_bytes_before_overwrite,
        "refused overwrite must preserve every existing output byte"
    );
    assert_eq!(
        std::fs::metadata(&output)
            .expect("existing MP4 must remain present")
            .len(),
        first_size,
        "refused overwrite must preserve the output length"
    );
    assert_eq!(
        std::fs::read(&argv_record).expect("read proxy records after refused overwrite"),
        invocations_before_overwrite,
        "refused overwrite must not spawn ffmpeg"
    );

    let traversal_output = "traversal-output.mp4";
    assert_rejected_without_output(
        &client,
        sandbox,
        &["-i", "../example-recording.h264", traversal_output],
        traversal_output,
        "..",
    )
    .await;

    assert_rejected_without_output(
        &client,
        sandbox,
        &["-y", "-i", "example-recording.h264", "overwrite.mp4"],
        "overwrite.mp4",
        "unsupported ffmpeg option -y",
    )
    .await;

    assert_rejected_without_output(
        &client,
        sandbox,
        &[
            "-i",
            "example-recording.h264",
            "-f",
            "mp4",
            "f-override.mp4",
        ],
        "f-override.mp4",
        "caller supplied \"mp4\"",
    )
    .await;

    assert_rejected_without_output(
        &client,
        sandbox,
        &["-i", "notes.txt", "notes.mp4"],
        "notes.mp4",
        ".h264 or .264",
    )
    .await;

    assert_rejected_without_output(
        &client,
        sandbox,
        &["-i", "playlist.m3u8", "playlist.mp4"],
        "playlist.mp4",
        ".h264 or .264",
    )
    .await;

    assert_rejected_without_output(
        &client,
        sandbox,
        &["-i", "example-recording.h264", "converted.mov"],
        "converted.mov",
        ".mp4",
    )
    .await;

    assert_rejected_without_output(
        &client,
        sandbox,
        &["-i", "example-recording.h264", "sequence-%02d.mp4"],
        "sequence-%02d.mp4",
        "pattern",
    )
    .await;
    assert!(!sandbox.join("sequence-00.mp4").exists());

    // Two-pass, x264/x265-params, and hardware/device selectors are rejected;
    // the assertions below ensure that no requested output is created.
    let blocked_controls = [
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
    ];
    for (option, value, output_name) in blocked_controls {
        let args = ["-i", "example-recording.h264", option, value, output_name];
        let expected_error = format!("unsupported ffmpeg option {option}");
        assert_rejected_without_output(&client, sandbox, &args, output_name, &expected_error).await;
    }

    // The -x264-params/-x265-params requests embed `pass=`/`stats=` keys that
    // would write passlog files; the rejected requests must not create those
    // named artifacts either.
    assert!(
        !sandbox.join("x264-passlog.log").exists(),
        "rejected -x264-params request must not create a passlog file"
    );
    assert!(
        !sandbox.join("x265-passlog.log").exists(),
        "rejected -x265-params request must not create a passlog file"
    );

    tokio::time::timeout(CLEANUP_TIMEOUT, client.close())
        .await
        .expect("timed out closing ffmpeg-mcp client")
        .expect("ffmpeg-mcp client close failed");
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
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_ffmpeg_mcp_rejects_replaced_startup_root() {
    if !ffmpeg_is_available().await {
        return;
    }

    let sandbox_temp = TempDir::new().expect("temporary sandbox");
    let synthetic_input = sandbox_temp.path().join("synthetic-input.h264");
    generate_synthetic_h264(&synthetic_input).await;
    assert!(
        std::fs::metadata(&synthetic_input)
            .expect("synthetic input must be present")
            .len()
            > 0
    );

    let main_checkout = sandbox_temp.path().join("main-checkout");
    let linked_checkout = sandbox_temp.path().join("linked-checkout");
    let linked = LinkedWorktree::create_at(&main_checkout, &linked_checkout);
    let startup_root = linked.linked_checkout().to_path_buf();
    assert!(startup_root.join(".git").is_file());
    std::fs::copy(&synthetic_input, startup_root.join("startup.h264"))
        .expect("copy synthetic H.264 input into startup worktree");

    use std::os::unix::fs::PermissionsExt;
    let fake_bin = sandbox_temp.path().join("fake-bin");
    std::fs::create_dir(&fake_bin).expect("create fake native-tool directory");
    let fake_ffmpeg = fake_bin.join("ffmpeg");
    std::fs::write(
        &fake_ffmpeg,
        "#!/bin/sh\nprintf 'invoked\\n' >> \"$FFMPEG_MCP_SPAWN_MARKER\"\nexit 99\n",
    )
    .expect("write marker-only ffmpeg fixture");
    std::fs::set_permissions(&fake_ffmpeg, std::fs::Permissions::from_mode(0o755))
        .expect("make marker-only ffmpeg executable");
    let ffmpeg_spawn_marker = sandbox_temp.path().join("ffmpeg-spawned");
    let child_path = format!(
        "{}:{}",
        fake_bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );

    let server_command =
        tokio::process::Command::new(env!("CARGO_BIN_EXE_ffmpeg-mcp")).configure(|command| {
            command
                .arg("--timeout-seconds")
                .arg(SERVER_TIMEOUT_SECONDS.to_string())
                .current_dir(&startup_root)
                .env("PATH", &child_path)
                .env("FFMPEG_MCP_SPAWN_MARKER", &ffmpeg_spawn_marker);
        });
    let transport = TokioChildProcess::new(server_command).expect("start ffmpeg-mcp child");
    let mut client = TestClient
        .serve(transport)
        .await
        .expect("connect to ffmpeg-mcp stdio server");

    let moved_root = sandbox_temp.path().join("moved-linked-checkout");
    std::fs::rename(&startup_root, &moved_root).expect("rename live linked startup root");
    std::fs::create_dir(&startup_root).expect("create replacement at startup pathname");
    std::fs::copy(&synthetic_input, startup_root.join("replacement.h264"))
        .expect("copy valid synthetic replacement input");

    let output_name = "after-root-move.mp4";
    let response = call_run_ffmpeg(
        &client,
        &["-i", "replacement.h264", "-c:v", "copy", output_name],
    )
    .await
    .expect("call run_ffmpeg after replacing its startup pathname");
    assert!(
        !response.is_success(),
        "changed server root must be rejected before conversion: {response:?}"
    );
    let error = response.error.as_deref().expect("root-change error");
    assert!(
        error.contains("Server root pathname changed"),
        "unexpected changed-root error: {response:?}"
    );
    assert!(
        error.contains("Reconnect or restart only this MCP server"),
        "changed-root error must direct clients to restart only this server: {response:?}"
    );
    assert_eq!(
        response.exit_code, None,
        "no conversion child may run: {response:?}"
    );
    assert!(response.output.is_empty(), "no child stdout: {response:?}");
    assert!(response.stderr.is_empty(), "no child stderr: {response:?}");
    assert!(
        !ffmpeg_spawn_marker.exists(),
        "changed-root request must not invoke PATH-resolved ffmpeg"
    );
    assert!(
        !startup_root.join(output_name).exists(),
        "replacement directory must not receive output"
    );
    assert!(
        !moved_root.join(output_name).exists(),
        "moved startup directory must not receive output"
    );

    tokio::time::timeout(CLEANUP_TIMEOUT, client.close())
        .await
        .expect("timed out closing ffmpeg-mcp client")
        .expect("ffmpeg-mcp client close failed");
}
