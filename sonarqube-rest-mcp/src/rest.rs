use serde::Deserialize;
use serde_json::Value;
use std::{collections::BTreeMap, time::Duration};
use url::Url;

const LIMIT: usize = 8 * 1024 * 1024;

#[derive(Deserialize)]
struct ComponentResponse {
    component: crate::JsonObject<Component>,
}

#[derive(Deserialize)]
struct Component {
    key: String,
    qualifier: String,
}

pub(crate) struct Client {
    http: reqwest::Client,
    origin: Url,
    token: String,
    timeout: Duration,
}

impl Client {
    pub(crate) fn new(
        site: &str,
        token: String,
        ca: Option<&[u8]>,
        timeout: Duration,
    ) -> anyhow::Result<Self> {
        let origin = Url::parse(site).map_err(|_| anyhow::anyhow!("Invalid --sonarqube-site"))?;
        let authority = site
            .strip_prefix("https://")
            .and_then(|s| s.strip_suffix('/').or(Some(s)))
            .unwrap_or("");
        anyhow::ensure!(
            !authority.is_empty()
                && !authority.contains(['@', '/', '\\', '?', '#'])
                && origin.scheme() == "https"
                && origin.host_str().is_some()
                && origin.username().is_empty()
                && origin.password().is_none()
                && origin.path() == "/"
                && origin.query().is_none()
                && origin.fragment().is_none(),
            "--sonarqube-site must be a bare HTTPS origin"
        );
        anyhow::ensure!(
            !token.is_empty()
                && token.len() <= 8192
                && token
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-._~+/=".contains(&b)),
            "Invalid SONARQUBE_API_TOKEN"
        );
        let mut builder = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .retry(reqwest::retry::never())
            .pool_max_idle_per_host(0)
            .timeout(timeout)
            .connect_timeout(timeout);
        if let Some(bytes) = ca {
            builder = builder.add_root_certificate(reqwest::Certificate::from_pem(bytes)?);
        }
        Ok(Self {
            http: builder.build()?,
            origin,
            token,
            timeout,
        })
    }

    pub(crate) fn source_url(&self, source: &str) -> anyhow::Result<Url> {
        let url = Url::parse(source).map_err(|_| anyhow::anyhow!("Invalid --openapi-url"))?;
        let authority = source
            .strip_prefix("https://")
            .and_then(|s| s.strip_suffix("/api/webservices/list"))
            .unwrap_or("");
        anyhow::ensure!(
            !authority.is_empty()
                && !authority.contains(['@', '/', '\\', '?', '#'])
                && url.origin() == self.origin.origin()
                && url.scheme() == "https"
                && url.username().is_empty()
                && url.password().is_none()
                && url.path() == "/api/webservices/list"
                && url.query().is_none()
                && url.fragment().is_none(),
            "--openapi-url must be the same-origin /api/webservices/list URL"
        );
        Ok(url)
    }

    pub(crate) async fn source(&self, source: &str) -> anyhow::Result<Vec<u8>> {
        let url = self.source_url(source)?;
        self.source_snapshot(url).await
    }

    pub(crate) async fn default_source(&self) -> anyhow::Result<Vec<u8>> {
        let mut url = self.origin.clone();
        url.set_path("/api/webservices/list");
        self.source_snapshot(url).await
    }

    async fn source_snapshot(&self, url: Url) -> anyhow::Result<Vec<u8>> {
        let (bytes, _) = self.fetch(url).await.map_err(anyhow::Error::msg)?;
        let mut snapshot = crate::catalog::project(&bytes)?;
        snapshot.redact(&self.token);
        Ok(serde_json::to_vec(&snapshot)?)
    }

