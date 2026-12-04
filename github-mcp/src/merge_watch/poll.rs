use super::MergePayload;
use super::api::{WatchScope, WatchState, merge_event_id, timestamp};
use super::entry::{RepositoryScan, WatchEntry};
use chrono::{DateTime, Utc};
use cmd_mcp::run_cmd_bounded;
use git_support::RepoIdentity;
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;
use tokio::process::Command;
use tokio::time::{sleep, sleep_until};
use watch_support::MAX_PENDING_EVENTS;

const MAX_CAPTURE_BYTES: usize = 64 * 1024;
const MAX_GRAPHQL_PAGE_SIZE: usize = 10;
const MAX_GRAPHQL_PAGES_PER_SCAN: usize = 1_024;
const MAX_CURSOR_BYTES: usize = 2_048;
const MAX_URL_BYTES: usize = 2_048;
const MAX_BRANCH_BYTES: usize = 1_024;
const MAX_COMMIT_BYTES: usize = 128;
const PR_VIEW_FIELDS: &str = "number,state,mergedAt,mergeCommit,url,baseRefName,headRefName";
const REPOSITORY_PULL_REQUEST_QUERY: &str = "query ($owner: String!, $name: String!, $cursor: String) { repository(owner: $owner, name: $name) { pullRequests(states: MERGED, first: 10, after: $cursor, orderBy: {field: UPDATED_AT, direction: DESC}) { nodes { number mergedAt mergeCommit { oid } url baseRefName headRefName updatedAt } pageInfo { hasNextPage endCursor } } } }";

pub(super) async fn poll_watch(
    entry: Arc<WatchEntry>,
    repo: RepoIdentity,
    timeout: Duration,
    poll_interval: Duration,
) {
    match entry.scope {
        WatchScope::PullRequest => {
            let pr = entry
                .current_snapshot()
                .pr
                .expect("pull-request watches have a PR number");
            poll_pull_request_watch(entry, repo, pr, timeout, poll_interval).await;
        }
        WatchScope::Repository => {
            poll_repository_watch(entry, repo, timeout, poll_interval).await;
        }
    }
}

async fn poll_pull_request_watch(
    entry: Arc<WatchEntry>,
    repo: RepoIdentity,
    pr: u64,
    timeout: Duration,
    poll_interval: Duration,
) {
    let Some(deadline) = entry.deadline else {
        return;
    };
    let canonical_repo = repo.to_string();
    loop {
        entry.expire_if_due();
        let snapshot = entry.current_snapshot();
        if snapshot.state != WatchState::Watching || entry.cancellation.is_cancelled() {
            return;
        }

        let query = query_pull_request(&canonical_repo, pr, timeout);
        let result = tokio::select! {
            _ = entry.cancellation.cancelled() => return,
            _ = sleep_until(deadline) => {
                entry.expire_if_due();
                return;
            }
            result = query => result,
        };
        let checked_at = timestamp(Utc::now());
        match result {
            Ok(Some(merged)) => {
                let current = entry.current_snapshot();
                let payload = MergePayload {
                    watch_id: current.watch_id,
                    repo: current.repo,
                    pr_number: current.pr.expect("pull-request watch has a PR number"),
                    merged_at: merged.merged_at,
                    url: merged.url,
                    base_branch: merged.base_branch,
                    head_branch: merged.head_branch,
                    merge_commit: merged.merge_commit,
                };
                if !entry.record_merge(checked_at, payload) {
                    return;
                }
                tokio::select! {
                    _ = entry.cancellation.cancelled() => return,
                    _ = sleep_until(deadline) => {
                        entry.expire_if_due();
                        return;
                    }
                }
            }
            Ok(None) => {
                if !entry.record_poll(checked_at, None) {
                    return;
                }
            }
            Err(error) => {
                if !entry.record_poll(checked_at, Some(error)) {
                    return;
                }
            }
        }

        tokio::select! {
            _ = entry.cancellation.cancelled() => return,
            _ = sleep_until(deadline) => {
                entry.expire_if_due();
                return;
            }
            _ = sleep(poll_interval) => {}
        }
    }
}

async fn poll_repository_watch(
    entry: Arc<WatchEntry>,
    repo: RepoIdentity,
    timeout: Duration,
    poll_interval: Duration,
) {
    loop {
        let snapshot = entry.current_snapshot();
        if snapshot.state != WatchState::Watching || entry.cancellation.is_cancelled() {
            return;
        }

        let watch_id = snapshot.watch_id.clone();
        let (seen_event_ids, candidate_limit, capacity_error) = entry.repository_scan_capacity();
        let query = scan_repository(
            &repo,
            &watch_id,
            entry.baseline,
            seen_event_ids,
            candidate_limit,
            capacity_error,
            timeout,
        );
        let result = tokio::select! {
            _ = entry.cancellation.cancelled() => return,
            result = query => result,
        };
        let checked_at = timestamp(Utc::now());
        if !entry.record_repository_scan(checked_at, result) {
            return;
        }

        tokio::select! {
            _ = entry.cancellation.cancelled() => return,
            _ = sleep(poll_interval) => {}
        }
    }
}

