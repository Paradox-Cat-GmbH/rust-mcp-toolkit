use crate::common::call_cargo;
use std::time::Duration;
use tempfile::TempDir;
use test_support::mcp;

// Requirement: (CARGO-001) | specs/cargo/spec.md#requirement-cargo-001-cargo-command-execution
// preserves rustfmt stdout on failure
// Scenario: (CARGO-001-e) | specs/cargo/spec.md#scenario-failed-fmt-check-reports-the-exact-short-error-and-preserves-output
// preserves rustfmt stdout on failure
// Requirement: (CMD-003) | specs/cmd/spec.md#requirement-cmd-003-cmdresult-envelope-and-concurrent-capture
// Failed command output remains in stdout with a short error.
// Scenario: (CMD-003-e) | specs/cmd/spec.md#scenario-failed-stdout-only-command-preserves-stdout
// The failed formatter returns its stdout diff and leaves stderr empty.
// Requirement: (TRANS-001) | specs/transport/spec.md#requirement-trans-001-stdio-default-transport
// The production server communicates through stdio.
// Scenario: (TRANS-001-a) | specs/transport/spec.md#scenario-a-server-started-without-bind-serves-over-stdio
// The client starts the server without an HTTP bind.
// Proves: a rustfmt stdout diff is preserved across the MCP boundary when the cargo child exits 1
// Flow: create an isolated misformatted crate, run the bounded cargo fmt --check request with its absolute manifest path, decode the CmdResult, close the server, and clean up the fixture after the timed case completes or times out
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_cargo_mcp_fmt_check_preserves_failure_stdout() {
    let fixture = TempDir::new().unwrap();
    std::fs::create_dir(fixture.path().join("src")).unwrap();
    std::fs::write(
        fixture.path().join("Cargo.toml"),
        "[package]\nname = \"fmt_failure_fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    std::fs::write(
        fixture.path().join("src/main.rs"),
        "fn main(){println!(\"format me\");}\n",
    )
    .unwrap();
    let manifest = fixture
        .path()
        .join("Cargo.toml")
        .canonicalize()
        .unwrap()
        .to_string_lossy()
        .into_owned();

    let native_future = async {
        tokio::process::Command::new("cargo")
            .args(["fmt", "--check", "--manifest-path", &manifest])
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .kill_on_drop(true)
            .output()
            .await
            .unwrap()
    };
    let mcp_future = async {
        let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_cargo-mcp"));
        command.current_dir(env!("CARGO_MANIFEST_DIR"));
        let mut client = mcp::spawn_stdio(command).await.unwrap();
        let raw = mcp::call_text(
            &client,
            "cargo_command",
            serde_json::json!({"command": "fmt", "args": ["--check", "--manifest-path", manifest]}),
            Duration::from_secs(20),
        )
        .await;
        let decoded = call_cargo(
            &client,
            "fmt",
            &["--check", "--manifest-path", &manifest],
            None,
        )
        .await;
        client.close().await.unwrap();
        (raw, decoded)
    };
    let (native, (raw, decoded)) = tokio::join!(native_future, mcp_future);
    assert_eq!(native.status.code(), Some(1));
    assert!(!decoded.is_success() && !decoded.output.is_empty());
    let output = decoded.output.join("\n");
    assert!(
        output.contains("Diff in ") && output.contains("main.rs"),
        "{output}"
    );
    assert_eq!(decoded.exit_code, Some(1));
    assert!(decoded.stderr.is_empty());
    assert_eq!(decoded.error.as_deref(), Some("cargo fmt failed (exit 1)"));

    let mut expected = "exit_code: 1\nerror: cargo fmt failed (exit 1)".to_owned();
    let native_out = String::from_utf8_lossy(&native.stdout);
    if !native_out.is_empty() {
        expected.push_str("\n\nstdout:\n");
        expected.push_str(&native_out);
    }
    let native_err = String::from_utf8_lossy(&native.stderr);
    if !native_err.is_empty() {
        expected.push_str("\n\nstderr:\n");
        expected.push_str(&native_err);
    }
    assert_eq!(raw, expected);
}
