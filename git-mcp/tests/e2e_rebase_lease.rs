#![cfg(unix)]
#![expect(
    clippy::too_many_lines,
    reason = "consolidated end-to-end scenarios are long by design"
)]

//! Production-boundary coverage for safe rebase, reset, and leased-push flows.

#[path = "../../cmd-mcp/tests/support/command_response.rs"]
mod command_response;

use std::future::Future;
use std::path::{Path, PathBuf};
use std::time::Duration;

use cmd_mcp::CmdResult;
use rmcp::handler::client::ClientHandler;
use rmcp::model::{CallToolRequest, CallToolRequestParams, ClientRequest, ServerResult};
use rmcp::service::{RoleClient, RunningService, ServiceExt};
use rmcp::transport::TokioChildProcess;
use tokio::process::Command;

const ALLOWED_REPOSITORY: &str = "example.invalid/example/rebase-workflows";
const REMOTE_URL: &str = "https://example.invalid/example/rebase-workflows.git";
const BLOCKED_REMOTE_URL: &str = "https://foreign.invalid/elsewhere/not-allowed.git";
const SPOOFED_PATH_REMOTE_URL: &str =
    "https://unapproved.invalid/redirect@example.invalid/example/rebase-workflows.git";
const SPOOFED_AUTHORITY_CREDENTIALS_REMOTE_URL: &str = "https://synthetic-spoof-user:synthetic-spoof-password@unapproved.invalid/redirect@example.invalid/example/rebase-workflows.git";
const SPOOFED_QUERY_REMOTE_URL: &str = "https://unapproved.invalid/redirect@example.invalid/example/rebase-workflows.git?token=synthetic-query-token";
const SPOOFED_FRAGMENT_REMOTE_URL: &str = "https://unapproved.invalid/redirect@example.invalid/example/rebase-workflows.git#synthetic-fragment";
const DOT_SEGMENT_REMOTE_URL: &str = "https://example.invalid/../rebase-workflows.git";
const PERCENT_ESCAPE_REMOTE_URL: &str = "https://example.invalid/%2e/rebase-workflows.git";
const EMPTY_SEGMENT_REMOTE_URL: &str = "https://example.invalid//example/rebase-workflows.git";
const BACKSLASH_REMOTE_URL: &str = "https://example.invalid/example\\rebase-workflows.git";
const USERINFO_REMOTE_URL: &str = "https://synthetic-transfer-user:synthetic-transfer-password@example.invalid/example/rebase-workflows.git/";
const SERVER_TIMEOUT_SECONDS: &str = "60";
const E2E_TIMEOUT: Duration = Duration::from_secs(60);
const CLEANUP_TIMEOUT: Duration = Duration::from_secs(5);

type TestResult<T> = Result<T, Box<dyn std::error::Error>>;

struct TempRepository {
    _directory: tempfile::TempDir,
    path: PathBuf,
}

impl TempRepository {
    fn new() -> std::io::Result<Self> {
        let directory = tempfile::tempdir()?;
        Ok(Self {
            path: directory.path().to_path_buf(),
            _directory: directory,
        })
    }

    async fn git(&self, args: &[&str]) -> TestResult<()> {
        run_git(&self.path, args).await
    }

    async fn output(&self, args: &[&str]) -> TestResult<std::process::Output> {
        run_git_output(&self.path, args).await
    }

    async fn text(&self, args: &[&str]) -> TestResult<String> {
        git_text(&self.path, args).await
    }

    async fn bytes(&self, args: &[&str]) -> TestResult<Vec<u8>> {
        git_bytes(&self.path, args).await
    }

    async fn head(&self) -> TestResult<String> {
        self.text(&["rev-parse", "HEAD"]).await
    }

    async fn tree(&self) -> TestResult<String> {
        self.text(&["rev-parse", "HEAD^{tree}"]).await
    }

    async fn refs(&self) -> TestResult<String> {
        self.text(&["for-each-ref", "--format=%(refname) %(objectname)"])
            .await
    }

    async fn commit(&self, path: &str, contents: &str, message: &str) -> TestResult<String> {
        commit_file(&self.path, path, contents, message).await
    }
}

// Every child gets a temporary HOME, no inherited Git config, and file-only
// transport. Native Git commands borrow a per-command TempDir; the standard
// MCP fixture owns its HOME and empty fallback cwd for the server's lifetime.
fn configure_test_git_environment(command: &mut Command, home: &Path) {
    command
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", home)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ALLOW_PROTOCOL", "file")
        .env("LC_ALL", "C");
}

// Keep approved public-shaped URLs in repository config. The test shim records
// the production transfer argv, then routes only that native transfer locally;
// its preflight `remote get-url` calls pass through unchanged.
const GIT_TRANSFER_SHIM: &str = r#"#!/usr/bin/env bash
set -eo pipefail

readonly real_git=/usr/bin/git
original=("$@")
if [[ -n "${MCP_GIT_COMMAND_LOG:-}" ]]; then
    {
        printf 'argv'
        for arg in "${original[@]}"; do
            printf ' <%s>' "$arg"
        done
        printf ' <git-config-count=%s> <git-config-key0=%s> <git-config-value0=%s> <git-config-key1=%s> <git-config-value1=%s> <git-mcp-remote-mirror=%s>' \
            "${GIT_CONFIG_COUNT:-}" \
            "${GIT_CONFIG_KEY_0:-}" \
            "${GIT_CONFIG_VALUE_0:-}" \
            "${GIT_CONFIG_KEY_1:-}" \
            "${GIT_CONFIG_VALUE_1:-}" \
            "${GIT_MCP_REMOTE_MIRROR:-}"
        if [[ ${git_dir+x} ]]; then
            printf ' <lowercase-git-dir-present>'
        fi
        printf '\n'
    } >> "$MCP_GIT_COMMAND_LOG"
fi
prefix=()
repo=''
while (($#)); do
    case "$1" in
        -C|-c)
            option=$1
            value=$2
            prefix+=("$option" "$value")
            if [[ "$option" == -C ]]; then
                repo=$value
            fi
            shift 2
            ;;
        --config-env=*)
            prefix+=("$1")
            shift
            ;;
        *)
            break
            ;;
    esac
done