async fn query_pull_request(
    repo: &str,
    pr: u64,
    timeout: Duration,
) -> Result<Option<MergedPullRequest>, &'static str> {
    let pr_argument = pr.to_string();
    let mut command = Command::new("gh");
    command
        .args([
            "pr",
            "view",
            &pr_argument,
            "--repo",
            repo,
            "--json",
            PR_VIEW_FIELDS,
        ])
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_PAGER", "cat");
    let output = run_cmd_bounded(&mut command, "gh pr view", timeout, MAX_CAPTURE_BYTES)
        .await
        .map_err(|error| {
            if error.contains("timed out") {
                "native gh query timed out"
            } else {
                "native gh query could not be completed"
            }
        })?;
    if output.stdout_overflow || output.stderr_overflow {
        return Err("native gh query output exceeded 64 KiB");
    }
    if !output.success {
        return Err("native gh query exited unsuccessfully");
    }
    parse_pull_request_response(&output.stdout, pr)
}

async fn scan_repository(
    repo: &RepoIdentity,
    watch_id: &str,
    baseline: DateTime<Utc>,
    seen_event_ids: HashSet<String>,
    candidate_limit: usize,
    capacity_error: &'static str,
    timeout: Duration,
) -> Result<RepositoryScan, &'static str> {
    let canonical_repo = repo.to_string();
    let mut cursor = None;
    let mut used_cursors = HashSet::new();
    let mut pages = 0;
    let mut previous_updated_at = None;
    let candidate_limit = candidate_limit.min(MAX_PENDING_EVENTS);
    let mut candidates = Vec::with_capacity(candidate_limit);
    let mut candidate_ids = HashSet::with_capacity(candidate_limit);
    let mut has_unqueued_matches = false;

    loop {
        if pages >= MAX_GRAPHQL_PAGES_PER_SCAN {
            return Err("native gh repository scan exceeded the bounded page limit");
        }
        let page = query_repository_page(repo, cursor.as_deref(), timeout).await?;
        pages += 1;

        let mut reached_baseline = false;
        for pull_request in page.nodes {
            if previous_updated_at.is_some_and(|previous| pull_request.updated_at > previous) {
                return Err("native gh returned out-of-order repository updates");
            }
            previous_updated_at = Some(pull_request.updated_at);
            reached_baseline |= pull_request.updated_at < baseline;

            if pull_request.merged.merged_at_time <= baseline {
                continue;
            }
            let payload = MergePayload {
                watch_id: watch_id.to_owned(),
                repo: canonical_repo.clone(),
                pr_number: pull_request.number,
                merged_at: pull_request.merged.merged_at.clone(),
                url: pull_request.merged.url.clone(),
                base_branch: pull_request.merged.base_branch.clone(),
                head_branch: pull_request.merged.head_branch.clone(),
                merge_commit: pull_request.merged.merge_commit.clone(),
            };
            let event_id = merge_event_id(&payload);
            if seen_event_ids.contains(&event_id) || candidate_ids.contains(&event_id) {
                continue;
            }
            if candidate_limit == 0 {
                has_unqueued_matches = true;
                continue;
            }

            let insertion = candidates
                .partition_point(|(merged_at, _)| *merged_at <= pull_request.merged.merged_at_time);
            if candidates.len() < candidate_limit {
                candidate_ids.insert(event_id);
                candidates.insert(insertion, (pull_request.merged.merged_at_time, payload));
            } else if insertion < candidates.len() {
                let (_, removed) = candidates
                    .pop()
                    .expect("a full candidate list has a last element");
                candidate_ids.remove(&merge_event_id(&removed));
                candidate_ids.insert(event_id);
                candidates.insert(insertion, (pull_request.merged.merged_at_time, payload));
                has_unqueued_matches = true;
            } else {
                has_unqueued_matches = true;
            }
        }

        if let Some(end_cursor) = page.end_cursor.as_ref()
            && !used_cursors.insert(end_cursor.clone())
        {
            return Err("native gh returned a repeated repository cursor");
        }
        if reached_baseline || !page.has_next_page {
            break;
        }
        cursor = page.end_cursor;
    }

    Ok(RepositoryScan {
        matches: candidates.into_iter().map(|(_, payload)| payload).collect(),
        overflow_error: has_unqueued_matches.then_some(capacity_error),
    })
}

