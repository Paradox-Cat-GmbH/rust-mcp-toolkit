//! Fast end-to-end coverage for the real rm-mcp binary under the
//! request-time model (rm-mcp/README.md "Security model" and "Request
//! repository authorization" sections): the server may start in any
//! directory, and each `remove_path` request names its own removal root via
//! the optional `cwd` field (canonicalized; missing, the process working
//! directory). Optional repeatable `--allow-repo` values are parsed at
//! startup but the repository-identity gate runs PER REQUEST against that
//! request's root (the primary checkout whose pinned config origin matches an
//! allowed identity); without `--allow-repo` the legacy sandbox mode applies
//! to any request root with no git subprocess requirement. Also covers
//! request-schema strictness (the `cwd` field is accepted; other unknown
//! fields are rejected) and git subprocess environment sanitization
//! (inherited `GIT_*` overrides, global config, and repository-local
//! `include`/`includeIf` expansion cannot influence the per-request gate),
//! all through the production binary. The suite is Unix-only because rm-mcp
//! fails closed elsewhere.
#![expect(
    clippy::too_many_lines,
    reason = "consolidated end-to-end scenarios are long by design"
)]
#![cfg(unix)]
#[path = "../../cmd-mcp/tests/support/structured_response.rs"]
mod structured_response;

use std::future::Future;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rmcp::handler::client::ClientHandler;
use rmcp::model::{
    CallToolRequest, CallToolRequestParams, CallToolResult, ClientRequest,
    ProgressNotificationParam, ServerResult,
};
use rmcp::service::{NotificationContext, RequestHandle, RoleClient, RunningService, ServiceExt};
use rmcp::transport::{ConfigureCommandExt, TokioChildProcess};
use tempfile::TempDir;
use tokio::sync::mpsc;

const E2E_TIMEOUT: Duration = Duration::from_secs(30);
const CLEANUP_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone)]
struct RecordingClient {
    progress_tx: mpsc::UnboundedSender<ProgressNotificationParam>,
}

impl ClientHandler for RecordingClient {
    fn on_progress(
        &self,
        params: ProgressNotificationParam,
        _context: NotificationContext<RoleClient>,
    ) -> impl Future<Output = ()> + Send + '_ {
        let _ = self.progress_tx.send(params);
        std::future::ready(())
    }
}

/// Direct git invocation for test setup. Production rm-mcp never runs
/// mutating git commands; this harness initializes repositories and linked
/// worktrees before exercising the MCP server.
async fn run_git(repo: &Path, args: &[&str]) -> Result<(), Box<dyn std::error::Error>> {
    let output = tokio::process::Command::new("git")
        .args(args)
        .current_dir(repo)
        .output()
        .await?;
    if output.status.success() {
        return Ok(());
    }

    Err(format!(
        "git {args:?} failed with {}\nstdout: {}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    )
    .into())
}

async fn init_repository(repo: &Path) -> Result<(), Box<dyn std::error::Error>> {
    init_repository_opt_origin(repo, true).await
}

async fn init_repository_without_origin(repo: &Path) -> Result<(), Box<dyn std::error::Error>> {
    init_repository_opt_origin(repo, false).await
}

async fn init_repository_opt_origin(
    repo: &Path,
    add_origin: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    run_git(repo, &["init"]).await?;
    run_git(repo, &["config", "--local", "user.name", "rm-mcp e2e test"]).await?;
    run_git(
        repo,
        &["config", "--local", "user.email", "rm-mcp@example.invalid"],
    )
    .await?;
    std::fs::write(repo.join("value.txt"), "v1\n")?;
    run_git(repo, &["add", "--", "value.txt"]).await?;
    run_git(repo, &["commit", "-m", "v1"]).await?;
    if add_origin {
        run_git(
            repo,
            &[
                "remote",
                "add",
                "origin",
                "https://github.com/example/rm-mcp-repo.git",
            ],
        )
        .await?;
    }
    Ok(())
}

fn write_repository_config_with_comment_padding(
    config_path: &Path,
    base_config: &[u8],
    total_bytes: usize,
) -> Result<(), Box<dyn std::error::Error>> {
    if !base_config.ends_with(b"\n") || base_config.len() > total_bytes {
        return Err("repository config cannot be padded to the requested size".into());
    }

    let mut config = base_config.to_vec();
    config.resize(total_bytes, b'#');
    std::fs::write(config_path, &config)?;
    assert_eq!(
        std::fs::metadata(config_path)?.len(),
        u64::try_from(total_bytes)?
    );
    Ok(())
}

async fn add_linked_worktree(
    repository: &Path,
    worktree: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    run_git(
        repository,
        &[
            "worktree",
            "add",
            "--detach",
            worktree.to_str().ok_or("worktree path must be UTF-8")?,
        ],
    )
    .await
}

fn linked_worktree_admin_path(worktree: &Path) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let gitfile = std::fs::read_to_string(worktree.join(".git"))?;
    let gitdir = gitfile
        .strip_prefix("gitdir: ")
        .ok_or("linked worktree .git file is malformed")?
        .trim_end_matches('\n');
    let gitdir = Path::new(gitdir);
    Ok(if gitdir.is_absolute() {
        gitdir.to_path_buf()
    } else {
        worktree.join(gitdir)
    })
}

/// Spawns the real rm-mcp binary in a neutral startup directory (never a
/// test repository — the request-time model permits any startup cwd) with a
/// matching `--allow-repo` for the test repositories. Each request then
/// names its own removal root via the `cwd` field.
async fn spawn_rm_mcp_server(
    startup_dir: &Path,
) -> Result<RunningService<RoleClient, RecordingClient>, Box<dyn std::error::Error>> {
    spawn_rm_mcp_server_with_env(startup_dir, &[]).await
}

/// Spawns the real rm-mcp binary with `--allow-repo` plus extra child-process
/// environment entries. The overrides are applied only to the rm-mcp child
/// (never to the test process), which is how the env-injection regressions
/// stay race-free under parallel test execution.
async fn spawn_rm_mcp_server_with_env(
    startup_dir: &Path,
    env: &[(&str, &str)],
) -> Result<RunningService<RoleClient, RecordingClient>, Box<dyn std::error::Error>> {
    spawn_rm_mcp_server_with_repo_and_env(startup_dir, "example/rm-mcp-repo", env).await
}

async fn spawn_rm_mcp_server_with_repo(
    startup_dir: &Path,
    allow_repo: &str,
) -> Result<RunningService<RoleClient, RecordingClient>, Box<dyn std::error::Error>> {
    spawn_rm_mcp_server_with_repo_and_env(startup_dir, allow_repo, &[]).await
}

async fn spawn_rm_mcp_server_with_repo_and_env(
    startup_dir: &Path,
    allow_repo: &str,
    env: &[(&str, &str)],
) -> Result<RunningService<RoleClient, RecordingClient>, Box<dyn std::error::Error>> {
    let (progress_tx, _progress_rx) = mpsc::unbounded_channel();
    let client_handler = RecordingClient { progress_tx };
    let server_command =
        tokio::process::Command::new(env!("CARGO_BIN_EXE_rm-mcp")).configure(|command| {
            command
                .arg("--allow-repo")
                .arg(allow_repo)
                .arg("--timeout-seconds")
                .arg("30")
                .current_dir(startup_dir);
            for (key, value) in env {
                command.env(key, value);
            }
        });
    let transport = TokioChildProcess::new(server_command)?;
    Ok(client_handler.serve(transport).await?)
}

async fn spawn_legacy_rm_mcp_server_with_protect(
    startup_dir: &Path,
    protected_name: &str,
) -> Result<RunningService<RoleClient, RecordingClient>, Box<dyn std::error::Error>> {
    let (progress_tx, _progress_rx) = mpsc::unbounded_channel();
    let client_handler = RecordingClient { progress_tx };
    let server_command =
        tokio::process::Command::new(env!("CARGO_BIN_EXE_rm-mcp")).configure(|command| {
            command
                .arg("--protect")
                .arg(protected_name)
                .arg("--timeout-seconds")
                .arg("30")
                .current_dir(startup_dir);
        });
    let transport = TokioChildProcess::new(server_command)?;
    Ok(client_handler.serve(transport).await?)
}

async fn send_remove_path(
    client: &RunningService<RoleClient, RecordingClient>,
    cwd: Option<&Path>,
    path: &str,
    recursive: bool,
    dry_run: bool,
    request_id: Option<&str>,
    extra_arguments: &[(&str, serde_json::Value)],
) -> Result<RequestHandle<RoleClient>, Box<dyn std::error::Error>> {
    let mut arguments = serde_json::Map::new();
    arguments.insert("path".to_string(), serde_json::json!(path));
    arguments.insert("recursive".to_string(), serde_json::json!(recursive));
    arguments.insert("dry_run".to_string(), serde_json::json!(dry_run));
    if let Some(cwd) = cwd {
        arguments.insert("cwd".to_string(), serde_json::json!(cwd.to_string_lossy()));
    }
    if let Some(request_id) = request_id {
        arguments.insert("request_id".to_string(), serde_json::json!(request_id));
    }
    for (key, value) in extra_arguments {
        arguments.insert(key.to_string(), value.clone());
    }
    let request = CallToolRequestParams::new("remove_path").with_arguments(arguments);
    Ok(client
        .peer()
        .send_cancellable_request(
            ClientRequest::CallToolRequest(CallToolRequest::new(request)),
            Default::default(),
        )
        .await?)
}

async fn await_remove_path(
    handle: RequestHandle<RoleClient>,
) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
    let (json, _) = await_remove_path_with_native_text(handle).await?;
    Ok(json)
}

