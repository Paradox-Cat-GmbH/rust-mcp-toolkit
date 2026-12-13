use super::ApprovalStore;
#[cfg(unix)]
use super::{
    ApprovalToken, SandboxRoot, UnlinkOutcome, approval_store_lock_error,
    authorize_request_repository, classify_unlink_attempt, ensure_dir_is_empty,
    open_directory_child, preflight_recursive_dir, remove_dir_contents, remove_directory_entry,
    resolve_parent_dir, resolve_request_root, validate_protected_names, validate_request_path,
};
use clap::Parser;
use cmd_mcp::{COMMAND_TIMEOUT, parse_timeout_seconds, serve_http};
use git_support::RepoIdentity;
#[cfg(unix)]
use git_support::normalize_allowed_repos;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::service::RequestContext;
use rmcp::transport::stdio;
use rmcp::{RoleServer, ServiceExt, tool, tool_router};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[cfg(unix)]
use rustix::fd::OwnedFd;
#[cfg(unix)]
use rustix::fs::{AtFlags, unlinkat};
#[cfg(unix)]
use rustix::io::Errno;
#[cfg(unix)]
use std::ffi::CStr;
#[cfg(unix)]
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::time::Instant;

#[derive(Parser, Debug)]
#[command(
    name = "rm-mcp",
    about = "MCP server for safe filesystem removal operations"
)]
struct Cli {
    /// Tool interface: direct exposes remove_path; codemode exposes typed prepare_remove and confirm_remove.
    #[arg(long = "tool-mode", value_enum, default_value_t = cmd_mcp::ToolMode::Direct)]
    tool_mode: cmd_mcp::ToolMode,
    /// Serve over HTTP instead of stdio. Bind to the given host:port.
    #[arg(long = "bind", value_name = "HOST:PORT", default_missing_value = "127.0.0.1:8080", num_args = 0..=1)]
    bind: Option<String>,

    /// Optional allowed repository identities, checked PER REQUEST against each request's directory. May be repeated. `OWNER/REPO` defaults to `github.com`; `HOST/OWNER/REPO` and common Git URL forms preserve the host. With one or more values, each request's directory must be a primary repository directory or a registered linked-worktree root whose pinned `remote.origin.url` resolves unambiguously to an allowed identity; non-Git directories, repository subdirectories, bare repositories, and invalid or unregistered linked-worktree metadata fail the request closed. The repository's administrative and common directories are pinned before authorization, and the origin is parsed only from pinned config bytes with a bounded, environment-sanitized `git config --file - --no-includes` subprocess. When omitted, legacy sandbox mode applies to any request directory without a git subprocess. Invalid values fail startup.
    #[arg(long = "allow-repo", value_name = "OWNER/REPO|HOST/OWNER/REPO")]
    allow_repo: Vec<String>,

    /// Maximum wall-clock time in seconds for the bounded git subprocess used by the per-request repository gate (origin resolution: parsing the pinned config bytes with `git config --file -`). Defaults to 300; allowed range is 1..=1800.
    #[arg(long = "timeout-seconds", value_name = "SECONDS", default_value_t = COMMAND_TIMEOUT.as_secs(), value_parser = parse_timeout_seconds)]
    timeout_seconds: u64,