struct RepositoryPage {
    nodes: Vec<RepositoryPullRequest>,
    has_next_page: bool,
    end_cursor: Option<String>,
}

struct RepositoryPullRequest {
    number: u64,
    merged: MergedPullRequest,
    updated_at: DateTime<Utc>,
}

#[derive(Deserialize)]
struct NativeRepositoryResponse {
    data: Option<NativeRepositoryData>,
    errors: Option<Vec<Value>>,
}

#[derive(Deserialize)]
struct NativeRepositoryData {
    repository: Option<NativeRepository>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NativeRepository {
    pull_requests: NativeRepositoryPullRequests,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NativeRepositoryPullRequests {
    nodes: Vec<NativeRepositoryPullRequest>,
    page_info: NativeRepositoryPageInfo,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NativeRepositoryPullRequest {
    number: u64,
    merged_at: Option<String>,
    merge_commit: Option<NativeMergeCommit>,
    url: String,
    base_ref_name: String,
    head_ref_name: String,
    updated_at: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NativeRepositoryPageInfo {
    has_next_page: bool,
    end_cursor: Option<String>,
}

async fn query_repository_page(
    repo: &RepoIdentity,
    cursor: Option<&str>,
    timeout: Duration,
) -> Result<RepositoryPage, &'static str> {
    let query = format!("query={REPOSITORY_PULL_REQUEST_QUERY}");
    let owner = format!("owner={}", repo.owner);
    let name = format!("name={}", repo.repo);
    let mut command = Command::new("gh");
    command
        .args(["api", "graphql", "--hostname", &repo.host])
        .arg("--raw-field")
        .arg(query)
        .arg("--raw-field")
        .arg(owner)
        .arg("--raw-field")
        .arg(name);
    if let Some(cursor) = cursor {
        command.arg("--raw-field").arg(format!("cursor={cursor}"));
    }
    command
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_PAGER", "cat");

    let output = run_cmd_bounded(&mut command, "gh api graphql", timeout, MAX_CAPTURE_BYTES)
        .await
        .map_err(|error| {
            if error.contains("timed out") {
                "native gh repository query timed out"
            } else {
                "native gh repository query could not be completed"
            }
        })?;
    if output.stdout_overflow || output.stderr_overflow {
        return Err("native gh repository query output exceeded 64 KiB");
    }
    if !output.success {
        return Err("native gh repository query exited unsuccessfully");
    }
    parse_repository_page(&output.stdout)
}

fn parse_repository_page(output: &str) -> Result<RepositoryPage, &'static str> {
    let response: NativeRepositoryResponse = serde_json::from_str(output)
        .map_err(|_| "native gh returned an invalid repository response")?;
    if response
        .errors
        .as_ref()
        .is_some_and(|errors| !errors.is_empty())
    {
        return Err("native gh repository query returned GraphQL errors");
    }
    let repository = response
        .data
        .and_then(|data| data.repository)
        .ok_or("native gh returned an incomplete repository response")?;
    let pull_requests = repository.pull_requests;
    if pull_requests.nodes.len() > MAX_GRAPHQL_PAGE_SIZE {
        return Err("native gh returned an overfull repository page");
    }

    let mut nodes = Vec::with_capacity(pull_requests.nodes.len());
    for node in pull_requests.nodes {
        nodes.push(parse_repository_pull_request(node)?);
    }
    let page_info = pull_requests.page_info;
    if page_info.has_next_page && nodes.is_empty() {
        return Err("native gh returned an incomplete repository page");
    }
    if page_info.has_next_page && page_info.end_cursor.is_none() {
        return Err("native gh returned an invalid repository cursor");
    }
    if !nodes.is_empty() && page_info.end_cursor.is_none() {
        return Err("native gh omitted the repository page cursor");
    }
    if page_info
        .end_cursor
        .as_deref()
        .is_some_and(|cursor| !valid_repository_cursor(cursor))
    {
        return Err("native gh returned an invalid repository cursor");
    }

    Ok(RepositoryPage {
        nodes,
        has_next_page: page_info.has_next_page,
        end_cursor: page_info.end_cursor,
    })
}

fn parse_repository_pull_request(
    response: NativeRepositoryPullRequest,
) -> Result<RepositoryPullRequest, &'static str> {
    if response.number == 0 {
        return Err("native gh returned an invalid PR number");
    }
    let merged_at = response
        .merged_at
        .as_deref()
        .ok_or("native gh omitted mergedAt for a merged PR")?;
    let merged_at_time = parse_repository_timestamp(merged_at)?;
    let updated_at = parse_repository_timestamp(&response.updated_at)?;
    if updated_at < merged_at_time {
        return Err("native gh returned updatedAt before mergedAt");
    }
    let merged = MergedPullRequest {
        merged_at: timestamp(merged_at_time),
        merged_at_time,
        url: bounded_string(&response.url, MAX_URL_BYTES)?.to_owned(),
        base_branch: bounded_string(&response.base_ref_name, MAX_BRANCH_BYTES)?.to_owned(),
        head_branch: bounded_string(&response.head_ref_name, MAX_BRANCH_BYTES)?.to_owned(),
        merge_commit: parse_merge_commit(response.merge_commit)?,
    };
    Ok(RepositoryPullRequest {
        number: response.number,
        merged,
        updated_at,
    })
}

fn parse_repository_timestamp(value: &str) -> Result<DateTime<Utc>, &'static str> {
    if value.is_empty() || value.len() > 64 || value.chars().any(char::is_control) {
        return Err("native gh returned an invalid repository timestamp");
    }
    DateTime::parse_from_rfc3339(value)
        .map(|parsed| parsed.with_timezone(&Utc))
        .map_err(|_| "native gh returned an invalid repository timestamp")
}