async fn await_remove_path_with_native_text(
    handle: RequestHandle<RoleClient>,
) -> Result<(serde_json::Value, String), Box<dyn std::error::Error>> {
    let server_response = tokio::time::timeout(E2E_TIMEOUT, handle.await_response()).await??;
    let tool_result = match server_response {
        ServerResult::CallToolResult(result) => result,
        other => return Err(format!("unexpected MCP response: {other:?}").into()),
    };
    let native_text = tool_result_text(&tool_result);
    assert!(native_text.starts_with("success: "));
    let json = structured_response::decode(&tool_result)?;
    Ok((json, native_text))
}

async fn call_remove_path(
    client: &RunningService<RoleClient, RecordingClient>,
    cwd: Option<&Path>,
    path: &str,
    recursive: bool,
    dry_run: bool,
    request_id: Option<&str>,
) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
    let handle = send_remove_path(client, cwd, path, recursive, dry_run, request_id, &[]).await?;
    await_remove_path(handle).await
}

async fn call_remove_path_with_native_text(
    client: &RunningService<RoleClient, RecordingClient>,
    cwd: Option<&Path>,
    path: &str,
    recursive: bool,
    dry_run: bool,
    request_id: Option<&str>,
) -> Result<(serde_json::Value, String), Box<dyn std::error::Error>> {
    let handle = send_remove_path(client, cwd, path, recursive, dry_run, request_id, &[]).await?;
    await_remove_path_with_native_text(handle).await
}

/// Sends a remove_path request with extra arguments (used to probe that a
/// request field OTHER than `cwd` is rejected) and returns the resulting
/// text: either the tool result content or the request-level error message
/// when parameter deserialization fails at the protocol boundary.
async fn call_remove_path_raw(
    client: &RunningService<RoleClient, RecordingClient>,
    extra_arguments: &[(&str, serde_json::Value)],
) -> Result<String, Box<dyn std::error::Error>> {
    let handle =
        send_remove_path(client, None, "x.txt", false, true, None, extra_arguments).await?;
    match tokio::time::timeout(E2E_TIMEOUT, handle.await_response()).await {
        Ok(Ok(ServerResult::CallToolResult(result))) => Ok(tool_result_text(&result)),
        Ok(Ok(other)) => Err(format!("unexpected MCP response: {other:?}").into()),
        Ok(Err(error)) => Ok(error.to_string()),
        Err(_) => Err("request field probe did not respond".into()),
    }
}

fn tool_result_text(result: &CallToolResult) -> String {
    result
        .content
        .iter()
        .filter_map(|content| content.as_text().map(|text| text.text.clone()))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Asserts a per-request gate failure: the tool result is `success: false`
/// and its `error` contains the expected fragment.
async fn assert_request_gate_fails(
    json: &serde_json::Value,
    expected: &str,
    context: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    assert_eq!(
        json["success"],
        serde_json::json!(false),
        "{context}: the request must fail closed, response: {json:?}"
    );
    let error = json["error"].as_str().unwrap_or_default();
    assert!(
        error.contains(expected),
        "{context}: expected {expected:?} in request error: {json:?}"
    );
    Ok(())
}

async fn assert_linked_worktree_request_rejected(
    client: &RunningService<RoleClient, RecordingClient>,
    request_root: &Path,
    expected_error: &str,
    context: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let response =
        call_remove_path(client, Some(request_root), "keep.txt", false, true, None).await?;
    assert_request_gate_fails(&response, expected_error, context).await?;
    assert!(
        request_root.join("keep.txt").exists(),
        "{context}: rejected request must preserve its target"
    );
    Ok(())
}

fn assert_origin_error_redacted(
    response: &serde_json::Value,
    native_text: &str,
    expected_error: &str,
    forbidden_values: &[&str],
    context: &str,
) {
    assert_eq!(response["success"], serde_json::json!(false), "{context}");
    assert_eq!(response["action"], "error", "{context}");
    assert_eq!(response["dry_run"], serde_json::json!(true), "{context}");
    assert_eq!(response["path"], serde_json::Value::Null, "{context}");
    assert_eq!(response["request_id"], serde_json::Value::Null, "{context}");
    assert_eq!(
        response["request_expires_at_unix_ms"],
        serde_json::Value::Null,
        "{context}"
    );
    assert_eq!(
        response["request_expires_in_seconds"],
        serde_json::Value::Null,
        "{context}"
    );

    let error = response["error"]
        .as_str()
        .expect("authorization failure must include a structured error");
    assert!(
        error.contains(expected_error),
        "{context}: wrong error reason"
    );
    for forbidden in forbidden_values {
        assert!(
            !error.contains(forbidden),
            "{context}: structured error exposed configured origin material"
        );
        assert!(
            !native_text.contains(forbidden),
            "{context}: native MCP output exposed configured origin material"
        );
    }
}

// Requirement: (RMMCP-001) | specs/rm-mcp/spec.md#requirement-rmmcp-001-per-request-sandbox-root-from-the-request-cwd
// confines removal to the request root
// Scenario: (RMMCP-001-a) | specs/rm-mcp/spec.md#scenario-the-request-cwd-is-the-only-removal-root
// confines removal to the request root
// Requirement: (RMMCP-005) | specs/rm-mcp/spec.md#requirement-rmmcp-005-explicit-recursion-and-missing-path-behavior
// removes a file without recursion
// Scenario: (RMMCP-005-a) | specs/rm-mcp/spec.md#scenario-non-recursive-removal-unlinks-a-file
// removes a file without recursion
// Scenario: (RMMCP-005-e) | specs/rm-mcp/spec.md#scenario-dry-runs-never-mutate
// A successful dry run leaves the existing target intact.
// Requirement: (RMMCP-009) | specs/rm-mcp/spec.md#requirement-rmmcp-009-allow-repo-request-time-gate
// authorizes the matching checkout
// Scenario: (RMMCP-009-a) | specs/rm-mcp/spec.md#scenario-matching-primary-checkout-authorizes-the-request
// authorizes the matching checkout
// Requirement: (RMMCP-002) | specs/rm-mcp/spec.md#requirement-rmmcp-002-mandatory-two-phase-approvals-with-bounded-issuance
// issues approval metadata without mutation
// Scenario: (RMMCP-002-a) | specs/rm-mcp/spec.md#scenario-successful-dry-run-issues-a-one-time-token
// issues approval metadata without mutation
// Scenario: (RMMCP-002-b) | specs/rm-mcp/spec.md#scenario-matching-execute-consumes-the-token-and-removes-the-target
// consumes approval and removes the file
// Scenario: (RMMCP-002-c) | specs/rm-mcp/spec.md#scenario-token-replay-is-rejected
// Replaying a consumed approval is rejected with fresh-dry-run guidance.
// Requirement: (TRANS-001) | specs/transport/spec.md#requirement-trans-001-stdio-default-transport
// exercises the default stdio boundary
// Scenario: (TRANS-001-a) | specs/transport/spec.md#scenario-a-server-started-without-bind-serves-over-stdio
// exercises the default stdio boundary
// Requirement: (RMMCP-012) | specs/rm-mcp/spec.md#requirement-rmmcp-012-structured-response-envelope
// Readable YAML retains approval, execute and failure response semantics.
// Scenario: (RMMCP-012-a) | specs/rm-mcp/spec.md#scenario-approved-dry-run-returns-the-approval-metadata
// Approval includes the normalized path and expiry metadata.
// Scenario: (RMMCP-012-b) | specs/rm-mcp/spec.md#scenario-execute-success-returns-the-normalized-path
// Execute returns the path with false dry_run and null approval metadata.
// Scenario: (RMMCP-012-c) | specs/rm-mcp/spec.md#scenario-errors-carry-the-structured-shape
// Reusing a consumed approval returns a structured failure.
// Scenario: (RMMCP-012-d) | specs/rm-mcp/spec.md#scenario-readable-removal-responses
// Approval, execute and error envelopes contain indentation and physical newlines.
// Requirement: (CMD-014) | specs/cmd/spec.md#requirement-cmd-014-readable-structured-responses
// Removal success and failures use readable structured fields.
// Scenario: (CMD-014-b) | specs/cmd/spec.md#scenario-structured-tools-return-readable-fields
// Approval, execute and replay errors are readable YAML without a JSON wrapper.
// Requirement: (GITS-002) | specs/git-support/spec.md#requirement-gits-002-allow-list-parsing
// A GitHub shorthand allow-list value authorizes the matching explicit GitHub origin.
// Scenario: (GITS-002-a) | specs/git-support/spec.md#scenario-plain-shorthand-defaults-to-github-com
// The startup value `example/rm-mcp-repo` authorizes its matching GitHub repository.
// Requirement: (GITS-003) | specs/git-support/spec.md#requirement-gits-003-explicit-host-remote-or-origin-parsing
// An explicit HTTPS origin with a `.git` suffix resolves to its host-aware identity.
// Scenario: (GITS-003-a) | specs/git-support/spec.md#scenario-supported-url-forms-parse-to-their-explicit-host
// This test exercises the HTTPS `.git` form only; other supported URL forms are not tested here.
// Requirement: (GITS-004) | specs/git-support/spec.md#requirement-gits-004-single-owner-limitation
// A URL with one owner segment parses as a single-owner repository identity.
// Scenario: (GITS-004-a) | specs/git-support/spec.md#scenario-one-owner-segment-parses
// The matching origin has one owner segment between its host and repository name.
// Proves: the complete readable two-phase response contract for a non-recursive removal is confined to the canonicalized request cwd, and the shorthand allow-list value matches its explicit HTTPS `.git` origin.
// Flow: start rm-mcp with --allow-repo example/rm-mcp-repo in a neutral directory, approve and remove a file using its request cwd, assert readable non-JSON fields and metadata, preserve a sibling file and check replay fails; the repository uses https://github.com/example/rm-mcp-repo.git as its origin; close.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_rm_mcp_removes_contents_in_the_request_directory() {
    tokio::time::timeout(E2E_TIMEOUT, run_request_directory_success_e2e())
        .await
        .expect("request-directory success e2e timed out")
        .expect("request-directory success e2e failed");
}