    /// Protected path component name. May be repeated. Defaults to .git when omitted.
    #[arg(long = "protect", value_name = "NAME")]
    protect: Vec<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct PrepareRemoveRequest {
    /// One sandbox-relative path, subject to protected-name and root checks.
    path: String,
    /// Whether to remove directories recursively; must match confirmation.
    recursive: bool,
    /// Request sandbox root; must match confirmation.
    cwd: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct ConfirmRemoveRequest {
    /// The same sandbox-relative path used during preparation.
    path: String,
    /// The same recursive flag used during preparation.
    recursive: bool,
    /// One-time approval token returned by preparation.
    request_id: String,
    /// The same request sandbox root used during preparation.
    cwd: Option<String>,
}

/// The server holds no removal root at all: every request resolves its own
/// root from the request `cwd` (or the process working directory) and pins it
/// in its approvals. Per-request allow-repo configuration is the only
/// per-request Git state, and it is parsed once at startup.
struct RmServer {
    protected: HashSet<String>,
    approvals: Arc<Mutex<ApprovalStore>>,
    allowed_repos: Vec<RepoIdentity>,
    allow_repo_timeout: Duration,
}

impl Clone for RmServer {
    fn clone(&self) -> Self {
        Self {
            protected: self.protected.clone(),
            approvals: self.approvals.clone(),
            allowed_repos: self.allowed_repos.clone(),
            allow_repo_timeout: self.allow_repo_timeout,
        }
    }
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RemoveRequest {
    #[schemars(
        description = "Exactly one sandbox-relative path to remove. Rejects empty paths, '.', any '.' or '..' component, absolute/root/prefix paths, and NUL bytes. Use the exact same normalized path in phase 2 after a successful dry run. The removal root is the canonicalized request cwd (the cwd field below) or the canonicalized process current working directory when it is absent; unknown request fields are rejected."
    )]
    pub(crate) path: String,

    #[schemars(
        description = "The directory to remove from, canonicalized per request. When absent, the process working directory is used. An unresolvable cwd is rejected with the Invalid cwd error before any inspection. The root handle is pinned per request and bound into the approval token."
    )]
    pub(crate) cwd: Option<String>,

    #[schemars(
        description = "Use the same value in both phases. When true, recursively remove non-empty directories after protected-name preflight checks. When false, unlink any non-directory entry — regular files, symlinks, FIFOs, sockets, devices — and remove empty directories only. Recursive removal never follows symlinks, and rescans are bounded under concurrent mutation rather than transactional."
    )]
    pub(crate) recursive: bool,

    #[schemars(
        description = "Protocol: call first with dry_run=true and no request_id. On success the server returns a one-time request_id plus expiry metadata. Repeat the exact normalized path and recursive value in phase 2 after a successful dry run; the removal root is pinned into the approval. The token expires after about 5 minutes, is consumed before mutation, and real removal repeats the filesystem safety checks."
    )]
    pub(crate) dry_run: bool,

    #[schemars(
        description = "Required only for dry_run=false. Omit or pass null on dry_run=true. The value must be the exact one-time request_id returned by the prior dry run for the same normalized path and recursive flag. The server consumes a matching token before mutation, so any failed execute attempt requires a fresh dry run."
    )]
    pub(crate) request_id: Option<String>,
}

#[derive(Debug, Serialize)]
struct RemoveResponse {
    success: bool,
    action: String,
    dry_run: bool,
    path: Option<String>,
    error: Option<String>,
    request_id: Option<String>,
    request_expires_at_unix_ms: Option<u64>,
    request_expires_in_seconds: Option<u64>,
}

impl RemoveResponse {
    fn ok(action: impl Into<String>, dry_run: bool, path: impl Into<String>) -> Self {
        Self {
            success: true,
            action: action.into(),
            dry_run,
            path: Some(path.into()),
            error: None,
            request_id: None,
            request_expires_at_unix_ms: None,
            request_expires_in_seconds: None,
        }
    }

    fn err(dry_run: bool, error: impl Into<String>) -> Self {
        Self {
            success: false,
            action: "error".to_string(),
            dry_run,
            path: None,
            error: Some(error.into()),
            request_id: None,
            request_expires_at_unix_ms: None,
            request_expires_in_seconds: None,
        }
    }

    fn approved(path: impl Into<String>, token: ApprovalToken) -> Self {
        Self {
            success: true,
            action: "would_remove".to_string(),
            dry_run: true,
            path: Some(path.into()),
            error: None,
            request_id: Some(token.request_id),
            request_expires_at_unix_ms: Some(token.expires_at_unix_ms),
            request_expires_in_seconds: Some(token.ttl_seconds),
        }
    }
}

fn serialize_response(response: RemoveResponse) -> String {
    cmd_mcp::serialize_structured(&response)
}

fn validate_bind_addr(bind_addr: &str) -> anyhow::Result<()> {
    let addr: std::net::SocketAddr = bind_addr.parse()?;
    anyhow::ensure!(
        addr.ip().is_loopback(),
        "refusing to expose rm-mcp over non-loopback HTTP bind address {}",
        bind_addr
    );
    Ok(())
}

#[cfg(unix)]
fn issue_removal_approval(
    server: &RmServer,
    root: SandboxRoot,
    root_path: String,
    normalized_path: &str,
    recursive: bool,
) -> Result<ApprovalToken, String> {
    let mut approvals = server
        .approvals
        .lock()
        .map_err(|_| approval_store_lock_error("issue"))?;
    approvals.issue(
        root,
        root_path,
        normalized_path.to_string(),
        recursive,
        Instant::now(),
    )
}

