//! Fast end-to-end coverage for the real git-mcp branch-setup handlers.
#![expect(
    clippy::too_many_lines,
    reason = "consolidated end-to-end scenarios are long by design"
)]

#[path = "../../cmd-mcp/tests/support/command_response.rs"]
mod command_response;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use cmd_mcp::CmdResult;
use rmcp::handler::client::ClientHandler;
use rmcp::model::{
    CallToolRequest, CallToolRequestParams, ClientRequest, ProgressNotificationParam, ServerResult,
};
use rmcp::service::{NotificationContext, RoleClient, RunningService, ServiceExt};
use rmcp::transport::{ConfigureCommandExt, TokioChildProcess};
use tokio::process::Command;
use tokio::sync::mpsc;

const SERVER_TIMEOUT_SECONDS: u64 = 30;
const E2E_TIMEOUT: Duration = Duration::from_secs(30);
const CLEANUP_TIMEOUT: Duration = Duration::from_secs(5);

// Keep the configured HTTPS identity intact; route only the observed final
// native pull to its local bare fixture after production preflight completes.
#[cfg(unix)]
const GIT_PULL_SHIM: &str = r#"#!/bin/sh
set -e

real_git=/usr/bin/git
repo=''
if [ "$1" = -C ]; then
    repo=$2
    shift 2
fi

if [ "$1" = pull ] && [ -n "$repo" ]; then
    subcommand=$1
    shift
    {
        printf '%s' "$subcommand"
        for arg in "$@"; do
            printf ' <%s>' "$arg"
        done
        printf '\n'
    } >> "${MCP_GIT_SHIM_LOG:?}"
    branch=$("$real_git" -C "$repo" branch --show-current)
    remote=$("$real_git" -C "$repo" config --local --get "branch.${branch}.remote" 2>/dev/null || true)
    if [ -n "$remote" ]; then
        route=$("$real_git" -C "$repo" config --local --get "remote.${remote}.testRoute" 2>/dev/null || true)
        source_url=$("$real_git" -C "$repo" config --local --get "remote.${remote}.url" 2>/dev/null || true)
        if [ -n "$route" ] && [ -n "$source_url" ]; then
            exec "$real_git" -C "$repo" -c protocol.file.allow=always -c "url.file://${route}.insteadOf=${source_url}" "$subcommand" "$@"
        fi
    fi
    exec "$real_git" -C "$repo" "$subcommand" "$@"
fi

if [ -n "$repo" ]; then
    exec "$real_git" -C "$repo" "$@"
fi
exec "$real_git" "$@"
"#;

#[cfg(unix)]
struct GitPullShim {
    _directory: tempfile::TempDir,
    path: PathBuf,
    log_path: PathBuf,
}

#[cfg(unix)]
impl GitPullShim {
    fn new() -> std::io::Result<Self> {
        use std::os::unix::fs::PermissionsExt;

        let directory = tempfile::tempdir()?;
        let path = directory.path().join("git");
        std::fs::write(&path, GIT_PULL_SHIM)?;
        let mut permissions = std::fs::metadata(&path)?.permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&path, permissions)?;
        Ok(Self {
            log_path: directory.path().join("transfers.log"),
            _directory: directory,
            path,
        })
    }

    fn read_transfers(&self) -> std::io::Result<String> {
        match std::fs::read_to_string(&self.log_path) {
            Ok(contents) => Ok(contents),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
            Err(error) => Err(error),
        }
    }
}

static NEXT_TEMP_DIRECTORY: AtomicU64 = AtomicU64::new(0);

struct TempRepository {
    path: PathBuf,
}

impl TempRepository {
    fn new() -> std::io::Result<Self> {
        loop {
            let timestamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            let sequence = NEXT_TEMP_DIRECTORY.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "git-mcp-stash-{}-{timestamp}-{sequence}",
                std::process::id()
            ));

            match std::fs::create_dir(&path) {
                Ok(()) => return Ok(Self { path }),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
    }
}