fn valid_repository_cursor(cursor: &str) -> bool {
    !cursor.is_empty() && cursor.len() <= MAX_CURSOR_BYTES && !cursor.chars().any(char::is_control)
}

struct MergedPullRequest {
    merged_at: String,
    merged_at_time: DateTime<Utc>,
    url: String,
    base_branch: String,
    head_branch: String,
    merge_commit: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NativePullRequest {
    number: u64,
    state: String,
    merged_at: Option<String>,
    url: String,
    base_ref_name: String,
    head_ref_name: String,
    merge_commit: Option<NativeMergeCommit>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum NativeMergeCommit {
    Commit(String),
    Object { oid: Option<String> },
}

fn parse_pull_request_response(
    output: &str,
    expected_pr: u64,
) -> Result<Option<MergedPullRequest>, &'static str> {
    let response: NativePullRequest =
        serde_json::from_str(output).map_err(|_| "native gh returned an invalid PR response")?;
    if response.number != expected_pr {
        return Err("native gh returned a different PR number");
    }

    let state = bounded_string(&response.state, 16)?;
    let state = state.to_ascii_uppercase();
    if !matches!(state.as_str(), "OPEN" | "CLOSED" | "MERGED") {
        return Err("native gh returned an unsupported PR state");
    }

    let merged_at = response
        .merged_at
        .as_deref()
        .map(|value| {
            if value.len() > 64 {
                return Err("native gh returned an invalid mergedAt timestamp");
            }
            let parsed = DateTime::parse_from_rfc3339(value)
                .map_err(|_| "native gh returned an invalid mergedAt timestamp")?;
            Ok(parsed.with_timezone(&Utc))
        })
        .transpose()?;
    let url = bounded_string(&response.url, MAX_URL_BYTES)?.to_owned();
    let base_branch = bounded_string(&response.base_ref_name, MAX_BRANCH_BYTES)?.to_owned();
    let head_branch = bounded_string(&response.head_ref_name, MAX_BRANCH_BYTES)?.to_owned();
    let merge_commit = parse_merge_commit(response.merge_commit)?;

    if state != "MERGED" {
        return Ok(None);
    }
    let merged_at_time = merged_at.ok_or("native gh omitted mergedAt for a merged PR")?;
    Ok(Some(MergedPullRequest {
        merged_at: timestamp(merged_at_time),
        merged_at_time,
        url,
        base_branch,
        head_branch,
        merge_commit,
    }))
}

fn bounded_string(value: &str, max_bytes: usize) -> Result<&str, &'static str> {
    if value.is_empty() || value.len() > max_bytes || value.chars().any(char::is_control) {
        return Err("native gh returned an invalid PR field");
    }
    Ok(value)
}

fn parse_merge_commit(commit: Option<NativeMergeCommit>) -> Result<Option<String>, &'static str> {
    let commit = match commit {
        None | Some(NativeMergeCommit::Object { oid: None }) => return Ok(None),
        Some(NativeMergeCommit::Commit(commit)) => commit,
        Some(NativeMergeCommit::Object { oid: Some(oid) }) => oid,
    };
    if commit.is_empty() || commit.len() > MAX_COMMIT_BYTES || commit.chars().any(char::is_control)
    {
        Err("native gh returned an invalid mergeCommit")
    } else {
        Ok(Some(commit))
    }
}