if (($# == 0)); then
    exec "$real_git" "${original[@]}"
fi
subcommand=$1
shift
subargs=("$@")
if [[ "$subcommand" == push || "$subcommand" == fetch || "$subcommand" == pull ]]; then
    {
        printf '%s' "$subcommand"
        for arg in "${subargs[@]}"; do
            printf ' <%s>' "$arg"
        done
        printf '\n'
    } >> "${MCP_GIT_SHIM_LOG:?}"
fi

remote=''
if [[ "$subcommand" == push || "$subcommand" == fetch ]]; then
    end_of_options=false
    for arg in "${subargs[@]}"; do
        if [[ "$end_of_options" == false && "$arg" == -- ]]; then
            end_of_options=true
            continue
        fi
        if [[ "$end_of_options" == false && ( "$arg" == -u || "$arg" == --set-upstream || "$arg" == --no-verify || "$arg" == --force-with-lease=* || "$arg" == -* ) ]]; then
            continue
        fi
        remote=$arg
        break
    done
elif [[ "$subcommand" == pull && -n "$repo" ]]; then
    branch=$("$real_git" -C "$repo" branch --show-current)
    if [[ -n "$branch" ]]; then
        remote=$("$real_git" -C "$repo" config --local --get "branch.${branch}.remote" 2>/dev/null || true)
    fi
fi

if [[ -z "$remote" && -n "$repo" && ( "$subcommand" == push || "$subcommand" == fetch ) ]]; then
    branch=$("$real_git" -C "$repo" branch --show-current)
    if [[ -n "$branch" && "$subcommand" == push ]]; then
        remote=$("$real_git" -C "$repo" config --local --get "branch.${branch}.pushRemote" 2>/dev/null || true)
        if [[ -z "$remote" ]]; then
            remote=$("$real_git" -C "$repo" config --local --get remote.pushDefault 2>/dev/null || true)
        fi
    fi
    if [[ -z "$remote" && -n "$branch" ]]; then
        remote=$("$real_git" -C "$repo" config --local --get "branch.${branch}.remote" 2>/dev/null || true)
    fi
    if [[ -z "$remote" ]]; then
        remote=origin
    fi
fi

if [[ -n "$repo" && -n "$remote" ]]; then
    route=$("$real_git" -C "$repo" config --local --get "remote.${remote}.testRoute" 2>/dev/null || true)
    if [[ -n "$route" ]]; then
        source_url=''
        if [[ "$subcommand" == push ]]; then
            source_url=$("$real_git" -C "$repo" config --local --get "remote.${remote}.pushurl" 2>/dev/null || true)
        fi
        if [[ -z "$source_url" ]]; then
            source_url=$("$real_git" -C "$repo" config --local --get "remote.${remote}.url" 2>/dev/null || true)
        fi
        if [[ -n "$source_url" ]]; then
            prefix+=(-c protocol.file.allow=always -c "url.file://${route}.insteadOf=${source_url}")
        fi
    fi
fi

# A gate regression must never turn this test fixture into an outbound
# request. The transfer log above observes native attempts; only file routes
# are permitted if a transfer reaches Git.
if [[ "$subcommand" == push || "$subcommand" == fetch || "$subcommand" == pull ]]; then
    export GIT_ALLOW_PROTOCOL=file
fi

exec "$real_git" "${prefix[@]}" "$subcommand" "${subargs[@]}"
"#;

struct GitTransferShim {
    _directory: tempfile::TempDir,
    path: PathBuf,
    log_path: PathBuf,
    command_log_path: PathBuf,
}

impl GitTransferShim {
    fn new() -> std::io::Result<Self> {
        use std::os::unix::fs::PermissionsExt;

        let directory = tempfile::tempdir()?;
        let path = directory.path().join("git");
        std::fs::write(&path, GIT_TRANSFER_SHIM)?;
        let mut permissions = std::fs::metadata(&path)?.permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&path, permissions)?;
        Ok(Self {
            log_path: directory.path().join("transfers.log"),
            command_log_path: directory.path().join("commands.log"),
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

    fn read_commands(&self) -> std::io::Result<String> {
        match std::fs::read_to_string(&self.command_log_path) {
            Ok(contents) => Ok(contents),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
            Err(error) => Err(error),
        }
    }
}

fn configure_server_git_environment(command: &mut Command, home: &Path, shim: &GitTransferShim) {
    configure_test_git_environment(command, home);
    let path = format!("{}:/usr/bin:/bin", shim.path.parent().unwrap().display());
    command
        .env("PATH", path)
        .env("MCP_GIT_SHIM_LOG", &shim.log_path)
        .env("MCP_GIT_COMMAND_LOG", &shim.command_log_path);
}

#[derive(Clone)]
struct TestClient;

impl ClientHandler for TestClient {
    fn on_progress(
        &self,
        _params: rmcp::model::ProgressNotificationParam,
        _context: rmcp::service::NotificationContext<RoleClient>,
    ) -> impl Future<Output = ()> + Send + '_ {
        std::future::ready(())
    }
}

struct ClientFixture {
    service: RunningService<RoleClient, TestClient>,
    _home: tempfile::TempDir,
    _sandbox: tempfile::TempDir,
    git_shim: GitTransferShim,
}

impl ClientFixture {
    async fn call_args(
        &self,
        command: &str,
        args: &[String],
        repository: &TempRepository,
    ) -> TestResult<CmdResult> {
        self.call_args_with_cwd(command, args, &repository.path)
            .await
    }

    async fn call_args_with_cwd(
        &self,
        command: &str,
        args: &[String],
        cwd: &Path,
    ) -> TestResult<CmdResult> {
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
        let request_handle = tokio::time::timeout(
            E2E_TIMEOUT,
            self.service.peer().send_cancellable_request(
                ClientRequest::CallToolRequest(CallToolRequest::new(request)),
                Default::default(),
            ),
        )
        .await??;
        let response = tokio::time::timeout(E2E_TIMEOUT, request_handle.await_response()).await??;
        let result = match response {
            ServerResult::CallToolResult(result) => result,
            other => return Err(format!("unexpected MCP response: {other:?}").into()),
        };
        command_response::decode_text(&result.content[0].as_text().unwrap().text)
    }

    async fn call(
        &self,
        command: &str,
        args: &[&str],
        repository: &TempRepository,
    ) -> TestResult<CmdResult> {
        self.call_args(
            command,
            &args
                .iter()
                .map(|arg| (*arg).to_string())
                .collect::<Vec<_>>(),
            repository,
        )
        .await
    }

    async fn ok(
        &self,
        command: &str,
        args: &[&str],
        repository: &TempRepository,
    ) -> TestResult<()> {
        let result = self.call(command, args, repository).await?;
        assert!(result.is_success(), "{command} {args:?} failed: {result:?}");
        Ok(())
    }

    async fn ok_args(
        &self,
        command: &str,
        args: &[String],
        repository: &TempRepository,
    ) -> TestResult<()> {
        let result = self.call_args(command, args, repository).await?;
        assert!(result.is_success(), "{command} {args:?} failed: {result:?}");
        Ok(())
    }

    async fn close(self) -> TestResult<()> {
        let Self {
            service,
            _home,
            _sandbox,
            git_shim: _git_shim,
        } = self;
        let mut shutdown = tokio::spawn(async move {
            let mut client = service;
            client.close().await
        });
        match tokio::time::timeout(CLEANUP_TIMEOUT, &mut shutdown).await {
            Ok(result) => {
                result??;
                Ok(())
            }
            Err(_) => {
                shutdown.abort();
                let _ = shutdown.await;
                Err("timed out closing git-mcp client; aborted graceful shutdown".into())
            }
        }
    }
}

async fn start_client(write: bool) -> TestResult<ClientFixture> {
    start_client_with_cwd(write, None).await
}

async fn start_client_at(write: bool, cwd: &Path) -> TestResult<ClientFixture> {
    start_client_with_cwd(write, Some(cwd)).await
}

async fn start_client_with_cwd(write: bool, cwd: Option<&Path>) -> TestResult<ClientFixture> {
    start_client_with_environment(write, cwd, &[]).await
}

async fn start_client_with_environment(
    write: bool,
    cwd: Option<&Path>,
    git_overrides: &[(&str, &str)],
) -> TestResult<ClientFixture> {
    let home = tempfile::tempdir()?;
    let sandbox = tempfile::tempdir()?;
    let git_shim = GitTransferShim::new()?;
    let mut server = Command::new(env!("CARGO_BIN_EXE_git-mcp"));
    configure_server_git_environment(&mut server, home.path(), &git_shim);
    for (name, value) in git_overrides {
        server.env(name, value);
    }
    if write {
        server.arg("--write");
    }
    server
        .arg("--allow-repo")
        .arg(ALLOWED_REPOSITORY)
        .arg("--timeout-seconds")
        .arg(SERVER_TIMEOUT_SECONDS)
        .current_dir(cwd.unwrap_or_else(|| sandbox.path()));
    server.kill_on_drop(true);
    let service = tokio::time::timeout(
        E2E_TIMEOUT,
        TestClient.serve(TokioChildProcess::new(server)?),
    )
    .await
    .map_err(|_| "timed out starting git-mcp client")??;
    Ok(ClientFixture {
        service,
        _home: home,
        _sandbox: sandbox,
        git_shim,
    })
}

async fn run_git_output(repository: &Path, args: &[&str]) -> TestResult<std::process::Output> {
    let home = tempfile::tempdir()?;
    let mut command_args = args
        .iter()
        .map(|arg| (*arg).to_string())
        .collect::<Vec<_>>();
    if let Some((route, source_url)) = test_transfer_route(repository, args).await? {
        command_args.splice(
            0..0,
            [
                "-c".to_string(),
                format!("url.file://{route}.insteadOf={source_url}"),
            ],
        );
    }
    let mut command = Command::new("git");
    configure_test_git_environment(&mut command, home.path());
    command
        .args(&command_args)
        .current_dir(repository)
        .kill_on_drop(true);
    tokio::time::timeout(E2E_TIMEOUT, command.output())
        .await
        .map_err(|_| format!("git {args:?} timed out"))?
        .map_err(Into::into)
}

async fn run_git_output_with_environment(
    repository: &Path,
    args: &[String],
    environment: &[(&str, &str)],
) -> TestResult<std::process::Output> {
    let home = tempfile::tempdir()?;
    let mut command = Command::new("git");
    configure_test_git_environment(&mut command, home.path());
    for (name, value) in environment {
        command.env(name, value);
    }
    command
        .args(args)
        .current_dir(repository)
        .kill_on_drop(true);
    tokio::time::timeout(E2E_TIMEOUT, command.output())
        .await
        .map_err(|_| format!("git {args:?} timed out"))?
        .map_err(Into::into)
}

async fn native_git_help_probe(
    repository: &TempRepository,
    args: &[String],
    marker: &Path,
) -> TestResult<std::process::Output> {
    let mut probe_args = args.to_vec();
    probe_args.push("--help".to_string());
    let marker_path = marker.to_string_lossy().into_owned();
    let output = run_git_output_with_environment(
        &repository.path,
        &probe_args,
        &[("MCP_TEST_HELPER_MARKER", &marker_path)],
    )
    .await?;
    assert!(
        !marker.exists(),
        "native Git --help parser probe invoked a configured helper: {args:?}"
    );
    Ok(output)
}

fn assert_native_git_help_usage(output: &std::process::Output, probe: &[String]) {
    assert!(
        output.stdout.starts_with(b"usage: git") && output.stderr.is_empty(),
        "native Git did not produce a harmless usage response for {probe:?}: {output:?}"
    );
}

async fn seed_branch_creation_repository(
    repository: &TempRepository,
) -> TestResult<(String, String)> {
    repository.git(&["init", "--initial-branch=main"]).await?;
    configure_identity(&repository.path).await?;
    repository
        .git(&["remote", "add", "origin", REMOTE_URL])
        .await?;
    std::fs::write(repository.path.join("shared.txt"), "base\n")?;
    std::fs::write(repository.path.join("compatible.txt"), "stable\n")?;
    repository
        .git(&["add", "--", "shared.txt", "compatible.txt"])
        .await?;
    repository.git(&["commit", "-m", "base"]).await?;
    let start_point = repository.head().await?;

    std::fs::write(repository.path.join("shared.txt"), "current\n")?;
    repository.git(&["add", "--", "shared.txt"]).await?;
    repository.git(&["commit", "-m", "advance"]).await?;
    let tip = repository.head().await?;
    Ok((start_point, tip))
}

async fn test_transfer_route(
    repository: &Path,
    args: &[&str],
) -> TestResult<Option<(String, String)>> {
    // Native setup transfers use command-scoped routing too, never repository
    // `insteadOf` config that could affect the production preflight.
    let Some(command) = args.first().copied() else {
        return Ok(None);
    };
    if !matches!(command, "fetch" | "push") {
        return Ok(None);
    }

    let mut remote = None;
    let mut after_separator = false;
    for arg in &args[1..] {
        if !after_separator && *arg == "--" {
            after_separator = true;
            continue;
        }
        if !after_separator && matches!(*arg, "-u" | "--set-upstream" | "--no-verify") {
            continue;
        }
        if !after_separator && arg.starts_with('-') {
            continue;
        }
        remote = Some(*arg);
        break;
    }

    let Some(remote) = remote else {
        return Ok(None);
    };
    let Some(route) =
        read_local_git_config(repository, &format!("remote.{remote}.testRoute")).await?
    else {
        return Ok(None);
    };
    let source_key = if command == "push" {
        format!("remote.{remote}.pushurl")
    } else {
        String::new()
    };
    let source_url = if source_key.is_empty() {
        None
    } else {
        read_local_git_config(repository, &source_key).await?
    }
    .or(read_local_git_config(repository, &format!("remote.{remote}.url")).await?);
    let Some(source_url) = source_url else {
        return Ok(None);
    };
    Ok(Some((route, source_url)))
}

async fn read_local_git_config(repository: &Path, key: &str) -> TestResult<Option<String>> {
    let home = tempfile::tempdir()?;
    let mut command = Command::new("git");
    configure_test_git_environment(&mut command, home.path());
    let output = command
        .args(["config", "--local", "--get", key])
        .current_dir(repository)
        .kill_on_drop(true)
        .output()
        .await?;
    if output.status.success() {
        return Ok(Some(
            String::from_utf8(output.stdout)?.trim_end().to_string(),
        ));
    }
    if output.status.code() == Some(1) && output.stdout.is_empty() && output.stderr.is_empty() {
        return Ok(None);
    }
    Err(format!(
        "git config --local --get {key:?} failed with {}\nstdout: {}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    )
    .into())
}

async fn run_git(repository: &Path, args: &[&str]) -> TestResult<()> {
    git_bytes(repository, args).await.map(drop)
}

async fn git_text(repository: &Path, args: &[&str]) -> TestResult<String> {
    Ok(String::from_utf8(git_bytes(repository, args).await?)?
        .trim()
        .to_string())
}

async fn git_bytes(repository: &Path, args: &[&str]) -> TestResult<Vec<u8>> {
    let output = run_git_output(repository, args).await?;
    if !output.status.success() {
        return Err(format!(
            "git {args:?} failed with {}\nstdout: {}\nstderr: {}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        )
        .into());
    }
    Ok(output.stdout)
}

async fn configure_identity(repository: &Path) -> TestResult<()> {
    run_git(
        repository,
        &["config", "--local", "user.name", "git-mcp test"],
    )
    .await?;
    run_git(
        repository,
        &["config", "--local", "user.email", "git-mcp@example.invalid"],
    )
    .await
}

async fn commit_file(
    repository: &Path,
    path: &str,
    contents: &str,
    message: &str,
) -> TestResult<String> {
    std::fs::write(repository.join(path), contents)?;
    run_git(repository, &["add", "--", path]).await?;
    run_git(repository, &["commit", "-m", message]).await?;
    git_text(repository, &["rev-parse", "HEAD"]).await
}

async fn create_remote(
    default_branch: &str,
) -> TestResult<(TempRepository, TempRepository, String)> {
    let bare = TempRepository::new()?;
    bare.git(&["init", "--bare"]).await?;
    bare.git(&[
        "symbolic-ref",
        "HEAD",
        &format!("refs/heads/{default_branch}"),
    ])
    .await?;

    let seed = TempRepository::new()?;
    seed.git(&["init", &format!("--initial-branch={default_branch}")])
        .await?;
    configure_identity(&seed.path).await?;
    let base = seed.commit("value.txt", "base\n", "base").await?;
    let bare_path = bare.path.to_string_lossy();
    seed.git(&["remote", "add", "origin", bare_path.as_ref()])
        .await?;
    seed.git(&["push", "origin", default_branch]).await?;
    Ok((bare, seed, base))
}

async fn add_test_remote_route(
    repository: &TempRepository,
    remote: &str,
    bare: &TempRepository,
) -> TestResult<()> {
    let route_key = format!("remote.{remote}.testRoute");
    let path = bare.path.to_string_lossy();
    repository
        .git(&["config", "--local", &route_key, path.as_ref()])
        .await
}

async fn clone_working_repo(bare: &TempRepository, repository: &TempRepository) -> TestResult<()> {
    let bare_path = bare.path.to_string_lossy();
    repository.git(&["clone", bare_path.as_ref(), "."]).await?;
    configure_identity(&repository.path).await?;
    repository
        .git(&["remote", "set-url", "origin", REMOTE_URL])
        .await?;
    add_test_remote_route(repository, "origin", bare).await?;
    repository
        .git(&["remote", "add", "upstream", REMOTE_URL])
        .await?;
    add_test_remote_route(repository, "upstream", bare).await?;
    repository.git(&["fetch", "upstream"]).await
}

fn assert_blocked(result: &CmdResult, phrase: &str) {
    assert!(!result.is_success(), "unexpectedly succeeded: {result:?}");
    assert!(
        format!("{result:?}").contains(phrase),
        "expected {phrase:?} in {result:?}"
    );
}

async fn assert_url_transfer_blocked_without_changes(
    client: &ClientFixture,
    command: &str,
    args: &[&str],
    repository: &TempRepository,
    remote: &TempRepository,
    context: &str,
    forbidden_values: &[&str],
) -> TestResult<()> {
    let before = snapshot(repository, Some(remote)).await?;
    let transfers_before = client.git_shim.read_transfers()?;
    let result = client.call(command, args, repository).await?;
    assert_blocked(&result, "no explicit host identity");
    let diagnostic = format!("{result:?}");
    for forbidden in forbidden_values {
        assert!(
            !diagnostic.contains(forbidden),
            "{context} exposed configured URL material: {diagnostic}"
        );
    }
    assert_eq!(
        snapshot(repository, Some(remote)).await?,
        before,
        "{context} changed refs, index, or worktree"
    );
    assert_eq!(
        client.git_shim.read_transfers()?,
        transfers_before,
        "{context} reached the native transfer observer"
    );
    Ok(())
}

async fn prepare_topic_transfer_repository(
    bare: &TempRepository,
    local: &TempRepository,
) -> TestResult<()> {
    clone_working_repo(bare, local).await?;
    local.git(&["switch", "-c", "topic"]).await?;
    local.commit("topic.txt", "topic\n", "topic").await?;
    Ok(())
}

fn assert_git_output_contains(result: &CmdResult, phrase: &str) {
    assert!(
        result.output.concat().contains(phrase)
            || result.stderr.concat().contains(phrase)
            || result
                .error
                .as_deref()
                .is_some_and(|error| error.contains(phrase)),
        "expected {phrase:?} in command output: {result:?}"
    );
}

fn assert_native_push_config_overrides(command_log: &str) {
    let pushes = command_log
        .lines()
        .filter(|line| line.starts_with("argv ") && line.contains(" <push> "))
        .collect::<Vec<_>>();
    assert!(!pushes.is_empty(), "no native push invocation was captured");
    for push in pushes {
        assert!(
            push.contains("<push.followTags=false>"),
            "native push did not disable follow-tags: {push}"
        );
        assert!(
            push.contains("<push.recurseSubmodules=no>"),
            "native push did not disable recursive submodule pushes: {push}"
        );
        assert!(
            push.contains("<git-mcp-remote-mirror=false>"),
            "native push did not override the selected remote's mirror setting: {push}"
        );
        assert!(
            push.contains("<--config-env=remote.origin.mirror=GIT_MCP_REMOTE_MIRROR>")
                || push.contains("<--config-env=remote.upstream.mirror=GIT_MCP_REMOTE_MIRROR>"),
            "native push omitted the selected remote mirror override: {push}"
        );
    }
}

fn write_marker_script(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    std::fs::write(
        path,
        "#!/bin/sh\nprintf invoked >> \"${MCP_TEST_HELPER_MARKER:?}\"\n",
    )?;
    let mut permissions = std::fs::metadata(path)?.permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(path, permissions)
}

async fn git_state_dir(repository: &TempRepository) -> TestResult<PathBuf> {
    Ok(PathBuf::from(
        repository
            .text(&["rev-parse", "--absolute-git-dir"])
            .await?,
    ))
}

async fn make_conflicting_repositories()
-> TestResult<(TempRepository, TempRepository, TempRepository, String)> {
    let (bare, seed, _) = create_remote("main").await?;
    let local = TempRepository::new()?;
    clone_working_repo(&bare, &local).await?;
    local.git(&["switch", "-c", "topic"]).await?;
    let original_head = local.commit("conflict.txt", "topic\n", "topic").await?;
    seed.commit("conflict.txt", "upstream\n", "upstream")
        .await?;
    seed.git(&["push", "origin", "main"]).await?;
    local.git(&["fetch", "upstream"]).await?;
    Ok((bare, seed, local, original_head))
}

// Requirement: (GITMCP-002) | specs/git-mcp/spec.md#requirement-gitmcp-002-write-operations-and-the-allow-repo-transfer-gate
// Write transfers authorize configured and Git-effective identities, and an allowlisted fetch still runs when only the push URL is rewritten.
// Scenario: (GITMCP-002-b) | specs/git-mcp/spec.md#scenario-allowlisted-fetch-to-a-configured-remote-runs
// The successful `fetch origin` in the push-only rewrite case passes the gate and reaches native Git.
// Scenario: (GITMCP-002-n) | specs/git-mcp/spec.md#scenario-effective-fetch-and-push-url-rewrites-are-denied
// Native `insteadOf` and `pushInsteadOf` targets are checked before transfer, while a push-only rewrite leaves the authorized fetch unchanged.
// Proves: unauthorized effective destinations are refused before transfer and an allowlisted configured fetch remains runnable when only push is rewritten.
// Flow: Create a temporary remote and working repository, add `insteadOf` rewrites, assert fetch and push are rejected without state changes or transfer calls, replace the rule with `pushInsteadOf`, call the successful `fetch origin` through MCP, verify its native transfer and reject the rewritten push, then close the client.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_git_mcp_blocks_effective_url_rewrites_before_transfer() -> TestResult<()> {
    let (bare, _seed, _) = create_remote("main").await?;
    let local = TempRepository::new()?;
    clone_working_repo(&bare, &local).await?;
    local.git(&["switch", "-c", "topic"]).await?;
    local.commit("topic.txt", "topic\n", "topic").await?;

    let client = start_client(true).await?;
    let instead_of_key = format!("url.{BLOCKED_REMOTE_URL}.insteadOf");
    local
        .git(&["config", "--local", &instead_of_key, REMOTE_URL])
        .await?;
    let before_rewritten_transfers = snapshot(&local, Some(&bare)).await?;
    for (command, args) in [("fetch", vec!["origin"]), ("push", vec!["origin", "topic"])] {
        let result = client.call(command, &args, &local).await?;
        assert_blocked(&result, "outside allowed repository");
        assert_eq!(
            snapshot(&local, Some(&bare)).await?,
            before_rewritten_transfers,
            "a rewritten {command} destination must be refused before transfer"
        );
        assert!(
            client.git_shim.read_transfers()?.is_empty(),
            "a rewritten {command} reached the native transfer command"
        );
    }

    local
        .git(&["config", "--local", "--unset-all", &instead_of_key])
        .await?;
    let push_instead_of_key = format!("url.{BLOCKED_REMOTE_URL}.pushInsteadOf");
    local
        .git(&["config", "--local", &push_instead_of_key, REMOTE_URL])
        .await?;
    client.ok("fetch", &["origin"], &local).await?;
    let transfer_log_after_fetch = client.git_shim.read_transfers()?;
    assert_eq!(transfer_log_after_fetch, "fetch <origin>\n");

    let rejected_push = client.call("push", &["origin", "topic"], &local).await?;
    assert_blocked(&rejected_push, "outside allowed repository");
    assert_eq!(
        client.git_shim.read_transfers()?,
        transfer_log_after_fetch,
        "pushInsteadOf must be authorized before the push command runs"
    );
    client.close().await?;
    Ok(())
}

// Requirement: (GITS-003) | specs/git-support/spec.md#requirement-gits-003-explicit-host-remote-or-origin-parsing
// URL identity parsing is bound to the authority; userinfo is ignored only before the path, while ambiguous paths and URL suffixes fail closed.
// Scenario: (GITS-003-d) | specs/git-support/spec.md#scenario-url-authority-boundaries-fail-closed
// Configured and Git-effective URLs with path `@`, query/fragment syntax, dot segments, or percent escapes cannot substitute an allow-listed host; valid authority userinfo retains its actual host.
// Requirement: (GITMCP-002) | specs/git-mcp/spec.md#requirement-gitmcp-002-write-operations-and-the-allow-repo-transfer-gate
// Configured and effective transfer identities are both checked before native fetch or push.
// Scenario: (GITMCP-002-r) | specs/git-mcp/spec.md#scenario-ambiguous-remote-url-syntax-is-blocked-before-transfer
// A suffix that resembles an allowed repository cannot authorize configured or rewritten fetch/push URLs, and no rejected transfer reaches native Git.
// Proves: configured and rewritten path-`@`, query, fragment, dot-segment and percent-escaped URLs fail without changing refs, index or worktree or reaching the native transfer observer, while credentials in valid authority userinfo authorize a file-routed fetch and push without exposing the credentials.
// Flow: create only temporary local bare and working repositories, exercise configured origin/push URLs and `insteadOf`/`pushInsteadOf` cases through the production stdio server with a fake transfer observer and file-only native transport, compare repository snapshots and transfer logs for rejected requests, verify credentialed authority URLs complete only through a local file route, then close the client.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_git_mcp_rejects_url_authority_spoofs_before_transfer() -> TestResult<()> {
    let (bare, _seed, _) = create_remote("main").await?;
    let client = start_client(true).await?;
    let configured_urls = [
        ("configured path @", SPOOFED_PATH_REMOTE_URL),
        (
            "configured path @ after authority credentials",
            SPOOFED_AUTHORITY_CREDENTIALS_REMOTE_URL,
        ),
        ("configured query", SPOOFED_QUERY_REMOTE_URL),
        ("configured fragment", SPOOFED_FRAGMENT_REMOTE_URL),
        ("configured dot segment", DOT_SEGMENT_REMOTE_URL),
        ("configured percent escape", PERCENT_ESCAPE_REMOTE_URL),
        ("configured empty path segment", EMPTY_SEGMENT_REMOTE_URL),
        ("configured backslash", BACKSLASH_REMOTE_URL),
    ];

    for (context, url) in configured_urls {
        let local = TempRepository::new()?;
        prepare_topic_transfer_repository(&bare, &local).await?;
        local.git(&["remote", "set-url", "origin", url]).await?;
        let forbidden = [
            url,
            "synthetic-query-token",
            "synthetic-fragment",
            "synthetic-spoof-user",
            "synthetic-spoof-password",
        ];
        for (command, args) in [
            ("fetch", &(["origin"][..])),
            ("push", &(["origin", "topic"][..])),
        ] {
            assert_url_transfer_blocked_without_changes(
                &client, command, args, &local, &bare, context, &forbidden,
            )
            .await?;
        }
    }

    for (context, rewritten_url) in [
        ("insteadOf path @", SPOOFED_PATH_REMOTE_URL),
        ("insteadOf query", SPOOFED_QUERY_REMOTE_URL),
    ] {
        let local = TempRepository::new()?;
        prepare_topic_transfer_repository(&bare, &local).await?;
        let rewrite_key = format!("url.{rewritten_url}.insteadOf");
        local
            .git(&["config", "--local", &rewrite_key, REMOTE_URL])
            .await?;
        let forbidden = [rewritten_url, "synthetic-query-token"];
        for (command, args) in [
            ("fetch", &(["origin"][..])),
            ("push", &(["origin", "topic"][..])),
        ] {
            assert_url_transfer_blocked_without_changes(
                &client, command, args, &local, &bare, context, &forbidden,
            )
            .await?;
        }
    }

    let configured_push_url = TempRepository::new()?;
    prepare_topic_transfer_repository(&bare, &configured_push_url).await?;
    configured_push_url
        .git(&[
            "config",
            "--local",
            "remote.origin.pushurl",
            SPOOFED_PATH_REMOTE_URL,
        ])
        .await?;
    assert_url_transfer_blocked_without_changes(
        &client,
        "push",
        &["origin", "topic"],
        &configured_push_url,
        &bare,
        "configured pushurl path @",
        &[SPOOFED_PATH_REMOTE_URL],
    )
    .await?;

    let push_rewrite = TempRepository::new()?;
    prepare_topic_transfer_repository(&bare, &push_rewrite).await?;
    let push_rewrite_key = format!("url.{SPOOFED_PATH_REMOTE_URL}.pushInsteadOf");
    push_rewrite
        .git(&["config", "--local", &push_rewrite_key, REMOTE_URL])
        .await?;
    client.ok("fetch", &["origin"], &push_rewrite).await?;
    let transfers_after_allowed_fetch = client.git_shim.read_transfers()?;
    assert_eq!(transfers_after_allowed_fetch, "fetch <origin>\n");
    assert_url_transfer_blocked_without_changes(
        &client,
        "push",
        &["origin", "topic"],
        &push_rewrite,
        &bare,
        "pushInsteadOf path @",
        &[SPOOFED_PATH_REMOTE_URL],
    )
    .await?;

    let credentialed = TempRepository::new()?;
    prepare_topic_transfer_repository(&bare, &credentialed).await?;
    credentialed
        .git(&["remote", "set-url", "origin", USERINFO_REMOTE_URL])
        .await?;
    client.ok("fetch", &["origin"], &credentialed).await?;
    client
        .ok("push", &["origin", "topic"], &credentialed)
        .await?;
    assert_eq!(
        client.git_shim.read_transfers()?,
        "fetch <origin>\nfetch <origin>\npush <--no-verify> <origin> <topic>\n"
    );
    let recorded_commands = client.git_shim.read_commands()?;
    assert!(!recorded_commands.contains("synthetic-transfer-user"));
    assert!(!recorded_commands.contains("synthetic-transfer-password"));
    client.close().await?;
    Ok(())
}

// Requirement: (GITMCP-002) | specs/git-mcp/spec.md#requirement-gitmcp-002-write-operations-and-the-allow-repo-transfer-gate
// Local-write authorization is tied to repository configuration at the selected working directory.
// Scenario: (GITMCP-002-o) | specs/git-mcp/spec.md#scenario-inherited-git-environment-cannot-select-or-authorize-another-repository
// Inherited Git repository and config overrides cannot redirect status or inject a remote that authorizes a local write.
// Proves: Repository/config environment overrides do not change the selected repository or satisfy local-write authorization.
// Flow: Create actual and decoy repositories, pass inherited `GIT_DIR`/`GIT_WORK_TREE` while requesting status and add at the actual cwd, assert the actual branch is reported and add is denied, then inject `remote.origin.url` through `GIT_CONFIG_*`, assert add remains denied and both snapshots stay unchanged; on this POSIX host, also assert a lowercase `git_dir` fixture is removed before native Git runs without claiming native Windows execution.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_git_mcp_sanitizes_inherited_git_environment_overrides() -> TestResult<()> {
    let actual = TempRepository::new()?;
    actual
        .git(&["init", "--initial-branch=actual-root"])
        .await?;
    configure_identity(&actual.path).await?;
    actual
        .commit("actual.txt", "actual\n", "actual root")
        .await?;

    let decoy = TempRepository::new()?;
    decoy.git(&["init", "--initial-branch=decoy-root"]).await?;
    configure_identity(&decoy.path).await?;
    decoy.commit("decoy.txt", "decoy\n", "decoy root").await?;
    decoy.git(&["remote", "add", "origin", REMOTE_URL]).await?;

    let actual_before = snapshot(&actual, None).await?;
    let decoy_before = snapshot(&decoy, None).await?;
    let decoy_git_dir = decoy.path.join(".git").to_string_lossy().into_owned();
    let decoy_work_tree = decoy.path.to_string_lossy().into_owned();
    let redirected_client = start_client_with_environment(
        true,
        None,
        &[
            ("GIT_DIR", &decoy_git_dir),
            ("GIT_WORK_TREE", &decoy_work_tree),
        ],
    )
    .await?;
    let status = redirected_client
        .call("status", &["--short", "--branch"], &actual)
        .await?;
    assert!(status.is_success(), "status failed: {status:?}");
    assert_git_output_contains(&status, "actual-root");
    assert!(
        !status.output.concat().contains("decoy-root"),
        "inherited GIT_DIR/GIT_WORK_TREE selected the decoy: {status:?}"
    );
    assert_blocked_without_changes(
        &redirected_client,
        "add",
        &["actual.txt"],
        &actual,
        None,
        "no configured remote is available",
    )
    .await?;
    assert_eq!(snapshot(&decoy, None).await?, decoy_before);
    redirected_client.close().await?;

    let lowercase_client =
        start_client_with_environment(false, None, &[("git_dir", "synthetic-decoy")]).await?;
    let lowercase_status = lowercase_client
        .call("status", &["--short", "--branch"], &actual)
        .await?;
    assert!(
        lowercase_status.is_success(),
        "lowercase environment fixture affected status: {lowercase_status:?}"
    );
    assert!(
        !lowercase_client
            .git_shim
            .read_commands()?
            .contains("lowercase-git-dir-present"),
        "the lowercase Git environment fixture reached native Git"
    );
    lowercase_client.close().await?;

    let config_injected_client = start_client_with_environment(
        true,
        None,
        &[
            ("GIT_CONFIG_COUNT", "1"),
            ("GIT_CONFIG_KEY_0", "remote.origin.url"),
            ("GIT_CONFIG_VALUE_0", REMOTE_URL),
        ],
    )
    .await?;
    let injected_remote = config_injected_client
        .call("add", &["actual.txt"], &actual)
        .await?;
    assert_blocked(&injected_remote, "no configured remote is available");
    assert_eq!(snapshot(&actual, None).await?, actual_before);
    assert_eq!(snapshot(&decoy, None).await?, decoy_before);
    config_injected_client.close().await?;
    Ok(())
}

// Requirement: (GITMCP-002) | specs/git-mcp/spec.md#requirement-gitmcp-002-write-operations-and-the-allow-repo-transfer-gate
// Remote URL identity errors do not expose configured URLs or embedded credentials.
// Scenario: (GITMCP-002-p) | specs/git-mcp/spec.md#scenario-malformed-remote-diagnostics-hide-urls-and-credentials
// A malformed credential-shaped remote is rejected without echoing its URL, username, or password.
// Proves: A remote that lacks an explicit host identity cannot start a transfer and its diagnostic contains no raw URL or credentials.
// Flow: Configure a temporary repository with a malformed credential-bearing origin URL, call fetch through the MCP client, assert a host-identity error with no URL or credential text and no transfer invocation, then close the client.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_git_mcp_does_not_echo_malformed_remote_credentials() -> TestResult<()> {
    let local = TempRepository::new()?;
    local.git(&["init", "--initial-branch=topic"]).await?;
    let credential_shaped_url = "https://synthetic-user:synthetic-secret@/owner/repo.git";
    local
        .git(&["remote", "add", "origin", credential_shaped_url])
        .await?;

    let client = start_client(true).await?;
    let result = client.call("fetch", &["origin"], &local).await?;
    assert_blocked(&result, "no explicit host identity");
    let diagnostic = format!("{result:?}");
    assert!(!diagnostic.contains(credential_shaped_url));
    assert!(!diagnostic.contains("synthetic-user"));
    assert!(!diagnostic.contains("synthetic-secret"));
    assert!(client.git_shim.read_transfers()?.is_empty());
    client.close().await?;
    Ok(())
}

// Requirement: (GITS-003) | specs/git-support/spec.md#requirement-gits-003-explicit-host-remote-or-origin-parsing
// Configured origins without a supported explicit host identity fail closed before transfer.
// Scenario: (GITS-003-b) | specs/git-support/spec.md#scenario-hostless-and-local-path-origins-are-rejected
// Hostless shorthand, host-looking shorthand, absolute and relative paths, and `file://` origins are rejected.
// Proves: every listed hostless or local origin form is refused before native fetch runs.
// Flow: create a local repository, configure each malformed origin in turn, call fetch through the production MCP server, assert the generic host-identity error and an empty native transfer log, then close the client.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_git_mcp_rejects_hostless_and_local_origin_forms() -> TestResult<()> {
    let local = TempRepository::new()?;
    local.git(&["init", "--initial-branch=topic"]).await?;
    configure_identity(&local.path).await?;
    local.commit("fixture.txt", "fixture\n", "fixture").await?;
    let origins = [
        "owner/repo",
        "example.invalid/owner/repo",
        "/abs/path/to/repo",
        "../relative/repo",
        "file:///abs/path/to/repo",
    ];
    local.git(&["remote", "add", "origin", origins[0]]).await?;

    let client = start_client(true).await?;
    for (index, origin) in origins.iter().enumerate() {
        if index != 0 {
            local.git(&["remote", "set-url", "origin", origin]).await?;
        }
        let before = snapshot(&local, None).await?;
        let rejected = client.call("fetch", &["origin"], &local).await?;
        assert_blocked(&rejected, "no explicit host identity");
        assert_eq!(snapshot(&local, None).await?, before);
        assert!(
            client.git_shim.read_transfers()?.is_empty(),
            "malformed origin {origin:?} reached native fetch"
        );
    }
    client.close().await?;
    Ok(())
}

