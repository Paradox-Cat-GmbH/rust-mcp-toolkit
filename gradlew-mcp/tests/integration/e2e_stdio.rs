//! Black-box E2E coverage for the real gradlew-mcp stdio boundary.
#![expect(
    clippy::too_many_lines,
    reason = "consolidated end-to-end scenarios are long by design"
)]

use cmd_mcp::CmdResult;
use serde_json::json;
use std::path::Path;
use std::time::Duration;
use tempfile::TempDir;
use test_support::{git::LinkedWorktree, mcp, process};

const E2E_TIMEOUT: Duration = Duration::from_secs(30);
const CLEANUP_TIMEOUT: Duration = Duration::from_secs(5);

async fn call_gradlew(
    client: &mcp::Client,
    command: &str,
    args: Option<&[&str]>,
    cwd: Option<&Path>,
) -> CmdResult {
    let mut payload = json!({"command": command, "args": args.map(|v| v.to_vec())});
    if let Some(cwd) = cwd {
        payload["cwd"] = json!(cwd.to_string_lossy());
    }
    mcp::call_cmd(client, "gradlew_command", payload, E2E_TIMEOUT).await
}

fn assert_error_only(result: &CmdResult, expected: &str) {
    assert!(!result.is_success());
    assert_eq!(result.error.as_deref(), Some(expected));
    assert_eq!(result.exit_code, None);
    assert_eq!(result.status, None);
    assert!(result.output.is_empty() && result.stderr.is_empty());
}

fn recording_wrapper(label: &str) -> String {
    format!(
        "#!/bin/sh\n{{\n  printf 'wrapper={label}\\n'\n  printf 'cwd=%s\\n' \"$(pwd -P)\"\n  printf 'argc=%s\\n' \"$#\"\n  for arg in \"$@\"; do printf 'arg=%s\\n' \"$arg\"; done\n}} > \"$FAKE_GRADLEW_RECORD\"\nprintf 'fake-gradlew-output: {label}\\n'\n"
    )
}