    pub(crate) async fn get(
        &self,
        path: &str,
        query: &BTreeMap<String, String>,
    ) -> Result<Value, String> {
        crate::catalog::preflight(path, query)?;
        tokio::time::timeout(self.timeout, async {
            let mut url = self.origin.clone();
            url.set_path("/api/webservices/list");
            let (document, _) = self
                .fetch(url)
                .await
                .map_err(|_| "Metadata verification failed")?;
            let snapshot =
                crate::catalog::project(&document).map_err(|_| "Metadata verification failed")?;
            crate::catalog::authorize(&snapshot, path, query)?;
            if path == crate::catalog::ISSUE_SEARCH {
                let key = crate::catalog::ISSUE_SCOPE_ALIASES
                    .iter()
                    .find_map(|alias| query.get(*alias))
                    .ok_or("Project scope verification failed")?;
                let lookup = BTreeMap::from([("component".to_owned(), key.clone())]);
                crate::catalog::authorize(&snapshot, "/api/components/show", &lookup)
                    .map_err(|_| "Project scope verification failed")?;
                let mut url = self.origin.clone();
                url.set_path("/api/components/show");
                url.query_pairs_mut().append_pair("component", key);
                let (response, _) = self
                    .fetch(url)
                    .await
                    .map_err(|_| "Project scope verification failed")?;
                let crate::JsonObject(response): crate::JsonObject<ComponentResponse> =
                    serde_json::from_slice(&response)
                        .map_err(|_| "Project scope verification failed")?;
                if response.component.0.key != *key || response.component.0.qualifier != "TRK" {
                    return Err("Project scope verification failed".into());
                }
            }
            let mut url = self.origin.clone();
            url.set_path(path);
            if !query.is_empty() {
                url.query_pairs_mut().extend_pairs(query);
            }
            let (bytes, textual) = self.fetch(url).await?;
            let mut value: Value = match serde_json::from_slice(&bytes) {
                Ok(value) => value,
                Err(_) if textual => {
                    let text = std::str::from_utf8(&bytes)
                        .map_err(|_| "SonarQube returned invalid text")?;
                    if text
                        .chars()
                        .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
                    {
                        return Err("SonarQube returned invalid text".into());
                    }
                    Value::String(text.to_owned())
                }
                Err(_) => return Err("SonarQube returned malformed JSON".into()),
            };
            redact(&mut value, &self.token)?;
            Ok(value)
        })
        .await
        .map_err(|_| "SonarQube request failed (connection, TLS or deadline)".to_owned())?
    }

    async fn fetch(&self, url: Url) -> Result<(Vec<u8>, bool), String> {
        let mut response = self
            .http
            .get(url)
            .bearer_auth(&self.token)
            .send()
            .await
            .map_err(|_| "SonarQube request failed (connection, TLS or deadline)".to_owned())?;
        if response.status() != reqwest::StatusCode::OK {
            return Err(format!(
                "SonarQube returned HTTP {}; response withheld",
                response.status().as_u16()
            )
            .replace(&self.token, "[REDACTED]"));
        }
        if response.content_length().is_some_and(|n| n > LIMIT as u64) {
            return Err("SonarQube response exceeds size limit".into());
        }
        let textual = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| {
                v.split(';').next().is_some_and(|v| {
                    let media_type = v.trim().to_ascii_lowercase();
                    media_type.starts_with("text/")
                        || media_type == "application/xml"
                        || media_type.ends_with("+xml")
                })
            });
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| "SonarQube response read failed")?
        {
            if bytes.len().saturating_add(chunk.len()) > LIMIT {
                return Err("SonarQube response exceeds size limit".into());
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok((bytes, textual))
    }
}

fn redact(value: &mut Value, token: &str) -> Result<(), String> {
    match value {
        Value::String(s) => *s = s.replace(token, "[REDACTED]"),
        Value::Array(values) => {
            for v in values {
                redact(v, token)?;
            }
        }
        Value::Object(map) => {
            for (key, mut v) in std::mem::take(map) {
                redact(&mut v, token)?;
                if map.insert(key.replace(token, "[REDACTED]"), v).is_some() {
                    return Err(
                        "Response withheld: credential redaction collides object keys".into(),
                    );
                }
            }
        }
        _ => {}
    }
    Ok(())
}
