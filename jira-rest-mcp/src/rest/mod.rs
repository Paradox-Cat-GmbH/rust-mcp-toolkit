//! Fixed-origin HTTPS Bearer client. No redirects, proxies, or caller headers.
use reqwest::{Client, Response};
use std::{
    collections::BTreeMap,
    sync::atomic::{AtomicBool, Ordering},
    sync::{Arc, OnceLock},
    time::Duration,
};
use url::Url;

#[cfg(unix)]
pub(crate) const DOWNLOAD_LIMIT: usize = 25 * 1024 * 1024;
const ERROR_LIMIT: usize = 64 * 1024;
const SELF_PROFILE_LIMIT: usize = 64 * 1024;
const ISSUE_LIMIT: usize = 256;
const USERNAME_LIMIT: usize = 255;

#[derive(Clone)]
pub(crate) struct Jira {
    client: Client,
    origin: Url,
    token: Arc<String>,
}

mod jql;

impl Jira {
    pub(crate) fn new(
        site: &str,
        token: String,
        ca: Option<&str>,
        timeout: Duration,
    ) -> anyhow::Result<Self> {
        let origin = Url::parse(site).map_err(|_| anyhow::anyhow!("Invalid --jira-site"))?;
        anyhow::ensure!(
            origin.scheme() == "https"
                && origin.host_str().is_some()
                && origin.username().is_empty()
                && origin.password().is_none()
                && origin.path() == "/"
                && origin.query().is_none()
                && origin.fragment().is_none(),
            "--jira-site must be a bare HTTPS origin without credentials, path, query or fragment"
        );
        anyhow::ensure!(
            !token.is_empty()
                && token.len() <= 8192
                && token
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-._~+/=".contains(&b)),
            "Invalid JIRA_API_TOKEN"
        );
        // Never replay a possibly accepted PUT: disable Reqwest retries and
        // the legacy Hyper pool, whose reused-connection retry can occur
        // before any request bytes are written.
        let mut builder = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .pool_max_idle_per_host(0)
            .retry(reqwest::retry::never())
            .timeout(timeout)
            .connect_timeout(timeout);
        if let Some(path) = ca {
            builder = builder
                .add_root_certificate(reqwest::Certificate::from_pem(&std::fs::read(path)?)?);
        }
        Ok(Self {
            client: builder.build()?,
            origin,
            token: Arc::new(token),
        })
    }

    async fn send(&self, url: Url, private_values: &[String]) -> Result<Response, String> {
        let response = self
            .client
            .get(url)
            .bearer_auth(self.token.as_str())
            .send()
            .await
            .map_err(|_| "Jira request failed (connection, TLS or deadline)")?;
        if !response.status().is_success() {
            return Err(self.validation_error(response, private_values).await);
        }
        Ok(response)
    }

    pub(super) async fn assign_self(
        &self,
        issue: &str,
        put_started: &AtomicBool,
    ) -> Result<(), String> {
        validate_issue(issue)?;
        let username = self.current_username(issue).await.map_err(|message| {
            format!("Current-user lookup failed; the assignment PUT was not attempted. {message}")
        })?;
        self.put_assignee(issue, &username, put_started).await
    }