// Requirement: (GRADLEW-001) | specs/gradlew/spec.md#requirement-gradlew-001-wrapper-invocation-with-forced-default-safety-flags
// prepends the wrapper safety defaults
// Scenario: (GRADLEW-001-a) | specs/gradlew/spec.md#scenario-default-invocation-forces-all-safety-flags
// prepends the wrapper safety defaults
// Scenario: (GRADLEW-001-c) | specs/gradlew/spec.md#scenario-request-cwd-selects-the-wrapper
// Selects the wrapper in a real linked checkout using absolute and relative request paths.
// Requirement: (GRADLEW-002) | specs/gradlew/spec.md#requirement-gradlew-002-blocked-gradlew-tasks
// rejects the blocked task before spawn
// Scenario: (GRADLEW-002-a) | specs/gradlew/spec.md#scenario-blocked-task-returns-an-error-without-spawning
// rejects clean with an error-only result before spawning
// Scenario: (GRADLEW-002-b) | specs/gradlew/spec.md#scenario-each-blocked-task-has-its-own-message
// rejects publish, publishToMavenLocal, and shell with their exact messages
// Scenario: (GRADLEW-002-c) | specs/gradlew/spec.md#scenario-unlisted-tasks-are-not-blocked-by-the-task-check
// permits an unlisted safe task
// Requirement: (TRANS-004) | specs/transport/spec.md#requirement-trans-004-no-shell-command-execution
// forwards wrapper arguments literally
// Scenario: (TRANS-004-a) | specs/transport/spec.md#scenario-gradlew-arguments-preserve-literal-values
// forwards wrapper arguments literally
// Requirement: (TRANS-001) | specs/transport/spec.md#requirement-trans-001-stdio-default-transport
// The production server communicates through stdio.
// Scenario: (TRANS-001-a) | specs/transport/spec.md#scenario-a-server-started-without-bind-serves-over-stdio
// The client starts the server without an HTTP bind.
// Proves: requests without cwd run the server-root wrapper, absolute and relative linked-checkout cwd values run the distinct linked wrapper, safety flags and literal arguments are preserved without creating the shell-injection sentinel, clean returns only its exact error without spawning, the other blocked tasks have distinct exact errors without spawning, invalid cwd returns an Invalid cwd error without fallback, and build remains allowed
// Flow: create a local Git repository with a deterministic commit and registered linked checkout, install distinct recording server-root and linked-checkout wrappers, launch the production binary over stdio, call gradlew_command without cwd and assert the server-root identity, cwd, exact argv, output, and absent injection sentinel; call with absolute and relative linked-worktree cwd values and assert the linked-wrapper identity, canonical cwd, exact argv, and output; attempt clean, publish, publishToMavenLocal, and shell and assert each exact error-only response plus an unchanged wrapper record; then try a nonexistent cwd, assert no fallback, and close the client
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_gradlew_mcp_forwards_safe_arguments_and_blocks_clean() {
    let workspace = TempDir::new().unwrap();
    let workspace_root = std::fs::canonicalize(workspace.path()).unwrap();
    let linked = LinkedWorktree::create_at(
        &workspace.path().join("main-checkout"),
        &workspace.path().join("linked-checkout"),
    );
    let project = linked.linked_checkout().to_path_buf();
    let fake_bin = workspace.path().join("bin");
    std::fs::create_dir(&fake_bin).unwrap();
    assert!(linked.main_checkout().join(".git").is_dir() && project.join(".git").is_file());
    let record_path = workspace.path().join("gradlew-record.txt");

    process::write_executable_script(
        &workspace.path().join("gradlew"),
        recording_wrapper("server-root"),
    );
    process::write_executable_script(
        &project.join("gradlew"),
        recording_wrapper("linked-checkout"),
    );

    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_gradlew-mcp"));
    command
        .args(["--timeout-seconds", "10"])
        .env(
            "PATH",
            process::prepend_path(&fake_bin, std::env::var_os("PATH")),
        )
        .env("FAKE_GRADLEW_RECORD", &record_path)
        .current_dir(&workspace_root);
    let mut client = mcp::spawn_stdio(command).await.unwrap();

    let literal = "literal;$(touch should-not-exist)";
    let success = call_gradlew(
        &client,
        "build",
        Some(&["--info", "value with spaces", literal]),
        None,
    )
    .await;
    assert!(success.is_success(), "{success:?}");
    assert_eq!(success.output, vec!["fake-gradlew-output: server-root\n"]);
    let recorded: Vec<String> = std::fs::read_to_string(&record_path)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(
        recorded,
        vec![
            "wrapper=server-root".to_owned(),
            format!("cwd={}", workspace_root.display()),
            "argc=7".to_owned(),
            "arg=--no-daemon".to_owned(),
            "arg=--offline".to_owned(),
            "arg=--no-build-cache".to_owned(),
            "arg=build".to_owned(),
            "arg=--info".to_owned(),
            "arg=value with spaces".to_owned(),
            format!("arg={literal}"),
        ]
    );
    assert!(!workspace_root.join("should-not-exist").exists());

    for (cwd, flag) in [
        (project.as_path(), "--request-cwd"),
        (Path::new("linked-checkout"), "--request-relative-cwd"),
    ] {
        let res = call_gradlew(&client, "build", Some(&[flag]), Some(cwd)).await;
        assert!(res.is_success(), "{res:?}");
        assert_eq!(res.output, vec!["fake-gradlew-output: linked-checkout\n"]);
        let rec: Vec<String> = std::fs::read_to_string(&record_path)
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect();
        assert_eq!(
            rec,
            vec![
                "wrapper=linked-checkout".to_owned(),
                format!("cwd={}", project.display()),
                "argc=5".to_owned(),
                "arg=--no-daemon".to_owned(),
                "arg=--offline".to_owned(),
                "arg=--no-build-cache".to_owned(),
                "arg=build".to_owned(),
                format!("arg={flag}"),
            ]
        );
    }
    let record_before_blocked = std::fs::read_to_string(&record_path).unwrap();

    for (task, expected) in [
        (
            "clean",
            "Blocked dangerous gradlew clean (deletes build outputs)",
        ),
        (
            "publish",
            "Blocked dangerous gradlew publish (deploys artifacts to repositories)",
        ),
        (
            "publishToMavenLocal",
            "Blocked dangerous gradlew publishToMavenLocal",
        ),
        (
            "shell",
            "Blocked dangerous gradlew shell (interactive code execution REPL)",
        ),
    ] {
        let blocked = call_gradlew(&client, task, None, Some(&project)).await;
        assert_error_only(&blocked, expected);
        assert_eq!(
            std::fs::read_to_string(&record_path).unwrap(),
            record_before_blocked
        );
    }

    let missing_cwd = workspace.path().join("missing-project");
    let invalid = call_gradlew(&client, "build", None, Some(&missing_cwd)).await;
    assert!(!invalid.is_success());
    assert!(
        invalid
            .error
            .as_deref()
            .is_some_and(|e| e.starts_with(&format!("Invalid cwd {}:", missing_cwd.display())))
    );
    assert_eq!(
        std::fs::read_to_string(&record_path).unwrap(),
        record_before_blocked
    );

    tokio::time::timeout(CLEANUP_TIMEOUT, client.close())
        .await
        .unwrap()
        .unwrap();
}

