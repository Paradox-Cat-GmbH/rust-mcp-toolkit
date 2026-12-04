use super::api::{IssueMatch, MAX_SEEN_ISSUES, MAX_SNAPSHOT_BYTES};
use crate::rest::Jira;
use std::collections::HashSet;
use tokio_util::sync::CancellationToken;

const PAGE_SIZE: usize = 100;
const MAX_PAGES: usize = 1_024;
const MAX_SUMMARY_BYTES: usize = 1_024;
const MAX_ISSUE_ID_BYTES: usize = 64;
const MAX_ISSUE_KEY_BYTES: usize = 255;

pub(super) async fn scan(
    jira: &Jira,
    jql: &str,
    cancellation: &CancellationToken,
) -> Result<Vec<IssueMatch>, String> {
    let mut offset = 0usize;
    let mut expected_total = None;
    let mut matches = Vec::new();
    let mut seen_ids = HashSet::new();
    let mut pages = 0usize;

    loop {
        if pages >= MAX_PAGES {
            return Err("Jira search exceeded the bounded page limit".into());
        }
        let page = tokio::select! {
            biased;
            _ = cancellation.cancelled() => return Err("Jira search was cancelled".into()),
            result = jira.jql_search_page(jql, offset, PAGE_SIZE) => result?,
        };
        pages += 1;

        let start_at = integer(&page, "startAt")?;
        let max_results = integer(&page, "maxResults")?;
        let total = integer(&page, "total")?;
        let issues = page
            .get("issues")
            .and_then(serde_json::Value::as_array)
            .ok_or("Jira search page had no issue array")?;

        if start_at != offset {
            return Err("Jira search returned a non-advancing page offset".into());
        }
        if max_results == 0 || max_results > PAGE_SIZE || issues.len() > max_results {
            return Err("Jira search returned invalid page-size metadata".into());
        }
        if total > MAX_SEEN_ISSUES {
            return Err("Jira search result exceeds the 16384 issue limit".into());
        }
        if expected_total.is_some_and(|expected| expected != total) {
            return Err("Jira search total changed during pagination".into());
        }
        expected_total = Some(total);

        if offset > total || (offset == total && !issues.is_empty()) {
            return Err("Jira search returned inconsistent pagination metadata".into());
        }
        if issues.is_empty() {
            if offset == total {
                break;
            }
            return Err("Jira search returned an empty non-final page".into());
        }

        for issue in issues {
            let issue = parse_issue(issue)?;
            if !seen_ids.insert(issue.id.clone()) {
                return Err("Jira search repeated an issue across pages".into());
            }
            matches.push(issue);
        }

        let next_offset = offset
            .checked_add(issues.len())
            .ok_or("Jira search pagination overflowed")?;
        if next_offset <= offset || next_offset > total {
            return Err("Jira search pagination did not make valid progress".into());
        }
        if matches.len() > MAX_SEEN_ISSUES {
            return Err("Jira search result exceeds the 16384 issue limit".into());
        }
        offset = next_offset;
        if offset == total {
            break;
        }
    }

    let snapshot_bytes = serde_json::to_vec(&matches)
        .map_err(|_| "Jira search snapshot could not be serialized")?
        .len();
    if snapshot_bytes > MAX_SNAPSHOT_BYTES {
        return Err("Jira search snapshot exceeds the bounded response size".into());
    }
    Ok(matches)
}

fn integer(page: &serde_json::Value, field: &str) -> Result<usize, String> {
    page.get(field)
        .and_then(serde_json::Value::as_u64)
        .and_then(|value| usize::try_from(value).ok())
        .ok_or_else(|| format!("Jira search page had invalid {field} metadata"))
}

fn parse_issue(value: &serde_json::Value) -> Result<IssueMatch, String> {
    let object = value
        .as_object()
        .ok_or("Jira search returned a malformed issue")?;
    let id = object
        .get("id")
        .and_then(serde_json::Value::as_str)
        .ok_or("Jira search returned an issue without an ID")?;
    let key = object
        .get("key")
        .and_then(serde_json::Value::as_str)
        .ok_or("Jira search returned an issue without a key")?;
    let summary = object
        .get("fields")
        .and_then(|fields| fields.get("summary"))
        .and_then(serde_json::Value::as_str)
        .ok_or("Jira search returned an issue without a summary")?;

    let numeric_id = id.parse::<u64>();
    if id.is_empty()
        || id.len() > MAX_ISSUE_ID_BYTES
        || !id.bytes().all(|byte| byte.is_ascii_digit())
        || numeric_id.is_err()
        || numeric_id.is_ok_and(|number| number == 0)
    {
        return Err("Jira search returned an invalid issue ID".into());
    }
    if key.is_empty() || key.len() > MAX_ISSUE_KEY_BYTES || key.chars().any(char::is_control) {
        return Err("Jira search returned an invalid issue key".into());
    }
    if summary.len() > MAX_SUMMARY_BYTES || summary.chars().any(char::is_control) {
        return Err("Jira issue summary exceeds the bounded length or contains controls".into());
    }
    Ok(IssueMatch {
        id: id.to_owned(),
        key: key.to_owned(),
        summary: summary.to_owned(),
    })
}