async fn is_ancestor(
    repository: &TempRepository,
    ancestor: &str,
    descendant: &str,
) -> TestResult<bool> {
    Ok(repository
        .output(&["merge-base", "--is-ancestor", ancestor, descendant])
        .await?
        .status
        .success())
}

#[derive(Debug, PartialEq, Eq)]
struct RepoSnapshot {
    head: String,
    current_branch: String,
    refs: String,
    index_entries: String,
    tracked_files: Vec<(PathBuf, Vec<u8>)>,
    tracked_diff: Vec<u8>,
    untracked_files: Vec<(PathBuf, Vec<u8>)>,
    ignored_files: Vec<(PathBuf, Vec<u8>)>,
    remote_refs: Option<String>,
}

async fn snapshot_files(
    repository: &TempRepository,
    args: &[&str],
) -> TestResult<Vec<(PathBuf, Vec<u8>)>> {
    let paths = repository.bytes(args).await?;
    let mut files = Vec::new();
    for path in paths
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
    {
        let relative = PathBuf::from(std::str::from_utf8(path)?);
        files.push((
            relative.clone(),
            std::fs::read(repository.path.join(relative))?,
        ));
    }
    Ok(files)
}

async fn snapshot(
    repository: &TempRepository,
    remote: Option<&TempRepository>,
) -> TestResult<RepoSnapshot> {
    Ok(RepoSnapshot {
        head: repository.head().await?,
        current_branch: repository.text(&["branch", "--show-current"]).await?,
        refs: repository.refs().await?,
        // Keep stage entries directly: write-tree cannot inspect an unmerged index.
        index_entries: repository.text(&["ls-files", "--stage"]).await?,
        tracked_files: snapshot_files(repository, &["ls-files", "-z"]).await?,
        tracked_diff: repository.bytes(&["diff", "--binary", "HEAD"]).await?,
        untracked_files: snapshot_files(
            repository,
            &["ls-files", "--others", "--exclude-standard", "-z"],
        )
        .await?,
        ignored_files: snapshot_files(
            repository,
            &[
                "ls-files",
                "--others",
                "--ignored",
                "--exclude-standard",
                "-z",
            ],
        )
        .await?,
        remote_refs: match remote {
            Some(remote) => Some(remote.refs().await?),
            None => None,
        },
    })
}

fn snapshot_state_files(state_dir: &Path) -> TestResult<Vec<(PathBuf, Vec<u8>)>> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(state_dir)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            return Err(format!(
                "unexpected non-file in rebase state directory: {}",
                entry.path().display()
            )
            .into());
        }
        files.push((
            PathBuf::from(entry.file_name()),
            std::fs::read(entry.path())?,
        ));
    }
    files.sort_by(|(left, _), (right, _)| left.cmp(right));
    Ok(files)
}

async fn assert_blocked_without_changes<A: AsRef<str>>(
    client: &ClientFixture,
    command: &str,
    args: &[A],
    repository: &TempRepository,
    remote: Option<&TempRepository>,
    phrase: &str,
) -> TestResult<()> {
    let args = args
        .iter()
        .map(|arg| arg.as_ref().to_string())
        .collect::<Vec<_>>();
    let before = snapshot(repository, remote).await?;
    let result = client.call_args(command, &args, repository).await?;
    assert_blocked(&result, phrase);
    assert_eq!(snapshot(repository, remote).await?, before);
    Ok(())
}

fn assert_rewritten_bookkeeping_present(state_dir: &Path) {
    assert!(
        ["rewritten-list", "rewritten-pending"]
            .iter()
            .any(|file| state_dir.join(file).is_file()),
        "expected normal rewritten-commit bookkeeping after replay"
    );
}

// Requirement: (GITMCP-008) | specs/git-mcp/spec.md#requirement-gitmcp-008-constrained-remote-rebase
// Safe starts resolve the selected remote-tracking default and reject unsupported control forms.
// Scenario: (GITMCP-008-a) | specs/git-mcp/spec.md#scenario-remote-main-and-master-rebase-targets-run
// Both supported remote default targets rebase successfully from clean attached task branches.
// Scenario: (GITMCP-008-b) | specs/git-mcp/spec.md#scenario-rebase-selects-the-fully-qualified-remote-tracking-ref
// A same-named local branch cannot shadow the selected remote-tracking base.
// Scenario: (GITMCP-008-c) | specs/git-mcp/spec.md#scenario-unsafe-rebase-targets-and-unallowlisted-remotes-are-blocked
// Skip, interactive mode, extra arguments, a non-default target, raw URL, and unallowlisted remote forms are rejected without repository changes.
// Scenario: (GITMCP-008-f) | specs/git-mcp/spec.md#scenario-rebase-controls-require-active-worktree-state
// A continue request without active rebase state is blocked.
// Requirement: (GITS-002) | specs/git-support/spec.md#requirement-gits-002-allow-list-parsing
// The explicit allow-list host matches the same host in the configured HTTPS remote.
// Scenario: (GITS-002-c) | specs/git-support/spec.md#scenario-explicit-enterprise-hosts-are-preserved
// The explicit `example.invalid` host is preserved when authorizing the matching remote.
// Requirement: (GITS-004) | specs/git-support/spec.md#requirement-gits-004-single-owner-limitation
// Three-segment allow-list values are interpreted as HOST/OWNER/REPO.
// Scenario: (GITS-004-c) | specs/git-support/spec.md#scenario-three-segment-values-are-host-owner-repo
// The three-segment `example.invalid/example/rebase-workflows` value authorizes that explicit host identity.
// Proves: the explicit example.invalid allow-list host matches the remote's HTTPS origin; task rebase uses the fully qualified cached remote branch rather than a shadowing local ref.
// Flow: start git-mcp with --allow-repo example.invalid/example/rebase-workflows against its matching https://example.invalid/example/rebase-workflows.git remote; create a local bare main/master remote with a same-named local shadow, rebase through the production stdio server, verify target ancestry, reject unsupported controls, and close the client.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_git_mcp_rebases_main_master_and_pins_safe_state() -> TestResult<()> {
    let (bare, seed, base) = create_remote("main").await?;
    let local = TempRepository::new()?;
    clone_working_repo(&bare, &local).await?;
    local.git(&["switch", "-c", "feature"]).await?;
    let feature_head = local.commit("feature.txt", "feature\n", "feature").await?;
    let shadow_head = local.commit("shadow.txt", "wrong base\n", "shadow").await?;
    local
        .git(&["branch", "upstream/main", shadow_head.as_str()])
        .await?;

    seed.commit("main.txt", "main update\n", "advance main")
        .await?;
    seed.git(&["push", "origin", "main"]).await?;
    seed.git(&["switch", "-c", "master", base.as_str()]).await?;
    seed.commit("master.txt", "master update\n", "advance master")
        .await?;
    seed.git(&["push", "origin", "master"]).await?;
    local.git(&["fetch", "upstream"]).await?;
    local
        .git(&["remote", "add", "blocked", BLOCKED_REMOTE_URL])
        .await?;

    let client = start_client(true).await?;
    let no_rebase = client.call("rebase", &["--continue"], &local).await?;
    assert_blocked(&no_rebase, "no rebase is in progress");

    client.ok("rebase", &["upstream/main"], &local).await?;
    let main_head = local.head().await?;
    assert!(is_ancestor(&local, "refs/remotes/upstream/main", &main_head).await?);
    assert!(
        !is_ancestor(&local, "refs/heads/upstream/main", &main_head).await?,
        "local shadow branch was used as the rebase base"
    );
    local
        .git(&["branch", "feature-master", feature_head.as_str()])
        .await?;
    local.git(&["switch", "feature-master"]).await?;
    client.ok("rebase", &["upstream/master"], &local).await?;
    assert!(is_ancestor(&local, "refs/remotes/upstream/master", &local.head().await?).await?);

    let before_unsafe_rebases = snapshot(&local, Some(&bare)).await?;
    for args in [
        vec!["--skip"],
        vec!["--interactive", "upstream/main"],
        vec!["upstream/main", "extra-argument"],
        vec!["upstream/topic"],
        vec!["https://example.invalid/example/rebase-workflows.git/main"],
    ] {
        let rejected = client.call("rebase", &args, &local).await?;
        assert_blocked(&rejected, "Blocked git rebase");
    }
    assert_eq!(
        snapshot(&local, Some(&bare)).await?,
        before_unsafe_rebases,
        "unsupported rebase controls or extra arguments changed repository state"
    );
    let foreign = client.call("rebase", &["blocked/main"], &local).await?;
    assert_blocked(&foreign, "outside allowed repository");
    client.close().await?;
    Ok(())
}

// Requirement: (GITMCP-008) | specs/git-mcp/spec.md#requirement-gitmcp-008-constrained-remote-rebase
// Rebase start and recovery override configured side effects while preserving unrelated refs and notes.
// Scenario: (GITMCP-008-e) | specs/git-mcp/spec.md#scenario-conflicts-remain-available-for-staging-and-continue
// A clean pick and successive conflicts recover through a slash/Unicode-named authorized remote while `origin` and the ordinary `upstream` remote are unavailable.
// Scenario: (GITMCP-008-g) | specs/git-mcp/spec.md#scenario-operations-are-limited-during-an-active-rebase
// Active rebase blocks writes and reset while retaining the authorized conflict-staging path.
// Scenario: (GITMCP-008-l) | specs/git-mcp/spec.md#scenario-rebase-continue-runs-without-editor-or-hooks
// Conflict continuation succeeds with failing editors, signing, and custom hooks configured, without invoking the fixture GPG helper.
// Scenario: (GITMCP-008-q) | specs/git-mcp/spec.md#scenario-rebase-start-pins-the-safe-backend-and-ref-effects
// Apply backend, updateRefs, a non-built-in default strategy, and note rewriting are overridden by the constrained start.
// Proves: merge/ort and disabled ref/note/signing effects are enforced despite hostile local configuration, while ordinary rewritten bookkeeping and authorized conflict recovery remain available.
// Flow: create a clean topic pick with a note and two later conflicts, configure apply/updateRefs/non-built-in strategy/note/signing/editor/hook hazards, replace origin and ordinary upstream with an authorized slash/Unicode remote, start rebase through MCP, inspect native safety overrides, reject unresolved continue and active writes, resolve both conflicts through add/continue, then compare contents, notes, refs, helper markers, and state cleanup.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_git_mcp_replays_clean_pick_and_successive_conflicts() -> TestResult<()> {
    let (bare, seed, _) = create_remote("main").await?;
    seed.commit("first.txt", "base first\n", "add first")
        .await?;
    seed.commit("second.txt", "base second\n", "add second")
        .await?;
    seed.git(&["push", "origin", "main"]).await?;
    let base = seed.head().await?;

    let local = TempRepository::new()?;
    clone_working_repo(&bare, &local).await?;
    local.git(&["switch", "-c", "topic"]).await?;
    let clean_pick_head = local
        .commit("clean.txt", "clean pick\n", "clean pick")
        .await?;
    local
        .git(&[
            "notes",
            "--ref=refs/notes/commits",
            "add",
            "-m",
            "protected note",
            clean_pick_head.as_str(),
        ])
        .await?;
    local
        .commit("first.txt", "topic first\n", "first conflict")
        .await?;
    let original_head = local
        .commit("second.txt", "topic second\n", "second conflict")
        .await?;
    local
        .git(&["branch", "protected-extra-ref", original_head.as_str()])
        .await?;
    local
        .git(&["remote", "set-url", "origin", BLOCKED_REMOTE_URL])
        .await?;

    let helper_directory = tempfile::tempdir()?;
    let gpg_helper = helper_directory.path().join("gpg-helper");
    let gpg_marker = helper_directory.path().join("gpg-helper-ran.txt");
    write_marker_script(&gpg_helper)?;
    let gpg_helper_path = gpg_helper.to_string_lossy().into_owned();
    for (key, value) in [
        ("rebase.backend", "apply"),
        ("rebase.updateRefs", "true"),
        ("rebase.defaultStrategy", "fixture-non-built-in-strategy"),
        ("rebase.rebaseMerges", "true"),
        ("rebase.autoStash", "true"),
        ("rebase.forkPoint", "true"),
        ("rebase.autoSquash", "true"),
        ("rebase.rescheduleFailedExec", "true"),
        ("notes.rewrite.rebase", "true"),
        ("notes.rewriteRef", "refs/notes/commits"),
        ("commit.gpgSign", "true"),
        ("core.editor", "false"),
        ("sequence.editor", "false"),
    ] {
        local.git(&["config", "--local", key, value]).await?;
    }
    local
        .git(&["config", "--local", "gpg.program", &gpg_helper_path])
        .await?;

    let marker = local.path.join("rebase-hook-ran.txt");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let hooks = local.path.join(".git/custom-hooks");
        std::fs::create_dir_all(&hooks)?;
        for name in ["pre-rebase", "pre-commit"] {
            let path = hooks.join(name);
            std::fs::write(
                &path,
                format!("#!/bin/sh\necho ran >> '{}'\n", marker.display()),
            )?;
            let mut permissions = std::fs::metadata(&path)?.permissions();
            permissions.set_mode(0o755);
            std::fs::set_permissions(path, permissions)?;
        }
        local
            .git(&[
                "config",
                "--local",
                "core.hooksPath",
                hooks.to_string_lossy().as_ref(),
            ])
            .await?;
    }

    commit_file(&seed.path, "first.txt", "upstream first\n", "advance first").await?;
    commit_file(
        &seed.path,
        "second.txt",
        "upstream second\n",
        "advance second",
    )
    .await?;
    seed.git(&["push", "origin", "main"]).await?;
    let authorized_remote = "allowed/上流";
    local
        .git(&["remote", "add", authorized_remote, REMOTE_URL])
        .await?;
    add_test_remote_route(&local, authorized_remote, &bare).await?;
    local.git(&["fetch", authorized_remote]).await?;
    local.git(&["remote", "remove", "upstream"]).await?;
    let authorized_target = format!("{authorized_remote}/main");

    let gpg_marker_path = gpg_marker.to_string_lossy().into_owned();
    let client =
        start_client_with_environment(true, None, &[("MCP_TEST_HELPER_MARKER", &gpg_marker_path)])
            .await?;
    let conflict = client
        .call("rebase", &[authorized_target.as_str()], &local)
        .await?;
    assert!(
        !conflict.is_success(),
        "expected the first conflict: {conflict:?}"
    );
    assert_git_output_contains(&conflict, "CONFLICT");
    let state_dir = git_state_dir(&local).await?.join("rebase-merge");
    assert!(state_dir.is_dir(), "the apply backend was not overridden");
    assert!(!git_state_dir(&local).await?.join("rebase-apply").exists());
    assert_rewritten_bookkeeping_present(&state_dir);
    assert!(!marker.exists(), "a configured hook ran during rebase");
    assert!(
        !gpg_marker.exists(),
        "the configured GPG helper ran during rebase"
    );
    let command_log = client.git_shim.read_commands()?;
    let rebase_start = command_log
        .lines()
        .find(|line| {
            line.contains(" <rebase> ")
                && line.contains("<--merge>")
                && line.contains("<--no-update-refs>")
        })
        .expect("the constrained rebase start did not reach native Git");
    for required_override in [
        "<--merge>",
        "<--no-autostash>",
        "<--no-update-refs>",
        "<--no-rebase-merges>",
        "<rebase.defaultStrategy=ort>",
        "<rebase.updateRefs=false>",
        "<notes.rewrite.rebase=false>",
        "<commit.gpgSign=false>",
    ] {
        assert!(
            rebase_start.contains(required_override),
            "native rebase omitted {required_override}: {rebase_start}"
        );
    }

    let todo = state_dir.join("git-rebase-todo");
    let todo_before = std::fs::read(&todo)?;
    assert_blocked_without_changes(
        &client,
        "rebase",
        &["--continue"],
        &local,
        None,
        "unmerged paths remain",
    )
    .await?;
    assert_eq!(std::fs::read(&todo)?, todo_before);
    for (command, args) in [
        ("rebase", vec![authorized_target.as_str()]),
        ("switch", vec!["main"]),
        ("checkout", vec!["main"]),
        ("pull", vec!["--ff-only"]),
        ("commit", vec!["-m", "must not run"]),
        ("push", vec!["origin", "topic"]),
    ] {
        let blocked = client.call(command, &args, &local).await?;
        assert_blocked(&blocked, "a rebase is in progress");
    }
    let reset = client
        .call("reset", &["--mixed", authorized_target.as_str()], &local)
        .await?;
    assert_blocked(&reset, "active rebase is in progress");

    std::fs::write(local.path.join("first.txt"), "resolved first\n")?;
    client.ok("add", &["first.txt"], &local).await?;
    let second_conflict = client.call("rebase", &["--continue"], &local).await?;
    assert!(
        !second_conflict.is_success(),
        "expected a separate second conflict"
    );
    assert_git_output_contains(&second_conflict, "CONFLICT");
    assert_rewritten_bookkeeping_present(&state_dir);
    assert_eq!(
        std::fs::read_to_string(local.path.join("clean.txt"))?,
        "clean pick\n"
    );

    std::fs::write(local.path.join("second.txt"), "resolved second\n")?;
    client.ok("add", &["second.txt"], &local).await?;
    client.ok("rebase", &["--continue"], &local).await?;
    assert!(!state_dir.exists());
    assert!(
        !gpg_marker.exists(),
        "the configured GPG helper ran during continue"
    );
    assert_eq!(local.text(&["branch", "--show-current"]).await?, "topic");
    assert_eq!(local.text(&["rev-parse", "refs/heads/main"]).await?, base);
    for (file, expected) in [
        ("clean.txt", "clean pick\n"),
        ("first.txt", "resolved first\n"),
        ("second.txt", "resolved second\n"),
    ] {
        assert_eq!(std::fs::read_to_string(local.path.join(file))?, expected);
    }
    assert_eq!(
        local
            .text(&["rev-parse", "refs/heads/protected-extra-ref"])
            .await?,
        original_head
    );
    assert_eq!(
        local.text(&["rev-parse", "refs/heads/topic"]).await?,
        local.head().await?
    );
    let original_note = local
        .text(&[
            "notes",
            "--ref=refs/notes/commits",
            "show",
            clean_pick_head.as_str(),
        ])
        .await?;
    assert_eq!(original_note, "protected note");
    let rewritten_clean_head = local.text(&["rev-parse", "HEAD~2"]).await?;
    let rewritten_note = local
        .output(&[
            "notes",
            "--ref=refs/notes/commits",
            "show",
            rewritten_clean_head.as_str(),
        ])
        .await?;
    assert!(
        !rewritten_note.status.success(),
        "the configured notes rewrite copied the note to the replayed commit"
    );
    for (key, expected) in [
        ("rebase.backend", "apply"),
        ("rebase.updateRefs", "true"),
        ("rebase.defaultStrategy", "fixture-non-built-in-strategy"),
        ("notes.rewrite.rebase", "true"),
        ("commit.gpgSign", "true"),
    ] {
        assert_eq!(local.text(&["config", "--get", key]).await?, expected);
    }
    assert!(!marker.exists(), "a configured hook ran during continue");
    assert!(
        !gpg_marker.exists(),
        "the configured GPG helper ran during continue"
    );
    client.close().await?;
    Ok(())
}