async fn run_request_directory_success_e2e() -> Result<(), Box<dyn std::error::Error>> {
    let workspace = TempDir::new()?;
    let startup_dir = std::fs::canonicalize(workspace.path())?;

    let first = workspace.path().join("first-repo");
    std::fs::create_dir(&first)?;
    let first = std::fs::canonicalize(&first)?;
    init_repository(&first).await?;

    let second = workspace.path().join("second-repo");
    std::fs::create_dir(&second)?;
    let second = std::fs::canonicalize(&second)?;
    init_repository(&second).await?;

    // A single server process started in the neutral directory serves each
    // request from the directory the request names.
    let mut client = spawn_rm_mcp_server(&startup_dir).await?;
    std::fs::write(first.join("primary-file.txt"), "data")?;
    std::fs::write(second.join("primary-file.txt"), "data")?;

    let dry =
        call_remove_path(&client, Some(&first), "primary-file.txt", false, true, None).await?;
    assert_eq!(
        dry["success"],
        serde_json::json!(true),
        "dry run failed: {dry:?}"
    );
    assert_eq!(dry["action"], serde_json::json!("would_remove"));
    assert_eq!(dry["path"], serde_json::json!("primary-file.txt"));
    assert_eq!(dry["request_expires_in_seconds"], serde_json::json!(300));
    assert!(dry["request_expires_at_unix_ms"].is_u64());
    assert!(first.join("primary-file.txt").exists());
    let request_id = dry["request_id"]
        .as_str()
        .expect("dry run must return a request_id")
        .to_string();
    let executed = call_remove_path(
        &client,
        Some(&first),
        "primary-file.txt",
        false,
        false,
        Some(&request_id),
    )
    .await?;
    assert_eq!(
        executed["success"],
        serde_json::json!(true),
        "execute failed: {executed:?}"
    );
    assert_eq!(executed["action"], serde_json::json!("removed"));
    assert_eq!(executed["path"], serde_json::json!("primary-file.txt"));
    assert_eq!(executed["dry_run"], false);
    for field in [
        "request_id",
        "request_expires_at_unix_ms",
        "request_expires_in_seconds",
    ] {
        assert!(executed[field].is_null());
    }
    assert!(
        !first.join("primary-file.txt").exists(),
        "the request root must be the canonicalized request cwd"
    );
    assert!(
        second.join("primary-file.txt").exists(),
        "the sibling repository must be untouched by a request rooted elsewhere"
    );
    let replay = call_remove_path(
        &client,
        Some(&first),
        "primary-file.txt",
        false,
        false,
        Some(&request_id),
    )
    .await?;
    assert_eq!(replay["success"], serde_json::json!(false));
    assert_eq!(replay["action"], "error");
    assert_eq!(replay["dry_run"], false);
    assert_eq!(
        replay["error"].as_str(),
        Some("missing or expired removal approval; perform a fresh dry run first")
    );

    tokio::time::timeout(CLEANUP_TIMEOUT, client.close())
        .await
        .map_err(|_| "timed out closing rm-mcp client")??;

    Ok(())
}

// Requirement: (RMMCP-009) | specs/rm-mcp/spec.md#requirement-rmmcp-009-allow-repo-request-time-gate
// removes from a non-Git request root
// Scenario: (RMMCP-009-i) | specs/rm-mcp/spec.md#scenario-legacy-mode-removes-from-a-plain-directory
// removes from a non-Git request root
// Proves: legacy-mode removal succeeds from a plain non-Git request root
// Flow: start the real rm-mcp binary in a neutral directory with no --allow-repo and remove a file by naming the plain directory as the request cwd; verify dry-run and execute succeed and file is gone
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_rm_mcp_legacy_mode_requires_no_git() {
    tokio::time::timeout(E2E_TIMEOUT, run_legacy_mode_e2e())
        .await
        .expect("legacy mode e2e timed out")
        .expect("legacy mode e2e failed");
}

async fn run_legacy_mode_e2e() -> Result<(), Box<dyn std::error::Error>> {
    let workspace = TempDir::new()?;
    let startup_dir = std::fs::canonicalize(workspace.path())?;
    let sandbox = workspace.path().join("sandbox");
    std::fs::create_dir(&sandbox)?;
    let sandbox = std::fs::canonicalize(&sandbox)?;

    let (progress_tx, _progress_rx) = mpsc::unbounded_channel();
    let client_handler = RecordingClient { progress_tx };
    let server_command =
        tokio::process::Command::new(env!("CARGO_BIN_EXE_rm-mcp")).configure(|command| {
            command.current_dir(&startup_dir);
        });
    let transport = TokioChildProcess::new(server_command)?;
    let mut client = client_handler.serve(transport).await?;

    std::fs::write(sandbox.join("plain.txt"), "data")?;
    let dry = call_remove_path(&client, Some(&sandbox), "plain.txt", false, true, None).await?;
    assert_eq!(
        dry["success"],
        serde_json::json!(true),
        "legacy dry run failed: {dry:?}"
    );
    let request_id = dry["request_id"]
        .as_str()
        .expect("dry run must return a request_id")
        .to_string();
    let executed = call_remove_path(
        &client,
        Some(&sandbox),
        "plain.txt",
        false,
        false,
        Some(&request_id),
    )
    .await?;
    assert_eq!(
        executed["success"],
        serde_json::json!(true),
        "legacy execute failed: {executed:?}"
    );
    assert!(!sandbox.join("plain.txt").exists());

    tokio::time::timeout(CLEANUP_TIMEOUT, client.close())
        .await
        .map_err(|_| "timed out closing rm-mcp client")??;
    Ok(())
}

// Requirement: (RMMCP-004) | specs/rm-mcp/spec.md#requirement-rmmcp-004-protected-components
// default and configured protected names are ASCII case-insensitive
// Scenario: (RMMCP-004-a) | specs/rm-mcp/spec.md#scenario-direct-protected-paths-are-blocked
// every .git case variant and a configured --protect name is rejected without deletion or approval
// Requirement: (TRANS-001) | specs/transport/spec.md#requirement-trans-001-stdio-default-transport
// exercises the default stdio boundary
// Scenario: (TRANS-001-a) | specs/transport/spec.md#scenario-a-server-started-without-bind-serves-over-stdio
// protected-path checks run through the production rm-mcp stdio tool
// Proves: the production remove_path boundary rejects .git ASCII case variants and a case-variant of a configured --protect name, returns no approval metadata, and leaves each protected entry unchanged
// Flow: start the real rm-mcp binary over stdio in legacy mode with --protect Radio-Cache, create .git case variants and rAdIo-cAcHe in a plain sandbox, issue dry-run requests for each, assert the protected-component error with null approval fields and exact before/after bytes, then close
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_rm_mcp_rejects_case_insensitive_protected_names() {
    let workspace = TempDir::new().expect("create temporary protected-name workspace");
    let startup_dir = std::fs::canonicalize(workspace.path()).expect("canonicalize workspace");
    let sandbox = workspace.path().join("sandbox");
    std::fs::create_dir(&sandbox).expect("create sandbox");
    let sandbox = std::fs::canonicalize(sandbox).expect("canonicalize sandbox");

    let protected_paths = [".git", ".GIT", ".Git", ".gIt", "rAdIo-cAcHe"];
    for path in protected_paths {
        std::fs::write(sandbox.join(path), format!("protected contents for {path}"))
            .expect("create protected entry");
    }

    let mut client = spawn_legacy_rm_mcp_server_with_protect(&startup_dir, "Radio-Cache")
        .await
        .expect("start rm-mcp with a configured protected name");

    for path in protected_paths {
        let entry = sandbox.join(path);
        let before = std::fs::read(&entry).expect("read protected entry before request");
        let response = call_remove_path(&client, Some(&sandbox), path, false, true, None)
            .await
            .unwrap_or_else(|error| panic!("request to protect {path}: {error}"));
        assert_request_gate_fails(&response, "path contains protected component", path)
            .await
            .expect("protected path request must fail closed");
        assert_eq!(response["action"], "error");
        assert_eq!(response["dry_run"], true);
        assert!(response["path"].is_null());
        for field in [
            "request_id",
            "request_expires_at_unix_ms",
            "request_expires_in_seconds",
        ] {
            assert!(
                response[field].is_null(),
                "{path} must not receive approval"
            );
        }
        assert_eq!(
            std::fs::read(&entry).expect("protected entry must survive request"),
            before,
            "protected path {path} must not be deleted or modified"
        );
    }

    tokio::time::timeout(CLEANUP_TIMEOUT, client.close())
        .await
        .expect("timed out closing rm-mcp client")
        .expect("rm-mcp client close failed");
}

/// Runs the real rm-mcp binary to completion (no MCP client) with the given
/// arguments in the given directory plus extra child-process environment.
async fn run_rm_mcp_process(
    cwd: &Path,
    args: &[&str],
    env: &[(&str, &str)],
) -> Result<std::process::Output, Box<dyn std::error::Error>> {
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_rm-mcp"));
    command.args(args).current_dir(cwd);
    for (key, value) in env {
        command.env(key, value);
    }
    Ok(command.output().await?)
}

