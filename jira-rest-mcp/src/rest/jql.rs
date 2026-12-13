use super::Jira;
use std::collections::BTreeMap;

const PAGE_LIMIT: usize = 1024 * 1024;

impl Jira {
    /// Fetch one bounded JSON page using the watch's fixed REST projection.
    pub(crate) async fn jql_search_page(
        &self,
        jql: &str,
        start_at: usize,
        page_size: usize,
    ) -> Result<serde_json::Value, String> {
        let query = BTreeMap::from([
            ("fields".to_owned(), "summary".to_owned()),
            ("jql".to_owned(), jql.to_owned()),
            ("maxResults".to_owned(), page_size.to_string()),
            ("startAt".to_owned(), start_at.to_string()),
        ]);
        let mut response = self.get("/rest/api/2/search", &query, true).await?;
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
        if !(content_type == "application/json"
            || content_type.starts_with("application/") && content_type.ends_with("+json"))
        {
            return Err("Jira search response was not JSON".into());
        }
        if response
            .content_length()
            .is_some_and(|length| length > PAGE_LIMIT as u64)
        {
            return Err("Jira search page exceeded the 1 MiB limit".into());
        }

        let mut bytes = Vec::new();
        loop {
            match response.chunk().await {
                Ok(Some(chunk)) if bytes.len().saturating_add(chunk.len()) <= PAGE_LIMIT => {
                    bytes.extend_from_slice(&chunk);
                }
                Ok(Some(_)) => return Err("Jira search page exceeded the 1 MiB limit".into()),
                Ok(None) => break,
                Err(error) if error.is_timeout() => {
                    return Err("Jira search page timed out".into());
                }
                Err(_) => return Err("Jira search page could not be read".into()),
            }
        }

        let mut value: serde_json::Value =
            serde_json::from_slice(&bytes).map_err(|_| "Jira search page was malformed JSON")?;
        if !value.is_object() {
            return Err("Jira search page was not an object".into());
        }
        self.redact_jql_content(&mut value, jql)?;
        Ok(value)
    }

    fn redact_jql_content(&self, value: &mut serde_json::Value, jql: &str) -> Result<(), String> {
        let redactions = self
            .diagnostic_redactions(&[jql.to_owned()])
            .map_err(|_| "Jira search response could not be sanitized")?;
        redact_with(value, &redactions)?;
        Ok(())
    }
}

fn redact_with(
    value: &mut serde_json::Value,
    redactions: &regex::Regex,
) -> Result<(), &'static str> {
    match value {
        serde_json::Value::String(text) => {
            *text = redactions.replace_all(text, "[REDACTED]").into_owned();
        }
        serde_json::Value::Array(items) => {
            for item in items {
                redact_with(item, redactions)?;
            }
        }
        serde_json::Value::Object(object) => {
            let old = std::mem::take(object);
            for (key, mut item) in old {
                redact_with(&mut item, redactions)?;
                if object
                    .insert(
                        redactions.replace_all(&key, "[REDACTED]").into_owned(),
                        item,
                    )
                    .is_some()
                {
                    return Err(
                        "Jira search response withheld: redaction would collide object keys",
                    );
                }
            }
        }
        _ => {}
    }
    Ok(())
}
