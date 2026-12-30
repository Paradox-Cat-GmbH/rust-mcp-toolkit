use serde_json::json;
use std::time::Duration;
use tempfile::TempDir;
use test_support::{mcp, process};

const TIMEOUT: Duration = Duration::from_secs(30);

async fn call_ffmpeg_text(client: &mcp::Client, args: &[&str]) -> String {
    mcp::call_text(client, "run_ffmpeg", json!({"args": args}), TIMEOUT).await
}

// Requirement: (CMD-004) | specs/cmd/spec.md#requirement-cmd-004-complete-public-tool-surface
// Product tools return complete output directly.
// Scenario: (CMD-004-a) | specs/cmd/spec.md#scenario-product-tools-return-complete-output-directly
// ffmpeg exposes no inspection tools or preview parameters and executes once.
// Requirement: (CMD-013) | specs/cmd/spec.md#requirement-cmd-013-readable-command-responses
// Command logs are plain text with physical newlines and no arrays.
// Scenario: (CMD-013-a) | specs/cmd/spec.md#scenario-plain-command-metadata-with-unchanged-streams
// Real command output is readable without changing stdout or stderr.
// Proves: the ffmpeg production MCP boundary returns complete long stdout and stderr as raw multiline text.
// Flow: discover tools, reject removed tools, execute a controlled child and validate its output file, compare exact streams, close.
#[tokio::test]
async fn complete_output() {
    test_support::complete_stdio::verify(
        env!("CARGO_BIN_EXE_ffmpeg-mcp"),
        "ffmpeg",
        "run_ffmpeg",
        json!({"args":["-i","input.h264","output.mp4"]}),
        false,
    )
    .await;
}

// Requirement: (FFMPEG-008) | specs/ffmpeg/spec.md#requirement-ffmpeg-008-post-run-output-validation
// A zero exit cannot override the required output-file postcondition.
// Scenario: (FFMPEG-008-b) | specs/ffmpeg/spec.md#scenario-reported-success-without-a-valid-output-fails
// A child producing no file fails without discarding either diagnostic stream.
// Requirement: (CMD-013) | specs/cmd/spec.md#requirement-cmd-013-readable-command-responses
// Failed postconditions retain readable command metadata and raw streams.
// Scenario: (CMD-013-a) | specs/cmd/spec.md#scenario-plain-command-metadata-with-unchanged-streams
// Failure does not wrap or escape the multiline diagnostics.
// Proves: postcondition failure preserves readable complete output and an honest zero process exit.
// Flow: start the production MCP with a controlled child that omits its output file, assert failure plus exact streams and one execution, close.
#[tokio::test]
async fn missing_output_preserves_diagnostics() {
    test_support::complete_stdio::verify(
        env!("CARGO_BIN_EXE_ffmpeg-mcp"),
        "ffmpeg",
        "run_ffmpeg",
        json!({"args":["-i","input.h264","output.mp4"]}),
        true,
    )
    .await;
}