impl Drop for TempRepository {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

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

async fn read_index_file(repo: &Path, path: &str) -> Result<String, Box<dyn std::error::Error>> {
    let index_path = format!(":{path}");
    let output = tokio::process::Command::new("git")
        .args(["show", index_path.as_str()])
        .current_dir(repo)
        .output()
        .await?;
    if !output.status.success() {
        return Err(format!(
            "git show {index_path:?} failed with {}\nstdout: {}\nstderr: {}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        )
        .into());
    }

    Ok(String::from_utf8(output.stdout)?)
}

async fn call_git_command(
    client: &RunningService<RoleClient, RecordingClient>,
    command: &str,
    args: &[&str],
    cwd: &Path,
) -> Result<CmdResult, Box<dyn std::error::Error>> {
    let request = CallToolRequestParams::new("git_command").with_arguments(
        serde_json::json!({
            "command": command,
            "args": args,
            "cwd": cwd.to_string_lossy(),
        })
        .as_object()
        .expect("git command arguments should be a JSON object")
        .clone(),
    );
    let request_handle = client
        .peer()
        .send_cancellable_request(
            ClientRequest::CallToolRequest(CallToolRequest::new(request)),
            Default::default(),
        )
        .await?;
    let server_response =
        tokio::time::timeout(E2E_TIMEOUT, request_handle.await_response()).await??;
    let tool_result = match server_response {
        ServerResult::CallToolResult(result) => result,
        other => return Err(format!("unexpected MCP response: {other:?}").into()),
    };
    command_response::decode_text(&tool_result.content[0].as_text().unwrap().text)
}

// Requirement: (GITMCP-001) | specs/git-mcp/spec.md#requirement-gitmcp-001-read-only-command-allowlist-and-alias-rejection
// Read-only status can report branch information without a write gate.
// Scenario: (GITMCP-001-a) | specs/git-mcp/spec.md#scenario-read-only-command-runs-without-a-gate
// The exact `log --oneline --all` request runs on the read-only server and returns the fixture commit.
// Scenario: (GITMCP-001-e) | specs/git-mcp/spec.md#scenario-status-branch-reporting-is-read-only
// Real Git returns branch and untracked-file information in short status.
// Requirement: (GITMCP-005) | specs/git-mcp/spec.md#requirement-gitmcp-005-globally-blocked-arguments
// The status exception does not allow branch creation or other dangerous flags.
// Scenario: (GITMCP-005-c) | specs/git-mcp/spec.md#scenario-status-branch-exception-is-command-specific
// Other commands still reject --branch and status still rejects destructive flags.
// Proves: the exact read-only log request and branch reporting work through MCP without weakening mutation guards.
// Flow: initialize and commit a real repository, create an untracked file, start the production stdio server, call `log --oneline --all` and short branch status, reject dangerous argument combinations, confirm the branch is unchanged, and close the client.
#[tokio::test]
async fn real_git_mcp_allows_status_branch_reporting() -> Result<(), Box<dyn std::error::Error>> {
    let repository = TempRepository::new()?;
    run_git(&repository.path, &["init", "--initial-branch=main"]).await?;
    run_git(
        &repository.path,
        &["config", "--local", "user.name", "git-mcp test"],
    )
    .await?;
    run_git(
        &repository.path,
        &["config", "--local", "user.email", "git-mcp@example.invalid"],
    )
    .await?;
    std::fs::write(repository.path.join("tracked.txt"), "committed fixture\n")?;
    run_git(&repository.path, &["add", "--", "tracked.txt"]).await?;
    run_git(&repository.path, &["commit", "-m", "initial"]).await?;
    std::fs::write(repository.path.join("untracked.txt"), "fixture\n")?;
    let (progress_tx, _progress_rx) = mpsc::unbounded_channel();
    let server = tokio::process::Command::new(env!("CARGO_BIN_EXE_git-mcp"));
    let mut client = RecordingClient { progress_tx }
        .serve(TokioChildProcess::new(server)?)
        .await?;
    let log = call_git_command(&client, "log", &["--oneline", "--all"], &repository.path).await?;
    assert!(log.is_success(), "log --oneline --all failed: {log:?}");
    assert!(
        log.output.concat().contains("initial"),
        "the read-only log request did not return the fixture commit: {log:?}"
    );
    let status = call_git_command(
        &client,
        "status",
        &["--short", "--branch"],
        &repository.path,
    )
    .await?;
    assert!(status.is_success(), "{status:?}");
    assert!(
        status
            .output
            .iter()
            .any(|line| line.starts_with("## ") && line.contains("main")),
        "{status:?}"
    );
    assert!(
        status
            .output
            .concat()
            .lines()
            .any(|line| line == "?? untracked.txt"),
        "{status:?}"
    );
    for (command, args) in [
        ("log", vec!["--branch"]),
        ("branch", vec!["--branch", "unexpected"]),
        ("status", vec!["--branch", "--force"]),
        ("status", vec!["--branch", "--discard-changes"]),
    ] {
        let rejected = call_git_command(&client, command, &args, &repository.path).await?;
        assert!(!rejected.is_success(), "{command} {args:?}: {rejected:?}");
        assert!(
            rejected.error.as_deref().unwrap().contains("Blocked"),
            "{rejected:?}"
        );
    }
    let status = call_git_command(
        &client,
        "status",
        &["--short", "--branch"],
        &repository.path,
    )
    .await?;
    assert!(status.output.iter().any(|line| line.contains("main")));
    client.close().await?;
    Ok(())
}

// Requirement: (GITS-003) | specs/git-support/spec.md#requirement-gits-003-explicit-host-remote-or-origin-parsing
// Configured origins in the supported HTTPS, scp-style SSH, and `ssh://` forms resolve to the same explicit repository identity.
// Scenario: (GITS-003-a) | specs/git-support/spec.md#scenario-supported-url-forms-parse-to-their-explicit-host
// The same allow-listed local branch-creation operation succeeds with HTTPS, `git@HOST:path`, and `ssh://` origins.
// Proves: all supported origin URL forms authorize the same explicit host identity without requiring a transfer.
// Flow: create a local repository with an origin, start production git-mcp with the matching shorthand allow-list, replace the origin with each supported URL form and call local branch creation through MCP, then close the client.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_git_mcp_accepts_supported_origin_url_forms_through_write_gate()
-> Result<(), Box<dyn std::error::Error>> {
    let repository = TempRepository::new()?;
    run_git(&repository.path, &["init", "--initial-branch=main"]).await?;
    run_git(
        &repository.path,
        &["config", "--local", "user.name", "git-mcp test"],
    )
    .await?;
    run_git(
        &repository.path,
        &["config", "--local", "user.email", "git-mcp@example.invalid"],
    )
    .await?;
    std::fs::write(repository.path.join("value.txt"), "fixture\n")?;
    run_git(&repository.path, &["add", "--", "value.txt"]).await?;
    run_git(&repository.path, &["commit", "-m", "initial"]).await?;
    run_git(
        &repository.path,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/example/stash-applier.git",
        ],
    )
    .await?;

    let home = tempfile::tempdir()?;
    let (progress_tx, _progress_rx) = mpsc::unbounded_channel();
    let server_command = Command::new(env!("CARGO_BIN_EXE_git-mcp")).configure(|command| {
        command
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", home.path())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_ALLOW_PROTOCOL", "file")
            .env("LC_ALL", "C")
            .arg("--write")
            .arg("--allow-repo")
            .arg("example/stash-applier")
            .arg("--timeout-seconds")
            .arg(SERVER_TIMEOUT_SECONDS.to_string())
            .current_dir(env!("CARGO_MANIFEST_DIR"));
    });
    let mut client = RecordingClient { progress_tx }
        .serve(TokioChildProcess::new(server_command)?)
        .await?;