// Requirement: (RMMCP-009) | specs/rm-mcp/spec.md#requirement-rmmcp-009-allow-repo-request-time-gate
// rejects a mismatched repository identity
// Scenario: (RMMCP-009-c) | specs/rm-mcp/spec.md#scenario-identity-mismatch-fails-the-request-closed
// rejects a mismatched repository identity
// Scenario: (RMMCP-009-d) | specs/rm-mcp/spec.md#scenario-plain-and-repository-subdirectory-request-roots-fail-closed
// rejects non-primary roots
// Requirement: (RMMCP-001) | specs/rm-mcp/spec.md#requirement-rmmcp-001-per-request-sandbox-root-from-the-request-cwd
// rejects an unresolvable request root
// Scenario: (RMMCP-001-d) | specs/rm-mcp/spec.md#scenario-invalid-cwd-is-rejected-before-any-removal
// rejects an unresolvable request root
// Requirement: (CMD-002) | specs/cmd/spec.md#requirement-cmd-002-canonical-cwd-resolution
// An unresolved request cwd is rejected with the shared diagnostic before removal.
// Scenario: (CMD-002-c) | specs/cmd/spec.md#scenario-invalid-cwd-is-rejected-before-execution
// The exact Invalid cwd error is returned and the process-directory target remains untouched.
// Requirement: (GITS-002) | specs/git-support/spec.md#requirement-gits-002-allow-list-parsing
// Malformed allow-list values fail server startup.
// Scenario: (GITS-002-d) | specs/git-support/spec.md#scenario-malformed-values-parse-to-none
// Startup fails and the test checks the `invalid --allow-repo` prefix, not the complete canonical diagnostic.
// Proves: the per-request allow-repo gate fails closed for plain, subdirectory, and unresolvable cwd requests (returning the exact Invalid cwd error without removing a process-directory target), while a matching request on the same server succeeds; a mismatched identity server fails closed and an invalid startup value fails with the tested diagnostic prefix
// Flow: one server process started in a neutral directory serves plain directory, repository subdirectory, and unresolvable cwd requests and then the same first server authorizes the matching repository; assert the exact Invalid cwd response and that the process-directory target remains; a separate mismatched-identity server fails its request closed; a separate process with an invalid --allow-repo value fails startup with the asserted prefix; verify no unintended removal and close
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_rm_mcp_request_gate_fails_closed() {
    tokio::time::timeout(E2E_TIMEOUT, run_request_gate_failures_e2e())
        .await
        .expect("request gate e2e timed out")
        .expect("request gate e2e failed");
}

async fn run_request_gate_failures_e2e() -> Result<(), Box<dyn std::error::Error>> {
    let workspace = TempDir::new()?;
    let startup_dir = std::fs::canonicalize(workspace.path())?;

    // The primary checkout with a matching origin, plus a subdirectory and a
    // plain directory, all reachable from one server process.
    let repository = workspace.path().join("repo");
    std::fs::create_dir(&repository)?;
    let repository = std::fs::canonicalize(&repository)?;
    init_repository(&repository).await?;
    let subdir = repository.join("nested");
    std::fs::create_dir(&subdir)?;
    let plain = workspace.path().join("plain");
    std::fs::create_dir(&plain)?;
    let plain = std::fs::canonicalize(&plain)?;

    // A plain (non-Git) request root fails the request closed.
    let mut client = spawn_rm_mcp_server(&startup_dir).await?;
    std::fs::write(plain.join("file.txt"), "data")?;
    let response = call_remove_path(&client, Some(&plain), "file.txt", false, true, None).await?;
    assert_request_gate_fails(&response, "no readable .git entry", "plain request root").await?;
    assert!(
        plain.join("file.txt").exists(),
        "a failed request must not remove anything"
    );

    // A subdirectory inside the repository fails the request closed.
    let response = call_remove_path(&client, Some(&subdir), "file.txt", false, true, None).await?;
    assert_request_gate_fails(
        &response,
        "no readable .git entry",
        "repository subdirectory request root",
    )
    .await?;

    // An unresolvable cwd is rejected with the shared Invalid cwd error.
    let missing = workspace.path().join("does-not-exist");
    let invalid_target = workspace.path().join("file.txt");
    std::fs::write(&invalid_target, "must remain")?;
    let canonicalize_error =
        std::fs::canonicalize(&missing).expect_err("the invalid request cwd must not resolve");
    let expected_error = format!("Invalid cwd {}: {canonicalize_error}", missing.display());
    let response = call_remove_path(&client, Some(&missing), "file.txt", false, true, None).await?;
    assert_eq!(
        response,
        serde_json::json!({
            "success": false,
            "action": "error",
            "dry_run": true,
            "path": null,
            "error": expected_error,
            "request_id": null,
            "request_expires_at_unix_ms": null,
            "request_expires_in_seconds": null,
        }),
        "an unresolvable cwd must return the exact failed response shape"
    );
    assert_eq!(
        std::fs::read_to_string(&invalid_target)?,
        "must remain",
        "an invalid cwd must not remove a target from the process directory"
    );

    // The SAME server still authorizes the matching repository, proving the
    // gate runs per request.
    std::fs::write(repository.join("file.txt"), "data")?;
    let dry = call_remove_path(&client, Some(&repository), "file.txt", false, true, None).await?;
    assert_eq!(
        dry["success"],
        serde_json::json!(true),
        "the matching request must run: {dry:?}"
    );
    let request_id = dry["request_id"]
        .as_str()
        .expect("dry run must return a request_id")
        .to_string();
    let executed = call_remove_path(
        &client,
        Some(&repository),
        "file.txt",
        false,
        false,
        Some(&request_id),
    )
    .await?;
    assert_eq!(
        executed["success"],
        serde_json::json!(true),
        "execute failed: {executed:?}"
    );
    assert!(!repository.join("file.txt").exists());
    tokio::time::timeout(CLEANUP_TIMEOUT, client.close())
        .await
        .map_err(|_| "timed out closing rm-mcp client")??;

    // A server with a mismatched allow-repo fails matching requests closed.
    let (progress_tx, _progress_rx) = mpsc::unbounded_channel();
    let client_handler = RecordingClient { progress_tx };
    let server_command =
        tokio::process::Command::new(env!("CARGO_BIN_EXE_rm-mcp")).configure(|command| {
            command
                .arg("--allow-repo")
                .arg("other/owner")
                .arg("--timeout-seconds")
                .arg("30")
                .current_dir(&startup_dir);
        });
    let transport = TokioChildProcess::new(server_command)?;
    let mut mismatched_client = client_handler.serve(transport).await?;
    std::fs::write(repository.join("file.txt"), "data")?;
    let response = call_remove_path(
        &mismatched_client,
        Some(&repository),
        "file.txt",
        false,
        true,
        None,
    )
    .await?;
    assert_request_gate_fails(
        &response,
        "does not match any --allow-repo",
        "mismatched --allow-repo",
    )
    .await?;
    assert!(repository.join("file.txt").exists());
    tokio::time::timeout(CLEANUP_TIMEOUT, mismatched_client.close())
        .await
        .map_err(|_| "timed out closing rm-mcp client")??;

    // An invalid --allow-repo value still fails startup.
    let output = run_rm_mcp_process(
        &repository,
        &[
            "--allow-repo",
            "not-a-valid-identity",
            "--timeout-seconds",
            "30",
        ],
        &[],
    )
    .await?;
    assert!(
        !output.status.success(),
        "an invalid --allow-repo value must fail startup"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("invalid --allow-repo"),
        "expected an invalid --allow-repo startup error: {stderr}"
    );

    Ok(())
}

async fn assert_origin_request_rejected(
    client: &RunningService<RoleClient, RecordingClient>,
    repository: &Path,
    expected_error: &str,
    forbidden_values: &[&str],
    context: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let target = repository.join("target.txt");
    std::fs::write(&target, "must survive")?;
    let (response, native_text) = call_remove_path_with_native_text(
        client,
        Some(repository),
        "target.txt",
        false,
        true,
        None,
    )
    .await?;
    assert_origin_error_redacted(
        &response,
        &native_text,
        expected_error,
        forbidden_values,
        context,
    );
    assert_eq!(
        std::fs::read_to_string(target)?,
        "must survive",
        "{context}: rejected authorization must not remove the target"
    );
    Ok(())
}

// Requirement: (RMMCP-009) | specs/rm-mcp/spec.md#requirement-rmmcp-009-allow-repo-request-time-gate
// fails closed for origin errors without exposing configured URL material
// Scenario: (RMMCP-009-c) | specs/rm-mcp/spec.md#scenario-identity-mismatch-fails-the-request-closed
// rejects a mismatched identity without rendering the configured URL
// Requirement: (RMMCP-009) | specs/rm-mcp/spec.md#requirement-rmmcp-009-allow-repo-request-time-gate
// rejects malformed and ambiguous origins without exposing their values
// Scenario: (RMMCP-009-o) | specs/rm-mcp/spec.md#scenario-malformed-or-ambiguous-origins-fail-without-disclosure
// fails before approval without exposing malformed or ambiguous URL values
// Requirement: (GITS-003) | specs/git-support/spec.md#requirement-gits-003-explicit-host-remote-or-origin-parsing
// The request-time origin gate does not treat an `@` in the path as URL userinfo.
// Scenario: (GITS-003-d) | specs/git-support/spec.md#scenario-url-authority-boundaries-fail-closed
// A host-looking path suffix is rejected before approval and its configured URL is not disclosed.
// Proves: malformed, ambiguous, host-spoofed, and mismatched origins fail before approval without exposing configured URL material in either the structured error or native MCP output
// Flow: create repositories with synthetic malformed, multiple, host-spoofed, and mismatched origin values, start production rm-mcp with an allowed identity for malformed/multiple/mismatched cases and a second synthetic allow-list identity for the spoofed case, send dry-run requests through MCP, assert failure reasons, null approval metadata, intact targets, and redaction in errors and native text, then close both
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_rm_mcp_rejects_credential_bearing_origins_without_disclosure() {
    tokio::time::timeout(E2E_TIMEOUT, run_credential_origin_redaction_e2e())
        .await
        .expect("origin redaction e2e timed out")
        .expect("origin redaction e2e failed");
}