#[cfg(unix)]
fn consume_removal_approval(
    server: &RmServer,
    request_id: &str,
    root_path: &str,
    normalized_path: &str,
    recursive: bool,
) -> Result<SandboxRoot, String> {
    let mut approvals = server
        .approvals
        .lock()
        .map_err(|_| approval_store_lock_error("consume"))?;
    approvals.consume(
        request_id,
        root_path,
        normalized_path,
        recursive,
        Instant::now(),
    )
}

/// MCP handler entry: resolves the request root, runs the per-request
/// allow-repo gate against it when configured, and performs the two-phase
/// removal (rm-mcp/README.md "Request repository authorization" section).
#[cfg(unix)]
async fn perform_remove_async(server: &RmServer, request: RemoveRequest) -> RemoveResponse {
    let (root, root_path) = match resolve_request_root(&request) {
        Ok(resolved) => resolved,
        Err(error) => return RemoveResponse::err(request.dry_run, error),
    };
    if !server.allowed_repos.is_empty()
        && let Err(error) = authorize_request_repository(
            &root,
            &root_path,
            &server.allowed_repos,
            server.allow_repo_timeout,
        )
        .await
    {
        return RemoveResponse::err(request.dry_run, error);
    }
    perform_remove_with_root(server, request, root, root_path)
}

/// Performs the two-phase removal against the request's pinned root handle.
/// No Git work happens at request time (the allow-repo gate, when configured,
/// runs in [`perform_remove_async`] before this is reached).
#[cfg(unix)]
fn perform_remove_with_root(
    server: &RmServer,
    request: RemoveRequest,
    root: Arc<OwnedFd>,
    root_path: PathBuf,
) -> RemoveResponse {
    let root_path_string = root_path.to_string_lossy().into_owned();
    let rel = match validate_request_path(&request.path, &server.protected) {
        Ok(path) => path,
        Err(error) => return RemoveResponse::err(request.dry_run, error),
    };
    let target_path = rel.to_string_lossy().into_owned();
    if request.dry_run {
        return approve_removal(server, &request, root, root_path_string, &rel, target_path);
    }
    let request_id = match request.request_id.as_deref() {
        Some(request_id) if !request_id.is_empty() => request_id,
        _ => return RemoveResponse::err(false, "request_id is required when dry_run=false"),
    };

    let pinned_root = match consume_removal_approval(
        server,
        request_id,
        &root_path_string,
        &target_path,
        request.recursive,
    ) {
        Ok(root) => root,
        Err(error) => return RemoveResponse::err(false, error),
    };
    execute_removal(server, &request, pinned_root, &rel, target_path)
}

#[cfg(unix)]
fn approve_removal(
    server: &RmServer,
    request: &RemoveRequest,
    root: Arc<OwnedFd>,
    root_path: String,
    relative: &Path,
    target_path: String,
) -> RemoveResponse {
    if request.request_id.is_some() {
        return RemoveResponse::err(true, "request_id must not be supplied for dry_run=true");
    }
    let (parentfd, leaf) = match resolve_parent_dir(root.as_ref(), relative) {
        Ok(resolved) => resolved,
        Err(error) => return RemoveResponse::err(true, error),
    };
    let leaf_cstr = match std::ffi::CString::new(leaf.clone()) {
        Ok(name) => name,
        Err(_) => return RemoveResponse::err(true, "path components may not contain NUL bytes"),
    };
    match open_directory_child(&parentfd, leaf_cstr.as_c_str()) {
        Ok(dirfd) if request.recursive => {
            if let Err(error) = preflight_recursive_dir(&dirfd, &server.protected) {
                return RemoveResponse::err(true, error);
            }
        }
        Ok(dirfd) => {
            if let Err(error) = ensure_dir_is_empty(&dirfd) {
                return RemoveResponse::err(true, error);
            }
        }
        Err(error) if error == Errno::NOENT => {
            return RemoveResponse::err(true, format!("path does not exist: {target_path}"));
        }
        // A file, symlink, or other non-directory leaf is removable by unlink.
        Err(error) if error == Errno::NOTDIR || error == Errno::LOOP => {}
        // Other failures recur at execute time, so no approval token is issued.
        Err(error) => {
            return RemoveResponse::err(
                true,
                format!("failed to open path for inspection: {error}"),
            );
        }
    }
    let token =
        match issue_removal_approval(server, root, root_path, &target_path, request.recursive) {
            Ok(token) => token,
            Err(error) => return RemoveResponse::err(true, error),
        };
    RemoveResponse::approved(target_path, token)
}