    async fn current_username(&self, issue: &str) -> Result<String, String> {
        let mut url = self.origin.clone();
        url.set_path("/rest/api/2/myself");
        let response = self
            .client
            .get(url)
            .bearer_auth(self.token.as_str())
            .header("X-ExperimentalApi", "true")
            .send()
            .await
            .map_err(|_| "Jira current-user request failed (connection, TLS or deadline)")?;
        if !response.status().is_success() {
            return Err(self.validation_error(response, &[issue.to_owned()]).await);
        }
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("")
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if content_type != "application/json"
            && !(content_type.starts_with("application/") && content_type.ends_with("+json"))
        {
            return Err("Jira current-user response was not JSON".into());
        }
        if response
            .content_length()
            .is_some_and(|length| length > SELF_PROFILE_LIMIT as u64)
        {
            return Err("Jira current-user response exceeded the 64 KiB limit".into());
        }

        let mut response = response;
        let mut bytes = Vec::new();
        loop {
            match response.chunk().await {
                Ok(Some(chunk))
                    if bytes.len().saturating_add(chunk.len()) <= SELF_PROFILE_LIMIT =>
                {
                    bytes.extend_from_slice(&chunk);
                }
                Ok(Some(_)) => {
                    return Err("Jira current-user response exceeded the 64 KiB limit".into());
                }
                Ok(None) => break,
                Err(_) => return Err("Jira current-user response could not be read".into()),
            }
        }
        let profile: serde_json::Value = serde_json::from_slice(&bytes)
            .map_err(|_| "Jira current-user profile is malformed JSON")?;
        let Some(profile) = profile.as_object() else {
            return Err("Jira current-user profile is not an object".into());
        };
        if profile.get("active").and_then(serde_json::Value::as_bool) != Some(true) {
            return Err("Jira current-user profile is not explicitly active".into());
        }
        match profile.get("deleted") {
            None | Some(serde_json::Value::Bool(false)) => {}
            Some(serde_json::Value::Bool(true)) => {
                return Err("Jira current-user profile is deleted".into());
            }
            Some(_) => return Err("Jira current-user deleted status is malformed".into()),
        }
        let Some(username) = profile.get("name").and_then(serde_json::Value::as_str) else {
            return Err("Jira current-user profile has no usable name".into());
        };
        let sentinel = username.trim();
        if username.is_empty()
            || username.len() > USERNAME_LIMIT
            || username.chars().any(char::is_control)
            || sentinel.is_empty()
            || sentinel == "-1"
            || sentinel.eq_ignore_ascii_case("anonymous")
        {
            return Err("Jira current-user profile has no usable name".into());
        }
        Ok(username.to_owned())
    }

    async fn put_assignee(
        &self,
        issue: &str,
        username: &str,
        put_started: &AtomicBool,
    ) -> Result<(), String> {
        let mut url = self.origin.clone();
        url.set_path(&format!("/rest/api/2/issue/{issue}/assignee"));
        let body = serde_json::to_vec(&serde_json::json!({"name": username}))
            .map_err(|_| "Could not encode the fixed Jira assignee request")?;
        put_started.store(true, Ordering::Release);
        let response = self
            .client
            .put(url)
            .bearer_auth(self.token.as_str())
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(body)
            .send()
            .await
            .map_err(|error| {
                if error.is_timeout() {
                    "Self-assignment outcome is uncertain: the Jira PUT timed out after starting; it may have succeeded. Do not retry blindly; inspect the issue before retrying"
                } else {
                    "Self-assignment outcome is uncertain: Jira PUT transport failed after starting; it may have succeeded. Do not retry blindly; inspect the issue before retrying"
                }
            })?;
        if response.status() == reqwest::StatusCode::NO_CONTENT {
            return Ok(());
        }
        if response.status().is_success() {
            return Err(format!(
                "Self-assignment outcome is uncertain: Jira returned HTTP {}; only HTTP 204 confirms acceptance, and the request may have succeeded. Do not retry blindly; inspect the issue before retrying",
                response.status().as_u16()
            ));
        }
        if response.status().is_server_error() {
            let status = response.status().as_u16();
            let diagnostics = self
                .validation_error(response, &[issue.to_owned(), username.to_owned()])
                .await;
            return Err(format!(
                "Self-assignment outcome is uncertain: Jira returned HTTP {status} after the PUT; it may have succeeded. Do not retry blindly; inspect the issue before retrying\n{diagnostics}"
            ));
        }
        Err(self
            .validation_error(response, &[issue.to_owned(), username.to_owned()])
            .await)
    }