async fn run_credential_origin_redaction_e2e() -> Result<(), Box<dyn std::error::Error>> {
    let workspace = TempDir::new()?;
    let workspace_path = std::fs::canonicalize(workspace.path())?;
    let startup_dir = workspace_path.clone();

    let malformed_repo = workspace_path.join("malformed-origin");
    std::fs::create_dir(&malformed_repo)?;
    init_repository_without_origin(&malformed_repo).await?;
    let malformed_origin = "https://synthetic-malformed-user:synthetic-malformed-password@/synthetic-owner/synthetic-repo?token=malformed-secret";
    run_git(
        &malformed_repo,
        &[
            "config",
            "--local",
            "--add",
            "remote.origin.url",
            malformed_origin,
        ],
    )
    .await?;

    let ambiguous_repo = workspace_path.join("ambiguous-origin");
    std::fs::create_dir(&ambiguous_repo)?;
    init_repository_without_origin(&ambiguous_repo).await?;
    let ambiguous_origin_one = "https://synthetic-ambiguous-user-one:synthetic-ambiguous-password-one@example.invalid/synthetic-owner/synthetic-repository-one.git?token=ambiguous-secret-one";
    let ambiguous_origin_two = "ssh://synthetic-ambiguous-user-two:synthetic-ambiguous-password-two@example.invalid/synthetic-owner/synthetic-repository-two.git?token=ambiguous-secret-two";
    for origin in [ambiguous_origin_one, ambiguous_origin_two] {
        run_git(
            &ambiguous_repo,
            &["config", "--local", "--add", "remote.origin.url", origin],
        )
        .await?;
    }

    let spoofed_repo = workspace_path.join("spoofed-origin");
    std::fs::create_dir(&spoofed_repo)?;
    init_repository_without_origin(&spoofed_repo).await?;
    let spoofed_origin =
        "https://unapproved.invalid/redirect@example.invalid/example/rm-mcp-repo.git";
    run_git(
        &spoofed_repo,
        &[
            "config",
            "--local",
            "--add",
            "remote.origin.url",
            spoofed_origin,
        ],
    )
    .await?;

    let mismatched_repo = workspace_path.join("mismatched-origin");
    std::fs::create_dir(&mismatched_repo)?;
    init_repository_without_origin(&mismatched_repo).await?;
    let mismatched_origin = "https://synthetic-mismatch-user:synthetic-mismatch-password-mismatch-secret@example.invalid/synthetic-owner/synthetic-repository.git";
    run_git(
        &mismatched_repo,
        &[
            "config",
            "--local",
            "--add",
            "remote.origin.url",
            mismatched_origin,
        ],
    )
    .await?;

    let mut client = spawn_rm_mcp_server(&startup_dir).await?;
    assert_origin_request_rejected(
        &client,
        &malformed_repo,
        "configured origin URL has no explicit host identity in a supported URL form",
        &[
            malformed_origin,
            "synthetic-malformed-user",
            "synthetic-malformed-password",
            "synthetic-owner",
            "synthetic-repo",
            "malformed-secret",
        ],
        "malformed origin",
    )
    .await?;
    assert_origin_request_rejected(
        &client,
        &ambiguous_repo,
        "expected exactly one configured URL, found 2",
        &[
            ambiguous_origin_one,
            ambiguous_origin_two,
            "example.invalid",
            "synthetic-ambiguous-user-one",
            "synthetic-ambiguous-password-one",
            "synthetic-owner",
            "synthetic-repository-one.git",
            "ambiguous-secret-one",
            "synthetic-ambiguous-user-two",
            "synthetic-ambiguous-password-two",
            "synthetic-repository-two.git",
            "ambiguous-secret-two",
        ],
        "ambiguous origins",
    )
    .await?;
    assert_origin_request_rejected(
        &client,
        &mismatched_repo,
        "configured origin identity does not match any --allow-repo value",
        &[
            mismatched_origin,
            "synthetic-mismatch-user",
            "synthetic-mismatch-password",
            "example.invalid",
            "synthetic-owner",
            "synthetic-repository.git",
            "mismatch-secret",
        ],
        "mismatched origin",
    )
    .await?;

    tokio::time::timeout(CLEANUP_TIMEOUT, client.close())
        .await
        .map_err(|_| "timed out closing rm-mcp client")??;

    let mut spoofed_client =
        spawn_rm_mcp_server_with_repo(&startup_dir, "example.invalid/example/rm-mcp-repo").await?;
    assert_origin_request_rejected(
        &spoofed_client,
        &spoofed_repo,
        "configured origin URL has no explicit host identity in a supported URL form",
        &[
            spoofed_origin,
            "unapproved.invalid",
            "redirect",
            "example.invalid",
        ],
        "host-spoofed origin",
    )
    .await?;

    tokio::time::timeout(CLEANUP_TIMEOUT, spoofed_client.close())
        .await
        .map_err(|_| "timed out closing synthetic allow-list rm-mcp client")??;
    Ok(())
}

// Requirement: (RMMCP-009) | specs/rm-mcp/spec.md#requirement-rmmcp-009-allow-repo-request-time-gate
// authorizes a registered linked checkout using its common repository origin
// Scenario: (RMMCP-009-j) | specs/rm-mcp/spec.md#scenario-matching-registered-linked-checkout-authorizes-an-ordinary-file-removal
// removes an ordinary file from a matching registered linked checkout
// Requirement: (RMMCP-002) | specs/rm-mcp/spec.md#requirement-rmmcp-002-mandatory-two-phase-approvals-with-bounded-issuance
// binds each approval to the canonical request root
// Scenario: (RMMCP-002-e) | specs/rm-mcp/spec.md#scenario-a-token-cannot-execute-against-a-different-root
// rejects execution at another root without consuming the linked-root approval
// Proves: a registered linked-worktree root with the allowed common origin can remove an ordinary file while its metadata remains protected and its approval stays bound to that exact root
// Flow: create a real repository and detached linked worktree, start the production rm-mcp binary with the matching allow-list, reject a direct .git removal, issue an approval from the linked root, reject executing it from the primary root, execute it from the linked root, verify the target and metadata outcomes, then close the server
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_rm_mcp_authorizes_registered_linked_worktree() {
    tokio::time::timeout(E2E_TIMEOUT, run_linked_worktree_success_e2e())
        .await
        .expect("linked worktree success e2e timed out")
        .expect("linked worktree success e2e failed");
}

async fn run_linked_worktree_success_e2e() -> Result<(), Box<dyn std::error::Error>> {
    let workspace = TempDir::new()?;
    let workspace_path = std::fs::canonicalize(workspace.path())?;
    let startup_dir = workspace_path.clone();
    let repository = workspace_path.join("primary");
    std::fs::create_dir(&repository)?;
    init_repository(&repository).await?;

    let linked = workspace_path.join("linked");
    add_linked_worktree(&repository, &linked).await?;
    let linked = std::fs::canonicalize(linked)?;
    let admin_dir = linked_worktree_admin_path(&linked)?;
    let gitfile_before = std::fs::read(linked.join(".git"))?;
    let commondir_before = std::fs::read(admin_dir.join("commondir"))?;
    let backlink_before = std::fs::read(admin_dir.join("gitdir"))?;
    let common_config_before = std::fs::read(repository.join(".git/config"))?;
    let commondir_text = std::str::from_utf8(&commondir_before)?.trim_end_matches('\n');
    assert!(
        !Path::new(commondir_text).is_absolute(),
        "Git's linked-worktree commondir should exercise a relative metadata path"
    );

    let mut client = spawn_rm_mcp_server(&startup_dir).await?;
    std::fs::write(linked.join("linked-file.txt"), "linked data")?;
    std::fs::write(repository.join("linked-file.txt"), "primary data")?;

    let protected = call_remove_path(&client, Some(&linked), ".git", false, true, None).await?;
    assert_request_gate_fails(
        &protected,
        "path contains protected component",
        "linked .git path",
    )
    .await?;
    assert!(
        linked.join(".git").exists(),
        "the linked .git file must survive"
    );

    let dry =
        call_remove_path(&client, Some(&linked), "linked-file.txt", false, true, None).await?;
    assert_eq!(
        dry["success"],
        serde_json::json!(true),
        "linked-worktree dry run failed: {dry:?}"
    );
    let request_id = dry["request_id"]
        .as_str()
        .expect("linked-worktree dry run must return a request_id")
        .to_string();

    let wrong_root = call_remove_path(
        &client,
        Some(&repository),
        "linked-file.txt",
        false,
        false,
        Some(&request_id),
    )
    .await?;
    assert_request_gate_fails(
        &wrong_root,
        "request directory from the dry run",
        "linked-worktree approval replayed from the primary root",
    )
    .await?;
    assert!(repository.join("linked-file.txt").exists());

    let executed = call_remove_path(
        &client,
        Some(&linked),
        "linked-file.txt",
        false,
        false,
        Some(&request_id),
    )
    .await?;
    assert_eq!(
        executed["success"],
        serde_json::json!(true),
        "linked-worktree execute failed: {executed:?}"
    );
    assert!(!linked.join("linked-file.txt").exists());
    assert!(repository.join("linked-file.txt").exists());

    assert_eq!(std::fs::read(linked.join(".git"))?, gitfile_before);
    assert_eq!(
        std::fs::read(admin_dir.join("commondir"))?,
        commondir_before
    );
    assert_eq!(std::fs::read(admin_dir.join("gitdir"))?, backlink_before);
    assert_eq!(
        std::fs::read(repository.join(".git/config"))?,
        common_config_before
    );
    assert!(
        admin_dir.is_dir(),
        "the linked-worktree admin directory must survive"
    );

    tokio::time::timeout(CLEANUP_TIMEOUT, client.close())
        .await
        .map_err(|_| "timed out closing rm-mcp client")??;
    Ok(())
}