#[cfg(unix)]
fn execute_removal(
    server: &RmServer,
    request: &RemoveRequest,
    pinned_root: SandboxRoot,
    relative: &Path,
    target_path: String,
) -> RemoveResponse {
    let root = pinned_root.as_ref();
    let (parentfd, leaf) = match resolve_parent_dir(root, relative) {
        Ok(resolved) => resolved,
        Err(error) => return RemoveResponse::err(false, error),
    };
    let leaf_cstr = match std::ffi::CString::new(leaf.clone()) {
        Ok(name) => name,
        Err(_) => return RemoveResponse::err(false, "path components may not contain NUL bytes"),
    };
    match open_directory_child(&parentfd, leaf_cstr.as_c_str()) {
        Ok(dirfd) => remove_open_directory(
            server,
            request,
            &parentfd,
            leaf_cstr.as_c_str(),
            &dirfd,
            target_path,
        ),
        Err(error) if error == Errno::NOENT => {
            RemoveResponse::err(false, format!("path does not exist: {target_path}"))
        }
        Err(_) => remove_non_directory(
            server,
            request,
            &parentfd,
            leaf_cstr.as_c_str(),
            target_path,
        ),
    }
}

#[cfg(unix)]
fn remove_open_directory(
    server: &RmServer,
    request: &RemoveRequest,
    parent: &OwnedFd,
    leaf: &CStr,
    directory: &OwnedFd,
    target_path: String,
) -> RemoveResponse {
    if request.recursive {
        if let Err(error) = preflight_recursive_dir(directory, &server.protected) {
            return RemoveResponse::err(false, error);
        }
        if let Err(error) = remove_dir_contents(directory, &server.protected) {
            return RemoveResponse::err(false, error);
        }
    } else if let Err(error) = ensure_dir_is_empty(directory) {
        return RemoveResponse::err(false, error);
    }
    match remove_directory_entry(parent, leaf) {
        Ok(()) => RemoveResponse::ok("removed", false, target_path),
        Err(error) => RemoveResponse::err(false, error),
    }
}

#[cfg(unix)]
fn remove_non_directory(
    server: &RmServer,
    request: &RemoveRequest,
    parent: &OwnedFd,
    leaf: &CStr,
    target_path: String,
) -> RemoveResponse {
    // Reclassify concurrent non-directory-to-directory replacement through
    // platform-specific errno handling before deciding how to remove it.
    match classify_unlink_attempt(parent, leaf, unlinkat(parent, leaf, AtFlags::empty())) {
        UnlinkOutcome::Removed => RemoveResponse::ok("removed", false, target_path),
        UnlinkOutcome::Disappeared => {
            RemoveResponse::err(false, format!("path does not exist: {target_path}"))
        }
        UnlinkOutcome::ReplacedByDirectory if request.recursive => {
            let directory = match open_directory_child(parent, leaf) {
                Ok(directory) => directory,
                Err(error) if error == Errno::NOENT => {
                    return RemoveResponse::err(
                        false,
                        format!("path does not exist: {target_path}"),
                    );
                }
                Err(error) => {
                    return RemoveResponse::err(
                        false,
                        format!("failed to open directory {target_path}: {error}"),
                    );
                }
            };
            if let Err(error) = remove_dir_contents(&directory, &server.protected) {
                return RemoveResponse::err(false, error);
            }
            match remove_directory_entry(parent, leaf) {
                Ok(()) => RemoveResponse::ok("removed", false, target_path),
                Err(error) => RemoveResponse::err(false, error),
            }
        }
        UnlinkOutcome::ReplacedByDirectory => RemoveResponse::err(
            false,
            format!("path is a directory and recursive removal was not requested: {target_path}"),
        ),
        UnlinkOutcome::InspectFailed(error) => RemoveResponse::err(
            false,
            format!("failed to inspect {target_path} after unlink permission error: {error}"),
        ),
        UnlinkOutcome::Failed(error) => {
            RemoveResponse::err(false, format!("failed to remove {target_path}: {error}"))
        }
    }
}