    for (url, branch) in [
        (
            "https://user@github.com/example/stash-applier.git/",
            "origin-https",
        ),
        ("git@github.com:example/stash-applier.git", "origin-scp-ssh"),
        (
            "ssh://git@github.com/example/stash-applier.git",
            "origin-ssh-url",
        ),
    ] {
        run_git(&repository.path, &["remote", "set-url", "origin", url]).await?;
        let result =
            call_git_command(&client, "switch", &["--create", branch], &repository.path).await?;
        assert!(
            result.is_success(),
            "origin {url:?} did not authorize local branch creation: {result:?}"
        );
    }

    tokio::time::timeout(CLEANUP_TIMEOUT, client.close())
        .await
        .map_err(|_| "timed out closing git-mcp client")??;
    Ok(())
}

// Requirement: (GITS-002) | specs/git-support/spec.md#requirement-gits-002-allow-list-parsing
// Startup reports malformed allow-list values with the canonical value-bearing diagnostic.
// Scenario: (GITS-002-e) | specs/git-support/spec.md#scenario-the-allow-list-normalizes-at-startup
// A malformed startup value fails with the exact `invalid --allow-repo value: <value>` expression.
// Proves: the production binary rejects a known malformed value without replacing the canonical diagnostic with a generic startup error.
// Flow: start production git-mcp with the non-secret malformed value `owner`, assert startup fails and the exact canonical diagnostic includes that value, then release the fixture directory.
#[tokio::test]
async fn real_git_mcp_reports_canonical_malformed_allow_repo_value()
-> Result<(), Box<dyn std::error::Error>> {
    let directory = TempRepository::new()?;
    let output = Command::new(env!("CARGO_BIN_EXE_git-mcp"))
        .arg("--write")
        .arg("--allow-repo")
        .arg("owner")
        .arg("--timeout-seconds")
        .arg(SERVER_TIMEOUT_SECONDS.to_string())
        .current_dir(&directory.path)
        .output()
        .await?;
    assert!(
        !output.status.success(),
        "malformed --allow-repo unexpectedly started git-mcp"
    );
    let diagnostic = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        diagnostic.contains("invalid --allow-repo value: owner"),
        "startup omitted the exact canonical malformed-value diagnostic: {diagnostic:?}"
    );
    Ok(())
}