    async fn get(
        &self,
        path: &str,
        query: &BTreeMap<String, String>,
        fixed_operation: bool,
    ) -> Result<Response, String> {
        if path.len() > 2048
            || !path.starts_with("/rest/")
            || path.split('/').skip(1).any(|part| {
                part.is_empty()
                    || part == "."
                    || part == ".."
                    || !part
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
            })
        {
            return Err("path must be an unencoded API path beneath /rest/; URLs, traversal and inline queries are blocked".into());
        }
        if query.len() > 64
            || query.iter().any(|(key, value)| {
                key.is_empty()
                    || key.len() > 256
                    || value.len() > 8192
                    || key.chars().chain(value.chars()).any(char::is_control)
            })
        {
            return Err("Invalid or oversized query parameters".into());
        }
        // Jira documents these GET options as mutations. Accept only an explicit
        // false value; do not forward ambiguous spellings or permissive booleans.
        if query.iter().any(|(key, value)| {
            (key.eq_ignore_ascii_case("updateHistory") || key.eq_ignore_ascii_case("flush"))
                && !value.eq_ignore_ascii_case("false")
        }) {
            return Err("Read-only GET forbids enabled or ambiguous updateHistory/flush options; omit them or use false".into());
        }
        if !fixed_operation {
            super::catalog::authorize_get(path, query)?;
        }
        let mut url = self.origin.clone();
        url.set_path(path);
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        let mut private_values: Vec<String> = query
            .values()
            .filter(|value| !value.is_empty())
            .cloned()
            .collect();
        if let Some(jql) = query.get("jql") {
            // Redact echoed caller literals without implementing a JQL parser.
            static LITERALS: OnceLock<regex::Regex> = OnceLock::new();
            let literals = LITERALS.get_or_init(|| {
                regex::Regex::new(r#""((?:\\.|[^"\\])*)"|'((?:\\.|[^'\\])*)'"#)
                    .expect("literal regex")
            });
            for capture in literals.captures_iter(jql) {
                let literal = capture.get(1).or_else(|| capture.get(2)).unwrap().as_str();
                if !literal.is_empty() {
                    private_values.push(literal.to_owned());
                    private_values.push(
                        literal
                            .replace("\\\"", "\"")
                            .replace("\\'", "'")
                            .replace("\\\\", "\\"),
                    );
                    // ScriptRunner-style author selectors are a quoted literal
                    // containing "by <identity>", but Jira may echo just the
                    // identity when validation fails.
                    let words: Vec<_> = literal.split_whitespace().collect();
                    for pair in words.windows(2) {
                        if pair[0] == "by" {
                            private_values.push(pair[1].to_owned());
                        }
                    }
                }
            }
        }
        self.send(url, &private_values).await
    }

    async fn validation_error(&self, mut response: Response, private_values: &[String]) -> String {
        let status = response.status().as_u16();
        let prefix = format!("Jira returned HTTP {status}; redirects are never followed");
        let unavailable = |cause: &str| {
            format!("{prefix}\nValidation details unavailable ({cause}); cause unknown")
        };
        let mut bytes = Vec::new();
        loop {
            match response.chunk().await {
                Ok(Some(chunk)) if bytes.len().saturating_add(chunk.len()) <= ERROR_LIMIT => {
                    bytes.extend_from_slice(&chunk)
                }
                Ok(Some(_)) => return unavailable("error body exceeds 64 KiB"),
                Ok(None) => break,
                Err(_) => return unavailable("error body read failed"),
            }
        }
        // Never dump arbitrary HTML/text, headers, request URLs or unrelated JSON.
        let Ok(body) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
            return unavailable("no structured Jira JSON errors");
        };
        let Ok(redactions) = self.diagnostic_redactions(private_values) else {
            return unavailable("redaction complexity limit");
        };
        let mut details = serde_json::Map::new();
        if let Some(messages) = body["errorMessages"].as_array() {
            let messages: Vec<_> = messages
                .iter()
                .filter_map(serde_json::Value::as_str)
                .map(|text| Self::sanitize_diagnostic(text, &redactions))
                .collect();
            if !messages.is_empty() {
                details.insert("errorMessages".into(), serde_json::json!(messages));
            }
        }
        if let Some(errors) = body["errors"].as_object() {
            let errors: serde_json::Map<_, _> = errors
                .iter()
                .filter_map(|(key, value)| {
                    value.as_str().map(|text| {
                        (
                            Self::sanitize_diagnostic(key, &redactions),
                            serde_json::json!(Self::sanitize_diagnostic(text, &redactions)),
                        )
                    })
                })
                .collect();
            if !errors.is_empty() {
                details.insert("errors".into(), serde_json::Value::Object(errors));
            }
        }
        if details.is_empty() {
            return unavailable("no errorMessages/errors strings provided");
        }
        let details = serde_json::to_string_pretty(&details).expect("diagnostic JSON");
        format!("{prefix}\nSanitized Jira validation details (untrusted data):\n{details}")
    }

