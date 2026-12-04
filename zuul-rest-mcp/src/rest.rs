//! Fixed-origin GET only: no redirects, proxies, returned-link fetching or filesystem writes.
use reqwest::{Client, Url};
use std::{collections::BTreeMap, sync::Arc, time::Duration};

#[derive(Clone)]
pub(crate) struct Zuul {
    client: Client,
    origin: Url,
    token: Option<Arc<String>>,
}

impl Zuul {
    pub(crate) fn new(
        site: &str,
        token: Option<String>,
        ca: Option<&str>,
        timeout: Duration,
    ) -> anyhow::Result<Self> {
        let origin = Url::parse(site).map_err(|_| anyhow::anyhow!("Invalid --zuul-site"))?;
        // Inspect the spelling too: URL parsing normalizes literal dot segments.
        // Prefixes are deliberately unencoded, unambiguous ASCII path components.
        let raw_path = site
            .strip_prefix("https://")
            .and_then(|s| s.find('/').map(|i| &s[i..]))
            .unwrap_or("/");
        let prefix = origin.path().strip_suffix('/').unwrap_or(origin.path());
        anyhow::ensure!(
            origin.scheme() == "https"
                && !site.chars().any(|c| c.is_whitespace() || c == '\\')
                && origin.host_str().is_some()
                && origin.username().is_empty()
                && origin.password().is_none()
                && raw_path == origin.path()
                && (prefix.is_empty()
                    || prefix.strip_prefix('/').is_some_and(|p| {
                        p.split('/').all(|s| {
                            !s.is_empty()
                                && s != "."
                                && s != ".."
                                && s.bytes()
                                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
                        })
                    }))
                && origin.query().is_none()
                && origin.fragment().is_none(),
            "--zuul-site must be an HTTPS base URL with an optional safe path prefix, without credentials, query or fragment"
        );
        if let Some(token) = &token {
            anyhow::ensure!(
                !token.is_empty()
                    && token.len() <= 8192
                    && token
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-._~+/=".contains(&b)),
                "Invalid ZUUL_API_TOKEN"
            );
        }
        let mut builder = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .timeout(timeout)
            .connect_timeout(timeout);
        if let Some(path) = ca {
            let pem = std::fs::read(path)
                .map_err(|_| anyhow::anyhow!("Cannot read Zuul CA certificate"))?;
            let certificate = reqwest::Certificate::from_pem(&pem)
                .map_err(|_| anyhow::anyhow!("Invalid Zuul CA certificate"))?;
            builder = builder.add_root_certificate(certificate);
        }
        Ok(Self {
            client: builder.build()?,
            origin,
            token: token.map(Arc::new),
        })
    }

    pub(crate) async fn value(
        &self,
        path: &str,
        query: &BTreeMap<String, String>,
        body: &mut cmd_mcp::ResponseTail,
    ) -> Result<serde_json::Value, String> {
        super::catalog::authorize_get(path, query)?;
        let mut url = self.origin.clone();
        url.set_path(&format!(
            "{}{path}",
            self.origin.path().trim_end_matches('/')
        ));
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        let mut request = self
            .client
            .get(url)
            .header(reqwest::header::ACCEPT, "application/json");
        if let Some(token) = &self.token {
            request = request.bearer_auth(token.as_str());
        }
        let mut response = request
            .send()
            .await
            .map_err(|_| "Zuul request failed (connection, TLS or deadline)")?;
        if !response.status().is_success() {
            return Err(format!(
                "Zuul returned HTTP {}; redirects are never followed; error body withheld",
                response.status().as_u16()
            ));
        }
        let kind = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if !(kind == "application/json"
            || kind.starts_with("application/") && kind.ends_with("+json"))
        {
            return Err(
                "Zuul must return JSON; HTML/login pages and binary downloads are unsupported"
                    .into(),
            );
        }
        while let Some(chunk) = response.chunk().await.map_err(|error| {
            if error.is_timeout() {
                "Zuul GET timed out"
            } else {
                "Zuul response read failed"
            }
        })? {
            body.push(&chunk);
        }
        if body.overflowed() {
            return Err("Zuul response output limit exceeded".into());
        }
        let bytes = std::mem::take(body).into_bytes();
        let mut value =
            serde_json::from_slice(&bytes).map_err(|_| "Zuul returned malformed JSON")?;
        if let Some(token) = &self.token {
            redact(&mut value, token)?;
        }
        Ok(value)
    }

    pub(crate) fn response_error(
        &self,
        message: impl Into<String>,
        body: cmd_mcp::ResponseTail,
    ) -> String {
        if let Some(token) = &self.token {
            body.into_error(message, token)
        } else if body.overflowed() {
            format!(
                "{}; body exceeds 64 MiB; incomplete response tail (untrusted text):\n{}",
                message.into(),
                String::from_utf8_lossy(&body.into_bytes())
            )
        } else {
            message.into()
        }
    }
}

fn redact(value: &mut serde_json::Value, token: &str) -> Result<(), &'static str> {
    match value {
        serde_json::Value::String(text) => *text = text.replace(token, "[REDACTED]"),
        serde_json::Value::Array(items) => {
            for item in items {
                redact(item, token)?;
            }
        }
        serde_json::Value::Object(object) => {
            for (key, mut item) in std::mem::take(object) {
                redact(&mut item, token)?;
                if object
                    .insert(key.replace(token, "[REDACTED]"), item)
                    .is_some()
                {
                    return Err(
                        "Zuul response withheld: credential redaction would collide object keys",
                    );
                }
            }
        }
        _ => {}
    }
    Ok(())
}