// Requirement: (GRADLEW-001) | specs/gradlew/spec.md#requirement-gradlew-001-wrapper-invocation-with-forced-default-safety-flags
// startup overrides disable the corresponding forced flags
// Scenario: (GRADLEW-001-b) | specs/gradlew/spec.md#scenario-startup-flags-disable-the-corresponding-forced-flags
// all three overrides are absent from every recorded invocation
// Requirement: (TRANS-001) | specs/transport/spec.md#requirement-trans-001-stdio-default-transport
// exercises the default stdio boundary
// Scenario: (TRANS-001-a) | specs/transport/spec.md#scenario-a-server-started-without-bind-serves-over-stdio
// the production Gradle server handles requests over stdio
// Proves: starting the production server with --daemon, --online, and --build-cache omits all three default safety flags from each wrapper invocation
// Flow: create a temporary project with a recording gradlew fixture, launch the production Gradle binary over stdio with all three startup overrides, call build and tasks, assert each exact argv contains only its task, and close the client
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_gradlew_mcp_omits_startup_disabled_safety_flags() {
    let workspace = TempDir::new().unwrap();
    let workspace_root = std::fs::canonicalize(workspace.path()).unwrap();
    let record_path = workspace.path().join("gradlew-record.txt");
    process::write_executable_script(
        &workspace.path().join("gradlew"),
        "#!/bin/sh\n{\n  printf 'argc=%s\\n' \"$#\"\n  for arg in \"$@\"; do printf 'arg=%s\\n' \"$arg\"; done\n} > \"$FAKE_GRADLEW_RECORD\"\nprintf 'fake-gradlew-output\\n'\n",
    );
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_gradlew-mcp"));
    command
        .args([
            "--daemon",
            "--online",
            "--build-cache",
            "--timeout-seconds",
            "10",
        ])
        .current_dir(&workspace_root)
        .env("FAKE_GRADLEW_RECORD", &record_path);
    let mut client = mcp::spawn_stdio(command).await.unwrap();

    for task in ["build", "tasks"] {
        let result = call_gradlew(&client, task, None, None).await;
        assert!(result.is_success(), "{result:?}");
        assert_eq!(
            std::fs::read_to_string(&record_path).unwrap(),
            format!("argc=1\narg={task}\n")
        );
    }
    tokio::time::timeout(CLEANUP_TIMEOUT, client.close())
        .await
        .unwrap()
        .unwrap();
}

// Requirement: (GRADLEW-001) | specs/gradlew/spec.md#requirement-gradlew-001-wrapper-invocation-with-forced-default-safety-flags
// timeout kills and reaps a long-running wrapper child
// Scenario: (GRADLEW-001-d) | specs/gradlew/spec.md#scenario-long-running-tasks-hit-the-configured-deadline
// reports the configured deadline after the direct child has disappeared
// Requirement: (CMD-008) | specs/cmd/spec.md#requirement-cmd-008-timeout-kill-and-reap
// reports timeout and reaps the direct child
// Scenario: (CMD-008-a) | specs/cmd/spec.md#scenario-deadline-expiry-reports-the-configured-timeout
// returns timed_out with the configured deadline after killing and reaping the child
// Requirement: (TRANS-001) | specs/transport/spec.md#requirement-trans-001-stdio-default-transport
// exercises the default stdio boundary
// Scenario: (TRANS-001-a) | specs/transport/spec.md#scenario-a-server-started-without-bind-serves-over-stdio
// the production Gradle server handles the timeout request over stdio
// Proves: a long-running direct Gradle-wrapper child is terminated and reaped at the configured one-second deadline before the production MCP result is returned
// Flow: install a wrapper fixture that records its PID and execs sleep, launch the real Gradle server over stdio with a one-second timeout, call build, assert timed_out and the exact timeout diagnostic, verify the recorded PID no longer exists, and close the client
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_gradlew_mcp_kills_and_reaps_timed_out_child() {
    let workspace = TempDir::new().unwrap();
    let workspace_root = std::fs::canonicalize(workspace.path()).unwrap();
    let pid_marker = workspace.path().join("wrapper-pid.txt");
    process::write_executable_script(
        &workspace.path().join("gradlew"),
        "#!/bin/sh\nprintf '%s\\n' \"$$\" > \"$FAKE_GRADLEW_PID_FILE\"\nexec /bin/sleep 30\n",
    );
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_gradlew-mcp"));
    command
        .args(["--timeout-seconds", "1"])
        .current_dir(&workspace_root)
        .env("FAKE_GRADLEW_PID_FILE", &pid_marker);
    let mut client = mcp::spawn_stdio(command).await.unwrap();

    let result = call_gradlew(&client, "build", None, None).await;
    assert!(
        !result.is_success()
            && result.status.as_deref() == Some("timed_out")
            && result.exit_code.is_none()
    );
    assert!(
        result
            .error
            .as_deref()
            .is_some_and(|e| e.contains("timed out after 1 seconds"))
    );
    let pid: u32 = std::fs::read_to_string(&pid_marker)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let alive = tokio::process::Command::new("/bin/kill")
        .args(["-0", &pid.to_string()])
        .output()
        .await
        .unwrap();
    assert!(
        !alive.status.success(),
        "timed-out direct child {pid} must be reaped"
    );
    tokio::time::timeout(CLEANUP_TIMEOUT, client.close())
        .await
        .unwrap()
        .unwrap();
}