async fn run_stash_push_apply_e2e() -> Result<(), Box<dyn std::error::Error>> {
    let repository = TempRepository::new()?;
    run_git(&repository.path, &["init"]).await?;
    run_git(
        &repository.path,
        &["config", "--local", "user.name", "git-mcp test"],
    )
    .await?;
    run_git(
        &repository.path,
        &["config", "--local", "user.email", "git-mcp@example.invalid"],
    )
    .await?;

    let tracked_file = repository.path.join("value.txt");
    std::fs::write(&tracked_file, "v1\n")?;
    run_git(&repository.path, &["add", "--", "value.txt"]).await?;
    run_git(&repository.path, &["commit", "-m", "v1"]).await?;

    std::fs::write(&tracked_file, "v2\n")?;
    run_git(&repository.path, &["add", "--", "value.txt"]).await?;
    assert_eq!(
        read_index_file(&repository.path, "value.txt").await?,
        "v2\n"
    );
    std::fs::write(&tracked_file, "v3\n")?;
    let untracked_file = repository.path.join("new.txt");
    std::fs::write(&untracked_file, "new\n")?;
    run_git(
        &repository.path,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/example/stash-applier.git",
        ],
    )
    .await?;
    assert_eq!(std::fs::read_to_string(&tracked_file)?, "v3\n");
    assert_eq!(std::fs::read_to_string(&untracked_file)?, "new\n");

    let (progress_tx, mut progress_rx) = mpsc::unbounded_channel();
    let client_handler = RecordingClient { progress_tx };
    let server_command =
        tokio::process::Command::new(env!("CARGO_BIN_EXE_git-mcp")).configure(|command| {
            command
                .arg("--write")
                .arg("--allow-repo")
                .arg("example/stash-applier")
                .arg("--timeout-seconds")
                .arg(SERVER_TIMEOUT_SECONDS.to_string())
                .current_dir(env!("CARGO_MANIFEST_DIR"));
        });
    let transport = TokioChildProcess::new(server_command)?;
    let mut client = client_handler.serve(transport).await?;

    for (command, args) in [
        ("switch", ["-c", "discard-switch", "--discard-changes"]),
        ("checkout", ["-b", "discard-checkout", "--discard-changes"]),
    ] {
        let result = call_git_command(&client, command, &args, &repository.path).await?;
        assert!(
            !result.is_success(),
            "unexpectedly allowed git {command} {args:?}"
        );
        assert!(
            result
                .error
                .as_deref()
                .is_some_and(|error| error.contains("discard-changes")),
            "unexpected branch safety error for git {command} {args:?}: {result:?}"
        );
    }

    let safe_branch_result = call_git_command(
        &client,
        "switch",
        &["--create", "safe-branch"],
        &repository.path,
    )
    .await?;
    assert!(
        safe_branch_result.is_success(),
        "safe branch creation failed: {safe_branch_result:?}"
    );
    while progress_rx.try_recv().is_ok() {}

    let push_request = CallToolRequestParams::new("git_command").with_arguments(
        serde_json::json!({
            "command": "stash",
            "args": ["push", "--include-untracked", "--message", "opencode-branch-setup"],
            "cwd": repository.path.to_string_lossy(),
        })
        .as_object()
        .expect("stash-push arguments should be a JSON object")
        .clone(),
    );
    let push_handle = client
        .peer()
        .send_cancellable_request(
            ClientRequest::CallToolRequest(CallToolRequest::new(push_request)),
            Default::default(),
        )
        .await?;
    let push_progress_token = push_handle.progress_token.clone();
    let push_response = tokio::time::timeout(E2E_TIMEOUT, push_handle.await_response()).await??;
    let push_result = match push_response {
        ServerResult::CallToolResult(result) => result,
        other => return Err(format!("unexpected MCP response: {other:?}").into()),
    };
    let push_result: CmdResult =
        command_response::decode_text(&push_result.content[0].as_text().unwrap().text)?;
    assert!(
        push_result.is_success(),
        "stash push failed: {push_result:?}"
    );
    assert!(push_result.error.is_none());
    assert_eq!(std::fs::read_to_string(&tracked_file)?, "v1\n");
    assert!(!untracked_file.exists());
    assert_eq!(
        read_index_file(&repository.path, "value.txt").await?,
        "v1\n"
    );

    while let Ok(notification) = progress_rx.try_recv() {
        assert_eq!(notification.progress_token, push_progress_token);
    }

    let request = CallToolRequestParams::new("git_command").with_arguments(
        serde_json::json!({
            "command": "stash",
            "args": ["apply", "--index"],
            "cwd": repository.path.to_string_lossy(),
        })
        .as_object()
        .expect("stash-apply arguments should be a JSON object")
        .clone(),
    );
    let request_handle = client
        .peer()
        .send_cancellable_request(
            ClientRequest::CallToolRequest(CallToolRequest::new(request)),
            Default::default(),
        )
        .await?;
    let progress_token = request_handle.progress_token.clone();
    let server_response =
        tokio::time::timeout(E2E_TIMEOUT, request_handle.await_response()).await??;

    let tool_result = match server_response {
        ServerResult::CallToolResult(result) => result,
        other => return Err(format!("unexpected MCP response: {other:?}").into()),
    };
    let command_result: CmdResult =
        command_response::decode_text(&tool_result.content[0].as_text().unwrap().text)?;
    assert!(
        command_result.is_success(),
        "stash apply failed: {command_result:?}"
    );
    assert!(command_result.error.is_none());
    assert_eq!(std::fs::read_to_string(&tracked_file)?, "v3\n");
    assert_eq!(std::fs::read_to_string(&untracked_file)?, "new\n");

    assert_eq!(
        read_index_file(&repository.path, "value.txt").await?,
        "v2\n"
    );

    while let Ok(notification) = progress_rx.try_recv() {
        assert_eq!(notification.progress_token, progress_token);
    }

    tokio::time::timeout(CLEANUP_TIMEOUT, client.close())
        .await
        .map_err(|_| "timed out closing git-mcp client")??;
    Ok(())
}

