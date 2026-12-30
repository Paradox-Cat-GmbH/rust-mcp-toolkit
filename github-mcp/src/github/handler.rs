use super::command_policy::check_gh_safety;
use super::repository::{
    current_github_repo_identity, require_allowed_read_host, require_allowed_write_identity,
    require_allowed_write_repo,
};
use crate::attachments::{
    PreparedAttachmentUpload, add_attachment_args, prepare_attachment_upload, run_attachment_write,
};
use crate::merge_watch::{MergeWatchAction, MergeWatchRegistry, WatchSnapshot};
use crate::{merge_events, merge_watch, transport};
use cmd_mcp::{CallTimer, CmdResult, canonicalize_cwd, run_cmd, serialize_execution_for_mode};
use git_support::{RepoIdentity, parse_allow_list};
use rmcp::{
    ErrorData, ServerHandler,
    model::{
        CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, CustomRequest,
        CustomResult, ErrorCode, Implementation, ListToolsResult, PaginatedRequestParams,
        ServerCapabilities, ServerConfig, Tool,
    },
    service::{RequestContext, RoleServer},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::path::PathBuf;
use std::time::Duration;
use tokio::process::Command;

const PREFIX: &str = "github-mcp";
const TOOL_DESCRIPTION: &str = "Run allowlisted native gh commands with literal args, or locally build a pr-diff-link URL https://HOST/OWNER/REPO/pull/PR/changes#diff-HASH with optional R=new or L=old line. Native commands may resolve an omitted repo from cwd origin; pr-diff-link requires an explicit repo or --fixed-repo, never cwd or origin. Read-only by default; github.com reads are unrestricted, while other hosts require startup --allow-repo host authorization or --fixed-repo. Issue/pr create/edit require --write and an exact --allow-repo repository. Supports read-only pr review-comments NUMBER [--jq EXPR] to fetch paginated inline diff review comments. Supports read-only release list/view: release view without a tag selects latest, or accepts one literal tag such as v1.2.3 or release/1.2; all release writes and downloads stay blocked even with --write. Startup --fixed-repo pins every gh command and rejects per-call repo/cwd overrides; it does not grant write access. command=help returns the flag policy. No forced labels, filters or quotas. Repository overrides, aliases, api, extensions, auth/config, file input, browser/editor and unknown flags are blocked. Use attachments for sandboxed native gh --attach; failures may still mutate GitHub: inspect before retrying.";
const MERGE_WATCH_TOOL_DESCRIPTION: &str = "Create, inspect, or cancel an in-memory read-only merge watch. github.com watches are unrestricted; other hosts require startup --allow-repo host authorization or --fixed-repo. Omit pr to watch every newly merged PR in a repository for the lifetime of this server process; repository watches reject ttl_seconds and stay Watching after merges. Supply a positive pr for the compatible legacy single-PR watch, whose ttl_seconds defaults to 86400 and is limited to 1..=604800. Unless startup --fixed-repo is set, create requires repo; fixed mode rejects every request repo field. Polls use native gh authentication and canonical repository targeting. Matching merges are pushed on github.pr.merged Events streams. Different create calls receive independent repository-watch IDs; disconnecting a stream or session does not cancel a watch. Watches are lost on restart and never merge.";

pub(crate) struct GitHubServer {
    pub(super) tool_mode: cmd_mcp::ToolMode,
    pub(super) write: bool,
    pub(super) allowed_repos: Vec<RepoIdentity>,
    pub(super) fixed_repo: Option<RepoIdentity>,
    pub(super) upload_root: PathBuf,
    pub(super) timeout: Duration,
    pub(super) tools: [Tool; 2],
    pub(super) merge_watches: MergeWatchRegistry,
    #[cfg(unix)]
    pub(super) upload_root_handle: File,
}

impl Clone for GitHubServer {
    fn clone(&self) -> Self {
        Self {
            tool_mode: self.tool_mode,
            write: self.write,
            allowed_repos: self.allowed_repos.clone(),
            fixed_repo: self.fixed_repo.clone(),
            upload_root: self.upload_root.clone(),
            timeout: self.timeout,
            tools: self.tools.clone(),
            merge_watches: self.merge_watches.clone(),
            #[cfg(unix)]
            upload_root_handle: self
                .upload_root_handle
                .try_clone()
                .expect("clone upload root"),
        }
    }
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct GhCommandRequest {
    /// Native gh command family issue, pr, release, or local pr-diff-link; help returns policy.
    command: String,
    /// Native action then literal arguments; pr-diff-link takes positive PR, exact relative path, optional R=new or L=old positive line. Read-only pr review-comments NUMBER supports optional --jq to fetch paginated inline diff review comments. Read-only release list supports --limit, --order, --json, --jq, --exclude-drafts, --exclude-pre-releases; release view selects the latest release or a literal tag such as release/1.2. Full flags only; use help for complete policy.
    args: Option<Vec<String>>,
    /// Native gh working directory; invalid directories fail without fallback. Not accepted by pr-diff-link or with --fixed-repo.
    cwd: Option<String>,
    /// OWNER/REPO or HOST/OWNER/REPO. Native commands resolve omitted repo from cwd origin; pr-diff-link requires explicit repo unless --fixed-repo is set. Writes require exact authorization; non-github.com reads require host authorization. Unavailable with --fixed-repo.
    repo: Option<String>,
    /// Relative screenshot/video paths beneath --upload-root, staged for native gh --attach (gh 2.99.0+, github.com, normal authentication with repository write access). Only issue create, pr create/edit with --body. png/jpg/jpeg/gif/webp/mp4/mov/webm; 5 files, 25 MiB each, 50 MiB total. No URLs or PATH#alt-text syntax. Partial failures may still mutate GitHub; inspect before retrying.
    attachments: Option<Vec<String>>,
}

impl GitHubServer {
    fn prepare_request_attachments(
        &self,
        request: &GhCommandRequest,
        args: &[String],
        write: bool,
        has_body: bool,
        repo: &RepoIdentity,
    ) -> Result<Option<PreparedAttachmentUpload>, String> {
        let attachment_paths = request.attachments.as_deref().unwrap_or_default();
        if !attachment_paths.is_empty()
            && !(write
                && (args[0] == "create" || request.command == "pr" && args[0] == "edit")
                && has_body)
        {
            return Err("attachments require issue create or pr create/edit with --body".into());
        }
        #[cfg(unix)]
        let root_handle = Some(&self.upload_root_handle);
        #[cfg(not(unix))]
        let root_handle = None;
        prepare_attachment_upload(&self.upload_root, root_handle, repo, attachment_paths)
    }

    async fn gh_command(
        &self,
        request: GhCommandRequest,
        ctx: RequestContext<RoleServer>,
    ) -> String {
        let _timer = CallTimer::new(PREFIX, "gh_command");
        let render = |result| serialize_execution_for_mode(result, self.tool_mode);
        let args = request.args.as_deref().unwrap_or_default();
        if self.fixed_repo.is_some() && (request.repo.is_some() || request.cwd.is_some()) {
            return render(CmdResult::err(
                "Request repo and cwd overrides are disabled by startup --fixed-repo",
            ));
        }
        if request.command == "help" {
            return render(CmdResult {
                output: vec![include_str!("../../command-policy.md").into()],
                exit_code: Some(0),
                ..CmdResult::default()
            });
        }
        if request.command == "pr-diff-link" {
            return render(self.pr_diff_link(&request).unwrap_or_else(CmdResult::err));
        }
        let (write, has_body) = match check_gh_safety(&request.command, args) {
            Ok(write) => write,
            Err(error) => return render(CmdResult::err(error)),
        };
        if write && !self.write {
            return render(CmdResult::err(
                "Blocked GitHub write operation because the server was not started with --write",
            ));
        }
        let cwd = if self.fixed_repo.is_some() {
            None
        } else {
            match canonicalize_cwd(request.cwd.as_deref()) {
                Ok(cwd) => cwd,
                Err(error) => return render(CmdResult::err(error)),
            }
        };
        let repo = if let Some(repo) = &self.fixed_repo {
            if write {
                require_allowed_write_identity(repo.clone(), &self.allowed_repos)
            } else {
                Ok(repo.clone())
            }
        } else if write {
            require_allowed_write_repo(
                request.repo.as_deref(),
                cwd.as_deref(),
                &self.allowed_repos,
                self.timeout,
            )
            .await
        } else {
            match request.repo.as_deref() {
                Some(repo) => {
                    parse_allow_list(repo).ok_or_else(|| "Invalid GitHub repository".into())
                }
                None => current_github_repo_identity(cwd.as_deref(), self.timeout).await,
            }
        };
        let repo = match repo {
            Ok(repo) => repo,
            Err(error) => return render(CmdResult::err(error)),
        };
        if !write
            && self.fixed_repo.is_none()
            && let Err(error) = require_allowed_read_host(&repo, &self.allowed_repos)
        {
            return render(CmdResult::err(error));
        }
        let prepared =
            match self.prepare_request_attachments(&request, args, write, has_body, &repo) {
                Ok(prepared) => prepared,
                Err(error) => return render(CmdResult::err(error)),
            };
        let mut cmd = Command::new("gh");
        if let Some(cwd) = cwd {
            cmd.current_dir(cwd);
        }
        if request.command == "pr" && args[0] == "review-comments" {
            configure_pr_review_comments_cmd(&mut cmd, args, &repo);
        } else {
            cmd.arg(&request.command)
                .args(args)
                .arg("--repo")
                .arg(repo.to_string());
        }
        cmd.env("GH_PROMPT_DISABLED", "1").env("GH_PAGER", "cat");
        let label = format!("gh {} {} (--repo {})", request.command, args[0], repo);
        if let Some(prepared) = prepared.as_ref() {
            add_attachment_args(&mut cmd, prepared);
            return render(run_attachment_write(&mut cmd, prepared, &label, self.timeout).await);
        }
        let progress =
            transport::progress_reporter(ctx.peer.clone(), ctx.meta.get_progress_token());
        render(run_cmd(&mut cmd, PREFIX, &label, self.timeout, progress).await)
    }

    fn pr_diff_link(&self, request: &GhCommandRequest) -> Result<CmdResult, String> {
        let args = request.args.as_deref().unwrap_or_default();
        validate_diff_link_args(args)?;
        let identity = if let Some(repo) = &self.fixed_repo {
            repo.to_string()
        } else {
            let invalid = || {
                "pr-diff-link requires an explicit OWNER/REPO or HOST/OWNER/REPO and no cwd"
                    .to_string()
            };
            if request.cwd.is_some() {
                return Err(invalid());
            }
            let input = request.repo.as_deref().ok_or_else(invalid)?;
            let parts: Vec<_> = input.split('/').collect();
            let (spelling, owner, name) = match parts.as_slice() {
                [owner, name] => (format!("github.com/{owner}/{name}"), *owner, *name),
                [host, owner, name] => (format!("{host}/{owner}/{name}"), *owner, *name),
                _ => return Err(invalid()),
            };
            let repo = parse_allow_list(input).ok_or_else(invalid)?;
            if !spelling.eq_ignore_ascii_case(&repo.to_string()) {
                return Err(invalid());
            }
            require_allowed_read_host(&repo, &self.allowed_repos)?;
            format!("{}/{owner}/{name}", repo.host)
        };
        if request
            .attachments
            .as_deref()
            .is_some_and(|paths| !paths.is_empty())
        {
            return Err("attachments require issue create or pr create/edit with --body".into());
        }
        let mut hash = String::with_capacity(64);
        for byte in Sha256::digest(args[1].as_bytes()) {
            const HEX: &[u8; 16] = b"0123456789abcdef";
            hash.push(char::from(HEX[usize::from(byte >> 4)]));
            hash.push(char::from(HEX[usize::from(byte & 0x0f)]));
        }
        let line = args.get(2).map_or_else(String::new, |line| {
            format!("{}{}", &line[..1], line[1..].parse::<u64>().unwrap())
        });
        let pr = args[0].parse::<u64>().unwrap();
        Ok(CmdResult {
            output: vec![format!(
                "https://{identity}/pull/{}/changes#diff-{hash}{line}",
                pr
            )],
            exit_code: Some(0),
            ..CmdResult::default()
        })
    }

    async fn pr_merge_watch(&self, arguments: Value) -> CallToolResult {
        let tool_error = |error: String| watch_error(error, self.tool_mode);
        if self.fixed_repo.is_some()
            && arguments
                .as_object()
                .is_some_and(|object| object.contains_key("repo"))
        {
            return tool_error(
                "repo is not accepted when the server starts with --fixed-repo".into(),
            );
        }

        let action = match merge_watch::parse_request(arguments) {
            Ok(action) => action,
            Err(error) => return tool_error(error),
        };
        let snapshot = match action {
            MergeWatchAction::Create {
                repo,
                pr,
                ttl_seconds,
            } => {
                let repo = if let Some(fixed_repo) = &self.fixed_repo {
                    fixed_repo.clone()
                } else {
                    let Some(repo) = repo else {
                        return tool_error(
                            "repo is required unless the server starts with --fixed-repo".into(),
                        );
                    };
                    match parse_allow_list(&repo) {
                        Some(repo) => repo,
                        None => return tool_error("Invalid GitHub repository".into()),
                    }
                };
                if self.fixed_repo.is_none()
                    && let Err(error) = require_allowed_read_host(&repo, &self.allowed_repos)
                {
                    return tool_error(error);
                }
                if repo.to_string().len() > merge_watch::MAX_REPO_BYTES {
                    return tool_error("repo exceeds the maximum supported length".into());
                }
                match self.merge_watches.create(repo, pr, ttl_seconds).await {
                    Ok(snapshot) => return watch_success(snapshot, true, self.tool_mode),
                    Err(error) => return tool_error(error),
                }
            }
            MergeWatchAction::Status { watch_id } => match self.merge_watches.status(&watch_id) {
                Ok(snapshot) => snapshot,
                Err(error) => return tool_error(error),
            },
            MergeWatchAction::Cancel { watch_id } => {
                match self.merge_watches.cancel(&watch_id).await {
                    Ok(snapshot) => snapshot,
                    Err(error) => return tool_error(error),
                }
            }
        };
        watch_success(snapshot, false, self.tool_mode)
    }
}

fn configure_pr_review_comments_cmd(cmd: &mut Command, args: &[String], repo: &RepoIdentity) {
    let mut pr: Option<u64> = None;
    let mut jq_filters = Vec::new();
    let mut index = 1;
    while index < args.len() {
        if args[index] == "--jq" {
            jq_filters.push(args[index + 1].as_str());
            index += 2;
        } else {
            pr = Some(args[index].parse::<u64>().expect("validated PR number"));
            index += 1;
        }
    }
    let pr = pr.expect("validated PR number");
    let endpoint = format!(
        "repos/{}/{}/pulls/{pr}/comments?per_page=100",
        repo.owner, repo.repo
    );
    cmd.args([
        "api",
        "--hostname",
        &repo.host,
        "--method",
        "GET",
        "--paginate",
    ])
    .arg(endpoint);
    for filter in jq_filters {
        cmd.arg("--jq").arg(filter);
    }
}

fn validate_diff_link_args(args: &[String]) -> Result<(), String> {
    fn positive(value: &str) -> bool {
        !value.is_empty()
            && value.bytes().all(|b| b.is_ascii_digit())
            && value.parse::<u64>().is_ok_and(|n| n > 0)
    }
    if !(2..=3).contains(&args.len()) || !positive(&args[0]) {
        return Err("pr-diff-link requires a positive PR number, path, and optional line".into());
    }
    let path = &args[1];
    if path.is_empty()
        || path.contains('\0')
        || path
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return Err("pr-diff-link requires a canonical repository-relative path".into());
    }
    if let Some(line) = args.get(2)
        && !line.strip_prefix(['R', 'L']).is_some_and(positive)
    {
        return Err("pr-diff-link line must be R or L followed by a positive integer".into());
    }
    Ok(())
}

impl ServerHandler for GitHubServer {
    fn get_info(&self) -> ServerConfig {
        let mut capabilities =
            serde_json::to_value(ServerCapabilities::builder().enable_tools().build())
                .expect("serialize GitHub MCP capabilities");
        capabilities
            .as_object_mut()
            .expect("GitHub MCP capabilities are an object")
            .insert("extensions".into(), merge_events::advertised_extension());
        let capabilities = serde_json::from_value::<ServerCapabilities>(capabilities)
            .expect("valid GitHub MCP capabilities");
        let mut server_info = Implementation::from_build_env();
        server_info.name = "github-mcp".into();
        server_info.version = env!("CARGO_PKG_VERSION").into();
        ServerConfig::new(capabilities).with_server_info(server_info)
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        self.tools
            .iter()
            .find(|tool| tool.name.as_ref() == name)
            .cloned()
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(self.tools.to_vec()))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let name = request.name.into_owned();
        let arguments = request
            .arguments
            .map(serde_json::Value::Object)
            .unwrap_or_else(|| serde_json::json!({}));
        match name.as_str() {
            "gh_command" => {
                let request =
                    serde_json::from_value::<GhCommandRequest>(arguments).map_err(|error| {
                        ErrorData::invalid_params(
                            format!("Invalid gh_command arguments: {error}"),
                            None,
                        )
                    })?;
                let result = self.gh_command(request, context).await;
                Ok(CallToolResult::success(vec![ContentBlock::text(result)]).into())
            }
            "pr_merge_watch" => Ok(self.pr_merge_watch(arguments).await.into()),
            _ => Err(ErrorData::new(
                ErrorCode(-32601),
                format!("Unknown GitHub tool {name}"),
                None,
            )),
        }
    }

    async fn on_custom_request(
        &self,
        request: CustomRequest,
        context: RequestContext<RoleServer>,
    ) -> Result<CustomResult, ErrorData> {
        merge_events::on_custom_request(request, context, self.merge_watches.clone()).await
    }
}