// Requirement: (GITMCP-008) | specs/git-mcp/spec.md#requirement-gitmcp-008-constrained-remote-rebase
// External sequencer controls require repository authorization, fail closed on malformed state, and refuse rollback metadata that Git could execute.
// Scenario: (GITMCP-008-h) | specs/git-mcp/spec.md#scenario-abort-restores-the-original-branch-and-worktree
// Authorized abort restores original branch content after external merge- and apply-backend rebases.
// Scenario: (GITMCP-008-m) | specs/git-mcp/spec.md#scenario-active-rebase-controls-require-a-fetch-authorized-repository
// Add, continue, and abort refuse an external rebase with no configured Fetch-authorized remote.
// Scenario: (GITMCP-008-n) | specs/git-mcp/spec.md#scenario-continue-rejects-unsupported-sequencer-state
// Exec and update-ref instructions, a malformed orig-head, and an oversized todo are rejected without changing sequencer or repository state.
// Scenario: (GITMCP-008-o) | specs/git-mcp/spec.md#scenario-abort-refuses-unsafe-persisted-rollback-state
// Abort refuses both autostash and refs-to-delete rollback metadata but remains available after safe state is restored.
// Proves: unsafe todo instructions cannot execute or move protected refs, malformed and oversized state is preserved on rejection, both supported abort backends recover, and repository authorization gates every control.
// Flow: start a real external merge-backend conflict, reject exec/update-ref/malformed/oversized continuation state and autostash/refs-to-delete abort state through MCP, restore and abort, repeat an authorized apply-backend abort, then reject add/continue/abort against an active conflict with no configured remotes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_git_mcp_rejects_unsafe_external_rebase_state() -> TestResult<()> {
    let (_bare, _seed, local, original_head) = make_conflicting_repositories().await?;
    local
        .git(&["branch", "protected-extra-ref", original_head.as_str()])
        .await?;
    let client = start_client(true).await?;
    let marker = local.path.join("exec-ran.txt");
    let external = local.output(&["rebase", "upstream/main"]).await?;
    assert!(
        !external.status.success(),
        "expected an external rebase conflict"
    );

    let state_dir = git_state_dir(&local).await?.join("rebase-merge");
    let todo = state_dir.join("git-rebase-todo");
    let original_todo = std::fs::read(&todo)?;
    for contents in [
        format!("exec touch {}\n", marker.display()),
        "update-ref refs/heads/protected-extra-ref\n".to_string(),
    ] {
        std::fs::write(&todo, &contents)?;
        assert_blocked_without_changes(
            &client,
            "rebase",
            &["--continue"],
            &local,
            None,
            "unsupported sequencer instruction",
        )
        .await?;
        assert_eq!(std::fs::read(&todo)?, contents.as_bytes());
        assert!(!marker.exists(), "an external rebase exec command ran");
        assert_eq!(
            local
                .text(&["rev-parse", "refs/heads/protected-extra-ref"])
                .await?,
            original_head
        );
    }

    let orig_head = state_dir.join("orig-head");
    let original_orig_head = std::fs::read(&orig_head)?;
    std::fs::write(&orig_head, b"malformed-object-id\n")?;
    let malformed_state_before = snapshot_state_files(&state_dir)?;
    assert_blocked_without_changes(
        &client,
        "rebase",
        &["--continue"],
        &local,
        None,
        "not a full object ID",
    )
    .await?;
    assert_eq!(
        snapshot_state_files(&state_dir)?,
        malformed_state_before,
        "continue changed malformed orig-head state"
    );
    std::fs::write(&orig_head, &original_orig_head)?;

    let oversized_todo = vec![b'#'; 1024 * 1024 + 1];
    std::fs::write(&todo, &oversized_todo)?;
    let oversized_state_before = snapshot_state_files(&state_dir)?;
    assert_blocked_without_changes(
        &client,
        "rebase",
        &["--continue"],
        &local,
        None,
        "exceeded the bounded preflight limit",
    )
    .await?;
    assert_eq!(
        snapshot_state_files(&state_dir)?,
        oversized_state_before,
        "continue changed oversized todo state"
    );
    std::fs::write(&todo, &original_todo)?;

    let autostash = state_dir.join("autostash");
    std::fs::write(&autostash, "unsafe rollback state\n")?;
    assert_blocked_without_changes(
        &client,
        "rebase",
        &["--abort"],
        &local,
        None,
        "unsupported persisted rollback state",
    )
    .await?;
    assert_eq!(std::fs::read(&autostash)?, b"unsafe rollback state\n");
    std::fs::remove_file(autostash)?;

    let refs_to_delete = state_dir.join("refs-to-delete");
    std::fs::write(&refs_to_delete, "refs/heads/protected-extra-ref\n")?;
    assert_blocked_without_changes(
        &client,
        "rebase",
        &["--abort"],
        &local,
        None,
        "unsupported persisted rollback state",
    )
    .await?;
    assert_eq!(
        std::fs::read(&refs_to_delete)?,
        b"refs/heads/protected-extra-ref\n"
    );
    assert_eq!(
        local
            .text(&["rev-parse", "refs/heads/protected-extra-ref"])
            .await?,
        original_head,
        "unsafe abort metadata deleted the protected ref"
    );
    std::fs::remove_file(refs_to_delete)?;

    client.ok("rebase", &["--abort"], &local).await?;
    assert!(!state_dir.exists());
    assert_eq!(local.head().await?, original_head);
    assert_eq!(
        std::fs::read_to_string(local.path.join("conflict.txt"))?,
        "topic\n"
    );
    assert_eq!(
        local
            .text(&["rev-parse", "refs/heads/protected-extra-ref"])
            .await?,
        original_head
    );
    assert!(!marker.exists());

    let (apply_bare, _apply_seed, apply_local, apply_original_head) =
        make_conflicting_repositories().await?;
    apply_local
        .git(&["config", "--local", "rebase.backend", "apply"])
        .await?;
    let apply_before = snapshot(&apply_local, Some(&apply_bare)).await?;
    let apply_conflict = apply_local.output(&["rebase", "upstream/main"]).await?;
    assert!(
        !apply_conflict.status.success(),
        "expected an external apply-backend rebase conflict"
    );
    let apply_git_dir = git_state_dir(&apply_local).await?;
    let apply_state = apply_git_dir.join("rebase-apply");
    assert!(
        apply_state.is_dir(),
        "fixture did not create rebase-apply state"
    );
    assert!(!apply_git_dir.join("rebase-merge").exists());
    client.ok("rebase", &["--abort"], &apply_local).await?;
    assert!(!apply_state.exists());
    assert!(!apply_git_dir.join("rebase-merge").exists());
    assert_eq!(apply_local.head().await?, apply_original_head);
    assert_eq!(
        apply_local.text(&["branch", "--show-current"]).await?,
        "topic"
    );
    assert_eq!(
        std::fs::read_to_string(apply_local.path.join("conflict.txt"))?,
        "topic\n"
    );
    assert_eq!(
        snapshot(&apply_local, Some(&apply_bare)).await?,
        apply_before
    );

    let (_bare, _seed, no_remote, _) = make_conflicting_repositories().await?;
    let base = no_remote
        .text(&["rev-parse", "refs/remotes/upstream/main"])
        .await?;
    no_remote.git(&["remote", "remove", "origin"]).await?;
    no_remote.git(&["remote", "remove", "upstream"]).await?;
    let external = no_remote.output(&["rebase", base.as_str()]).await?;
    assert!(
        !external.status.success(),
        "expected an external conflict without remotes"
    );
    let no_remote_state = git_state_dir(&no_remote).await?.join("rebase-merge");
    for (command, args) in [
        ("add", vec!["conflict.txt"]),
        ("rebase", vec!["--continue"]),
        ("rebase", vec!["--abort"]),
    ] {
        assert_blocked_without_changes(
            &client,
            command,
            &args,
            &no_remote,
            None,
            "no configured remote is available",
        )
        .await?;
        assert!(no_remote_state.is_dir());
    }
    client.close().await?;
    Ok(())
}

// Requirement: (GITMCP-008) | specs/git-mcp/spec.md#requirement-gitmcp-008-constrained-remote-rebase
// Rebase controls inspect and mutate only the state belonging to the requested worktree.
// Scenario: (GITMCP-008-i) | specs/git-mcp/spec.md#scenario-linked-worktree-rebase-state-is-isolated
// A worktree without an active rebase rejects controls while the owning worktree can abort its rebase.
// Scenario: (GITMCP-008-f) | specs/git-mcp/spec.md#scenario-rebase-controls-require-active-worktree-state
// Both continue and abort are rejected in the idle worktree without changing the active worktree.
// Requirement: (CMD-002) | specs/cmd/spec.md#requirement-cmd-002-canonical-cwd-resolution
// Rejects an unresolvable request directory before Git executes.
// Scenario: (CMD-002-c) | specs/cmd/spec.md#scenario-invalid-cwd-is-rejected-before-execution
// An invalid cwd returns the shared error before Git executes.
// Proves: invalid cwd is rejected before Git runs even when the process cwd is the active linked checkout, preserving main and linked-worktree state; valid rebase controls remain isolated to the requested worktree.
// Flow: create main plus active and idle task worktrees, start a conflict in active, launch production git-mcp with active as its process cwd, request --abort with a nonexistent cwd and assert the exact Invalid cwd error plus unchanged main/active/idle snapshots and sequencer files; reject controls from idle, then abort through active and verify recovery.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_git_mcp_isolates_rebase_state_between_linked_worktrees() -> TestResult<()> {
    let (bare, seed, base) = create_remote("main").await?;
    let local = TempRepository::new()?;
    clone_working_repo(&bare, &local).await?;

    local.git(&["switch", "-c", "active-topic"]).await?;
    let active_head = local
        .commit("conflict.txt", "topic\n", "active topic")
        .await?;
    local.git(&["switch", "-c", "idle-topic", &base]).await?;
    let idle_head = local.commit("idle.txt", "idle\n", "idle topic").await?;
    local.git(&["switch", "main"]).await?;

    let active_directory = tempfile::tempdir()?;
    let active = TempRepository {
        path: active_directory.path().join("active"),
        _directory: active_directory,
    };
    let idle_directory = tempfile::tempdir()?;
    let idle = TempRepository {
        path: idle_directory.path().join("idle"),
        _directory: idle_directory,
    };
    let active_path = active.path.to_string_lossy().into_owned();
    let idle_path = idle.path.to_string_lossy().into_owned();
    local
        .git(&["worktree", "add", &active_path, "active-topic"])
        .await?;
    local
        .git(&["worktree", "add", &idle_path, "idle-topic"])
        .await?;

    seed.commit("conflict.txt", "upstream\n", "upstream conflict")
        .await?;
    seed.git(&["push", "origin", "main"]).await?;
    local.git(&["fetch", "upstream"]).await?;

    let common_git_dir = PathBuf::from(
        local
            .text(&["rev-parse", "--path-format=absolute", "--git-common-dir"])
            .await?,
    );
    for worktree in [&active, &idle] {
        assert_eq!(
            PathBuf::from(
                worktree
                    .text(&["rev-parse", "--path-format=absolute", "--git-common-dir",])
                    .await?,
            ),
            common_git_dir,
            "linked worktrees must use the repository's common Git directory"
        );
        assert_eq!(
            worktree
                .text(&["config", "--local", "--get", "remote.upstream.url"])
                .await?,
            REMOTE_URL,
            "the authorized remote configuration is shared with linked worktrees"
        );
    }
    assert!(common_git_dir.join("config").is_file());
    assert_eq!(active.head().await?, active_head);
    assert_eq!(idle.head().await?, idle_head);

    let active_git_dir = git_state_dir(&active).await?;
    let idle_git_dir = git_state_dir(&idle).await?;
    assert_ne!(active_git_dir, idle_git_dir);
    let active_rebase_dir = active_git_dir.join("rebase-merge");
    let active_apply_dir = active_git_dir.join("rebase-apply");
    let idle_rebase_dir = idle_git_dir.join("rebase-merge");
    let idle_apply_dir = idle_git_dir.join("rebase-apply");
    assert!(!active_rebase_dir.exists());
    assert!(!active_apply_dir.exists());
    assert!(!idle_rebase_dir.exists());
    assert!(!idle_apply_dir.exists());

    let external = active.output(&["rebase", "upstream/main"]).await?;
    assert!(
        !external.status.success(),
        "expected a conflict in the active linked worktree"
    );
    assert!(
        String::from_utf8_lossy(&external.stdout).contains("CONFLICT")
            || String::from_utf8_lossy(&external.stderr).contains("CONFLICT"),
        "expected rebase conflict output: {external:?}"
    );
    assert!(active_rebase_dir.is_dir());
    assert!(!active_apply_dir.exists());
    assert!(!idle_rebase_dir.exists());
    assert!(!idle_apply_dir.exists());
    assert!(!common_git_dir.join("rebase-merge").exists());
    assert!(!common_git_dir.join("rebase-apply").exists());

    let main_before = snapshot(&local, Some(&bare)).await?;
    let active_before = snapshot(&active, Some(&bare)).await?;
    let idle_before = snapshot(&idle, Some(&bare)).await?;
    let active_state_before = snapshot_state_files(&active_rebase_dir)?;
    let client = start_client_at(true, &active.path).await?;

    let invalid_cwd = active.path.join("does-not-exist");
    assert!(!invalid_cwd.exists());
    let abort_args = vec!["--abort".to_string()];
    let invalid_cwd_result = client
        .call_args_with_cwd("rebase", &abort_args, &invalid_cwd)
        .await?;
    assert!(
        !invalid_cwd_result.is_success(),
        "an invalid cwd must fail before Git runs: {invalid_cwd_result:?}"
    );
    let invalid_cwd_error = invalid_cwd_result
        .error
        .as_deref()
        .expect("an invalid cwd must produce the shared error");
    assert!(
        invalid_cwd_error.starts_with(&format!("Invalid cwd {}:", invalid_cwd.display())),
        "invalid cwd must use the shared diagnostic, got: {invalid_cwd_error}"
    );
    assert!(
        invalid_cwd_result.exit_code.is_none()
            && invalid_cwd_result.output.is_empty()
            && invalid_cwd_result.stderr.is_empty(),
        "an invalid cwd must be rejected before a Git process is run: {invalid_cwd_result:?}"
    );
    assert_eq!(snapshot(&local, Some(&bare)).await?, main_before);
    assert_eq!(snapshot(&active, Some(&bare)).await?, active_before);
    assert_eq!(snapshot(&idle, Some(&bare)).await?, idle_before);
    assert_eq!(
        snapshot_state_files(&active_rebase_dir)?,
        active_state_before,
        "invalid cwd must not modify active linked-worktree sequencer state"
    );

    for args in [&["--continue"][..], &["--abort"][..]] {
        assert_blocked_without_changes(
            &client,
            "rebase",
            args,
            &idle,
            Some(&bare),
            "no rebase is in progress",
        )
        .await?;
        assert_eq!(snapshot(&active, Some(&bare)).await?, active_before);
        assert!(active_rebase_dir.is_dir());
        assert_eq!(
            snapshot_state_files(&active_rebase_dir)?,
            active_state_before,
            "a control request in the idle worktree must not touch the active sequencer files"
        );
        assert!(!idle_rebase_dir.exists());
        assert!(!idle_apply_dir.exists());
    }

    client.ok("rebase", &["--abort"], &active).await?;
    assert!(!active_rebase_dir.exists());
    assert!(!active_apply_dir.exists());
    assert_eq!(active.head().await?, active_head);
    assert_eq!(
        active.text(&["branch", "--show-current"]).await?,
        "active-topic"
    );
    assert_eq!(
        std::fs::read_to_string(active.path.join("conflict.txt"))?,
        "topic\n"
    );
    assert!(active.text(&["status", "--porcelain=v1"]).await?.is_empty());
    assert_eq!(snapshot(&idle, Some(&bare)).await?, idle_before);
    assert!(!idle_rebase_dir.exists());
    assert!(!idle_apply_dir.exists());
    client.close().await?;
    Ok(())
}