// Requirement: (RMMCP-009) | specs/rm-mcp/spec.md#requirement-rmmcp-009-allow-repo-request-time-gate
// reads bounded repository config through the pinned common directory
// Scenario: (RMMCP-009-p) | specs/rm-mcp/spec.md#scenario-repository-configs-at-or-below-128-kib-authorize
// 73,307-byte and 131,072-byte configs authorize dry runs with tokens
// Scenario: (RMMCP-009-q) | specs/rm-mcp/spec.md#scenario-repository-config-above-128-kib-fails-closed
// a 131,073-byte config fails with no token and preserves the target
// Proves: the production request-time authorization accepts valid pinned config through exactly 128 KiB and rejects the first larger size before issuing approval, without mutating the target
// Flow: create a real repository and registered linked worktree, pad the common config with valid comment bytes to 73,307 and 131,072 bytes and assert successful dry runs return tokens while the target remains, then pad it to 131,073 bytes and assert the bounded-read error, absent token, and intact target before closing the production MCP client
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_rm_mcp_bounds_pinned_repository_config_reads() {
    tokio::time::timeout(E2E_TIMEOUT, run_pinned_repository_config_bound_e2e())
        .await
        .expect("pinned repository config bound e2e timed out")
        .expect("pinned repository config bound e2e failed");
}

async fn run_pinned_repository_config_bound_e2e() -> Result<(), Box<dyn std::error::Error>> {
    let workspace = TempDir::new()?;
    let workspace_path = std::fs::canonicalize(workspace.path())?;
    let repository = workspace_path.join("primary");
    std::fs::create_dir(&repository)?;
    init_repository(&repository).await?;

    let linked = workspace_path.join("linked-config-bound");
    add_linked_worktree(&repository, &linked).await?;
    let linked = std::fs::canonicalize(linked)?;

    let config_path = repository.join(".git").join("config");
    let base_config = std::fs::read(&config_path)?;
    let target = linked.join("keep.txt");
    std::fs::write(&target, "preserve")?;

    let mut client = spawn_rm_mcp_server(&workspace_path).await?;
    for config_size in [73_307, 131_072] {
        write_repository_config_with_comment_padding(&config_path, &base_config, config_size)?;
        let response =
            call_remove_path(&client, Some(&linked), "keep.txt", false, true, None).await?;
        assert_eq!(
            response["success"],
            serde_json::json!(true),
            "{config_size}-byte config dry run failed: {response:?}"
        );
        assert_eq!(response["action"], "would_remove");
        assert_eq!(response["dry_run"], true);
        assert!(
            response["request_id"]
                .as_str()
                .is_some_and(|request_id| !request_id.is_empty()),
            "{config_size}-byte config dry run must return a token"
        );
        assert_eq!(std::fs::read(&target)?, b"preserve");
    }

    write_repository_config_with_comment_padding(&config_path, &base_config, 131_073)?;
    let oversized = call_remove_path(&client, Some(&linked), "keep.txt", false, true, None).await?;
    assert_request_gate_fails(
        &oversized,
        "config metadata exceeds the bounded read limit",
        "131,073-byte repository config",
    )
    .await?;
    assert_eq!(oversized["request_id"], serde_json::Value::Null);
    assert_eq!(std::fs::read(&target)?, b"preserve");

    tokio::time::timeout(CLEANUP_TIMEOUT, client.close())
        .await
        .map_err(|_| "timed out closing rm-mcp client")??;
    Ok(())
}

// Requirement: (RMMCP-001) | specs/rm-mcp/spec.md#requirement-rmmcp-001-per-request-sandbox-root-from-the-request-cwd
// uses the process directory when cwd is omitted
// Scenario: (RMMCP-001-c) | specs/rm-mcp/spec.md#scenario-missing-cwd-uses-the-process-working-directory
// removes only within the process directory selected at startup
// Requirement: (CMD-002) | specs/cmd/spec.md#requirement-cmd-002-canonical-cwd-resolution
// resolves an omitted request cwd against the process directory
// Scenario: (CMD-002-d) | specs/cmd/spec.md#scenario-effective-directory-falls-back-to-the-process-cwd
// falls back to the canonical process directory when cwd is absent
// Proves: omitting cwd in a real MCP session started inside a registered linked worktree binds both approval phases to that startup root, leaving primary and sibling worktree targets untouched
// Flow: create a primary repository and two detached linked worktrees, start the production rm-mcp binary in one linked worktree, issue a dry run and execute without cwd, verify only that linked worktree's same-named target is removed while the primary and sibling targets survive, then close the server
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_rm_mcp_uses_linked_startup_worktree_when_cwd_is_omitted() {
    tokio::time::timeout(E2E_TIMEOUT, run_linked_startup_cwd_e2e())
        .await
        .expect("linked startup cwd e2e timed out")
        .expect("linked startup cwd e2e failed");
}

async fn run_linked_startup_cwd_e2e() -> Result<(), Box<dyn std::error::Error>> {
    let workspace = TempDir::new()?;
    let workspace_path = std::fs::canonicalize(workspace.path())?;
    let repository = workspace_path.join("primary");
    std::fs::create_dir(&repository)?;
    init_repository(&repository).await?;

    let startup_worktree = workspace_path.join("linked-startup");
    add_linked_worktree(&repository, &startup_worktree).await?;
    let startup_worktree = std::fs::canonicalize(startup_worktree)?;
    assert!(
        startup_worktree.join(".git").is_file(),
        "the process must start in a genuine linked worktree"
    );

    let sibling_worktree = workspace_path.join("linked-sibling");
    add_linked_worktree(&repository, &sibling_worktree).await?;
    let sibling_worktree = std::fs::canonicalize(sibling_worktree)?;

    let mut client = spawn_rm_mcp_server(&startup_worktree).await?;
    let target = "startup-root-target.txt";
    std::fs::write(repository.join(target), "primary data")?;
    std::fs::write(startup_worktree.join(target), "linked data")?;
    std::fs::write(sibling_worktree.join(target), "sibling data")?;

    let dry = call_remove_path(&client, None, target, false, true, None).await?;
    assert_eq!(
        dry["success"],
        serde_json::json!(true),
        "dry run without cwd failed: {dry:?}"
    );
    assert_eq!(dry["action"], serde_json::json!("would_remove"));
    assert_eq!(dry["path"], serde_json::json!(target));
    assert!(
        repository.join(target).exists()
            && startup_worktree.join(target).exists()
            && sibling_worktree.join(target).exists(),
        "a dry run without cwd must not remove any target"
    );
    let request_id = dry["request_id"]
        .as_str()
        .expect("dry run without cwd must return a request_id")
        .to_string();

    let executed = call_remove_path(&client, None, target, false, false, Some(&request_id)).await?;
    assert_eq!(
        executed["success"],
        serde_json::json!(true),
        "execute without cwd failed: {executed:?}"
    );
    assert_eq!(executed["action"], serde_json::json!("removed"));
    assert_eq!(executed["path"], serde_json::json!(target));
    assert!(
        !startup_worktree.join(target).exists(),
        "the omitted cwd must select the linked process startup directory"
    );
    assert_eq!(
        std::fs::read_to_string(repository.join(target))?,
        "primary data",
        "the primary checkout must be untouched"
    );
    assert_eq!(
        std::fs::read_to_string(sibling_worktree.join(target))?,
        "sibling data",
        "the sibling linked worktree must be untouched"
    );

    tokio::time::timeout(CLEANUP_TIMEOUT, client.close())
        .await
        .map_err(|_| "timed out closing rm-mcp client")??;
    Ok(())
}

// Requirement: (RMMCP-009) | specs/rm-mcp/spec.md#requirement-rmmcp-009-allow-repo-request-time-gate
// fails closed for invalid linked-worktree repository identity or metadata
// Scenario: (RMMCP-009-k) | specs/rm-mcp/spec.md#scenario-linked-checkout-origin-mismatch-fails-the-request-closed
// rejects a linked checkout whose common origin does not match
// Scenario: (RMMCP-009-l) | specs/rm-mcp/spec.md#scenario-malformed-or-unregistered-linked-worktree-metadata-fails-closed
// rejects malformed gitfiles and unregistered administrative directories
// Scenario: (RMMCP-009-m) | specs/rm-mcp/spec.md#scenario-foreign-or-repointed-linked-worktree-metadata-fails-closed
// rejects foreign, repointed, or hardlinked .git metadata outside its registered root
// Scenario: (RMMCP-009-n) | specs/rm-mcp/spec.md#scenario-symlinked-linked-worktree-metadata-fails-closed
// rejects a symlinked administrative directory path
// Proves: linked-worktree authorization rejects an origin mismatch and malformed, unregistered, foreign, repointed, hardlinked, or symlinked metadata without removing targets
// Flow: create real linked-worktree fixtures plus a hardlinked .git alias, malformed and forged metadata, start the production rm-mcp binary with the matching allow-list, issue dry runs for each invalid root, assert the specific fail-closed response and target survival, then close the server
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_rm_mcp_rejects_mismatched_and_forged_linked_worktrees() {
    tokio::time::timeout(E2E_TIMEOUT, run_linked_worktree_failures_e2e())
        .await
        .expect("linked worktree failure e2e timed out")
        .expect("linked worktree failure e2e failed");
}

