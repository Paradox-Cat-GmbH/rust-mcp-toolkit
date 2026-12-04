//! Black-box E2E coverage for the real gradlew-mcp stdio boundary.
//!
//! A fake POSIX `gradlew` on the child `PATH` avoids a Gradle installation and
//! external side effects. `#![cfg(unix)]` keeps this test Unix-only.
#![expect(
    clippy::too_many_lines,
    reason = "consolidated end-to-end scenarios are long by design"
)]
#![cfg(unix)]

use std::future::Future;
use std::path::Path;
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

const E2E_TIMEOUT: Duration = Duration::from_secs(30);
const CLEANUP_TIMEOUT: Duration = Duration::from_secs(5);
const SERVER_TIMEOUT_SECONDS: u64 = 10;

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

fn install_executable(path: &Path, script: &str) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    std::fs::write(path, script)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
}

fn path_with_fake(fake_bin: &Path) -> String {
    format!(
        "{}:{}",
        fake_bin.display(),
        std::env::var("PATH").unwrap_or_default()
    )
}

async fn call_gradlew_command(
    client: &RunningService<RoleClient, TestClient>,
    command: &str,
    args: Option<&[&str]>,
    cwd: Option<&Path>,
) -> Result<CmdResult, Box<dyn std::error::Error>> {
    let mut arguments = serde_json::json!({
        "command": command,
        "args": args.map(|values| values.to_vec()),
    })
    .as_object()
    .expect("gradlew command arguments should be a JSON object")
    .clone();
    if let Some(cwd) = cwd {
        arguments.insert("cwd".to_string(), serde_json::json!(cwd.to_string_lossy()));
    }
    let request = CallToolRequestParams::new("gradlew_command").with_arguments(arguments);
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

fn assert_error_only(result: &CmdResult, expected: &str) {
    assert!(!result.is_success());
    assert_eq!(result.error.as_deref(), Some(expected));
    assert_eq!(result.exit_code, None);
    assert_eq!(result.status, None);
    assert!(result.output.is_empty());
    assert!(result.stderr.is_empty());
}

async fn assert_process_reaped(pid: u32) -> Result<(), Box<dyn std::error::Error>> {
    let output = tokio::process::Command::new("/bin/kill")
        .arg("-0")
        .arg(pid.to_string())
        .output()
        .await?;
    assert!(
        !output.status.success(),
        "timed-out direct child {pid} must be killed and reaped"
    );
    Ok(())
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
    let workspace = TempDir::new().expect("create temporary gradlew workspace");
    let workspace_root =
        std::fs::canonicalize(workspace.path()).expect("canonicalize gradlew workspace");
    let main_checkout = workspace.path().join("main-checkout");
    let linked_checkout = workspace.path().join("linked-checkout");
    let linked = LinkedWorktree::create_at(&main_checkout, &linked_checkout);
    let project = linked.linked_checkout().to_path_buf();
    let fake_bin = workspace.path().join("bin");
    std::fs::create_dir(&fake_bin).expect("create fake executable directory");
    assert!(linked.main_checkout().join(".git").is_dir());
    assert!(project.join(".git").is_file());
    let record_path = workspace.path().join("gradlew-record.txt");

    let server_wrapper_script = "#!/bin/sh\n\
{
  printf 'wrapper=server-root\\n'
  printf 'cwd=%s\\n' \"$(pwd -P)\"
  printf 'argc=%s\\n' \"$#\"
  for arg in \"$@\"; do
    printf 'arg=%s\\n' \"$arg\"
  done
} > \"$FAKE_GRADLEW_RECORD\"
printf 'fake-gradlew-output: server-root\\n'
";
    let linked_wrapper_script = "#!/bin/sh\n\
{
  printf 'wrapper=linked-checkout\\n'
  printf 'cwd=%s\\n' \"$(pwd -P)\"
  printf 'argc=%s\\n' \"$#\"
  for arg in \"$@\"; do
    printf 'arg=%s\\n' \"$arg\"
  done
} > \"$FAKE_GRADLEW_RECORD\"
printf 'fake-gradlew-output: linked-checkout\\n'
";
    install_executable(&workspace.path().join("gradlew"), server_wrapper_script)
        .expect("install server-root fake gradlew");
    install_executable(&project.join("gradlew"), linked_wrapper_script)
        .expect("install request-cwd fake gradlew");

    let path_with_fake = path_with_fake(&fake_bin);
    let server_command =
        tokio::process::Command::new(env!("CARGO_BIN_EXE_gradlew-mcp")).configure(|command| {
            command
                .arg("--timeout-seconds")
                .arg(SERVER_TIMEOUT_SECONDS.to_string())
                .env("PATH", &path_with_fake)
                .env("FAKE_GRADLEW_RECORD", &record_path)
                .current_dir(&workspace_root);
        });
    let transport = TokioChildProcess::new(server_command).expect("start gradlew-mcp child");
    let mut client = TestClient
        .serve(transport)
        .await
        .expect("connect to gradlew-mcp stdio server");

    let literal = "literal;$(touch should-not-exist)";
    let success = call_gradlew_command(
        &client,
        "build",
        Some(&["--info", "value with spaces", literal]),
        None,
    )
    .await
    .expect("call gradlew_command with the fake wrapper");
    assert!(
        success.is_success(),
        "fake wrapper call failed: {success:?}"
    );
    assert_eq!(success.output, vec!["fake-gradlew-output: server-root\n"]);

    let record = std::fs::read_to_string(&record_path).expect("fake wrapper must record argv");
    let recorded: Vec<String> = record.lines().map(str::to_owned).collect();
    assert_eq!(
        recorded,
        vec![
            "wrapper=server-root".to_string(),
            format!("cwd={}", workspace_root.display()),
            "argc=7".to_string(),
            "arg=--no-daemon".to_string(),
            "arg=--offline".to_string(),
            "arg=--no-build-cache".to_string(),
            "arg=build".to_string(),
            "arg=--info".to_string(),
            "arg=value with spaces".to_string(),
            format!("arg={literal}"),
        ],
        "the wrapper must receive forced flags, task, and literal request args"
    );
    assert!(
        !workspace_root.join("should-not-exist").exists(),
        "literal shell metacharacters must not create the injection sentinel"
    );
    let request_cwd_success =
        call_gradlew_command(&client, "build", Some(&["--request-cwd"]), Some(&project))
            .await
            .expect("call gradlew_command with request cwd");
    assert!(
        request_cwd_success.is_success(),
        "request-cwd wrapper call failed: {request_cwd_success:?}"
    );
    assert_eq!(
        request_cwd_success.output,
        vec!["fake-gradlew-output: linked-checkout\n"]
    );
    let request_cwd_record =
        std::fs::read_to_string(&record_path).expect("request-cwd wrapper must record argv");
    let request_cwd_recorded: Vec<String> = request_cwd_record.lines().map(str::to_owned).collect();
    assert_eq!(
        request_cwd_recorded,
        vec![
            "wrapper=linked-checkout".to_string(),
            format!("cwd={}", project.display()),
            "argc=5".to_string(),
            "arg=--no-daemon".to_string(),
            "arg=--offline".to_string(),
            "arg=--no-build-cache".to_string(),
            "arg=build".to_string(),
            "arg=--request-cwd".to_string(),
        ],
        "request cwd must select the linked wrapper with forced flags and literal args"
    );
    let relative_project = Path::new("linked-checkout");
    let request_relative_cwd_success = call_gradlew_command(
        &client,
        "build",
        Some(&["--request-relative-cwd"]),
        Some(relative_project),
    )
    .await
    .expect("call gradlew_command with relative request cwd");
    assert!(
        request_relative_cwd_success.is_success(),
        "relative request-cwd wrapper call failed: {request_relative_cwd_success:?}"
    );
    assert_eq!(
        request_relative_cwd_success.output,
        vec!["fake-gradlew-output: linked-checkout\n"]
    );
    let relative_cwd_record = std::fs::read_to_string(&record_path)
        .expect("relative request-cwd wrapper must record argv");
    let relative_cwd_recorded: Vec<String> =
        relative_cwd_record.lines().map(str::to_owned).collect();
    assert_eq!(
        relative_cwd_recorded,
        vec![
            "wrapper=linked-checkout".to_string(),
            format!("cwd={}", project.display()),
            "argc=5".to_string(),
            "arg=--no-daemon".to_string(),
            "arg=--offline".to_string(),
            "arg=--no-build-cache".to_string(),
            "arg=build".to_string(),
            "arg=--request-relative-cwd".to_string(),
        ],
        "relative request cwd must select the linked wrapper with forced flags and literal args"
    );
    let record_before_blocked = relative_cwd_record;

    let blocked = call_gradlew_command(&client, "clean", None, Some(&project))
        .await
        .expect("call blocked gradlew task");
    assert!(!blocked.is_success(), "clean must be blocked: {blocked:?}");
    assert_eq!(
        blocked.error.as_deref(),
        Some("Blocked dangerous gradlew clean (deletes build outputs)")
    );
    assert_error_only(
        &blocked,
        "Blocked dangerous gradlew clean (deletes build outputs)",
    );
    assert_eq!(
        std::fs::read_to_string(&record_path).expect("read fake wrapper record"),
        record_before_blocked,
        "blocked clean must not invoke the wrapper"
    );

    for (task, expected_error) in [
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
        let blocked = call_gradlew_command(&client, task, None, Some(&project))
            .await
            .unwrap_or_else(|error| panic!("call blocked gradlew task {task}: {error}"));
        assert_error_only(&blocked, expected_error);
        assert_eq!(
            std::fs::read_to_string(&record_path).expect("read wrapper record after blocked task"),
            record_before_blocked,
            "blocked {task} must not invoke the wrapper"
        );
    }

    let missing_cwd = workspace.path().join("missing-project");
    let invalid = call_gradlew_command(&client, "build", None, Some(&missing_cwd))
        .await
        .expect("call gradlew_command with invalid cwd");
    assert!(!invalid.is_success(), "invalid cwd must fail: {invalid:?}");
    let invalid_cwd_error_prefix = format!("Invalid cwd {}:", missing_cwd.display());
    assert!(
        invalid
            .error
            .as_deref()
            .is_some_and(|error| error.starts_with(&invalid_cwd_error_prefix)),
        "invalid cwd must return an Invalid cwd validation error: {invalid:?}"
    );
    assert_eq!(
        std::fs::read_to_string(&record_path).expect("read wrapper record after invalid cwd"),
        record_before_blocked,
        "invalid cwd must not fall back to the server-root wrapper"
    );

    tokio::time::timeout(CLEANUP_TIMEOUT, client.close())
        .await
        .expect("timed out closing gradlew-mcp client")
        .expect("gradlew-mcp client close failed");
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
    let workspace = TempDir::new().expect("create temporary gradlew workspace");
    let workspace_root =
        std::fs::canonicalize(workspace.path()).expect("canonicalize gradlew workspace");
    let record_path = workspace.path().join("gradlew-record.txt");
    let wrapper_script = "#!/bin/sh\n\
{
  printf 'argc=%s\\n' \"$#\"
  for arg in \"$@\"; do printf 'arg=%s\\n' \"$arg\"; done
} > \"$FAKE_GRADLEW_RECORD\"
printf 'fake-gradlew-output\\n'
";
    install_executable(&workspace.path().join("gradlew"), wrapper_script)
        .expect("install fake gradlew wrapper");

    let server_command =
        tokio::process::Command::new(env!("CARGO_BIN_EXE_gradlew-mcp")).configure(|command| {
            command
                .arg("--daemon")
                .arg("--online")
                .arg("--build-cache")
                .arg("--timeout-seconds")
                .arg(SERVER_TIMEOUT_SECONDS.to_string())
                .current_dir(&workspace_root)
                .env("FAKE_GRADLEW_RECORD", &record_path);
        });
    let transport = TokioChildProcess::new(server_command).expect("start gradlew-mcp child");
    let mut client = TestClient
        .serve(transport)
        .await
        .expect("connect to gradlew-mcp stdio server");

    for task in ["build", "tasks"] {
        let result = call_gradlew_command(&client, task, None, None)
            .await
            .unwrap_or_else(|error| panic!("call gradlew_command for {task}: {error}"));
        assert!(result.is_success(), "wrapper call failed: {result:?}");
        assert_eq!(
            std::fs::read_to_string(&record_path).expect("fake wrapper must record argv"),
            format!("argc=1\narg={task}\n"),
            "startup overrides must omit every corresponding forced flag"
        );
    }

    tokio::time::timeout(CLEANUP_TIMEOUT, client.close())
        .await
        .expect("timed out closing gradlew-mcp client")
        .expect("gradlew-mcp client close failed");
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
    let workspace = TempDir::new().expect("create temporary gradlew workspace");
    let workspace_root =
        std::fs::canonicalize(workspace.path()).expect("canonicalize gradlew workspace");
    let pid_marker = workspace.path().join("wrapper-pid.txt");
    let wrapper_script =
        "#!/bin/sh\nprintf '%s\\n' \"$$\" > \"$FAKE_GRADLEW_PID_FILE\"\nexec /bin/sleep 30\n";
    install_executable(&workspace.path().join("gradlew"), wrapper_script)
        .expect("install sleeping gradlew wrapper");

    let server_command =
        tokio::process::Command::new(env!("CARGO_BIN_EXE_gradlew-mcp")).configure(|command| {
            command
                .arg("--timeout-seconds")
                .arg("1")
                .current_dir(&workspace_root)
                .env("FAKE_GRADLEW_PID_FILE", &pid_marker);
        });
    let transport = TokioChildProcess::new(server_command).expect("start gradlew-mcp child");
    let mut client = TestClient
        .serve(transport)
        .await
        .expect("connect to gradlew-mcp stdio server");

    let result = call_gradlew_command(&client, "build", None, None)
        .await
        .expect("call long-running gradlew wrapper");
    assert!(
        !result.is_success(),
        "long-running task must time out: {result:?}"
    );
    assert_eq!(result.status.as_deref(), Some("timed_out"));
    assert_eq!(result.exit_code, None);
    assert!(
        result
            .error
            .as_deref()
            .is_some_and(|error| { error.contains("timed out after 1 seconds") })
    );
    let pid = std::fs::read_to_string(&pid_marker)
        .expect("wrapper must record its PID before exec")
        .trim()
        .parse::<u32>()
        .expect("wrapper PID must be numeric");
    assert_process_reaped(pid)
        .await
        .expect("timed-out direct child must be reaped");

    tokio::time::timeout(CLEANUP_TIMEOUT, client.close())
        .await
        .expect("timed out closing gradlew-mcp client")
        .expect("gradlew-mcp client close failed");
}