// Requirement: (GITMCP-002) | specs/git-mcp/spec.md#requirement-gitmcp-002-write-operations-and-the-allow-repo-transfer-gate
// Read-only mode blocks writes before preflight.
// Scenario: (GITMCP-002-a) | specs/git-mcp/spec.md#scenario-write-command-without-write-is-blocked
// Read-only mode blocks local reset, rebase, and add before native Git runs.
// Requirement: (GITMCP-008) | specs/git-mcp/spec.md#requirement-gitmcp-008-constrained-remote-rebase
// Rebase start requires write mode, clean state, an attached non-default branch, and an allowlisted selected remote.
// Scenario: (GITMCP-008-d) | specs/git-mcp/spec.md#scenario-rebase-start-requires-a-clean-attached-non-default-branch
// Dirty tracked/untracked trees, detached HEAD, default branches, and read-only mode block rebase start without mutation.
// Requirement: (GITMCP-009) | specs/git-mcp/spec.md#requirement-gitmcp-009-explicit-expected-lease-push
// Leased destinations must match the attached current non-default task branch.
// Scenario: (GITMCP-009-c) | specs/git-mcp/spec.md#scenario-unsafe-forced-push-variants-are-blocked
// Task-branch leases targeting main or master are rejected before ref changes.
// Scenario: (GITMCP-009-d) | specs/git-mcp/spec.md#scenario-forced-push-protects-default-and-detached-branches
// Detached HEAD cannot make a leased push to a task ref.
// Requirement: (GITMCP-010) | specs/git-mcp/spec.md#requirement-gitmcp-010-safe-task-branch-rebuild
// Reset and rebase cannot rewrite local default branches, nor can a task-branch lease target a remote default.
// Scenario: (GITMCP-010-b) | specs/git-mcp/spec.md#scenario-default-branch-rewrites-are-refused-without-mutation
// Default-branch rewrites and unsafe reset states are refused with local and remote state unchanged.
// Requirement: (GITMCP-003) | specs/git-mcp/spec.md#requirement-gitmcp-003-constrained-branch-setup-and-clean-main-fast-forward-pull
// Exact master switching and a clean master fast-forward pull use the configured branch remote.
// Scenario: (GITMCP-003-b) | specs/git-mcp/spec.md#scenario-exact-main-switch-runs
// The exact checkout-to-main form succeeds in write mode.
// Scenario: (GITMCP-003-j) | specs/git-mcp/spec.md#scenario-exact-master-switch-runs
// Exact MCP switch and checkout forms remain supported for master.
// Scenario: (GITMCP-003-k) | specs/git-mcp/spec.md#scenario-clean-master-pull-uses-the-master-remote
// A clean master pull succeeds through an authorized upstream while origin is blocked.
// Proves: reset/rebase starts from local main/master and task-branch leases targeting remote main/master are refused without mutation, while exact main/master switches and a clean master pull remain available.
// Flow: create an unprotected local bare main/master remote, table-check read-only, dirty, equal/nonancestor, detached, disallowed, malformed, and active-operation reset/rebase requests; separately reject reset/rebase started from local main/master and task-branch leases targeting remote main/master through MCP snapshots, then verify exact main/master switch/checkout and clean upstream pull with origin blocked.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_git_mcp_protects_defaults_and_blocks_unsafe_rewrites() -> TestResult<()> {
    let (bare, seed, main_base) = create_remote("main").await?;
    seed.git(&["switch", "-c", "master", main_base.as_str()])
        .await?;
    seed.commit("master.txt", "master\n", "master").await?;
    seed.git(&["push", "origin", "master"]).await?;

    let local = TempRepository::new()?;
    clone_working_repo(&bare, &local).await?;
    let master_tip = local
        .text(&["rev-parse", "refs/remotes/upstream/master"])
        .await?;
    local
        .git(&["branch", "master", master_tip.as_str()])
        .await?;
    local.git(&["switch", "-c", "topic"]).await?;
    local.commit("topic.txt", "topic\n", "topic").await?;
    local.git(&["push", "upstream", "topic"]).await?;
    local
        .git(&["remote", "add", "blocked", BLOCKED_REMOTE_URL])
        .await?;

    let client = start_client(true).await?;
    let read_only = start_client(false).await?;
    for (command, args) in [
        ("reset", vec!["--mixed", "upstream/main"]),
        ("rebase", vec!["upstream/main"]),
        ("add", vec!["topic.txt"]),
    ] {
        assert_blocked_without_changes(
            &read_only,
            command,
            &args,
            &local,
            Some(&bare),
            "server was not started with --write",
        )
        .await?;
    }

    std::fs::write(local.path.join("value.txt"), "tracked dirt\n")?;
    for (command, args) in [
        ("reset", vec!["--mixed", "upstream/main"]),
        ("rebase", vec!["upstream/main"]),
    ] {
        assert_blocked_without_changes(
            &client,
            command,
            &args,
            &local,
            Some(&bare),
            "working directory must be clean",
        )
        .await?;
    }
    local.git(&["checkout", "--", "value.txt"]).await?;
    std::fs::write(local.path.join("untracked.txt"), "untracked dirt\n")?;
    for (command, args) in [
        ("reset", vec!["--mixed", "upstream/main"]),
        ("rebase", vec!["upstream/main"]),
    ] {
        assert_blocked_without_changes(
            &client,
            command,
            &args,
            &local,
            Some(&bare),
            "working directory must be clean",
        )
        .await?;
    }
    std::fs::remove_file(local.path.join("untracked.txt"))?;

    let base = local
        .text(&["rev-parse", "refs/remotes/upstream/main"])
        .await?;
    local
        .git(&["switch", "-c", "equal-base", base.as_str()])
        .await?;
    assert_blocked_without_changes(
        &client,
        "reset",
        &["--mixed", "upstream/main"],
        &local,
        Some(&bare),
        "strict ancestor of HEAD",
    )
    .await?;
    local.git(&["switch", "topic"]).await?;
    assert_blocked_without_changes(
        &client,
        "reset",
        &["--mixed", "upstream/master"],
        &local,
        Some(&bare),
        "strict ancestor of HEAD",
    )
    .await?;
    assert_blocked_without_changes(
        &client,
        "reset",
        &["--mixed", "blocked/main"],
        &local,
        Some(&bare),
        "outside allowed repository",
    )
    .await?;
    assert_blocked_without_changes(
        &client,
        "reset",
        &["--hard", "upstream/main"],
        &local,
        Some(&bare),
        "Blocked",
    )
    .await?;

    local.git(&["switch", "--detach"]).await?;
    for command in ["reset", "rebase"] {
        let args = if command == "reset" {
            vec!["--mixed", "upstream/main"]
        } else {
            vec!["upstream/main"]
        };
        assert_blocked_without_changes(
            &client,
            command,
            &args,
            &local,
            Some(&bare),
            "HEAD is detached",
        )
        .await?;
    }
    let topic_tip = bare.text(&["rev-parse", "refs/heads/topic"]).await?;
    let detached_lease = format!("--force-with-lease=refs/heads/topic:{topic_tip}");
    assert_blocked_without_changes(
        &client,
        "push",
        &[
            detached_lease,
            "upstream".into(),
            "HEAD:refs/heads/topic".into(),
        ],
        &local,
        Some(&bare),
        "HEAD is detached",
    )
    .await?;
    local.git(&["switch", "topic"]).await?;

    let git_dir = git_state_dir(&local).await?;
    let head = local.head().await?;
    for marker in [
        "MERGE_HEAD",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "BISECT_START",
        "BISECT_LOG",
        "sequencer",
        "rebase-apply/applying",
    ] {
        let path = git_dir.join(marker);
        if marker == "sequencer" {
            std::fs::create_dir(&path)?;
        } else {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&path, format!("{head}\n"))?;
        }
        assert_blocked_without_changes(
            &client,
            "reset",
            &["--mixed", "upstream/main"],
            &local,
            Some(&bare),
            "active",
        )
        .await?;
        if marker == "sequencer" {
            assert!(path.is_dir());
        } else {
            assert_eq!(std::fs::read(&path)?, format!("{head}\n").as_bytes());
        }
        if marker == "sequencer" || marker == "rebase-apply/applying" {
            std::fs::remove_dir_all(if marker == "sequencer" {
                path
            } else {
                git_dir.join("rebase-apply")
            })?;
        } else {
            std::fs::remove_file(path)?;
        }
    }

    for branch in ["main", "master"] {
        local.git(&["switch", branch]).await?;
        let remote_target = format!("upstream/{branch}");
        for (command, args) in [
            ("reset", vec!["--mixed".to_string(), remote_target.clone()]),
            ("rebase", vec![remote_target.clone()]),
        ] {
            assert_blocked_without_changes(
                &client,
                command,
                &args,
                &local,
                Some(&bare),
                "main and master are protected default branches",
            )
            .await?;
        }
    }

    local.git(&["switch", "topic"]).await?;
    for branch in ["main", "master"] {
        let expected = bare
            .text(&["rev-parse", &format!("refs/heads/{branch}")])
            .await?;
        let lease = format!("--force-with-lease=refs/heads/{branch}:{expected}");
        let refspec = format!("HEAD:refs/heads/{branch}");
        assert_blocked_without_changes(
            &client,
            "push",
            &[lease, "upstream".into(), refspec],
            &local,
            Some(&bare),
            "leased destination must match the current branch",
        )
        .await?;
    }

    client.ok("switch", &["master"], &local).await?;
    client.ok("checkout", &["main"], &local).await?;
    client.ok("checkout", &["master"], &local).await?;
    local
        .git(&["remote", "set-url", "origin", BLOCKED_REMOTE_URL])
        .await?;
    seed.commit("master-update.txt", "updated\n", "advance master")
        .await?;
    seed.git(&["push", "origin", "master"]).await?;
    local.git(&["fetch", "upstream"]).await?;
    local
        .git(&["config", "--local", "branch.master.remote", "upstream"])
        .await?;
    local
        .git(&[
            "config",
            "--local",
            "branch.master.merge",
            "refs/heads/master",
        ])
        .await?;
    client.ok("pull", &["--ff-only"], &local).await?;
    assert_eq!(
        std::fs::read_to_string(local.path.join("master-update.txt"))?,
        "updated\n"
    );
    read_only.close().await?;
    client.close().await?;
    Ok(())
}

// Requirement: (GITMCP-010) | specs/git-mcp/spec.md#requirement-gitmcp-010-safe-task-branch-rebuild
// Exact mixed reset preserves the worktree and index base before local task reconstruction.
// Scenario: (GITMCP-010-a) | specs/git-mcp/spec.md#scenario-published-task-branches-can-be-rebuilt-from-a-cached-default-base
// A published task branch can be rebuilt as either one or three commits above its cached default base and updated only with its full-SHA lease.
// Requirement: (GITMCP-002) | specs/git-mcp/spec.md#requirement-gitmcp-002-write-operations-and-the-allow-repo-transfer-gate
// Local add/commit may use any configured remote with a Fetch identity authorized by --allow-repo.
// Scenario: (GITMCP-002-k) | specs/git-mcp/spec.md#scenario-local-add-and-commit-use-any-fetch-authorized-remote
// Add and commit succeed through an authorized upstream while origin is outside the allow-list.
// Requirement: (GITMCP-009) | specs/git-mcp/spec.md#requirement-gitmcp-009-explicit-expected-lease-push
// A full expected SHA and same-branch refspec update only the published task branch.
// Scenario: (GITMCP-009-a) | specs/git-mcp/spec.md#scenario-explicit-expected-lease-pushes-only-the-current-branch
// A full expected SHA lease pushes the rebuilt task branch to the same remote ref.
// Proves: mixed reset resets the index to the cached base without losing worktree content, and both one- and three-commit non-fast-forward reconstructions update only the published task ref.
// Flow: publish a three-commit task branch to a local bare remote, block origin, reset through MCP to cached upstream/main twice, rebuild with one commit and then three distinct commits, verify each tree/count/non-ancestry, and push each with its saved full-SHA lease while comparing other refs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_git_mcp_rebuilds_published_task_branches() -> TestResult<()> {
    let (bare, _seed, base) = create_remote("main").await?;
    let local = TempRepository::new()?;
    clone_working_repo(&bare, &local).await?;
    local.git(&["switch", "-c", "topic"]).await?;
    let files = [
        ("a.txt", "alpha\n"),
        ("b.txt", "bravo\n"),
        ("c.txt", "charlie\n"),
    ];
    for (path, contents) in files {
        local.commit(path, contents, path).await?;
    }
    let original_tree = local.tree().await?;
    local
        .git(&["push", "--set-upstream", "upstream", "topic"])
        .await?;
    let base_tree = local
        .text(&["rev-parse", "refs/remotes/upstream/main^{tree}"])
        .await?;
    local
        .git(&["remote", "set-url", "origin", BLOCKED_REMOTE_URL])
        .await?;

    let client = start_client(true).await?;
    let other_refs = |refs: &str| {
        refs.lines()
            .filter(|line| !line.starts_with("refs/heads/topic "))
            .map(str::to_string)
            .collect::<Vec<_>>()
    };
    for commit_count in [1, 3] {
        let published_tip = bare.text(&["rev-parse", "refs/heads/topic"]).await?;
        client
            .ok("reset", &["--mixed", "upstream/main"], &local)
            .await?;
        assert_eq!(local.head().await?, base);
        assert_eq!(local.text(&["write-tree"]).await?, base_tree);

        if commit_count == 1 {
            for &(path, _) in &files {
                client.ok("add", &["--", path], &local).await?;
            }
            client
                .ok("commit", &["-m", "rebuild all files"], &local)
                .await?;
        } else {
            for (path, message) in [
                ("a.txt", "rebuild A"),
                ("b.txt", "rebuild B"),
                ("c.txt", "rebuild C"),
            ] {
                client.ok("add", &["--", path], &local).await?;
                client.ok("commit", &["-m", message], &local).await?;
            }
        }

        let rebuilt = local.head().await?;
        assert_ne!(rebuilt, published_tip);
        assert_eq!(local.tree().await?, original_tree);
        assert_eq!(
            local
                .text(&["rev-list", "--count", &format!("{base}..HEAD")])
                .await?,
            commit_count.to_string()
        );
        let ancestry = local
            .output(&["merge-base", "--is-ancestor", &published_tip, &rebuilt])
            .await?;
        assert_eq!(
            ancestry.status.code(),
            Some(1),
            "expected saved published tip {published_tip} not to be an ancestor of rebuilt tip {rebuilt}, got {ancestry:?}"
        );
        assert!(local.text(&["status", "--porcelain=v1"]).await?.is_empty());

        let before_push = bare.refs().await?;
        let lease = format!("--force-with-lease=refs/heads/topic:{published_tip}");
        client
            .ok_args(
                "push",
                &[lease, "upstream".into(), "HEAD:refs/heads/topic".into()],
                &local,
            )
            .await?;
        assert_eq!(
            bare.text(&["rev-parse", "refs/heads/topic"]).await?,
            rebuilt
        );
        assert_eq!(other_refs(&bare.refs().await?), other_refs(&before_push));
    }
    client.close().await?;
    Ok(())
}