async fn run_linked_worktree_failures_e2e() -> Result<(), Box<dyn std::error::Error>> {
    let workspace = TempDir::new()?;
    let workspace_path = std::fs::canonicalize(workspace.path())?;
    let startup_dir = workspace_path.clone();

    let repository = workspace_path.join("repository");
    std::fs::create_dir(&repository)?;
    init_repository(&repository).await?;

    let malformed = workspace_path.join("malformed");
    let unregistered = workspace_path.join("unregistered");
    let repointed = workspace_path.join("repointed");
    let repoint_target = workspace_path.join("repoint-target");
    let hardlinked = workspace_path.join("hardlinked");
    let symlinked = workspace_path.join("symlinked");
    for worktree in [
        &malformed,
        &unregistered,
        &repointed,
        &repoint_target,
        &symlinked,
    ] {
        add_linked_worktree(&repository, worktree).await?;
        std::fs::write(worktree.join("keep.txt"), "must survive")?;
    }
    std::fs::create_dir(&hardlinked)?;
    std::fs::hard_link(repoint_target.join(".git"), hardlinked.join(".git"))?;
    std::fs::write(hardlinked.join("keep.txt"), "must survive")?;

    let mismatched_repository = workspace_path.join("mismatched-repository");
    std::fs::create_dir(&mismatched_repository)?;
    init_repository(&mismatched_repository).await?;
    run_git(
        &mismatched_repository,
        &[
            "remote",
            "set-url",
            "origin",
            "https://github.com/other/not-allowed.git",
        ],
    )
    .await?;
    let mismatched = workspace_path.join("mismatched");
    add_linked_worktree(&mismatched_repository, &mismatched).await?;
    std::fs::write(mismatched.join("keep.txt"), "must survive")?;

    let foreign_repository = workspace_path.join("foreign-repository");
    std::fs::create_dir(&foreign_repository)?;
    init_repository(&foreign_repository).await?;
    let foreign = workspace_path.join("foreign");
    add_linked_worktree(&foreign_repository, &foreign).await?;
    std::fs::write(foreign.join("keep.txt"), "must survive")?;

    let mut client = spawn_rm_mcp_server(&startup_dir).await?;

    assert_linked_worktree_request_rejected(
        &client,
        &mismatched,
        "does not match any --allow-repo",
        "mismatched linked-worktree origin",
    )
    .await?;

    std::fs::write(malformed.join(".git"), "not a gitfile\n")?;
    assert_linked_worktree_request_rejected(
        &client,
        &malformed,
        "malformed linked-worktree .git gitfile",
        "malformed linked-worktree gitfile",
    )
    .await?;

    let fake_admin = workspace_path.join("unregistered-admin");
    std::fs::create_dir(&fake_admin)?;
    std::fs::write(
        fake_admin.join("commondir"),
        format!("{}\n", repository.join(".git").display()),
    )?;
    std::fs::write(
        fake_admin.join("gitdir"),
        format!("{}\n", unregistered.join(".git").display()),
    )?;
    std::fs::write(
        unregistered.join(".git"),
        format!("gitdir: {}\n", fake_admin.display()),
    )?;
    assert_linked_worktree_request_rejected(
        &client,
        &unregistered,
        "not registered under the common repository",
        "unregistered linked-worktree administrative directory",
    )
    .await?;

    let repoint_target_admin = linked_worktree_admin_path(&repoint_target)?;
    std::fs::write(
        repointed.join(".git"),
        format!("gitdir: {}\n", repoint_target_admin.display()),
    )?;
    assert_linked_worktree_request_rejected(
        &client,
        &repointed,
        "backlink does not identify the request root .git entry",
        "repointed linked-worktree metadata",
    )
    .await?;

    assert_linked_worktree_request_rejected(
        &client,
        &hardlinked,
        "backlink does not identify the request root .git entry",
        "hardlinked linked-worktree .git file outside its registered root",
    )
    .await?;
    assert!(hardlinked.join(".git").exists());

    let foreign_admin = linked_worktree_admin_path(&foreign)?;
    std::fs::write(
        repointed.join(".git"),
        format!("gitdir: {}\n", foreign_admin.display()),
    )?;
    assert_linked_worktree_request_rejected(
        &client,
        &repointed,
        "backlink does not identify the request root .git entry",
        "foreign linked-worktree administrative directory",
    )
    .await?;

    let symlinked_admin = linked_worktree_admin_path(&symlinked)?;
    let admin_alias = workspace_path.join("admin-alias");
    std::os::unix::fs::symlink(&symlinked_admin, &admin_alias)?;
    std::fs::write(
        symlinked.join(".git"),
        format!("gitdir: {}\n", admin_alias.display()),
    )?;
    assert_linked_worktree_request_rejected(
        &client,
        &symlinked,
        "failed to open linked-worktree git directory path component",
        "symlinked linked-worktree administrative directory",
    )
    .await?;

    tokio::time::timeout(CLEANUP_TIMEOUT, client.close())
        .await
        .map_err(|_| "timed out closing rm-mcp client")??;
    Ok(())
}

// Requirement: (RMMCP-001) | specs/rm-mcp/spec.md#requirement-rmmcp-001-per-request-sandbox-root-from-the-request-cwd
// accepts the request root field
// Scenario: (RMMCP-001-b) | specs/rm-mcp/spec.md#scenario-the-request-cwd-is-accepted
// accepts the request root field
// Scenario: (RMMCP-001-f) | specs/rm-mcp/spec.md#scenario-unknown-request-fields-are-rejected
// A request carrying an unknown field such as `sandbox` is rejected at deserialization rather than ignored.
// Proves: the request schema accepts cwd for rooted removal and rejects other unknown fields at the protocol boundary
// Flow: send a remove_path request carrying cwd and verify it removes from the named root; then send a request carrying the unknown `sandbox` field and verify the deserialization error identifies it as unknown
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_rm_mcp_accepts_request_cwd_field() {
    tokio::time::timeout(E2E_TIMEOUT, run_cwd_field_acceptance_e2e())
        .await
        .expect("cwd field acceptance e2e timed out")
        .expect("cwd field acceptance e2e failed");
}

async fn run_cwd_field_acceptance_e2e() -> Result<(), Box<dyn std::error::Error>> {
    let workspace = TempDir::new()?;
    let startup_dir = std::fs::canonicalize(workspace.path())?;
    let repository = workspace.path().join("repo");
    std::fs::create_dir(&repository)?;
    let repository = std::fs::canonicalize(&repository)?;
    init_repository(&repository).await?;

    let mut client = spawn_rm_mcp_server(&startup_dir).await?;
    std::fs::write(repository.join("file.txt"), "data")?;

    // The cwd field is accepted and selects the removal root.
    let dry = call_remove_path(&client, Some(&repository), "file.txt", false, true, None).await?;
    assert_eq!(
        dry["success"],
        serde_json::json!(true),
        "dry run with cwd failed: {dry:?}"
    );
    let request_id = dry["request_id"]
        .as_str()
        .expect("dry run must return a request_id")
        .to_string();
    let executed = call_remove_path(
        &client,
        Some(&repository),
        "file.txt",
        false,
        false,
        Some(&request_id),
    )
    .await?;
    assert_eq!(
        executed["success"],
        serde_json::json!(true),
        "execute with cwd failed: {executed:?}"
    );
    assert!(!repository.join("file.txt").exists());

    // An unrelated unknown field is still rejected.
    let text = call_remove_path_raw(&client, &[("sandbox", serde_json::json!("x"))]).await?;
    assert!(
        text.contains("unknown field `sandbox`"),
        "an unknown field other than cwd must be rejected: {text}"
    );

    tokio::time::timeout(CLEANUP_TIMEOUT, client.close())
        .await
        .map_err(|_| "timed out closing rm-mcp client")??;
    Ok(())
}

async fn assert_authorized_file_is_removed(
    client: &RunningService<RoleClient, RecordingClient>,
    repository: &Path,
    context: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let (root, path) = (Some(repository), "file.txt");
    std::fs::write(repository.join(path), "data")?;
    let dry = call_remove_path(client, root, path, false, true, None).await?;
    assert_eq!(dry["success"], serde_json::json!(true));
    let request_id = dry["request_id"].as_str().ok_or("missing request_id")?;
    let executed = call_remove_path(client, root, path, false, false, Some(request_id)).await?;
    assert_eq!(executed["success"], serde_json::json!(true));
    assert!(!repository.join(path).exists(), "{context}: target remains");
    Ok(())
}

// Requirement: (RMMCP-010) | specs/rm-mcp/spec.md#requirement-rmmcp-010-git-subprocess-environment-sanitization
// ignores inherited GIT_DIR state
// Scenario: (RMMCP-010-a) | specs/rm-mcp/spec.md#scenario-tested-git-dir-overrides-cannot-redirect-the-gate-child
// ignores inherited GIT_DIR state
// Proves: inherited GIT_DIR does not influence the per-request gate's git subprocess
// Flow: start rm-mcp with GIT_DIR pointing at a decoy bare repository; verify the server still authorizes the requested repository and removes a file; other GIT_* names are covered by the separate config-override test
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_rm_mcp_ignores_inherited_git_dir_override() {
    tokio::time::timeout(E2E_TIMEOUT, run_git_dir_override_e2e())
        .await
        .expect("git dir override e2e timed out")
        .expect("git dir override e2e failed");
}

async fn run_git_dir_override_e2e() -> Result<(), Box<dyn std::error::Error>> {
    let workspace = TempDir::new()?;
    let startup_dir = std::fs::canonicalize(workspace.path())?;
    let repository = workspace.path().join("repo");
    std::fs::create_dir(&repository)?;
    let repository = std::fs::canonicalize(&repository)?;
    init_repository(&repository).await?;
    let decoy = workspace.path().join("decoy.git");
    run_git(
        workspace.path(),
        &["init", "--bare", decoy.to_str().unwrap()],
    )
    .await?;

    let mut client =
        spawn_rm_mcp_server_with_env(&startup_dir, &[("GIT_DIR", decoy.to_str().unwrap())]).await?;

    assert_authorized_file_is_removed(&client, &repository, "inherited GIT_DIR").await?;

    tokio::time::timeout(CLEANUP_TIMEOUT, client.close())
        .await
        .map_err(|_| "timed out closing rm-mcp client")??;
    Ok(())
}

// Requirement: (RMMCP-010) | specs/rm-mcp/spec.md#requirement-rmmcp-010-git-subprocess-environment-sanitization
// ignores injected Git config
// Scenario: (RMMCP-010-b) | specs/rm-mcp/spec.md#scenario-dynamic-git-config-overrides-cannot-inject-gate-configuration
// ignores injected Git config
// Proves: dynamic GIT_CONFIG overrides cannot inject gate configuration
// Flow: start rm-mcp with dynamically named config overrides injecting a decoy remote.origin.url and core.bare=true; verify the server still authorizes the real repository and removes a file; the sanitized child must not see either override
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_rm_mcp_ignores_inherited_git_config_overrides() {
    tokio::time::timeout(E2E_TIMEOUT, run_git_config_override_e2e())
        .await
        .expect("git config override e2e timed out")
        .expect("git config override e2e failed");
}