pub(super) fn github_tool() -> Tool {
    serde_json::from_value(serde_json::json!({
        "name": "gh_command",
        "description": TOOL_DESCRIPTION,
        "inputSchema": schemars::schema_for!(GhCommandRequest),
    }))
    .expect("static GitHub MCP tool schema")
}

pub(super) fn merge_watch_tool(fixed_repo: bool) -> Tool {
    serde_json::from_value(serde_json::json!({
        "name": "pr_merge_watch",
        "description": MERGE_WATCH_TOOL_DESCRIPTION,
        "inputSchema": merge_watch::input_schema(fixed_repo),
    }))
    .expect("static PR merge-watch MCP tool schema")
}

fn watch_error(error: impl Into<String>, mode: cmd_mcp::ToolMode) -> CallToolResult {
    let message = error.into();
    let text = match mode {
        cmd_mcp::ToolMode::Direct => message,
        cmd_mcp::ToolMode::Codemode => cmd_mcp::serialize_json_execution(CmdResult::err(message)),
    };
    CallToolResult::error(vec![ContentBlock::text(text)])
}

fn watch_success(
    snapshot: WatchSnapshot,
    include_event: bool,
    mode: cmd_mcp::ToolMode,
) -> CallToolResult {
    let mut record = match serde_json::to_value(snapshot) {
        Ok(record) => record,
        Err(_) => return watch_error("Could not serialize merge-watch status", mode),
    };
    if include_event {
        let watch_id = match record.get("watch_id").and_then(Value::as_str) {
            Some(watch_id) => watch_id.to_owned(),
            None => return watch_error("Could not serialize merge-watch status", mode),
        };
        record["event"] = json!("github.pr.merged");
        record["event_args"] = json!({"watch_id":watch_id});
    }
    let text = match serde_json::to_string(&record) {
        Ok(text) if text.len() <= merge_watch::MAX_RESPONSE_BYTES => text,
        _ => return watch_error("Merge-watch status exceeds the bounded response size", mode),
    };
    CallToolResult::success(vec![ContentBlock::text(text)])
}