#[cfg(unix)]
async fn run_pull_e2e() -> Result<(), Box<dyn std::error::Error>> {
    let remote = TempRepository::new()?;
    run_git(&remote.path, &["init", "--bare"]).await?;

    let seed = TempRepository::new()?;
    run_git(&seed.path, &["init"]).await?;
    run_git(
        &seed.path,
        &["config", "--local", "user.name", "git-mcp test"],
    )
    .await?;
    run_git(
        &seed.path,
        &["config", "--local", "user.email", "git-mcp@example.invalid"],
    )
    .await?;
    std::fs::write(seed.path.join("value.txt"), "v1\n")?;
    run_git(&seed.path, &["add", "--", "value.txt"]).await?;
    run_git(&seed.path, &["commit", "-m", "v1"]).await?;
    run_git(&seed.path, &["branch", "-M", "main"]).await?;
    let remote_path = remote.path.to_string_lossy().into_owned();
    run_git(
        &seed.path,
        &["remote", "add", "origin", remote_path.as_str()],
    )
    .await?;
    run_git(&seed.path, &["push", "origin", "main"]).await?;
    std::fs::write(seed.path.join("value.txt"), "v2\n")?;
    run_git(&seed.path, &["add", "--", "value.txt"]).await?;
    run_git(&seed.path, &["commit", "-m", "v2"]).await?;
    run_git(&seed.path, &["push", "origin", "main"]).await?;
    run_git(&remote.path, &["symbolic-ref", "HEAD", "refs/heads/main"]).await?;

    let repository = TempRepository::new()?;
    run_git(&repository.path, &["clone", remote_path.as_str(), "."]).await?;
    run_git(&repository.path, &["reset", "--hard", "HEAD~1"]).await?;
    let fake_origin = "https://github.com/example/pull-repo.git";
    run_git(
        &repository.path,
        &["remote", "set-url", "origin", fake_origin],
    )
    .await?;
    run_git(
        &repository.path,
        &[
            "config",
            "--local",
            "remote.origin.testRoute",
            remote_path.as_str(),
        ],
    )
    .await?;
    assert_eq!(
        std::fs::read_to_string(repository.path.join("value.txt"))?,
        "v1\n"
    );

    let (progress_tx, mut progress_rx) = mpsc::unbounded_channel();
    let client_handler = RecordingClient { progress_tx };
    let home = tempfile::tempdir()?;
    let git_shim = GitPullShim::new()?;
    let shim_path = format!(
        "{}:/usr/bin:/bin",
        git_shim.path.parent().unwrap().display()
    );
    let server_command =
        tokio::process::Command::new(env!("CARGO_BIN_EXE_git-mcp")).configure(|command| {
            command
                .env_clear()
                .env("PATH", shim_path)
                .env("HOME", home.path())
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_TERMINAL_PROMPT", "0")
                .env("GIT_ALLOW_PROTOCOL", "file")
                .env("LC_ALL", "C")
                .env("MCP_GIT_SHIM_LOG", &git_shim.log_path)
                .arg("--write")
                .arg("--allow-repo")
                .arg("example/pull-repo")
                .arg("--allow-repo")
                .arg("example/ambiguous-push-repo")
                .arg("--timeout-seconds")
                .arg(SERVER_TIMEOUT_SECONDS.to_string())
                .current_dir(env!("CARGO_MANIFEST_DIR"));
        });
    let transport = TokioChildProcess::new(server_command)?;
    let mut client = client_handler.serve(transport).await?;

    for args in [
        ["origin", "+main:topic"],
        ["origin", "-p"],
        ["origin", "-pt"],
        ["origin", "--prune-tags"],
        ["origin", "--prune-tags=refs/tags/*"],
    ] {
        let result = call_git_command(&client, "fetch", &args, &repository.path).await?;
        assert!(
            !result.is_success(),
            "unexpectedly allowed git fetch {args:?}"
        );
        assert!(
            result
                .error
                .as_deref()
                .is_some_and(|error| error.contains("Blocked git fetch")),
            "unexpected fetch validation error for {args:?}: {result:?}"
        );
    }
    assert_eq!(
        std::fs::read_to_string(repository.path.join("value.txt"))?,
        "v1\n"
    );

    let request = CallToolRequestParams::new("git_command").with_arguments(
        serde_json::json!({
            "command": "pull",
            "args": ["--ff-only"],
            "cwd": repository.path.to_string_lossy(),
        })
        .as_object()
        .expect("pull arguments should be a JSON object")
        .clone(),
    );
    let request_handle = client
        .peer()
        .send_cancellable_request(
            ClientRequest::CallToolRequest(CallToolRequest::new(request)),
            Default::default(),
        )
        .await?;
    let progress_token = request_handle.progress_token.clone();
    let server_response =
        tokio::time::timeout(E2E_TIMEOUT, request_handle.await_response()).await??;
    let tool_result = match server_response {
        ServerResult::CallToolResult(result) => result,
        other => return Err(format!("unexpected MCP response: {other:?}").into()),
    };
    let command_result: CmdResult =
        command_response::decode_text(&tool_result.content[0].as_text().unwrap().text)?;
    assert!(
        command_result.is_success(),
        "pull failed: {command_result:?}"
    );
    assert!(command_result.error.is_none());
    assert_eq!(
        std::fs::read_to_string(repository.path.join("value.txt"))?,
        "v2\n"
    );
    assert_eq!(git_shim.read_transfers()?, "pull <--ff-only>\n");

    while let Ok(notification) = progress_rx.try_recv() {
        assert_eq!(notification.progress_token, progress_token);
    }

    let fake_upstream = "https://github.com/example/unapproved-pull-repo.git";
    run_git(
        &repository.path,
        &["remote", "add", "upstream", fake_upstream],
    )
    .await?;
    run_git(
        &repository.path,
        &["config", "--local", "branch.main.remote", "upstream"],
    )
    .await?;
    run_git(
        &repository.path,
        &["config", "--local", "branch.main.merge", "refs/heads/main"],
    )
    .await?;
    let unvalidated_remote_result =
        call_git_command(&client, "pull", &["--ff-only"], &repository.path).await?;
    assert!(!unvalidated_remote_result.is_success());
    assert!(
        unvalidated_remote_result
            .error
            .as_deref()
            .is_some_and(|error| { error.contains("outside allowed repository") })
    );

    run_git(
        &repository.path,
        &["config", "--local", "branch.main.remote", "origin"],
    )
    .await?;

    let unapproved_push_result =
        call_git_command(&client, "push", &["upstream", "main"], &repository.path).await?;
    assert!(!unapproved_push_result.is_success());
    assert!(
        unapproved_push_result
            .error
            .as_deref()
            .is_some_and(|error| {
                error.contains("outside allowed repository")
                    && error.contains("configured remote upstream")
            })
    );

    let unapproved_fetch_result =
        call_git_command(&client, "fetch", &["upstream"], &repository.path).await?;
    assert!(!unapproved_fetch_result.is_success());
    assert!(
        unapproved_fetch_result
            .error
            .as_deref()
            .is_some_and(|error| error.contains("outside allowed repository"))
    );

    let raw_url_push_result =
        call_git_command(&client, "push", &[fake_origin, "main"], &repository.path).await?;
    assert!(!raw_url_push_result.is_success());
    assert!(
        raw_url_push_result
            .error
            .as_deref()
            .is_some_and(|error| error.contains("configured remote name"))
    );

    let unapproved_push_url = "https://github.com/example/unapproved-pushurl.git";
    run_git(
        &repository.path,
        &[
            "config",
            "--local",
            "remote.origin.pushurl",
            unapproved_push_url,
        ],
    )
    .await?;
    let pushurl_result =
        call_git_command(&client, "push", &["origin", "main"], &repository.path).await?;
    assert!(!pushurl_result.is_success());
    assert!(pushurl_result.error.as_deref().is_some_and(|error| {
        error.contains("outside allowed repository") && error.contains("configured remote origin")
    }));

    run_git(
        &repository.path,
        &["config", "--local", "--unset-all", "remote.origin.pushurl"],
    )
    .await?;
    let unapproved_multiple_url = "https://github.com/example/unapproved-multiple.git";
    run_git(
        &repository.path,
        &[
            "config",
            "--local",
            "--add",
            "remote.origin.url",
            unapproved_multiple_url,
        ],
    )
    .await?;
    let multiple_url_result =
        call_git_command(&client, "push", &["origin", "main"], &repository.path).await?;
    assert!(!multiple_url_result.is_success());
    assert!(
        multiple_url_result
            .error
            .as_deref()
            .is_some_and(|error| error.contains("outside allowed repository"))
    );

    run_git(
        &repository.path,
        &["config", "--local", "--unset-all", "remote.origin.url"],
    )
    .await?;
    run_git(
        &repository.path,
        &[
            "config",
            "--local",
            "--add",
            "remote.origin.url",
            fake_origin,
        ],
    )
    .await?;
    let ambiguous_url = "https://github.com/example/ambiguous-push-repo.git";
    run_git(
        &repository.path,
        &[
            "config",
            "--local",
            "--add",
            "remote.origin.url",
            ambiguous_url,
        ],
    )
    .await?;
    let ambiguous_result =
        call_git_command(&client, "push", &["origin", "main"], &repository.path).await?;
    assert!(!ambiguous_result.is_success());
    assert!(
        ambiguous_result.error.as_deref().is_some_and(|error| {
            error.contains("ambiguous destinations") && error.contains("configured remote origin")
        }),
        "unexpected ambiguous-destination error: {ambiguous_result:?}"
    );

    std::fs::write(repository.path.join("untracked.txt"), "blocked\n")?;
    let blocked_result =
        call_git_command(&client, "pull", &["--ff-only"], &repository.path).await?;
    assert!(!blocked_result.is_success());
    assert!(
        blocked_result
            .error
            .as_deref()
            .is_some_and(|error| error.contains("working directory must be clean"))
    );

    tokio::time::timeout(CLEANUP_TIMEOUT, client.close())
        .await
        .map_err(|_| "timed out closing git-mcp client")??;
    Ok(())
}