#[cfg(unix)]
async fn startup_server() -> anyhow::Result<(Cli, RmServer)> {
    let cli = Cli::parse();
    // `--allow-repo` values are parsed and normalized once at startup so
    // invalid values still fail startup; the gate itself runs per request
    // against each request's directory (rm-mcp/README.md "Request repository
    // authorization" section).
    let allowed_repos =
        normalize_allowed_repos(cli.allow_repo.clone()).map_err(anyhow::Error::msg)?;
    let allow_repo_timeout = Duration::from_secs(cli.timeout_seconds);
    let protected = validate_protected_names(cli.protect.clone()).map_err(anyhow::Error::msg)?;

    Ok((
        cli,
        RmServer {
            protected,
            approvals: Arc::new(Mutex::new(ApprovalStore::new())),
            allowed_repos,
            allow_repo_timeout,
        },
    ))
}

#[tool_router(server_handler)]
impl RmServer {
    /// Removes exactly one sandbox-relative filesystem path beneath the
    /// request's sandbox root.
    #[tool(
        description = "Remove exactly one sandbox-relative path beneath the request's sandbox root. The root is the canonicalized request cwd (the cwd field) or the canonicalized process working directory when cwd is absent; each request pins its own root handle, and the approval token binds that root so an execute can never run against a different directory. First call with dry_run=true and no request_id. On success the server returns a one-time request_id plus expiry metadata; repeat the exact normalized path, recursive flag, and cwd with dry_run=false and that request_id. The token is consumed before mutation, expires after about 5 minutes, and real removal repeats the filesystem safety checks. Requests reject empty paths, any '.' or '..' component (interior dots are scanned from the raw spelling before normalization), absolute paths, prefixed paths, an unresolvable cwd, and unknown request fields, so the sandbox root itself can never be removed. Protected components are default .git plus repeatable --protect names, matched ASCII case-insensitively on UTF-8 names. Recursive deletion requires recursive=true and uses bounded live rescans under concurrent mutation."
    )]
    async fn remove_path(
        &self,
        Parameters(request): Parameters<RemoveRequest>,
        _ctx: RequestContext<RoleServer>,
    ) -> String {
        serialize_response(perform_remove_async(self, request).await)
    }
}

#[derive(Clone)]
struct CodemodeServer(RmServer);

#[tool_router(server_handler)]
impl CodemodeServer {
    /// Inspect a removal and issue a root-bound, one-time approval. Returns JSON {success, action, dry_run, path, error, request_id, request_expires_at_unix_ms, request_expires_in_seconds}; unavailable values are null, including on errors.
    #[tool]
    async fn prepare_remove(
        &self,
        Parameters(request): Parameters<PrepareRemoveRequest>,
    ) -> String {
        let response = perform_remove_async(
            &self.0,
            RemoveRequest {
                path: request.path,
                recursive: request.recursive,
                cwd: request.cwd,
                dry_run: true,
                request_id: None,
            },
        )
        .await;
        cmd_mcp::serialize_json_value(&response)
    }

    /// Execute a previously approved removal, consuming its one-time token. Returns JSON {success, action, dry_run, path, error, request_id, request_expires_at_unix_ms, request_expires_in_seconds}; unavailable values are null, including on errors.
    #[tool]
    async fn confirm_remove(
        &self,
        Parameters(request): Parameters<ConfirmRemoveRequest>,
    ) -> String {
        let response = perform_remove_async(
            &self.0,
            RemoveRequest {
                path: request.path,
                recursive: request.recursive,
                cwd: request.cwd,
                dry_run: false,
                request_id: Some(request.request_id),
            },
        )
        .await;
        cmd_mcp::serialize_json_value(&response)
    }
}

pub(crate) async fn run() -> anyhow::Result<()> {
    let (cli, server) = startup_server().await?;

    if let Some(bind_addr) = &cli.bind {
        validate_bind_addr(bind_addr)?;
    }
    match (cli.tool_mode, cli.bind) {
        (cmd_mcp::ToolMode::Direct, Some(bind)) => {
            serve_http(&bind, "rm_mcp", move || Ok(server.clone())).await?
        }
        (cmd_mcp::ToolMode::Codemode, Some(bind)) => {
            serve_http(&bind, "rm_mcp", move || Ok(CodemodeServer(server.clone()))).await?
        }
        (cmd_mcp::ToolMode::Direct, None) => {
            server.serve(stdio()).await?.waiting().await?;
        }
        (cmd_mcp::ToolMode::Codemode, None) => {
            CodemodeServer(server)
                .serve(stdio())
                .await?
                .waiting()
                .await?;
        }
    }

    Ok(())
}