// Requirement: (GITMCP-002) | specs/git-mcp/spec.md#requirement-gitmcp-002-write-operations-and-the-allow-repo-transfer-gate
// Ordinary push targets and configured refspecs are authorized before Git can transfer refs.
// Scenario: (GITMCP-002-c) | specs/git-mcp/spec.md#scenario-unallowlisted-remote-is-blocked
// `push -- blocked` authorizes the repository after `--` and refuses the unallowlisted remote before native Git runs.
// Scenario: (GITMCP-002-i) | specs/git-mcp/spec.md#scenario-push-flags-beyond-the-allowlist-are-blocked
// Bare/incomplete/malformed leases, force/delete shorthand, receive-pack overrides, and dangerous configured refspecs are rejected before transfer.
// Scenario: (GITMCP-002-l) | specs/git-mcp/spec.md#scenario-ordinary-push-configuration-cannot-widen-updates
// Ordinary no-refspec and separator pushes ignore mirror/follow-tags settings and preserve default and sibling refs.
// Requirement: (GITMCP-006) | specs/git-mcp/spec.md#requirement-gitmcp-006-commit-and-push-run-with-no-verify
// Server-owned push hook suppression remains an option when a separator is supplied.
// Scenario: (GITMCP-006-a) | specs/git-mcp/spec.md#scenario-push-no-verify-precedes-the-option-separator
// A valid `push -- origin topic` succeeds with the pre-push hook suppressed.
// Requirement: (GITMCP-008) | specs/git-mcp/spec.md#requirement-gitmcp-008-constrained-remote-rebase
// A published task branch remains eligible for constrained rebase onto its cached allowed default.
// Scenario: (GITMCP-008-j) | specs/git-mcp/spec.md#scenario-published-task-branches-can-be-rebased
// A branch already published to an allowlisted remote rebases onto its cached allowed default branch.
// Requirement: (GITMCP-009) | specs/git-mcp/spec.md#requirement-gitmcp-009-explicit-expected-lease-push
// Full-SHA leases update only the current branch, reject stale tips and unsafe variants, and cannot widen to extra refs.
// Scenario: (GITMCP-009-a) | specs/git-mcp/spec.md#scenario-explicit-expected-lease-pushes-only-the-current-branch
// A full expected SHA and same-branch refspec update only that remote task ref.
// Scenario: (GITMCP-009-b) | specs/git-mcp/spec.md#scenario-stale-lease-is-rejected-by-git
// A stale expected tip cannot overwrite the newer local-bare remote tip.
// Scenario: (GITMCP-009-c) | specs/git-mcp/spec.md#scenario-unsafe-forced-push-variants-are-blocked
// Bare/partial leases, alternate refspecs, and unallowlisted remotes are rejected.
// Scenario: (GITMCP-009-e) | specs/git-mcp/spec.md#scenario-leased-push-config-cannot-update-extra-refs
// Follow-tags, mirror, recursive-submodule, and forced push defaults are overridden for the command without persistently changing config.
// Proves: unsafe ordinary and leased-push forms cannot transfer, while config-driven extra refs and submodule updates remain disabled on actual push invocations.
// Flow: publish topic with an upstream, advance unprotected main/master and add a sibling ref after local tracking refs go stale, configure follow-tags/mirror/push.recurseSubmodules, test no-refspec and separator pushes, reject configured forced refspecs and all listed unsafe ordinary push flags without native transfer, verify hook suppression, then rebase and lease-push topic, advance it from a second clone, and reject stale/invalid/unauthorized pushes while checking command-local overrides and unchanged config.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_git_mcp_leases_only_published_task_refs() -> TestResult<()> {
    let (bare, seed, base) = create_remote("main").await?;
    seed.git(&["switch", "-c", "master", base.as_str()]).await?;
    seed.commit("master.txt", "master base\n", "master base")
        .await?;
    seed.git(&["push", "origin", "master"]).await?;

    let local = TempRepository::new()?;
    clone_working_repo(&bare, &local).await?;
    let stale_master = local
        .text(&["rev-parse", "refs/remotes/upstream/master"])
        .await?;
    local
        .git(&["branch", "master", stale_master.as_str()])
        .await?;
    local.git(&["switch", "-c", "topic"]).await?;
    local.commit("topic.txt", "topic\n", "topic").await?;
    local
        .git(&["push", "--set-upstream", "upstream", "topic"])
        .await?;
    local
        .commit("ordinary.txt", "ordinary advance\n", "ordinary advance")
        .await?;
    let ordinary_tip = local.head().await?;

    seed.git(&["switch", "main"]).await?;
    seed.commit("main-update.txt", "new main\n", "advance main")
        .await?;
    seed.git(&["push", "origin", "main"]).await?;
    seed.git(&["switch", "master"]).await?;
    seed.commit("master.txt", "advanced master\n", "advance master")
        .await?;
    seed.git(&["push", "origin", "master"]).await?;
    seed.git(&["switch", "-c", "sibling", base.as_str()])
        .await?;
    seed.commit("sibling.txt", "sibling\n", "sibling branch")
        .await?;
    seed.git(&["push", "origin", "sibling"]).await?;

    local
        .git(&["remote", "set-url", "origin", BLOCKED_REMOTE_URL])
        .await?;
    for (key, value) in [
        ("push.followTags", "true"),
        ("push.recurseSubmodules", "on-demand"),
        ("remote.upstream.mirror", "true"),
    ] {
        local.git(&["config", "--local", key, value]).await?;
    }
    local
        .git(&["tag", "-a", "ordinary-tag", "-m", "ordinary tag", "HEAD"])
        .await?;

    let client = start_client(true).await?;
    let stale_main = local
        .text(&["rev-parse", "refs/remotes/upstream/main"])
        .await?;
    assert_ne!(
        bare.text(&["rev-parse", "refs/heads/main"]).await?,
        stale_main,
        "the bare main ref must be ahead of the local tracking ref"
    );
    assert_ne!(
        bare.text(&["rev-parse", "refs/heads/master"]).await?,
        stale_master,
        "the bare master ref must be ahead of the local tracking ref"
    );
    let other_refs = |refs: &str| {
        refs.lines()
            .filter(|line| !line.starts_with("refs/heads/topic "))
            .map(str::to_string)
            .collect::<Vec<_>>()
    };
    let before_ordinary_push = bare.refs().await?;
    client.ok("push", &[], &local).await?;
    assert_eq!(
        bare.text(&["rev-parse", "refs/heads/topic"]).await?,
        ordinary_tip
    );
    assert_eq!(
        local
            .text(&["config", "--get", "push.recurseSubmodules"])
            .await?,
        "on-demand"
    );
    let after_ordinary_push = bare.refs().await?;
    assert_eq!(
        other_refs(&after_ordinary_push),
        other_refs(&before_ordinary_push)
    );
    assert!(!after_ordinary_push.contains("refs/tags/"));
    assert_native_push_config_overrides(&client.git_shim.read_commands()?);

    let no_args: [&str; 0] = [];
    let explicit_args = ["upstream", "topic"];
    let transfers_before_configured_refspecs = client.git_shim.read_transfers()?;
    for (refspec, args) in [
        ("+HEAD:refs/heads/main", &explicit_args[..]),
        ("+HEAD:refs/heads/master", &no_args[..]),
        (":refs/heads/sibling", &no_args[..]),
    ] {
        local
            .git(&[
                "config",
                "--local",
                "--replace-all",
                "remote.upstream.push",
                refspec,
            ])
            .await?;
        assert_blocked_without_changes(
            &client,
            "push",
            args,
            &local,
            Some(&bare),
            "Blocked configured push refspec",
        )
        .await?;
    }
    assert_eq!(
        client.git_shim.read_transfers()?,
        transfers_before_configured_refspecs,
        "a configured forced/deleting push refspec reached native Git"
    );
    local
        .git(&["config", "--local", "--unset-all", "remote.upstream.push"])
        .await?;
    local
        .git(&["remote", "add", "blocked", BLOCKED_REMOTE_URL])
        .await?;
    assert_blocked_without_changes(
        &client,
        "push",
        &["--", "blocked"],
        &local,
        Some(&bare),
        "outside allowed repository",
    )
    .await?;

    local
        .git(&["remote", "set-url", "origin", REMOTE_URL])
        .await?;
    local
        .git(&["config", "--local", "remote.upstream.mirror", "false"])
        .await?;
    local
        .git(&["config", "--local", "remote.origin.mirror", "true"])
        .await?;
    local
        .commit("separator.txt", "separator advance\n", "separator advance")
        .await?;
    let separator_tip = local.head().await?;
    let before_separator_push = bare.refs().await?;
    #[cfg(unix)]
    let pre_push_marker = local.path.join("pre-push-ran.txt");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let hook = local.path.join(".git/hooks/pre-push");
        std::fs::write(
            &hook,
            format!("#!/bin/sh\ntouch '{}'\n", pre_push_marker.display()),
        )?;
        let mut permissions = std::fs::metadata(&hook)?.permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(hook, permissions)?;
    }
    client
        .ok("push", &["--", "origin", "topic"], &local)
        .await?;
    assert_eq!(
        bare.text(&["rev-parse", "refs/heads/topic"]).await?,
        separator_tip
    );
    let after_separator_push = bare.refs().await?;
    assert_eq!(
        other_refs(&after_separator_push),
        other_refs(&before_separator_push)
    );
    assert!(!after_separator_push.contains("refs/tags/"));
    assert_eq!(
        local
            .text(&["config", "--get", "remote.origin.mirror"])
            .await?,
        "true"
    );
    #[cfg(unix)]
    assert!(!pre_push_marker.exists(), "a configured pre-push hook ran");

    local
        .git(&["remote", "set-url", "origin", BLOCKED_REMOTE_URL])
        .await?;
    local
        .git(&["config", "--local", "remote.origin.mirror", "false"])
        .await?;
    local
        .git(&["config", "--local", "remote.upstream.mirror", "true"])
        .await?;
    local.git(&["fetch", "upstream"]).await?;
    let published_tip = bare.text(&["rev-parse", "refs/heads/topic"]).await?;
    client.ok("rebase", &["upstream/main"], &local).await?;
    let new_tip = local.head().await?;
    local.git(&["branch", "extra-local-ref"]).await?;
    local
        .git(&["tag", "-a", "extra-tag", "-m", "extra tag", "HEAD"])
        .await?;
    local
        .git(&[
            "config",
            "--local",
            "remote.upstream.push",
            "+HEAD:refs/heads/main",
        ])
        .await?;

    let before_push = bare.refs().await?;
    let lease = format!("--force-with-lease=refs/heads/topic:{published_tip}");
    client
        .ok_args(
            "push",
            &[lease, "upstream".into(), "HEAD:refs/heads/topic".into()],
            &local,
        )
        .await?;
    assert_eq!(
        bare.text(&["rev-parse", "refs/heads/topic"]).await?,
        new_tip
    );
    let after_push = bare.refs().await?;
    assert_eq!(other_refs(&after_push), other_refs(&before_push));
    assert_eq!(
        bare.text(&["rev-parse", "refs/heads/main"]).await?,
        seed.text(&["rev-parse", "refs/heads/main"]).await?
    );
    assert!(!after_push.contains("refs/tags/"));
    for (key, value) in [
        ("push.followTags", "true"),
        ("push.recurseSubmodules", "on-demand"),
        ("remote.upstream.mirror", "true"),
        ("remote.upstream.push", "+HEAD:refs/heads/main"),
    ] {
        assert_eq!(local.text(&["config", "--get", key]).await?, value);
    }

    let updater = TempRepository::new()?;
    clone_working_repo(&bare, &updater).await?;
    updater
        .git(&["switch", "-c", "topic", "--track", "origin/topic"])
        .await?;
    updater
        .commit("remote-update.txt", "newer remote\n", "remote update")
        .await?;
    updater.git(&["push", "origin", "topic"]).await?;
    let newer_remote_tip = bare.text(&["rev-parse", "refs/heads/topic"]).await?;
    let stale = client
        .call_args(
            "push",
            &[
                format!("--force-with-lease=refs/heads/topic:{new_tip}"),
                "upstream".into(),
                "HEAD:refs/heads/topic".into(),
            ],
            &local,
        )
        .await?;
    assert!(!stale.is_success(), "stale lease unexpectedly succeeded");
    assert_git_output_contains(&stale, "stale");
    assert_eq!(
        bare.text(&["rev-parse", "refs/heads/topic"]).await?,
        newer_remote_tip
    );

    let before_invalid = bare.refs().await?;
    let before_invalid_snapshot = snapshot(&local, Some(&bare)).await?;
    let transfers_before_invalid = client.git_shim.read_transfers()?;
    let protected_push_default = local
        .text(&["config", "--get", "remote.upstream.push"])
        .await?;
    local
        .git(&["config", "--local", "--unset-all", "remote.upstream.push"])
        .await?;
    for args in [
        vec![
            "--force".to_string(),
            "upstream".to_string(),
            "HEAD:refs/heads/topic".to_string(),
        ],
        vec![
            "--force-with-lease".to_string(),
            "upstream".to_string(),
            "HEAD:refs/heads/topic".to_string(),
        ],
        vec![
            "--force-with-lease=refs/heads/topic".to_string(),
            "upstream".to_string(),
            "HEAD:refs/heads/topic".to_string(),
        ],
        vec![
            "--force-with-lease=refs/heads/topic:1234".to_string(),
            "upstream".to_string(),
            "HEAD:refs/heads/topic".to_string(),
        ],
        vec![
            "--force-with-lease=refs/heads/topic:not-a-full-sha".to_string(),
            "upstream".to_string(),
            "HEAD:refs/heads/topic".to_string(),
        ],
        vec![
            format!("--force-with-lease=refs/heads/topic:{new_tip}"),
            "upstream".to_string(),
            "HEAD:refs/heads/topic:extra".to_string(),
        ],
        vec![
            format!("--force-with-lease=refs/heads/topic:{new_tip}"),
            "upstream".to_string(),
            "HEAD:refs/heads/other".to_string(),
        ],
        vec![
            "-f".to_string(),
            "upstream".to_string(),
            "HEAD:refs/heads/topic".to_string(),
        ],
        vec![
            "-d".to_string(),
            "upstream".to_string(),
            "HEAD:refs/heads/topic".to_string(),
        ],
        vec![
            "-fd".to_string(),
            "upstream".to_string(),
            "HEAD:refs/heads/topic".to_string(),
        ],
        vec![
            "--receive-pack=/bin/true".to_string(),
            "upstream".to_string(),
            "HEAD:refs/heads/topic".to_string(),
        ],
    ] {
        let rejected = client.call_args("push", &args, &local).await?;
        assert_blocked(&rejected, "Blocked");
        assert_eq!(
            snapshot(&local, Some(&bare)).await?,
            before_invalid_snapshot
        );
    }
    assert_eq!(bare.refs().await?, before_invalid);
    assert_eq!(client.git_shim.read_transfers()?, transfers_before_invalid);
    local
        .git(&[
            "config",
            "--local",
            "remote.upstream.push",
            &protected_push_default,
        ])
        .await?;
    assert_eq!(
        local
            .text(&["config", "--get", "remote.upstream.push"])
            .await?,
        protected_push_default
    );

    let blocked = client
        .call_args(
            "push",
            &[
                format!("--force-with-lease=refs/heads/topic:{newer_remote_tip}"),
                "blocked".into(),
                "HEAD:refs/heads/topic".into(),
            ],
            &local,
        )
        .await?;
    assert_blocked(&blocked, "outside allowed repository");
    assert_eq!(bare.refs().await?, before_invalid);
    assert_eq!(client.git_shim.read_transfers()?, transfers_before_invalid);
    assert_native_push_config_overrides(&client.git_shim.read_commands()?);
    client.close().await?;
    Ok(())
}

// Requirement: (GITMCP-001) | specs/git-mcp/spec.md#requirement-gitmcp-001-read-only-command-allowlist-and-alias-rejection
// Branch remains a read-only projection in both server modes.
// Scenario: (GITMCP-001-f) | specs/git-mcp/spec.md#scenario-branch-mutation-flags-are-blocked-in-every-mode
// Upstream mutation, edit-description, and mixed short clusters are refused; safe combined listing remains available.
// Proves: branch mutation options cannot change the active branch's upstream in read-only or --write mode, blocked requests never spawn Git, and `-avv` still lists branches.
// Flow: create a main branch with configured upstream values and a marker editor, send mutation options including `-vuorigin/main` through real read-only and --write stdio servers, assert no branch process/config/editor side effect, then verify `branch -avv` and the supported listing/selectors succeed with config unchanged.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_git_mcp_blocks_branch_mutation_options_in_every_mode() -> TestResult<()> {
    let repository = TempRepository::new()?;
    repository.git(&["init", "--initial-branch=main"]).await?;
    configure_identity(&repository.path).await?;
    repository
        .git(&["remote", "add", "origin", REMOTE_URL])
        .await?;
    repository
        .git(&["config", "--local", "branch.main.remote", "origin"])
        .await?;
    repository
        .git(&["config", "--local", "branch.main.merge", "refs/heads/main"])
        .await?;
    repository.commit("value.txt", "value\n", "initial").await?;

    let helper_directory = tempfile::tempdir()?;
    let editor = helper_directory.path().join("editor");
    let marker = helper_directory.path().join("editor-ran");
    write_marker_script(&editor)?;
    repository
        .git(&[
            "config",
            "--local",
            "core.editor",
            editor.to_string_lossy().as_ref(),
        ])
        .await?;
    let marker_path = marker.to_string_lossy().into_owned();
    let config_path = repository.path.join(".git/config");
    let config_before = std::fs::read(&config_path)?;

    let mutation_arguments: &[&[&str]] = &[
        &["--unset-upstream"],
        &["--set-upstream-to=origin/topic"],
        &["-uorigin/topic"],
        &["-vuorigin/main"],
        &["--edit-description"],
    ];
    for write in [false, true] {
        let client = start_client_with_environment(
            write,
            None,
            &[("MCP_TEST_HELPER_MARKER", marker_path.as_str())],
        )
        .await?;
        for &args in mutation_arguments {
            let result = client.call("branch", args, &repository).await?;
            assert_blocked(&result, "Blocked branch mutation");
        }
        assert!(
            !client
                .git_shim
                .read_commands()?
                .lines()
                .any(|line| line.contains(" <branch> ")),
            "a blocked branch request spawned native Git"
        );
        assert_eq!(
            read_local_git_config(&repository.path, "branch.main.remote").await?,
            Some("origin".to_string())
        );
        assert_eq!(
            read_local_git_config(&repository.path, "branch.main.merge").await?,
            Some("refs/heads/main".to_string())
        );
        assert!(!marker.exists(), "the configured editor helper was invoked");
        assert_eq!(std::fs::read(&config_path)?, config_before);

        let listing = client.call("branch", &["-avv"], &repository).await?;
        assert!(
            listing.is_success(),
            "safe combined listing failed: {listing:?}"
        );
        assert_git_output_contains(&listing, "main");
        let safe_listing_arguments: &[&[&str]] = &[
            &[],
            &["-a"],
            &["-r"],
            &["-v"],
            &["-vv"],
            &["-iv"],
            &["-l"],
            &["--all"],
            &["--remotes"],
            &["--show-current"],
            &["--list"],
            &["--verbose"],
            &["--ignore-case"],
            &["--contains=HEAD"],
            &["--no-contains=HEAD"],
            &["--merged=HEAD"],
            &["--no-merged=HEAD"],
            &["--points-at=HEAD"],
            &["--sort=refname"],
            &["--format=%(refname)"],
            &["--color"],
            &["--color=never"],
            &["--no-color"],
            &["--abbrev"],
            &["--abbrev=12"],
            &["--no-abbrev"],
            &["--column"],
            &["--column=never"],
            &["--no-column"],
        ];
        for &args in safe_listing_arguments {
            let listing = client.call("branch", args, &repository).await?;
            assert!(
                listing.is_success(),
                "safe branch listing {args:?} failed: {listing:?}"
            );
        }
        assert!(
            client
                .git_shim
                .read_commands()?
                .lines()
                .any(|line| line.contains(" <branch> <-avv>")),
            "the allowed combined listing did not reach native Git"
        );
        assert_eq!(std::fs::read(&config_path)?, config_before);
        client.close().await?;
    }
    Ok(())
}

// Requirement: (GITMCP-003) | specs/git-mcp/spec.md#requirement-gitmcp-003-constrained-branch-setup-and-clean-main-fast-forward-pull
// Branch creation and switching accept only the documented exact argument shapes.
// Scenario: (GITMCP-003-c) | specs/git-mcp/spec.md#scenario-unsafe-or-dirty-branch-switches-are-blocked
// Dirty branch switches and unsupported creation forms are refused before native branch mutation runs.
// Scenario: (GITMCP-003-l) | specs/git-mcp/spec.md#scenario-branch-creation-uses-only-canonical-forms
// Canonical checkout/switch creation preserves compatible staged and worktree changes; destructive or malformed forms leave all repository state unchanged.
// Proves: branch creation cannot use a force cluster, branch reset/orphan/merge option, unknown flag, or invalid branch/start-point value to discard local changes, while the exact checkout -b and switch -c/--create forms preserve compatible local state.
// Flow: seed two real repositories with an older start point, staged and unstaged compatible changes in one and a conflicting staged/worktree change in the other; use trailing native --help parser probes for the dangerous syntax, call safe and rejected requests through the production stdio MCP server, compare all refs/index/tracked/untracked/ignored contents and current branch after every rejection, verify safe-change preservation, then close the client.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_git_mcp_uses_narrow_branch_creation_grammar() -> TestResult<()> {
    let compatible = TempRepository::new()?;
    let (compatible_base, compatible_tip) = seed_branch_creation_repository(&compatible).await?;
    std::fs::write(compatible.path.join("compatible.txt"), "staged local\n")?;
    compatible.git(&["add", "--", "compatible.txt"]).await?;
    std::fs::write(compatible.path.join("compatible.txt"), "worktree local\n")?;

    let conflicted = TempRepository::new()?;
    let (conflicted_base, conflicted_tip) = seed_branch_creation_repository(&conflicted).await?;
    std::fs::write(conflicted.path.join("shared.txt"), "staged conflict\n")?;
    conflicted.git(&["add", "--", "shared.txt"]).await?;
    std::fs::write(conflicted.path.join("shared.txt"), "worktree conflict\n")?;
    assert_eq!(conflicted.head().await?, conflicted_tip);
    assert_eq!(
        conflicted.text(&["rev-parse", "HEAD~1"]).await?,
        conflicted_base
    );
    conflicted.git(&["branch", "topic"]).await?;

    let helper_directory = tempfile::tempdir()?;
    let marker = helper_directory.path().join("post-checkout-ran");
    write_marker_script(&compatible.path.join(".git/hooks/post-checkout"))?;
    write_marker_script(&conflicted.path.join(".git/hooks/post-checkout"))?;
    let marker_path = marker.to_string_lossy().into_owned();
    let conflict_before_probes = snapshot(&conflicted, None).await?;
    let native_probes = [
        vec![
            "checkout".to_string(),
            "-b".to_string(),
            "parser-checkout".to_string(),
            "HEAD~1".to_string(),
            "-fq".to_string(),
        ],
        vec![
            "switch".to_string(),
            "--create".to_string(),
            "parser-switch".to_string(),
            "HEAD~1".to_string(),
            "-fq".to_string(),
        ],
        vec![
            "checkout".to_string(),
            "-B".to_string(),
            "parser-reset".to_string(),
            "HEAD~1".to_string(),
        ],
        vec![
            "checkout".to_string(),
            "--orphan".to_string(),
            "parser-orphan".to_string(),
        ],
        vec![
            "checkout".to_string(),
            "-b".to_string(),
            "parser-merge".to_string(),
            "HEAD~1".to_string(),
            "--merge".to_string(),
        ],
    ];
    for probe in native_probes {
        let output = native_git_help_probe(&conflicted, &probe, &marker).await?;
        assert_native_git_help_usage(&output, &probe);
    }
    assert_eq!(snapshot(&conflicted, None).await?, conflict_before_probes);

    let client = start_client_with_environment(
        true,
        None,
        &[("MCP_TEST_HELPER_MARKER", marker_path.as_str())],
    )
    .await?;
    let compatible_index = compatible.bytes(&["show", ":compatible.txt"]).await?;
    let compatible_worktree = std::fs::read(compatible.path.join("compatible.txt"))?;

    client
        .ok("checkout", &["-b", "safe-checkout", "HEAD"], &compatible)
        .await?;
    assert_eq!(compatible.head().await?, compatible_tip);
    assert_eq!(
        compatible.text(&["branch", "--show-current"]).await?,
        "safe-checkout"
    );
    assert_eq!(
        compatible.bytes(&["show", ":compatible.txt"]).await?,
        compatible_index
    );
    assert_eq!(
        std::fs::read(compatible.path.join("compatible.txt"))?,
        compatible_worktree
    );
    if marker.exists() {
        std::fs::remove_file(&marker)?;
    }

    client
        .ok("switch", &["-c", "safe-switch", "HEAD~1"], &compatible)
        .await?;
    assert_eq!(compatible.head().await?, compatible_base);
    assert_eq!(
        compatible.text(&["branch", "--show-current"]).await?,
        "safe-switch"
    );
    assert_eq!(
        compatible.bytes(&["show", ":compatible.txt"]).await?,
        compatible_index
    );
    assert_eq!(
        std::fs::read(compatible.path.join("compatible.txt"))?,
        compatible_worktree
    );
    if marker.exists() {
        std::fs::remove_file(&marker)?;
    }

    client
        .ok(
            "switch",
            &["--create", "safe-switch-long", "HEAD"],
            &compatible,
        )
        .await?;
    assert_eq!(compatible.head().await?, compatible_base);
    assert_eq!(
        compatible.text(&["branch", "--show-current"]).await?,
        "safe-switch-long"
    );
    assert_eq!(
        compatible.bytes(&["show", ":compatible.txt"]).await?,
        compatible_index
    );
    assert_eq!(
        std::fs::read(compatible.path.join("compatible.txt"))?,
        compatible_worktree
    );
    if marker.exists() {
        std::fs::remove_file(&marker)?;
    }

    let syntactically_blocked_forms: &[(&str, &[&str])] = &[
        ("checkout", &["main", "--"]),
        ("checkout", &["-b", "blocked-checkout", "HEAD~1", "-fq"]),
        ("switch", &["--create", "blocked-switch", "HEAD~1", "-fq"]),
        ("checkout", &["-B", "reset-branch", "HEAD~1"]),
        ("checkout", &["--orphan", "orphan-branch"]),
        ("checkout", &["-b", "merge-branch", "HEAD~1", "--merge"]),
        ("switch", &["-c", "unknown-flag", "HEAD~1", "--unknown"]),
        ("switch", &["--create", "separator", "HEAD~1", "--"]),
        ("checkout", &["-b", "", "HEAD"]),
        ("switch", &["-c", "valid-branch", ""]),
        ("switch", &["-c", "-option-like-branch"]),
        (
            "switch",
            &["--create", "valid-branch", "-option-like-start"],
        ),
        ("checkout", &["-b", "control-branch\n", "HEAD"]),
        ("checkout", &["-b", "control-start", "HEAD\n"]),
    ];
    let before = snapshot(&conflicted, None).await?;
    let config_path = conflicted.path.join(".git/config");
    let config_before = std::fs::read(&config_path)?;
    let commands_before = client.git_shim.read_commands()?;
    for &(command, args) in syntactically_blocked_forms {
        let result = client.call(command, args, &conflicted).await?;
        assert_blocked(&result, "Blocked git");
        assert_eq!(snapshot(&conflicted, None).await?, before);
        assert_eq!(
            conflicted.text(&["branch", "--show-current"]).await?,
            "main"
        );
        assert_eq!(std::fs::read(&config_path)?, config_before);
        assert!(!marker.exists(), "a blocked branch request invoked a hook");
        assert_eq!(client.git_shim.read_commands()?, commands_before);
    }

    // Dirty existing-branch switches are blocked during preflight before native switch/checkout runs.
    for &(command, args) in &[("switch", &["topic"][..]), ("checkout", &["topic"][..])] {
        let result = client.call(command, args, &conflicted).await?;
        assert_blocked(&result, "working directory must be clean");
        assert_eq!(snapshot(&conflicted, None).await?, before);
        assert_eq!(
            conflicted.text(&["branch", "--show-current"]).await?,
            "main"
        );
        assert_eq!(std::fs::read(&config_path)?, config_before);
        assert!(!marker.exists(), "a blocked branch request invoked a hook");
        let shim_after = client.git_shim.read_commands()?;
        let new_commands = &shim_after[commands_before.len()..];
        assert!(
            !new_commands.contains(" <switch> ") && !new_commands.contains(" <checkout> "),
            "dirty branch switch unexpectedly spawned native {command}: {new_commands}"
        );
    }

    client.close().await?;
    Ok(())
}