// Requirement: (GITMCP-004) | specs/git-mcp/spec.md#requirement-gitmcp-004-constrained-stash-operations
// captures the prescribed branch setup stash
// Scenario: (GITMCP-004-a) | specs/git-mcp/spec.md#scenario-the-exact-branch-setup-stash-push-runs
// captures the prescribed branch setup stash
// Scenario: (GITMCP-004-c) | specs/git-mcp/spec.md#scenario-latest-stash-apply-with-index-runs
// restores the latest stash with its index
// Requirement: (GITMCP-003) | specs/git-mcp/spec.md#requirement-gitmcp-003-constrained-branch-setup-and-clean-main-fast-forward-pull
// creates the requested safe branch
// Scenario: (GITMCP-003-a) | specs/git-mcp/spec.md#scenario-branch-creation-with-write-runs
// creates the requested safe branch
// Requirement: (TRANS-001) | specs/transport/spec.md#requirement-trans-001-stdio-default-transport
// exercises the default stdio boundary
// Scenario: (TRANS-001-a) | specs/transport/spec.md#scenario-a-server-started-without-bind-serves-over-stdio
// exercises the default stdio boundary
// Requirement: (GITMCP-005) | specs/git-mcp/spec.md#requirement-gitmcp-005-globally-blocked-arguments
// Branch setup cannot discard existing workspace changes.
// Scenario: (GITMCP-005-a) | specs/git-mcp/spec.md#scenario-branch-discard-changes-forms-are-blocked
// Switch and checkout branch creation reject --discard-changes before execution.
// Proves: constrained stash push and apply with branch setup run correctly over stdio with the write gate
// Flow: start git-mcp --write --allow-repo example/stash-applier over stdio; branch setups with the tested --discard-changes forms return safety errors, safe branch creation runs, then the exact stash push vector captures the tracked/staged/untracked state and the exact no-reference stash apply --index form restores everything
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_git_mcp_pushes_and_applies_stash_in_allowed_repository() {
    tokio::time::timeout(E2E_TIMEOUT, run_stash_push_apply_e2e())
        .await
        .expect("the git-mcp stash-apply test must finish promptly")
        .expect("real git-mcp stash-apply test failed");
}

