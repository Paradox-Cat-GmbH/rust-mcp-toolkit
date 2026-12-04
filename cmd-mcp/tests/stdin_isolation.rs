//! End-to-end closed-stdin coverage for cmd-mcp's command runners.
//!
//! Command children spawned by `run_cmd` and `run_cmd_bounded` must receive
//! closed (`null`) stdin so they can never read or consume the MCP transport's
//! stdin in stdio mode. Instead of replacing this test process's own stdin
//! (process-wide and racy under parallel `cargo test`), the test runs in a
//! dedicated helper-child mode: the test spawns its own test executable with
//! a `--exact` filter and a helper-mode environment variable, and that child
//! process — whose stdin carries exactly one sentinel byte — runs the runner
//! children, which drain stdin to EOF and report the byte count.
#![cfg(unix)]

use std::process::Stdio;
use std::time::Duration;

use serde_json::Value;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

/// Selects the helper-child branch of this test: the spawned test executable
/// sees this variable and runs only the probe logic, never the assertions.
const HELPER_ENV: &str = "CMD_MCP_STDIN_PROBE_HELPER";

/// This test's own name, passed to the helper child via `--exact` so only the
/// helper branch runs there (no recursion, no other tests in the child).
const TEST_NAME: &str = "run_cmd_children_receive_closed_stdin";

const PROBE_TIMEOUT: Duration = Duration::from_secs(15);

/// Drains stdin to EOF and prints `stdin_bytes=<count>`.
const PROBE_SCRIPT: &str = "n=$(wc -c | tr -d ' '); printf 'stdin_bytes=%s\\n' \"$n\"";

/// Helper-child branch: run one `run_cmd` child and one `run_cmd_bounded`
/// child, printing one marker-prefixed result line per probe. The child never
/// touches its own stdin (which carries the sentinel byte), so an inherited
/// stdin bug surfaces as `stdin_bytes=1` in a grandchild's report.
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
    // Print exactly one marker-prefixed line per result.
    let compact = serde_json::to_string(&result).expect("compact CmdResult JSON must serialize");
    println!("RUN_CMD {compact}");

    let mut cmd = Command::new("sh");
    cmd.arg("-c").arg(PROBE_SCRIPT);
    match cmd_mcp::run_cmd_bounded(&mut cmd, "stdin-close", Duration::from_secs(5), 1024).await {
        Ok(output) => println!(
            "BOUNDED success={} stdout={}",
            output.success,
            serde_json::to_string(&output.stdout).expect("stdout must serialize")
        ),
        Err(error) => println!("BOUNDED error={error}"),
    }
}

// Command children that do not require input receive closed stdin, so they see
// immediate EOF and cannot read or consume the MCP transport's stdin in stdio
// mode.
// Flow: the test spawns its own test executable as a helper child (`--exact
// run_cmd_children_receive_closed_stdin --nocapture` plus a helper-mode env
// var) with a pipe carrying exactly one sentinel byte on its stdin (write end
// closed, so an inherited reader sees the byte then EOF); the helper branch
// never reads its own stdin and runs both a `run_cmd` child and a
// `run_cmd_bounded` child that drain stdin to EOF and report the byte count.
// Each child must see zero bytes (Stdio::null()), not the inherited sentinel,
// and the helper must exit successfully.
// Regression: with the transport stdin inherited, a child could consume
// protocol bytes and destabilize or close the MCP session; before the fix the
// children here read the sentinel byte and report `stdin_bytes=1`, failing
// the assertions. The helper-child design keeps the parent cargo test
// process's stdin untouched, so parallel tests cannot race on fd 0.
// Requirement: (TRANS-004) | specs/transport/spec.md#requirement-trans-004-no-shell-command-execution
// Subprocesses must not consume transport stdin.
// Scenario: (TRANS-004-d) | specs/transport/spec.md#scenario-children-that-do-not-require-input-receive-closed-stdin
// Both runner variants give their children EOF rather than the helper sentinel.
// Proves: external children receive closed stdin even when their parent has readable protocol-like input.
// Flow: spawn a helper with one sentinel byte on stdin, invoke both production runner variants in the helper, assert both external probes read zero bytes, and await helper completion.
#[tokio::test]
async fn run_cmd_children_receive_closed_stdin() {
    if std::env::var_os(HELPER_ENV).is_some() {
        // Helper branch: run the probes and let the child test executable
        // exit normally; the parent asserts on the printed marker lines.
        run_probe().await;
        return;
    }

    let mut helper = Command::new(std::env::current_exe().expect("locate this test executable"))
        .arg("--exact")
        .arg(TEST_NAME)
        .arg("--nocapture")
        .env(HELPER_ENV, "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn helper test executable");
    let mut helper_stdin = helper.stdin.take().expect("helper stdin must be piped");
    helper_stdin
        .write_all(b"X")
        .await
        .expect("write the sentinel byte");
    drop(helper_stdin);

    let output = tokio::time::timeout(PROBE_TIMEOUT, helper.wait_with_output())
        .await
        .expect("the helper must finish promptly")
        .expect("the helper must run");
    assert!(
        output.status.success(),
        "the helper test executable must exit successfully; stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);

    // run_cmd child: must see closed stdin with zero readable bytes.
    let run_cmd_line = stdout
        .lines()
        .find(|line| line.starts_with("RUN_CMD "))
        .expect("the helper must print a RUN_CMD result");
    let v: Value =
        serde_json::from_str(&run_cmd_line["RUN_CMD ".len()..]).expect("valid JSON from run_cmd");
    assert_eq!(
        v["exit_code"], 0,
        "run_cmd child must see immediate EOF, not a blocked inherited stdin: {run_cmd_line}"
    );
    assert_eq!(
        v["output"].as_array().unwrap(),
        &[Value::String("stdin_bytes=0\n".into())],
        "run_cmd child stdin must be closed with zero readable bytes: {run_cmd_line}"
    );

    // run_cmd_bounded child: same closed-stdin contract.
    let bounded_line = stdout
        .lines()
        .find(|line| line.starts_with("BOUNDED "))
        .expect("the helper must print a BOUNDED result");
    let (success, stdout_json) = bounded_line["BOUNDED ".len()..]
        .split_once(" stdout=")
        .expect("BOUNDED result must carry success and stdout fields");
    assert_eq!(
        success, "success=true",
        "run_cmd_bounded child must succeed: {bounded_line}"
    );
    let bounded_stdout: String =
        serde_json::from_str(stdout_json).expect("BOUNDED stdout must be a JSON string");
    assert_eq!(
        bounded_stdout, "stdin_bytes=0\n",
        "run_cmd_bounded child stdin must be closed with zero readable bytes: {bounded_line}"
    );
}