// Requirement: (GITMCP-001) | specs/git-mcp/spec.md#requirement-gitmcp-001-read-only-command-allowlist-and-alias-rejection
// Read-only inspection rejects output-file and external pager side effects before native Git runs.
// Scenario: (GITMCP-001-g) | specs/git-mcp/spec.md#scenario-read-output-redirection-is-blocked-before-file-creation
// Long and short output-file spellings are blocked and leave the requested target uncreated.
// Scenario: (GITMCP-001-h) | specs/git-mcp/spec.md#scenario-short-pager-aliases-are-blocked-before-helper-execution
// An attached `grep -O<pager>` alias is blocked before the configured pager helper can run.
// Scenario: (GITMCP-001-j) | specs/git-mcp/spec.md#scenario-help-viewer-options-are-blocked-before-helper-execution
// Web/HTML and info-viewer help options are blocked while terminal command listing remains available.
// Proves: `--output`, `-o`, and attached `-O` cannot write a caller file or invoke an external pager, and help viewer options cannot spawn a configured browser.
// Flow: launch the production stdio server over a repository with a tracked grep match and configured marker browser, call log/diff/show with output-file variants, grep with attached `-O`, help with web/html/info spellings, and terminal `help -a`; then assert rejected forms do not spawn Git or helpers, the output target remains absent, and terminal help succeeds.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_git_mcp_blocks_read_output_and_pager_side_effects() -> TestResult<()> {
    let repository = TempRepository::new()?;
    repository.git(&["init", "--initial-branch=main"]).await?;
    configure_identity(&repository.path).await?;
    repository
        .commit("value.txt", "needle\n", "initial")
        .await?;

    let output_directory = tempfile::tempdir()?;
    let output_target = output_directory.path().join("git-output.txt");
    let output_path = output_target.to_string_lossy().into_owned();
    let client = start_client(false).await?;
    let output_requests = [
        ("log", vec![format!("--output={output_path}")]),
        ("diff", vec![format!("-o{output_path}")]),
        ("show", vec!["-o".to_string(), output_path.clone()]),
    ];
    for (command, args) in output_requests {
        let result = client.call_args(command, &args, &repository).await?;
        assert_blocked(&result, "Blocked dangerous git argument");
        assert!(
            !output_target.exists(),
            "{command} created the blocked output target"
        );
    }
    client.close().await?;

    let helper_directory = tempfile::tempdir()?;
    let pager = helper_directory.path().join("pager");
    let marker = helper_directory.path().join("pager-ran");
    write_marker_script(&pager)?;
    repository
        .git(&[
            "config",
            "--local",
            "web.browser",
            pager.to_string_lossy().as_ref(),
        ])
        .await?;
    let marker_path = marker.to_string_lossy().into_owned();
    let client = start_client_with_environment(
        false,
        None,
        &[("MCP_TEST_HELPER_MARKER", marker_path.as_str())],
    )
    .await?;
    let pager_argument = format!("-O{}", pager.display());
    let result = client
        .call_args("grep", &[pager_argument, "needle".to_string()], &repository)
        .await?;
    assert_blocked(&result, "Blocked dangerous git argument");
    assert!(!marker.exists(), "the configured pager helper was invoked");

    for args in [
        vec!["-w", "status"],
        vec!["--web", "status"],
        vec!["--html", "status"],
        vec!["-i", "status"],
        vec!["--info", "status"],
        vec!["-wi", "status"],
    ] {
        let result = client.call("help", &args, &repository).await?;
        assert_blocked(&result, "Blocked dangerous git argument");
        assert!(!marker.exists(), "a help viewer helper was invoked");
    }
    let commands_before_terminal_help = client.git_shim.read_commands()?;
    assert!(
        !commands_before_terminal_help
            .lines()
            .any(|line| line.contains(" <help> ") || line.contains(" <grep> ")),
        "a blocked pager or help-viewer option spawned native Git"
    );
    let terminal_help = client.call("help", &["-a"], &repository).await?;
    assert!(
        terminal_help.is_success(),
        "terminal help failed: {terminal_help:?}"
    );
    assert_git_output_contains(&terminal_help, "status");
    assert!(
        !marker.exists(),
        "terminal help unexpectedly invoked a browser"
    );
    assert!(
        client
            .git_shim
            .read_commands()?
            .lines()
            .any(|line| line.contains(" <help> <-a>")),
        "terminal help did not reach native Git"
    );
    client.close().await?;
    Ok(())
}

// Requirement: (GITMCP-001) | specs/git-mcp/spec.md#requirement-gitmcp-001-read-only-command-allowlist-and-alias-rejection
// Read-only helper and output options are rejected by canonical option identity before native Git runs.
// Scenario: (GITMCP-001-k) | specs/git-mcp/spec.md#scenario-long-option-aliases-cannot-enable-read-helpers
// Native-accepted browser, textconv, pager, and output abbreviations are blocked before helper execution or file creation.
// Requirement: (GITMCP-005) | specs/git-mcp/spec.md#requirement-gitmcp-005-globally-blocked-arguments
// Global long-option policy matches canonical names, attached values, and double-negation attempts to enable blocked features.
// Scenario: (GITMCP-005-d) | specs/git-mcp/spec.md#scenario-global-blocked-options-reject-prefixes-and-attached-values
// Representative abbreviated and attached-value forms are blocked while exact safe `grep --text` remains usable.
// Proves: Git-accepted noncanonical long-option prefixes and helper-enabling double-negations cannot reach native Git, launch configured helpers, or create output files, while a genuine safe canonical prefix remains accepted.
// Flow: create a repository with controlled browser, textconv, and pager helpers plus an output target; run native parser probes with trailing `--help` and assert no helper invocation; send abbreviated/attached/negated options through the production stdio MCP server and compare repository/config/helper/output state; then call safe `grep --text`, `grep -eFOO`, status, and log reads before closing the client.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_git_mcp_blocks_noncanonical_long_option_aliases() -> TestResult<()> {
    let repository = TempRepository::new()?;
    repository.git(&["init", "--initial-branch=main"]).await?;
    configure_identity(&repository.path).await?;
    std::fs::write(
        repository.path.join(".gitattributes"),
        "*.bin diff=protected\n",
    )?;
    std::fs::write(repository.path.join("value.bin"), b"\0binary needle\n")?;
    std::fs::write(repository.path.join("value.txt"), "needle\nFOO\n")?;
    repository
        .git(&["add", "--", ".gitattributes", "value.bin", "value.txt"])
        .await?;
    repository.git(&["commit", "-m", "fixture"]).await?;

    let helper_directory = tempfile::tempdir()?;
    let browser = helper_directory.path().join("browser");
    let pager = helper_directory.path().join("pager");
    let textconv = helper_directory.path().join("textconv");
    let marker = helper_directory.path().join("helper-ran");
    for helper in [&browser, &pager, &textconv] {
        write_marker_script(helper)?;
    }
    for (key, value) in [
        ("web.browser", browser.to_string_lossy().into_owned()),
        ("pager.grep", pager.to_string_lossy().into_owned()),
        (
            "diff.protected.textconv",
            textconv.to_string_lossy().into_owned(),
        ),
    ] {
        repository.git(&["config", "--local", key, &value]).await?;
    }

    let pager_argument = format!("--open-files-in-pag={}", pager.display());
    let native_alias_probes = [
        vec!["grep".to_string(), "--textc".to_string()],
        vec!["grep".to_string(), "--textcon".to_string()],
        vec!["grep".to_string(), pager_argument.clone()],
    ];
    let marker_path = marker.to_string_lossy().into_owned();
    for probe in native_alias_probes {
        let output = native_git_help_probe(&repository, &probe, &marker).await?;
        assert_native_git_help_usage(&output, &probe);
        assert!(!marker.exists());
    }
    for probe in [
        vec!["help".to_string(), "--we".to_string(), "status".to_string()],
        vec!["help".to_string(), "--no-no-web".to_string()],
        vec!["grep".to_string(), "--no-no-textconv".to_string()],
    ] {
        // Git versions may differ in whether repeated `no-` is accepted. The
        // production guard rejects the form either way; the trailing help is
        // only a native parser probe and must never invoke the marker helpers.
        let _ = native_git_help_probe(&repository, &probe, &marker).await?;
    }

    let output_directory = tempfile::tempdir()?;
    let output_target = output_directory.path().join("git-output.txt");
    let output_path = output_target.to_string_lossy().into_owned();
    let config_path = repository.path.join(".git/config");
    let config_before = std::fs::read(&config_path)?;
    let before = snapshot(&repository, None).await?;
    let client = start_client_with_environment(
        false,
        None,
        &[("MCP_TEST_HELPER_MARKER", marker_path.as_str())],
    )
    .await?;
    let commands_before = client.git_shim.read_commands()?;
    for (command, args) in [
        ("help", vec!["--we".to_string(), "status".to_string()]),
        (
            "help",
            vec!["--no-no-web".to_string(), "status".to_string()],
        ),
        ("grep", vec!["--textcon".to_string(), "needle".to_string()]),
        (
            "grep",
            vec!["--no-no-textconv".to_string(), "needle".to_string()],
        ),
        ("grep", vec![pager_argument.clone(), "needle".to_string()]),
        ("log", vec![format!("--out={output_path}")]),
        ("diff", vec!["--out".to_string(), output_path.clone()]),
    ] {
        let result = client.call_args(command, &args, &repository).await?;
        assert_blocked(&result, "Blocked dangerous git argument");
        assert_eq!(snapshot(&repository, None).await?, before);
        assert_eq!(std::fs::read(&config_path)?, config_before);
        assert!(!marker.exists(), "{command} invoked a configured helper");
        assert!(
            !output_target.exists(),
            "{command} created the blocked output target"
        );
        assert_eq!(
            client.git_shim.read_commands()?,
            commands_before,
            "{command} reached native Git"
        );
    }

    let safe_text = client
        .call("grep", &["--text", "needle"], &repository)
        .await?;
    assert!(
        safe_text.is_success(),
        "canonical grep --text failed: {safe_text:?}"
    );
    let safe_pattern = client.call("grep", &["-eFOO"], &repository).await?;
    assert!(
        safe_pattern.is_success(),
        "grep -eFOO failed: {safe_pattern:?}"
    );
    client
        .ok("status", &["--short", "--branch"], &repository)
        .await?;
    client.ok("log", &["--oneline", "-1"], &repository).await?;
    assert!(!marker.exists(), "a safe read invoked a configured helper");
    assert_eq!(snapshot(&repository, None).await?, before);
    assert_eq!(std::fs::read(&config_path)?, config_before);
    assert!(!output_target.exists());
    let command_log = client.git_shim.read_commands()?;
    assert!(
        command_log
            .lines()
            .any(|line| line.contains(" <grep> <--text>")),
        "the safe canonical grep --text request did not reach native Git"
    );
    assert!(
        command_log
            .lines()
            .any(|line| line.contains(" <grep> <-eFOO>")),
        "the pattern-taking grep short option did not reach native Git"
    );
    client.close().await?;
    Ok(())
}

// Requirement: (GITMCP-001) | specs/git-mcp/spec.md#requirement-gitmcp-001-read-only-command-allowlist-and-alias-rejection
// Grep's combined short pager option is rejected without misreading pattern-option arguments.
// Scenario: (GITMCP-001-l) | specs/git-mcp/spec.md#scenario-combined-grep-pager-options-are-blocked
// `-nO<helper>` and `-nO` are blocked before native Git, while `-eFOO` remains a valid pattern request.
// Proves: the grep short-option reader finds `O` inside clusters, honors options that consume their remaining or next argument, and preserves the legitimate pattern cluster `-eFOO`.
// Flow: create a tracked match and controlled configured pager, verify native combined-option parsing using trailing `--help`, reject attached and default-pager `-nO` requests through the production stdio MCP server with unchanged repository/config/helper/command-log state, run `-eFOO`, then close the client.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_git_mcp_blocks_combined_grep_pager_options() -> TestResult<()> {
    let repository = TempRepository::new()?;
    repository.git(&["init", "--initial-branch=main"]).await?;
    configure_identity(&repository.path).await?;
    repository
        .commit("value.txt", "FOO\nneedle\n", "fixture")
        .await?;

    let helper_directory = tempfile::tempdir()?;
    let pager = helper_directory.path().join("pager");
    let marker = helper_directory.path().join("pager-ran");
    write_marker_script(&pager)?;
    repository
        .git(&[
            "config",
            "--local",
            "pager.grep",
            pager.to_string_lossy().as_ref(),
        ])
        .await?;

    let attached_pager_argument = format!("-nO{}", pager.display());
    let native_probes = [
        vec!["grep".to_string(), attached_pager_argument.clone()],
        vec!["grep".to_string(), "-nO".to_string()],
    ];
    for probe in native_probes {
        let output = native_git_help_probe(&repository, &probe, &marker).await?;
        assert_native_git_help_usage(&output, &probe);
        assert!(!marker.exists());
    }

    let config_path = repository.path.join(".git/config");
    let config_before = std::fs::read(&config_path)?;
    let before = snapshot(&repository, None).await?;
    let marker_path = marker.to_string_lossy().into_owned();
    let client = start_client_with_environment(
        false,
        None,
        &[("MCP_TEST_HELPER_MARKER", marker_path.as_str())],
    )
    .await?;
    let commands_before = client.git_shim.read_commands()?;
    for args in [
        vec![attached_pager_argument, "needle".to_string()],
        vec!["-nO".to_string(), "needle".to_string()],
    ] {
        let result = client.call_args("grep", &args, &repository).await?;
        assert_blocked(&result, "Blocked dangerous git argument");
        assert_eq!(snapshot(&repository, None).await?, before);
        assert_eq!(std::fs::read(&config_path)?, config_before);
        assert!(!marker.exists(), "a combined pager option ran the helper");
        assert_eq!(client.git_shim.read_commands()?, commands_before);
    }

    let safe_pattern = client.call("grep", &["-eFOO"], &repository).await?;
    assert!(
        safe_pattern.is_success(),
        "grep -eFOO failed: {safe_pattern:?}"
    );
    assert_git_output_contains(&safe_pattern, "FOO");
    assert!(
        !marker.exists(),
        "the safe pattern request invoked the pager"
    );
    assert_eq!(snapshot(&repository, None).await?, before);
    assert_eq!(std::fs::read(&config_path)?, config_before);
    assert!(
        client
            .git_shim
            .read_commands()?
            .lines()
            .any(|line| line.contains(" <grep> <-eFOO>")),
        "the legitimate pattern request did not reach native Git"
    );
    client.close().await?;
    Ok(())
}

// Requirement: (GITMCP-006) | specs/git-mcp/spec.md#requirement-gitmcp-006-commit-and-push-run-with-no-verify
// Commit requests cannot override the server's hook-suppression policy with a positive or double-negated verify option.
// Scenario: (GITMCP-006-b) | specs/git-mcp/spec.md#scenario-commit-always-receives-server-owned-hook-suppression
// An explicit canonical `--no-verify` remains after the server-owned option in a successful commit.
// Scenario: (GITMCP-006-c) | specs/git-mcp/spec.md#scenario-commit-hook-re-enable-options-are-blocked
// `--verify` and `--no-no-verify` are rejected before Git, while an explicit `--no-verify` commit remains available without running the hook.
// Proves: hook-enabling commit forms cannot reach native Git or change staged history, and the canonical hook-suppressing form still commits safely.
// Flow: create an allowlisted task-branch repository with staged changes and a marker pre-commit hook; run a native parser probe with trailing `--help`; reject hook-enabling requests through the production stdio MCP server and compare refs/index/worktree/config/command/helper state; run a safe explicit `--no-verify` commit and close the client.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_git_mcp_blocks_commit_hook_reenable_options() -> TestResult<()> {
    let (bare, _seed, _) = create_remote("main").await?;
    let local = TempRepository::new()?;
    clone_working_repo(&bare, &local).await?;
    local.git(&["switch", "-c", "topic"]).await?;
    local.commit("hook.txt", "base\n", "topic base").await?;
    std::fs::write(local.path.join("hook.txt"), "staged change\n")?;
    local.git(&["add", "--", "hook.txt"]).await?;

    let helper_directory = tempfile::tempdir()?;
    let marker = helper_directory.path().join("pre-commit-ran");
    write_marker_script(&local.path.join(".git/hooks/pre-commit"))?;
    let marker_path = marker.to_string_lossy().into_owned();
    let probe = [
        "commit".to_string(),
        "--no-verify".to_string(),
        "--no-no-verify".to_string(),
    ];
    let output = native_git_help_probe(&local, &probe, &marker).await?;
    assert_native_git_help_usage(&output, &probe);

    let config_path = local.path.join(".git/config");
    let config_before = std::fs::read(&config_path)?;
    let before = snapshot(&local, None).await?;
    let client = start_client_with_environment(
        true,
        None,
        &[("MCP_TEST_HELPER_MARKER", marker_path.as_str())],
    )
    .await?;
    let commands_before = client.git_shim.read_commands()?;
    for args in [
        vec![
            "--verify".to_string(),
            "-m".to_string(),
            "unsafe".to_string(),
        ],
        vec!["--ver".to_string(), "-m".to_string(), "unsafe".to_string()],
        vec![
            "--no-verify".to_string(),
            "--no-no-verify".to_string(),
            "-m".to_string(),
            "unsafe".to_string(),
        ],
    ] {
        let result = client.call_args("commit", &args, &local).await?;
        assert_blocked(&result, "Blocked dangerous git argument");
        assert_eq!(snapshot(&local, None).await?, before);
        assert_eq!(std::fs::read(&config_path)?, config_before);
        assert!(
            !marker.exists(),
            "a blocked commit invoked its pre-commit hook"
        );
        assert_eq!(client.git_shim.read_commands()?, commands_before);
    }

    client
        .ok(
            "commit",
            &["--no-verify", "-m", "safe explicit no-verify"],
            &local,
        )
        .await?;
    assert_ne!(local.head().await?, before.head);
    assert!(
        !marker.exists(),
        "the safe commit invoked its pre-commit hook"
    );
    assert_eq!(std::fs::read(&config_path)?, config_before);
    let commit_commands = client
        .git_shim
        .read_commands()?
        .lines()
        .filter(|line| line.contains(" <commit> "))
        .map(str::to_string)
        .collect::<Vec<_>>();
    assert!(
        commit_commands.len() == 1
            && commit_commands[0]
                .contains(" <commit> <--no-verify> <--no-verify> <-m> <safe explicit no-verify>"),
        "the server-owned commit suppression or caller option was omitted: {commit_commands:?}"
    );
    client.close().await?;
    Ok(())
}