// Requirement: (GITMCP-003) | specs/git-mcp/spec.md#requirement-gitmcp-003-constrained-branch-setup-and-clean-main-fast-forward-pull
// fast-forwards only the approved clean main
// Scenario: (GITMCP-003-d) | specs/git-mcp/spec.md#scenario-pull-requires-exact-flags-clean-state-main-branch-and-an-allowed-remote
// fast-forwards only the approved clean main
// Scenario: (GITMCP-003-f) | specs/git-mcp/spec.md#scenario-untracked-working-directory-blocks-pull
// refuses pull with untracked changes
// Scenario: (GITMCP-003-h) | specs/git-mcp/spec.md#scenario-unallowlisted-main-remote-blocks-pull
// rejects an unapproved main remote
// Requirement: (GITMCP-002) | specs/git-mcp/spec.md#requirement-gitmcp-002-write-operations-and-the-allow-repo-transfer-gate
// rejects unsafe fetch forms
// Scenario: (GITMCP-002-h) | specs/git-mcp/spec.md#scenario-selected-fetch-options-and-refspecs-are-blocked
// rejects unsafe fetch forms
// Scenario: (GITMCP-002-m) | specs/git-mcp/spec.md#scenario-unallowlisted-fetch-remote-is-blocked
// `fetch upstream` is rejected when its configured fetch URL is outside the allow-list.
// Scenario: (GITMCP-002-d) | specs/git-mcp/spec.md#scenario-raw-url-push-targets-are-blocked
// rejects raw URL transfer targets
// Scenario: (GITMCP-002-e) | specs/git-mcp/spec.md#scenario-unallowlisted-push-urls-are-blocked
// An origin pushurl outside the allow-list blocks the push.
// Scenario: (GITMCP-002-f) | specs/git-mcp/spec.md#scenario-configured-remote-outside-allow-list-url-is-blocked
// An additional origin URL outside the allow-list blocks the push.
// Scenario: (GITMCP-002-g) | specs/git-mcp/spec.md#scenario-ambiguous-destinations-are-blocked
// rejects multiple effective destinations
// Requirement: (TRANS-001) | specs/transport/spec.md#requirement-trans-001-stdio-default-transport
// exercises the default stdio boundary
// Scenario: (TRANS-001-a) | specs/transport/spec.md#scenario-a-server-started-without-bind-serves-over-stdio
// exercises the default stdio boundary
// Requirement: (GITS-002) | specs/git-support/spec.md#requirement-gits-002-allow-list-parsing
// Valid repeatable shorthand allow-list values are normalized and accepted at startup.
// Scenario: (GITS-002-e) | specs/git-support/spec.md#scenario-the-allow-list-normalizes-at-startup
// Both valid repeated values are recognized, including the second identity used to prove an ambiguous destination.
// Proves: constrained pull fast-forwards clean main and rejects unsafe fetch and push forms, including unallowlisted configured transfer destinations, over stdio; both valid repeated shorthand allow-list values are accepted.
// Flow: start git-mcp --write with --allow-repo example/pull-repo and --allow-repo example/ambiguous-push-repo over stdio; selected blocked fetch forms are rejected without touching the tree; pull --ff-only fast-forwards a clean main to v2; an unallowlisted branch.main.remote blocks pull; push and fetch to an unallowlisted configured upstream, a raw URL push target, an unapproved pushurl, and an additional outside-allow-list origin URL are blocked; replacing that outside URL with a second allow-listed URL proves both configured destinations match the repeated allow-list values but remain ambiguous; an untracked working-tree change blocks pull.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_git_mcp_pulls_clean_main_before_branch_setup() {
    tokio::time::timeout(E2E_TIMEOUT, run_pull_e2e())
        .await
        .expect("the real git-mcp pull test must finish promptly")
        .expect("real git-mcp pull test failed");
}