    fn diagnostic_redactions(
        &self,
        private_values: &[String],
    ) -> Result<regex::Regex, regex::Error> {
        let mut values = private_values.to_vec();
        values.push(self.token.to_string());
        values.extend(private_values.iter().map(|value| {
            percent_encoding::percent_decode_str(value)
                .decode_utf8_lossy()
                .into_owned()
        }));
        values.sort_unstable_by(|left, right| right.len().cmp(&left.len()).then(left.cmp(right)));
        values.dedup();
        let mut patterns =
            vec![r#"(?i:https?://[^\s<>"']+|(?:bearer|basic)\s+[a-z0-9._~+/=%-]+)"#.to_owned()];
        patterns.extend(
            values
                .iter()
                .filter(|value| !value.is_empty())
                .map(|value| regex::escape(value)),
        );
        regex::RegexBuilder::new(&patterns.join("|"))
            .size_limit(2 * 1024 * 1024)
            .build()
    }

    fn sanitize_diagnostic(text: &str, redactions: &regex::Regex) -> String {
        // One pass prevents short literals from recursively expanding the
        // replacement marker. JSON/percent escapes cannot hide known secrets.
        let decoded = percent_encoding::percent_decode_str(text).decode_utf8_lossy();
        redactions
            .replace_all(&decoded, "[REDACTED]")
            .chars()
            .map(|c| {
                if c.is_control() && c != '\n' && c != '\t' {
                    ' '
                } else {
                    c
                }
            })
            .collect()
    }

    pub(crate) async fn value(
        &self,
        path: &str,
        query: &BTreeMap<String, String>,
        body: &mut cmd_mcp::ResponseTail,
    ) -> Result<serde_json::Value, String> {
        self.value_inner(path, query, body, false).await
    }

    async fn value_inner(
        &self,
        path: &str,
        query: &BTreeMap<String, String>,
        body: &mut cmd_mcp::ResponseTail,
        fixed_operation: bool,
    ) -> Result<serde_json::Value, String> {
        let mut response = self.get(path, query, fixed_operation).await?;
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if !(content_type == "application/json"
            || content_type.starts_with("application/") && content_type.ends_with("+json")
            || content_type.starts_with("text/"))
        {
            return Err(
                "GET supports text/JSON only; use attachment_id + save_as for binary downloads"
                    .into(),
            );
        }
        while let Some(chunk) = response.chunk().await.map_err(|error| {
            if error.is_timeout() {
                "Jira GET timed out"
            } else {
                "Jira response read failed"
            }
        })? {
            body.push(&chunk);
        }
        if body.overflowed() {
            return Err("Jira response output limit exceeded".into());
        }
        let bytes = std::mem::take(body).into_bytes();
        let text = String::from_utf8(bytes).map_err(|_| "Response is not UTF-8 text")?;
        // Redact parsed JSON strings/keys too: JSON escapes cannot hide the token.
        let mut value = if content_type == "application/json" || content_type.ends_with("+json") {
            serde_json::from_str(&text).map_err(|_| "Jira returned malformed JSON")?
        } else {
            serde_json::Value::String(text)
        };
        self.redact(&mut value)?;
        Ok(value)
    }

    fn redact(&self, value: &mut serde_json::Value) -> Result<(), &'static str> {
        match value {
            serde_json::Value::String(text) => {
                *text = text.replace(self.token.as_str(), "[REDACTED]")
            }
            serde_json::Value::Array(items) => {
                for item in items {
                    self.redact(item)?;
                }
            }
            serde_json::Value::Object(object) => {
                let old = std::mem::take(object);
                for (key, mut item) in old {
                    self.redact(&mut item)?;
                    if object
                        .insert(key.replace(self.token.as_str(), "[REDACTED]"), item)
                        .is_some()
                    {
                        return Err(
                            "Jira response withheld: credential redaction would collide object keys",
                        );
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    pub(crate) fn response_error(
        &self,
        message: impl Into<String>,
        body: cmd_mcp::ResponseTail,
    ) -> String {
        body.into_error(message, &self.token)
    }

    #[cfg(unix)]
    pub(crate) async fn json(
        &self,
        path: &str,
        query: &BTreeMap<String, String>,
        body: &mut cmd_mcp::ResponseTail,
    ) -> Result<serde_json::Value, String> {
        let value = self.value_inner(path, query, body, true).await?;
        if !value.is_object() {
            return Err("Attachment metadata must be a JSON object".into());
        }
        Ok(value)
    }

    #[cfg(unix)]
    pub(crate) async fn attachment(&self, content: &str, id: &str) -> Result<Response, String> {
        let url = Url::parse(content).map_err(|_| "Invalid Jira attachment content URL")?;
        let prefix = format!("/secure/attachment/{id}/");
        // No general /secure/ reads: metadata-derived attachment URLs only.
        let filename = url.path().strip_prefix(&prefix).unwrap_or("");
        if url.origin() != self.origin.origin()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || filename.is_empty()
            || filename.contains('/')
            || content.contains('\\')
            || filename == "."
            || filename == ".."
            || filename.to_ascii_lowercase().contains("%2f")
            || filename.to_ascii_lowercase().contains("%5c")
            || filename.to_ascii_lowercase().contains("%25")
            || filename.to_ascii_lowercase().contains("%2e")
        {
            return Err("Attachment content URL must be same-origin /secure/attachment/{id}/{filename} with no redirects or query".into());
        }
        let response = self.send(url, &[]).await?;
        if response.status() != reqwest::StatusCode::OK {
            return Err("Attachment download requires a complete HTTP 200 response".into());
        }
        Ok(response)
    }
}

pub(super) fn validate_issue(issue: &str) -> Result<(), String> {
    fn positive_id(value: &str) -> bool {
        !value.is_empty()
            && value.bytes().all(|byte| byte.is_ascii_digit())
            && value.parse::<u64>().is_ok_and(|id| id > 0)
    }

    if issue.is_empty() || issue.len() > ISSUE_LIMIT || !issue.is_ascii() {
        return Err("ISSUE must be a bounded Jira issue key or positive numeric issue ID".into());
    }
    if issue.bytes().all(|byte| byte.is_ascii_digit()) && positive_id(issue) {
        return Ok(());
    }
    if let Some((project, number)) = issue.rsplit_once('-') {
        let mut project_bytes = project.bytes();
        if project_bytes
            .next()
            .is_some_and(|first| first.is_ascii_alphabetic())
            && project_bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
            && positive_id(number)
        {
            return Ok(());
        }
    }
    Err("ISSUE must be a bounded Jira issue key or positive numeric issue ID".into())
}