// Requirement: (GITMCP-005) | specs/git-mcp/spec.md#requirement-gitmcp-005-globally-blocked-arguments
// Globally blocked short options are recognized in flexible write-command clusters without treating consumed values as flags.
// Scenario: (GITMCP-005-e) | specs/git-mcp/spec.md#scenario-mutation-short-clusters-reject-blocked-letters-without-scanning-values
// Force-add and blocked commit clusters are refused before Git, while a commit message containing the same spellings remains a value and hooks stay disabled.
// Requirement: (GITMCP-006) | specs/git-mcp/spec.md#requirement-gitmcp-006-commit-and-push-run-with-no-verify
// The server distinguishes commit hook options from argument values.
// Scenario: (GITMCP-006-d) | specs/git-mcp/spec.md#scenario-commit-values-are-not-hook-suppression-flags
// An exact `--no-verify` message value remains data while a separate server-owned suppression option precedes the caller arguments.
// Proves: add/commit short clusters cannot hide globally blocked letters, ignored content cannot be force-added, argument-consuming commit messages are not rescanned as option syntax, and server-owned hook suppression is not confused by message text.
// Flow: create a real allowlisted repository with an ignored fake-secret fixture and marker pre-commit hook; verify native add/commit parser behavior only with trailing --help probes; reject force-add and blocked commit clusters through the production stdio MCP server and compare refs/index/all file contents/current branch/helper/command state; commit tracked edits with blocked spellings and an exact `--no-verify` token in consumed message values, then assert the messages are preserved, the hook did not run, and server-owned --no-verify precedes caller arguments.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_git_mcp_blocks_mutation_short_option_clusters() -> TestResult<()> {
    let repository = TempRepository::new()?;
    repository.git(&["init", "--initial-branch=main"]).await?;
    configure_identity(&repository.path).await?;
    repository
        .git(&["remote", "add", "origin", REMOTE_URL])
        .await?;
    std::fs::write(repository.path.join(".gitignore"), "fake-secret.txt\n")?;
    std::fs::write(repository.path.join("tracked.txt"), "initial\n")?;
    repository
        .git(&["add", "--", ".gitignore", "tracked.txt"])
        .await?;
    repository.git(&["commit", "-m", "initial"]).await?;

    let ignored_file = repository.path.join("fake-secret.txt");
    std::fs::write(&ignored_file, "fake secret fixture, not a credential\n")?;
    let helper_directory = tempfile::tempdir()?;
    let marker = helper_directory.path().join("pre-commit-ran");
    write_marker_script(&repository.path.join(".git/hooks/pre-commit"))?;
    let marker_path = marker.to_string_lossy().into_owned();
    let native_probes = [
        vec![
            "add".to_string(),
            "-vf".to_string(),
            "fake-secret.txt".to_string(),
        ],
        vec!["commit".to_string(), "-acHEAD".to_string()],
        vec![
            "commit".to_string(),
            "-am".to_string(),
            "message with f".to_string(),
        ],
    ];
    for probe in native_probes {
        let output = native_git_help_probe(&repository, &probe, &marker).await?;
        assert_native_git_help_usage(&output, &probe);
    }

    let config_path = repository.path.join(".git/config");
    let config_before = std::fs::read(&config_path)?;
    let before = snapshot(&repository, None).await?;
    let ignored_before = std::fs::read(&ignored_file)?;
    assert!(
        repository
            .text(&["ls-files", "--", "fake-secret.txt"])
            .await?
            .is_empty(),
        "the ignored fake-secret fixture unexpectedly entered the index"
    );

    let client = start_client_with_environment(
        true,
        None,
        &[("MCP_TEST_HELPER_MARKER", marker_path.as_str())],
    )
    .await?;
    let commands_before = client.git_shim.read_commands()?;
    let blocked_requests: &[(&str, &[&str])] = &[
        ("add", &["-vf", "fake-secret.txt"]),
        ("commit", &["-acHEAD"]),
        ("commit", &["-afmblocked"]),
        ("commit", &["-aD"]),
        ("commit", &["-ad"]),
        ("commit", &["-aB"]),
    ];
    for &(command, args) in blocked_requests {
        let result = client.call(command, args, &repository).await?;
        assert_blocked(&result, "Blocked dangerous git argument");
        assert_eq!(snapshot(&repository, None).await?, before);
        assert_eq!(std::fs::read(&ignored_file)?, ignored_before);
        assert_eq!(std::fs::read(&config_path)?, config_before);
        assert!(
            repository
                .text(&["ls-files", "--", "fake-secret.txt"])
                .await?
                .is_empty(),
            "a blocked force-add changed the index"
        );
        assert!(!marker.exists(), "a blocked commit invoked its hook");
        assert_eq!(client.git_shim.read_commands()?, commands_before);
    }

    let message = "message with f -d -D -B -c --force --discard-changes --no-verify";
    std::fs::write(repository.path.join("tracked.txt"), "updated\n")?;
    let head_before_commit = repository.head().await?;
    client.ok("commit", &["-am", message], &repository).await?;
    assert_ne!(repository.head().await?, head_before_commit);
    assert_eq!(
        repository.text(&["log", "-1", "--format=%s"]).await?,
        message
    );
    assert!(
        !marker.exists(),
        "the safe commit invoked its pre-commit hook"
    );
    assert_eq!(std::fs::read(&ignored_file)?, ignored_before);
    assert!(
        repository
            .text(&["ls-files", "--", "fake-secret.txt"])
            .await?
            .is_empty(),
        "the ignored fake-secret fixture was added to the index"
    );
    assert_eq!(std::fs::read(&config_path)?, config_before);
    let message_option_value = "--no-verify";
    std::fs::write(repository.path.join("tracked.txt"), "updated again\n")?;
    client
        .ok("commit", &["-am", message_option_value], &repository)
        .await?;
    assert_eq!(
        repository.text(&["log", "-1", "--format=%s"]).await?,
        message_option_value
    );
    assert!(
        !marker.exists(),
        "a message value disabled hook suppression"
    );
    assert_eq!(std::fs::read(&config_path)?, config_before);

    let commit_commands = client
        .git_shim
        .read_commands()?
        .lines()
        .filter(|line| line.contains(" <commit> "))
        .map(str::to_string)
        .collect::<Vec<_>>();
    assert!(
        commit_commands.len() == 2
            && commit_commands[0].contains(" <commit> <--no-verify> <-am> <message with f")
            && commit_commands[1].contains(" <commit> <--no-verify> <-am> <--no-verify>"),
        "server-owned hook suppression was confused with message text: {commit_commands:?}"
    );
    client.close().await?;
    Ok(())
}

// Requirement: (GITMCP-006) | specs/git-mcp/spec.md#requirement-gitmcp-006-commit-and-push-run-with-no-verify
// Server-owned commit hook suppression is independent of native long-option value parsing.
// Scenario: (GITMCP-006-b) | specs/git-mcp/spec.md#scenario-commit-always-receives-server-owned-hook-suppression
// A caller-supplied canonical `--no-verify` remains after the server-owned option, and neither verification hook runs.
// Scenario: (GITMCP-006-d) | specs/git-mcp/spec.md#scenario-commit-values-are-not-hook-suppression-flags
// Canonical long-option values and pathspecs remain data, while noncanonical value-taking prefixes are rejected before Git.
// Proves: `--mess --no-verify` cannot consume the server's only hook-suppression flag; canonical value-taking forms commit exact text, explicit duplicate suppression and post-separator values remain harmless, and neither pre-commit nor commit-msg executes.
// Flow: create a real allowlisted repository with staged changes and marker pre-commit/commit-msg hooks; verify native abbreviations only with trailing `--help` probes; reject long-option prefixes through the production stdio MCP server without changing staged state; commit with canonical separate and attached value-taking forms, a caller-supplied duplicate suppression option, and a `--no-verify` pathspec after `--`; assert exact commit data, captured argv ordering, absent hook markers, then close the client.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_git_mcp_suppresses_hooks_independently_of_commit_option_values() -> TestResult<()> {
    let repository = TempRepository::new()?;
    repository.git(&["init", "--initial-branch=main"]).await?;
    configure_identity(&repository.path).await?;
    repository
        .git(&["remote", "add", "origin", REMOTE_URL])
        .await?;
    std::fs::write(repository.path.join("tracked.txt"), "initial\n")?;
    repository.git(&["add", "--", "tracked.txt"]).await?;
    repository.git(&["commit", "-m", "initial"]).await?;

    let helper_directory = tempfile::tempdir()?;
    let marker = helper_directory.path().join("commit-hook-ran");
    for hook in ["pre-commit", "commit-msg"] {
        write_marker_script(&repository.path.join(".git/hooks").join(hook))?;
    }
    let marker_path = marker.to_string_lossy().into_owned();
    let native_probes = [
        vec![
            "commit".to_string(),
            "--mess".to_string(),
            "--no-verify".to_string(),
        ],
        vec![
            "commit".to_string(),
            "--auth".to_string(),
            "Abbreviated Author <abbreviated@example.invalid>".to_string(),
        ],
    ];
    for probe in native_probes {
        let output = native_git_help_probe(&repository, &probe, &marker).await?;
        assert_native_git_help_usage(&output, &probe);
    }
    assert!(
        !marker.exists(),
        "native --help probes invoked a commit hook"
    );

    let client = start_client_with_environment(
        true,
        None,
        &[("MCP_TEST_HELPER_MARKER", marker_path.as_str())],
    )
    .await?;
    std::fs::write(repository.path.join("tracked.txt"), "staged alias probe\n")?;
    repository.git(&["add", "--", "tracked.txt"]).await?;
    let before_rejected_aliases = snapshot(&repository, None).await?;
    let commands_before_rejected_aliases = client.git_shim.read_commands()?;

    let abbreviated_message = client
        .call("commit", &["--mess", "--no-verify"], &repository)
        .await?;
    assert_blocked(&abbreviated_message, "use canonical --message");
    let abbreviated_author = client
        .call(
            "commit",
            &[
                "--auth",
                "Abbreviated Author <abbreviated@example.invalid>",
                "--message",
                "blocked abbreviation",
            ],
            &repository,
        )
        .await?;
    assert_blocked(&abbreviated_author, "use canonical --author");
    assert_eq!(snapshot(&repository, None).await?, before_rejected_aliases);
    assert_eq!(
        client.git_shim.read_commands()?,
        commands_before_rejected_aliases,
        "a noncanonical commit value-taking option reached native Git"
    );
    assert!(
        !marker.exists(),
        "a rejected abbreviation invoked a commit hook"
    );

    let author = "Canonical Value Author <canonical@example.invalid>";
    client
        .ok(
            "commit",
            &["--author", author, "--message", "--no-verify"],
            &repository,
        )
        .await?;
    assert_eq!(
        repository.text(&["log", "-1", "--format=%s"]).await?,
        "--no-verify"
    );
    assert_eq!(
        repository
            .text(&["log", "-1", "--format=%an <%ae>"])
            .await?,
        author
    );
    assert!(
        !marker.exists(),
        "canonical value-taking options ran a commit hook"
    );

    std::fs::write(repository.path.join("tracked.txt"), "attached value\n")?;
    repository.git(&["add", "--", "tracked.txt"]).await?;
    client
        .ok("commit", &["--message=attached --no-verify"], &repository)
        .await?;
    assert_eq!(
        repository.text(&["log", "-1", "--format=%s"]).await?,
        "attached --no-verify"
    );
    assert!(
        !marker.exists(),
        "an attached message value ran a commit hook"
    );

    std::fs::write(
        repository.path.join("tracked.txt"),
        "explicit suppression\n",
    )?;
    repository.git(&["add", "--", "tracked.txt"]).await?;
    client
        .ok(
            "commit",
            &["--no-verify", "-m", "caller supplied suppression"],
            &repository,
        )
        .await?;
    assert_eq!(
        repository.text(&["log", "-1", "--format=%s"]).await?,
        "caller supplied suppression"
    );
    assert!(!marker.exists(), "duplicate suppression ran a commit hook");

    std::fs::write(repository.path.join("--no-verify"), "literal pathspec\n")?;
    repository.git(&["add", "--", "--no-verify"]).await?;
    client
        .ok(
            "commit",
            &["-m", "pathspec commit", "--", "--no-verify"],
            &repository,
        )
        .await?;
    assert_eq!(
        repository
            .text(&["show", "--format=", "--name-only", "HEAD"])
            .await?,
        "--no-verify"
    );
    assert!(
        !marker.exists(),
        "a post-separator pathspec ran a commit hook"
    );

    let commit_commands = client
        .git_shim
        .read_commands()?
        .lines()
        .filter(|line| line.contains(" <commit> "))
        .map(str::to_string)
        .collect::<Vec<_>>();
    assert!(
        commit_commands.len() == 4
            && commit_commands[0]
                .contains(" <commit> <--no-verify> <--author> <Canonical Value Author")
            && commit_commands[0].contains("<--message> <--no-verify>")
            && commit_commands[1]
                .contains(" <commit> <--no-verify> <--message=attached --no-verify>")
            && commit_commands[2].contains(
                " <commit> <--no-verify> <--no-verify> <-m> <caller supplied suppression>"
            )
            && commit_commands[3]
                .contains(" <commit> <--no-verify> <-m> <pathspec commit> <--> <--no-verify>"),
        "server-owned hook suppression or caller values were misplaced: {commit_commands:?}"
    );
    client.close().await?;
    Ok(())
}

// Requirement: (GITMCP-001) | specs/git-mcp/spec.md#requirement-gitmcp-001-read-only-command-allowlist-and-alias-rejection
// Configured external diff and text-conversion helpers are disabled for read projections.
// Scenario: (GITMCP-001-i) | specs/git-mcp/spec.md#scenario-configured-diff-helpers-are-disabled-on-allowed-reads
// Allowed diff, log, and show requests carry command-local no-external-diff and no-textconv options and do not spawn a configured textconv helper.
// Proves: repository configuration cannot execute a textconv command through allowed diff/log/show reads, while all three native Git projections continue to run.
// Flow: configure a binary diff driver with a marker textconv command, prove the fixture runs with a direct explicit-textconv Git command, then call diff/log/show through the production server and assert successful results, absent marker, and the server-owned native options in captured argv.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_git_mcp_disables_configured_read_diff_helpers() -> TestResult<()> {
    let repository = TempRepository::new()?;
    repository.git(&["init", "--initial-branch=main"]).await?;
    configure_identity(&repository.path).await?;
    std::fs::write(
        repository.path.join(".gitattributes"),
        "*.bin diff=protected\n",
    )?;
    std::fs::write(repository.path.join("value.bin"), b"\0before\n")?;
    repository
        .git(&["add", "--", ".gitattributes", "value.bin"])
        .await?;
    repository.git(&["commit", "-m", "initial binary"]).await?;
    std::fs::write(repository.path.join("value.bin"), b"\0after\n")?;
    repository.git(&["commit", "-am", "update binary"]).await?;

    let marker_directory = tempfile::tempdir()?;
    let marker = marker_directory.path().join("textconv-ran");
    let textconv = format!("touch {}", marker.display());
    repository
        .git(&["config", "--local", "diff.protected.textconv", &textconv])
        .await?;
    let baseline = repository
        .output(&["diff", "--textconv", "HEAD^", "HEAD", "--", "value.bin"])
        .await?;
    assert!(
        baseline.status.success(),
        "textconv fixture failed: {baseline:?}"
    );
    assert!(
        marker.exists(),
        "the configured textconv fixture did not run"
    );
    std::fs::remove_file(&marker)?;

    let client = start_client(false).await?;
    for (command, args) in [
        ("diff", vec!["HEAD^", "HEAD", "--", "value.bin"]),
        ("log", vec!["-p", "-1"]),
        ("show", vec!["HEAD"]),
    ] {
        let result = client.call(command, &args, &repository).await?;
        assert!(result.is_success(), "{command} failed: {result:?}");
    }
    assert!(
        !marker.exists(),
        "the configured textconv helper was invoked"
    );
    let command_log = client.git_shim.read_commands()?;
    for command in ["diff", "log", "show"] {
        let expected = format!("<{command}> <--no-ext-diff> <--no-textconv>");
        assert!(
            command_log.lines().any(|line| line.contains(&expected)),
            "native {command} argv omitted forced helper-suppression flags:\n{command_log}"
        );
    }
    client.close().await?;
    Ok(())
}

// Requirement: (GITMCP-002) | specs/git-mcp/spec.md#requirement-gitmcp-002-write-operations-and-the-allow-repo-transfer-gate
// Authorized fetch and pull cannot recurse into configured submodule remotes.
// Scenario: (GITMCP-002-q) | specs/git-mcp/spec.md#scenario-fetch-and-pull-do-not-recurse-into-submodules
// Fetch and pull preserve their allowed native argument shapes, force command-local recursion-off settings, and leave the local submodule at its previous commit.
// Proves: configured `fetch.recurseSubmodules` and `submodule.recurse` cannot trigger a submodule fetch or checkout while the authorized superproject transfer still succeeds.
// Flow: create local bare superproject/submodule remotes, advance a published submodule gitlink, enable both recursion settings in the clone, then fetch and clean-main pull through the production server; assert the allowed native argv shape plus per-command config environment, parent branch advancement, unchanged submodule state/config, and no extra transfer invocation.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_git_mcp_disables_fetch_and_pull_submodule_recursion() -> TestResult<()> {
    let (submodule_bare, submodule_seed, submodule_base) = create_remote("main").await?;
    let (parent_bare, parent_seed, _) = create_remote("main").await?;
    let submodule_path = submodule_bare.path.to_string_lossy().into_owned();
    parent_seed
        .git(&[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            &submodule_path,
            "module",
        ])
        .await?;
    parent_seed.git(&["commit", "-m", "add submodule"]).await?;
    parent_seed.git(&["push", "origin", "main"]).await?;

    let local = TempRepository::new()?;
    clone_working_repo(&parent_bare, &local).await?;
    local
        .git(&[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "update",
            "--init",
            "--",
            "module",
        ])
        .await?;
    let submodule_worktree = local.path.join("module");
    assert_eq!(
        git_text(&submodule_worktree, &["rev-parse", "HEAD"]).await?,
        submodule_base
    );
    local
        .git(&["config", "--local", "fetch.recurseSubmodules", "yes"])
        .await?;
    local
        .git(&["config", "--local", "submodule.recurse", "true"])
        .await?;

    let submodule_tip = submodule_seed
        .commit("next.txt", "next\n", "advance submodule")
        .await?;
    submodule_seed.git(&["push", "origin", "main"]).await?;
    parent_seed
        .git(&["-C", "module", "fetch", "origin"])
        .await?;
    parent_seed
        .git(&["-C", "module", "checkout", &submodule_tip])
        .await?;
    parent_seed.git(&["add", "module"]).await?;
    parent_seed
        .git(&["commit", "-m", "advance submodule pointer"])
        .await?;
    parent_seed.git(&["push", "origin", "main"]).await?;
    let parent_tip = parent_seed.head().await?;

    let client = start_client(true).await?;
    client.ok("fetch", &["origin"], &local).await?;
    assert_eq!(
        local
            .text(&["rev-parse", "refs/remotes/origin/main"])
            .await?,
        parent_tip
    );
    assert!(
        !run_git_output(&submodule_worktree, &["cat-file", "-e", &submodule_tip])
            .await?
            .status
            .success(),
        "fetch recursed into the submodule object store"
    );

    client.ok("pull", &["--ff-only"], &local).await?;
    assert_eq!(local.head().await?, parent_tip);
    assert_eq!(
        git_text(&submodule_worktree, &["rev-parse", "HEAD"]).await?,
        submodule_base,
        "pull updated the submodule worktree"
    );
    assert!(
        !run_git_output(&submodule_worktree, &["cat-file", "-e", &submodule_tip])
            .await?
            .status
            .success(),
        "pull fetched the submodule commit"
    );
    assert_eq!(
        read_local_git_config(&local.path, "fetch.recurseSubmodules").await?,
        Some("yes".to_string())
    );
    assert_eq!(
        read_local_git_config(&local.path, "submodule.recurse").await?,
        Some("true".to_string())
    );

    let command_log = client.git_shim.read_commands()?;
    for (command, arguments) in [("fetch", "<origin>"), ("pull", "<--ff-only>")] {
        let expected = format!(
            "<{command}> {arguments} <git-config-count=2> <git-config-key0=fetch.recurseSubmodules> <git-config-value0=false> <git-config-key1=submodule.recurse> <git-config-value1=false>"
        );
        assert!(
            command_log.lines().any(|line| line.contains(&expected)),
            "native {command} argv omitted command-local recursion guards:\n{command_log}"
        );
    }
    assert_eq!(
        client.git_shim.read_transfers()?,
        "fetch <origin>\npull <--ff-only>\n",
        "configured submodule recursion started an additional transfer"
    );
    client.close().await?;
    Ok(())
}