async fn run_git_config_override_e2e() -> Result<(), Box<dyn std::error::Error>> {
    let workspace = TempDir::new()?;
    let startup_dir = std::fs::canonicalize(workspace.path())?;
    let repository = workspace.path().join("repo");
    std::fs::create_dir(&repository)?;
    let repository = std::fs::canonicalize(&repository)?;
    init_repository(&repository).await?;

    let mut client = spawn_rm_mcp_server_with_env(
        &startup_dir,
        &[
            ("GIT_CONFIG_COUNT", "2"),
            ("GIT_CONFIG_KEY_0", "remote.origin.url"),
            ("GIT_CONFIG_VALUE_0", "https://evil.example.com/decoy.git"),
            ("GIT_CONFIG_KEY_1", "core.bare"),
            ("GIT_CONFIG_VALUE_1", "true"),
        ],
    )
    .await?;

    assert_authorized_file_is_removed(&client, &repository, "inherited Git config").await?;

    tokio::time::timeout(CLEANUP_TIMEOUT, client.close())
        .await
        .map_err(|_| "timed out closing rm-mcp client")??;
    Ok(())
}

// Requirement: (RMMCP-009) | specs/rm-mcp/spec.md#requirement-rmmcp-009-allow-repo-request-time-gate
// confines origin lookup to the repository
// Scenario: (RMMCP-009-e) | specs/rm-mcp/spec.md#scenario-global-configuration-cannot-supply-or-replace-an-origin
// confines origin lookup to the repository
// Proves: global configuration cannot supply an origin or replace the repository's own configured origin
// Flow: a request whose cwd is a repository without an origin is sent to a server started with a HOME whose global .gitconfig provides a matching origin and must fail with no configured URL; a request whose cwd has a local origin is sent to a server started with a global .gitconfig providing a different origin and must still authorize and succeed
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_rm_mcp_global_config_cannot_supply_or_replace_origin() {
    tokio::time::timeout(E2E_TIMEOUT, run_global_config_origin_e2e())
        .await
        .expect("global config origin e2e timed out")
        .expect("global config origin e2e failed");
}

async fn run_global_config_origin_e2e() -> Result<(), Box<dyn std::error::Error>> {
    let workspace = TempDir::new()?;
    let startup_dir = std::fs::canonicalize(workspace.path())?;

    // Supply case: a global origin must not authorize a request whose cwd is
    // a repository without its own configured origin.
    let supply_repo = workspace.path().join("supply-repo");
    std::fs::create_dir(&supply_repo)?;
    let supply_repo = std::fs::canonicalize(&supply_repo)?;
    init_repository_without_origin(&supply_repo).await?;
    let supply_home = workspace.path().join("supply-home");
    std::fs::create_dir(&supply_home)?;
    std::fs::create_dir(supply_home.join(".config"))?;
    std::fs::write(
        supply_home.join(".gitconfig"),
        "[remote \"origin\"]\n\turl = https://github.com/example/rm-mcp-repo.git\n",
    )?;
    let mut supply_client = spawn_rm_mcp_server_with_env(
        &startup_dir,
        &[
            ("HOME", supply_home.to_str().unwrap()),
            (
                "XDG_CONFIG_HOME",
                supply_home.join(".config").to_str().unwrap(),
            ),
        ],
    )
    .await?;
    std::fs::write(supply_repo.join("file.txt"), "data")?;
    let response = call_remove_path(
        &supply_client,
        Some(&supply_repo),
        "file.txt",
        false,
        true,
        None,
    )
    .await?;
    assert_request_gate_fails(
        &response,
        "no configured URL",
        "origin supplied only by global config",
    )
    .await?;
    assert!(supply_repo.join("file.txt").exists());
    tokio::time::timeout(CLEANUP_TIMEOUT, supply_client.close())
        .await
        .map_err(|_| "timed out closing rm-mcp client")??;

    // Replace case: a local origin must win over a different global one.
    let replace_repo = workspace.path().join("replace-repo");
    std::fs::create_dir(&replace_repo)?;
    let replace_repo = std::fs::canonicalize(&replace_repo)?;
    init_repository(&replace_repo).await?;
    let replace_home = workspace.path().join("replace-home");
    std::fs::create_dir(&replace_home)?;
    std::fs::create_dir(replace_home.join(".config"))?;
    std::fs::write(
        replace_home.join(".gitconfig"),
        "[remote \"origin\"]\n\turl = https://evil.example.com/decoy.git\n",
    )?;
    let mut client = spawn_rm_mcp_server_with_env(
        &startup_dir,
        &[
            ("HOME", replace_home.to_str().unwrap()),
            (
                "XDG_CONFIG_HOME",
                replace_home.join(".config").to_str().unwrap(),
            ),
        ],
    )
    .await?;
    assert_authorized_file_is_removed(&client, &replace_repo, "global config replacement").await?;

    tokio::time::timeout(CLEANUP_TIMEOUT, client.close())
        .await
        .map_err(|_| "timed out closing rm-mcp client")??;
    Ok(())
}

// Requirement: (RMMCP-009) | specs/rm-mcp/spec.md#requirement-rmmcp-009-allow-repo-request-time-gate
// rejects origins supplied through includes
// Scenario: (RMMCP-009-h) | specs/rm-mcp/spec.md#scenario-include-expanded-origins-do-not-authorize
// rejects origins supplied through includes
// Proves: origins supplied only through include expansion do not authorize
// Flow: a repository without an origin has its local config include an external file via both plain include.path and includeIf.gitdir matched by its own gitdir; plain git resolves the origin through include, but a request whose cwd is that repository must fail with no configured URL in both scenarios
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_rm_mcp_ignores_local_config_include_expansion_for_origin() {
    tokio::time::timeout(E2E_TIMEOUT, run_include_expansion_origin_e2e())
        .await
        .expect("include expansion origin e2e timed out")
        .expect("include expansion origin e2e failed");
}

/// Runs plain git (include expansion on by default) with an isolated HOME and
/// asserts the origin resolves exclusively through the include directive,
/// proving the include setup is effective rather than inert before the
/// request-failure assertions below.
async fn assert_include_supplies_origin(
    workspace: &TempDir,
    repo: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let home = workspace.path().join(format!(
        "verify-home-{}",
        repo.file_name().unwrap().to_string_lossy()
    ));
    std::fs::create_dir(&home)?;
    std::fs::create_dir(home.join(".config"))?;
    let output = tokio::process::Command::new("git")
        .args(["config", "--get-all", "remote.origin.url"])
        .current_dir(repo)
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .output()
        .await?;
    assert!(
        output.status.success(),
        "include setup must make git resolve the origin: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        stdout.trim(),
        "https://github.com/example/rm-mcp-repo.git",
        "include setup must expose exactly the included origin"
    );
    Ok(())
}

/// Starts rm-mcp with an isolated HOME (so no real global config exists) and
/// asserts the request whose cwd is the repository fails because the only
/// origin arrives through include expansion, which the repository-local
/// `--no-includes` read must ignore.
async fn assert_request_rejects_include_supplied_origin(
    workspace: &TempDir,
    repo: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let home = workspace.path().join(format!(
        "request-home-{}",
        repo.file_name().unwrap().to_string_lossy()
    ));
    std::fs::create_dir(&home)?;
    std::fs::create_dir(home.join(".config"))?;
    let startup_dir = std::fs::canonicalize(workspace.path())?;
    let mut client = spawn_rm_mcp_server_with_env(
        &startup_dir,
        &[
            ("HOME", home.to_str().unwrap()),
            ("XDG_CONFIG_HOME", home.join(".config").to_str().unwrap()),
        ],
    )
    .await?;
    let response = call_remove_path(&client, Some(repo), "file.txt", false, true, None).await?;
    assert_request_gate_fails(
        &response,
        "no configured URL",
        "origin supplied only through include expansion",
    )
    .await?;
    tokio::time::timeout(CLEANUP_TIMEOUT, client.close())
        .await
        .map_err(|_| "timed out closing rm-mcp client")??;
    Ok(())
}

async fn run_include_expansion_origin_e2e() -> Result<(), Box<dyn std::error::Error>> {
    let workspace = TempDir::new()?;
    let included = workspace.path().join("shared-gitconfig");
    std::fs::write(
        &included,
        "[remote \"origin\"]\n\turl = https://github.com/example/rm-mcp-repo.git\n",
    )?;

    // Unconditional `include.path` in the repository's local config, pointing
    // at the external file.
    let include_repo = workspace.path().join("include-repo");
    std::fs::create_dir(&include_repo)?;
    let include_repo = std::fs::canonicalize(&include_repo)?;
    init_repository_without_origin(&include_repo).await?;
    run_git(
        &include_repo,
        &[
            "config",
            "--local",
            "include.path",
            included.to_str().unwrap(),
        ],
    )
    .await?;
    assert_include_supplies_origin(&workspace, &include_repo).await?;
    assert_request_rejects_include_supplied_origin(&workspace, &include_repo).await?;

    // Conditional `includeIf.gitdir:` matched by the repository's own git
    // directory (written directly because the condition contains characters
    // that the `git config` command-line section syntax would need quoting).
    let include_if_repo = workspace.path().join("includeif-repo");
    std::fs::create_dir(&include_if_repo)?;
    let include_if_repo = std::fs::canonicalize(&include_if_repo)?;
    init_repository_without_origin(&include_if_repo).await?;
    let config_path = include_if_repo.join(".git").join("config");
    let mut local_config = std::fs::read_to_string(&config_path)?;
    local_config.push_str(&format!(
        "[includeIf \"gitdir:{}/\"]\n\tpath = {}\n",
        include_if_repo.display(),
        included.display()
    ));
    std::fs::write(&config_path, local_config)?;
    assert_include_supplies_origin(&workspace, &include_if_repo).await?;
    assert_request_rejects_include_supplied_origin(&workspace, &include_if_repo).await?;

    Ok(())
}
