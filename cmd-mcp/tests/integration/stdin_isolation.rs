//! End-to-end closed-stdin coverage for cmd-mcp's command runners.

use serde_json::Value;
use std::process::Stdio;
use std::time::Duration;
use tokio::{io::AsyncWriteExt, process::Command};

const HELPER_ENV: &str = "CMD_MCP_STDIN_PROBE_HELPER";
const TEST_NAME: &str = "stdin_isolation::run_cmd_children_receive_closed_stdin";
const PROBE_SCRIPT: &str = "n=$(wc -c | tr -d ' '); printf 'stdin_bytes=%s\\n' \"$n\"";

#[expect(
    clippy::print_stdout,
    reason = "the helper child reports probe results to its parent test"
)]
async fn run_probe() {
    let mut cmd = Command::new("sh");
    cmd.arg("-c").arg(PROBE_SCRIPT);
    let result = cmd_mcp::run_cmd(
        &mut cmd,
        "test",
        "stdin-close",
        Duration::from_secs(5),
        None,
    )
    .await;
    println!("RUN_CMD {}", serde_json::to_string(&result).unwrap());

    let mut cmd = Command::new("sh");
    cmd.arg("-c").arg(PROBE_SCRIPT);
    match cmd_mcp::run_cmd_bounded(&mut cmd, "stdin-close", Duration::from_secs(5), 1024).await {
        Ok(output) => println!(
            "BOUNDED success={} stdout={}",
            output.success,
            serde_json::to_string(&output.stdout).unwrap()
        ),
        Err(error) => println!("BOUNDED error={error}"),
    }
}

// Requirement: (TRANS-004) | specs/transport/spec.md#requirement-trans-004-no-shell-command-execution
// Subprocesses must not consume transport stdin.
// Scenario: (TRANS-004-d) | specs/transport/spec.md#scenario-children-that-do-not-require-input-receive-closed-stdin
// Both runner variants give their children EOF rather than the helper sentinel.
// Proves: external children receive closed stdin even when their parent has readable protocol-like input.
// Flow: spawn a helper with one sentinel byte on stdin, invoke both production runner variants in the helper, assert both external probes read zero bytes, and await helper completion.
#[tokio::test]
async fn run_cmd_children_receive_closed_stdin() {
    if std::env::var_os(HELPER_ENV).is_some() {
        run_probe().await;
        return;
    }
    let mut helper = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", TEST_NAME, "--nocapture"])
        .env(HELPER_ENV, "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut helper_stdin = helper.stdin.take().unwrap();
    helper_stdin.write_all(b"X").await.unwrap();
    drop(helper_stdin);

    let output = tokio::time::timeout(Duration::from_secs(15), helper.wait_with_output())
        .await
        .unwrap()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);

    let run_cmd_line = stdout.lines().find(|l| l.starts_with("RUN_CMD ")).unwrap();
    let v: Value = serde_json::from_str(&run_cmd_line["RUN_CMD ".len()..]).unwrap();
    assert_eq!(v["exit_code"], 0);
    assert_eq!(
        v["output"].as_array().unwrap(),
        &[Value::String("stdin_bytes=0\n".into())]
    );

    let bounded_line = stdout.lines().find(|l| l.starts_with("BOUNDED ")).unwrap();
    let (success, stdout_json) = bounded_line["BOUNDED ".len()..]
        .split_once(" stdout=")
        .unwrap();
    assert_eq!(success, "success=true");
    let bounded_stdout: String = serde_json::from_str(stdout_json).unwrap();
    assert_eq!(bounded_stdout, "stdin_bytes=0\n");
}