// Requirement: (FFMPEG-008) | specs/ffmpeg/spec.md#requirement-ffmpeg-008-post-run-output-validation
// rejects every invalid output shape after a zero native-child exit
// Scenario: (FFMPEG-008-b) | specs/ffmpeg/spec.md#scenario-reported-success-without-a-valid-output-fails
// missing, empty, non-regular, and outside-sandbox outputs all fail postconditions
// Requirement: (TRANS-001) | specs/transport/spec.md#requirement-trans-001-stdio-default-transport
// exercises the default stdio boundary
// Scenario: (TRANS-001-a) | specs/transport/spec.md#scenario-a-server-started-without-bind-serves-over-stdio
// post-run output validation is exercised through the production stdio tool
// Proves: the production ffmpeg-mcp rejects zero-exit child reports that leave the output missing, empty, a directory, or outside the sandbox, while preserving the child's exit code and streams
// Flow: create a sandbox and an outside sentinel, launch the production server over stdio with a controlled ffmpeg child that reports success and produces each invalid output shape, assert each structured command result is unsuccessful with exit code zero and intact diagnostics, verify the outside sentinel is unchanged, and close
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reported_success_requires_a_valid_output() {
    let workspace = TempDir::new().unwrap();
    let startup_dir = std::fs::canonicalize(workspace.path()).unwrap();
    let sandbox = startup_dir.join("sandbox");
    std::fs::create_dir(&sandbox).unwrap();
    let sandbox = std::fs::canonicalize(sandbox).unwrap();
    std::fs::write(sandbox.join("input.h264"), b"controlled input").unwrap();

    let outside_output = startup_dir.join("outside.mp4");
    std::fs::write(&outside_output, b"outside sentinel").unwrap();
    let record_path = startup_dir.join("ffmpeg-record.txt");
    let fake_bin = startup_dir.join("fake-bin");
    process::write_executable_script(
        &fake_bin.join("ffmpeg"),
        "#!/bin/sh\nfor last do :; done\nprintf '%s\\n' \"$last\" >> \"$FFMPEG_MCP_RECORD\"\nprintf 'fixture stdout\\n'\nprintf 'fixture stderr\\n' >&2\ncase \"$last\" in\n  */missing.mp4) ;;\n  */empty.mp4) : > \"$last\" ;;\n  */directory.mp4) mkdir \"$last\" ;;\n  */outside.mp4) ln -s \"$FFMPEG_MCP_OUTSIDE_FILE\" \"$last\" ;;\n  *) exit 91 ;;\nesac\nexit 0\n",
    );
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_ffmpeg-mcp"));
    command
        .current_dir(&sandbox)
        .env(
            "PATH",
            process::prepend_path(&fake_bin, std::env::var_os("PATH")),
        )
        .env("FFMPEG_MCP_RECORD", &record_path)
        .env("FFMPEG_MCP_OUTSIDE_FILE", &outside_output);
    let mut client = mcp::spawn_stdio(command).await.unwrap();

    for (name, expected_error) in [
        (
            "missing.mp4",
            "ffmpeg reported success but did not create the output",
        ),
        (
            "empty.mp4",
            "ffmpeg reported success but created an empty output file",
        ),
        (
            "directory.mp4",
            "ffmpeg reported success but the output is not a regular file",
        ),
        (
            "outside.mp4",
            "resolves outside the server startup directory",
        ),
    ] {
        let result = call_ffmpeg_text(&client, &["-i", "input.h264", name]).await;
        assert!(result.starts_with("exit_code: 0"), "{result}");
        assert!(
            result.contains(expected_error)
                && result.contains("error: ffmpeg reported success but"),
            "{result}"
        );
        assert!(!result.contains("status:"), "{result}");
        assert!(
            result.contains("\n\nstdout:\nfixture stdout\n")
                && result.contains("\n\nstderr:\nfixture stderr\n"),
            "{result}"
        );
    }

    assert!(!sandbox.join("missing.mp4").exists());
    assert_eq!(std::fs::read(sandbox.join("empty.mp4")).unwrap(), b"");
    assert!(sandbox.join("directory.mp4").is_dir());
    let outside_link = sandbox.join("outside.mp4");
    assert!(
        std::fs::symlink_metadata(&outside_link)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(
        std::fs::canonicalize(&outside_link).unwrap(),
        outside_output
    );
    assert_eq!(std::fs::read(&outside_output).unwrap(), b"outside sentinel");
    assert_eq!(
        std::fs::read_to_string(&record_path).unwrap(),
        format!(
            "{}\n{}\n{}\n{}\n",
            sandbox.join("missing.mp4").display(),
            sandbox.join("empty.mp4").display(),
            sandbox.join("directory.mp4").display(),
            sandbox.join("outside.mp4").display(),
        )
    );
    client.close().await.unwrap();
}

// Requirement: (CMD-017) | specs/cmd/spec.md#requirement-cmd-017-dual-mode-mcp-tool-exposure
// Every workspace MCP server supports startup direct and codemode tool exposure without duplicating execution or weakening authorization.
// Scenario: (CMD-017-a) | specs/cmd/spec.md#scenario-startup-tool-mode-selection-and-validation
// Startup accepts direct or codemode, defaults to direct, documents both in help, and rejects unsupported values.
// Scenario: (CMD-017-b) | specs/cmd/spec.md#scenario-native-tool-wrappers-preserve-command-interfaces-and-emit-json-in-codemode
// External native-tool wrappers keep their existing command tool interface and emit bounded JSON results in codemode.
// Proves: ffmpeg modes preserve the conversion tool and expose success and error results.
// Flow: launch each mode with a fixture executable, inspect the tool, run conversion and rejected arguments, and compare responses.
#[tokio::test]
async fn startup_tool_modes_preserve_tool_and_present_results() {
    let binary = env!("CARGO_BIN_EXE_ffmpeg-mcp");
    let help = String::from_utf8(
        std::process::Command::new(binary)
            .arg("--help")
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    for text in ["--tool-mode", "direct", "codemode"] {
        assert!(help.contains(text), "{help}");
    }
    let invalid = std::process::Command::new(binary)
        .args(["--tool-mode", "invalid"])
        .output()
        .unwrap();
    assert!(
        !invalid.status.success() && String::from_utf8_lossy(&invalid.stderr).contains("invalid")
    );

    let temp = TempDir::new().unwrap();
    std::fs::write(temp.path().join("input.h264"), b"fixture").unwrap();
    let bin = temp.path().join("bin");
    process::write_executable_script(
        &bin.join("ffmpeg"),
        "#!/bin/sh\nfor last do :; done\nprintf result > \"$last\"\nprintf 'fixture stdout\\n'\nprintf 'fixture stderr\\n' >&2\n",
    );
    let path = process::prepend_path(&bin, std::env::var_os("PATH"));
    let run_mode = |mode: &'static str, flags: &'static [&'static str], output: &'static str| {
        let dir = temp.path().to_path_buf();
        let path = path.clone();
        async move {
            let mut command = tokio::process::Command::new(binary);
            command.current_dir(&dir).env("PATH", &path).args(flags);
            let mut client = mcp::spawn_stdio(command).await.unwrap();
            let tools = mcp::list_tools(&client).await;
            assert_eq!(tools.len(), 1);
            assert_eq!(tools[0].name.as_ref(), "run_ffmpeg");
            let listing = serde_json::to_value(&tools).unwrap();
            let success = call_ffmpeg_text(&client, &["-i", "input.h264", output]).await;
            let error = call_ffmpeg_text(&client, &["-y"]).await;
            if mode == "codemode" {
                let success: cmd_mcp::CmdResult = serde_json::from_str(&success).unwrap();
                assert_eq!(success.exit_code, Some(0));
                assert_eq!(success.output.concat(), "fixture stdout\n");
                assert_eq!(success.stderr.concat(), "fixture stderr\n");
                let error: cmd_mcp::CmdResult = serde_json::from_str(&error).unwrap();
                assert!(error.error.is_some());
            } else {
                assert_eq!(
                    success,
                    "exit_code: 0\n\nstdout:\nfixture stdout\n\n\nstderr:\nfixture stderr\n"
                );
                assert!(error.starts_with("error:"), "{error}");
            }
            client.close().await.unwrap();
            (listing, error)
        }
    };
    let (def, dir, code) = tokio::join!(
        run_mode("default", &[], "default.mp4"),
        run_mode("direct", &["--tool-mode", "direct"], "direct.mp4"),
        run_mode("codemode", &["--tool-mode", "codemode"], "code.mp4"),
    );
    assert_eq!(def.0, dir.0);
    assert_eq!(def.0, code.0);
    assert_eq!(def.1, dir.1);
}
