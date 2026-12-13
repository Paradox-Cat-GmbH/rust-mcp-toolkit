//! Fixed-origin authenticated GET. No redirects, proxies, downloads or local writes.
use base64::{Engine, engine::general_purpose::STANDARD};
use reqwest::{Client, Url};
use std::{collections::BTreeMap, sync::Arc, time::Duration};

#[derive(Clone)]
pub(crate) struct Gerrit {
    client: Client,
    origin: Url,
    secrets: Arc<Vec<String>>,
    authorization: reqwest::header::HeaderValue,
}

impl Gerrit {
    pub(crate) fn new(
        site: &str,
        username: String,
        password: String,
        ca: Option<&str>,
        timeout: Duration,
    ) -> anyhow::Result<Self> {
        let origin = Url::parse(site).map_err(|_| anyhow::anyhow!("Invalid --gerrit-site"))?;
        let raw_path = site
            .strip_prefix("https://")
            .and_then(|s| s.find('/').map(|i| &s[i..]))
            .unwrap_or("/");
        anyhow::ensure!(
            origin.scheme() == "https"
                && !site.chars().any(|c| c.is_whitespace() || c == '\\')
                && origin.host_str().is_some()
                && origin.username().is_empty()
                && origin.password().is_none()
                && origin.path() == "/"
                && raw_path == "/"
                && origin.query().is_none()
                && origin.fragment().is_none(),
            "--gerrit-site must be a bare HTTPS origin without credentials, context path, query or fragment"
        );
        anyhow::ensure!(
            !username.is_empty()
                && username.len() <= 1024
                && username.bytes().all(|b| b.is_ascii_graphic() && b != b':'),
            "Invalid GERRIT_USERNAME"
        );
        anyhow::ensure!(
            !password.is_empty()
                && password.len() <= 8192
                && password.bytes().all(|b| b.is_ascii_graphic()),
            "Invalid GERRIT_HTTP_PASSWORD"
        );
        let pair = format!("{username}:{password}");
        let encoded = STANDARD.encode(pair.as_bytes());
        let auth = format!("Basic {encoded}");
        let mut authorization = reqwest::header::HeaderValue::from_str(&auth)
            .map_err(|_| anyhow::anyhow!("Invalid Gerrit credentials"))?;
        authorization.set_sensitive(true);
        let mut secrets = vec![username, password, pair, encoded, auth];
        secrets.sort_by_key(|s| std::cmp::Reverse(s.len()));
        let mut builder = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .timeout(timeout)
            .connect_timeout(timeout);
        if let Some(path) = ca {
            let pem = std::fs::read(path)
                .map_err(|_| anyhow::anyhow!("Cannot read Gerrit CA certificate"))?;
            let certificate = reqwest::Certificate::from_pem(&pem)
                .map_err(|_| anyhow::anyhow!("Invalid Gerrit CA certificate"))?;
            builder = builder.add_root_certificate(certificate);
        }
        Ok(Self {
            client: builder
                .build()
                .map_err(|_| anyhow::anyhow!("Cannot initialize Gerrit HTTPS client"))?,
            origin,
            secrets: Arc::new(secrets),
            authorization,
        })
    }

    pub(crate) async fn value(
        &self,
        path: &str,
        params: &BTreeMap<String, String>,
        query: &BTreeMap<String, String>,
        body: &mut cmd_mcp::ResponseTail,
    ) -> Result<serde_json::Value, String> {
        let (segments, effective_query) = super::catalog::authorize_get(path, params, query)?;
        let mut url = self.origin.clone();
        {
            let mut path = url
                .path_segments_mut()
                .map_err(|_| "Invalid Gerrit origin")?;
            path.clear().push("a");
            for segment in segments {
                path.push(&segment);
            }
        }
        // Gerrit resource-ID decoding treats '+' as a space, unlike URL path
        // encoding. Preserve literal plus signs; set_path preserves existing %XX.
        url.set_path(&url.path().replace('+', "%2B"));
        if !effective_query.is_empty() {
            url.query_pairs_mut().extend_pairs(&effective_query);
        }
        let mut response = self
            .client
            .get(url)
            .header(reqwest::header::ACCEPT, "application/json")
            .header(reqwest::header::AUTHORIZATION, self.authorization.clone())
            .send()
            .await
            .map_err(|_| "Gerrit request failed (connection, TLS or deadline)")?;
        if !response.status().is_success() {
            return Err(format!(
                "Gerrit returned HTTP {}; redirects are never followed; error body withheld",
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
                "Gerrit must return JSON; HTML/login pages and binary downloads are unsupported"
                    .into(),
            );
        }
        while let Some(chunk) = response.chunk().await.map_err(|e| {
            if e.is_timeout() {
                "Gerrit GET timed out"
            } else {
                "Gerrit response read failed"
            }
        })? {
            body.push(&chunk);
        }
        if body.overflowed() {
            return Err("Gerrit response output limit exceeded".into());
        }
        let bytes = std::mem::take(body).into_bytes();
        let bytes = bytes
            .strip_prefix(b")]}'\r\n")
            .or_else(|| bytes.strip_prefix(b")]}'\n"))
            .unwrap_or(&bytes);
        let mut value = serde_json::from_slice(bytes)
            .map_err(|_| "Gerrit returned malformed JSON or XSSI framing")?;
        self.redact(&mut value)?;
        Ok(value)
    }

    fn redact_text(&self, mut text: String) -> String {
        for secret in self.secrets.iter() {
            text = text.replace(secret, "[REDACTED]");
        }
        text
    }

    fn redact(&self, value: &mut serde_json::Value) -> Result<(), String> {
        match value {
            serde_json::Value::String(text) => *text = self.redact_text(std::mem::take(text)),
            serde_json::Value::Array(items) => {
                for item in items {
                    self.redact(item)?;
                }
            }
            serde_json::Value::Object(object) => {
                for (key, mut item) in std::mem::take(object) {
                    self.redact(&mut item)?;
                    if object.insert(self.redact_text(key), item).is_some() {
                        return Err("Gerrit response withheld: credential redaction would collide object keys".into());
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
        let message = message.into();
        if !body.overflowed() {
            return message;
        }
        let bytes = body.into_bytes();
        let tail = self.redact_fragment(&String::from_utf8_lossy(&bytes));
        format!(
            "{message}; body exceeds 64 MiB; incomplete response tail (untrusted text):\n{tail}"
        )
    }

    fn redact_fragment(&self, raw: &str) -> String {
        // Derive BOTH interpretations from untouched input. Replacing a short
        // username such as 'u' first would corrupt another secret's \uXXXX.
        // Conversely decoding first would transform literal backslash echoes.
        let mut decoded = String::new();
        walk_fragment(raw, |c, _| decoded.push(c));
        let mut raw_mask = Mask::matching(raw, &self.secrets);
        let decoded_mask = Mask::matching(&decoded, &self.secrets);
        // Capture may begin inside an escape/credential. Conservatively withhold
        // the largest possible leading spelling (ASCII chars use at most six
        // JSON bytes), while full matches crossing it are still masked normally.
        raw_mask.mark(0..raw.len().min(self.secrets[0].len() * 6));
        let mut output = String::new();
        let mut offset = 0;
        let mut redacting = false;
        walk_fragment(raw, |c, source| {
            let end = offset + c.len_utf8();
            let hide = raw_mask.any(source) || decoded_mask.any(offset..end);
            if hide {
                if !redacting {
                    output.push_str("[REDACTED]");
                }
            } else {
                output.push(c);
            }
            redacting = hide;
            offset = end;
        });
        output
    }
}

/// A bit per byte keeps literal/decoded match masks bounded without a source map
/// entry per character. Overlapping matches are unioned, not replaced in order.
struct Mask(Vec<u8>);
impl Mask {
    fn matching(text: &str, secrets: &[String]) -> Self {
        let mut mask = Self(vec![0; text.len().div_ceil(8)]);
        for secret in secrets {
            // KMP bounds comparisons even for long, repetitive credentials. Union
            // sorted overlapping intervals BEFORE marking: every source byte is
            // marked at most once per secret, not once per overlapping match.
            let needle = secret.as_bytes();
            let mut prefix = vec![0; needle.len()];
            let mut matched = 0;
            for i in 1..needle.len() {
                while matched > 0 && needle[i] != needle[matched] {
                    matched = prefix[matched - 1];
                }
                if needle[i] == needle[matched] {
                    matched += 1;
                }
                prefix[i] = matched;
            }
            matched = 0;
            let mut pending: Option<std::ops::Range<usize>> = None;
            for (i, &byte) in text.as_bytes().iter().enumerate() {
                while matched > 0 && byte != needle[matched] {
                    matched = prefix[matched - 1];
                }
                if byte == needle[matched] {
                    matched += 1;
                }
                if matched == needle.len() {
                    let range = i + 1 - needle.len()..i + 1;
                    if let Some(previous) = &mut pending {
                        if range.start <= previous.end {
                            previous.end = range.end;
                        } else {
                            mask.mark(previous.clone());
                            pending = Some(range);
                        }
                    } else {
                        pending = Some(range);
                    }
                    matched = prefix[matched - 1];
                }
            }
            if let Some(range) = pending {
                mask.mark(range);
            }
        }
        mask
    }
    fn mark(&mut self, range: std::ops::Range<usize>) {
        for i in range {
            self.0[i / 8] |= 1 << (i % 8);
        }
    }
    fn any(&self, range: std::ops::Range<usize>) -> bool {
        range
            .into_iter()
            .any(|i| self.0[i / 8] & (1 << (i % 8)) != 0)
    }
}

/// Decode once while retaining each emitted character's original-input span.
/// Malformed/partial escapes become replacement characters, never parsed data.
fn walk_fragment(text: &str, mut emit: impl FnMut(char, std::ops::Range<usize>)) {
    let mut chars = text.char_indices();
    while let Some((start, c)) = chars.next() {
        if c != '\\' {
            emit(c, start..start + c.len_utf8());
            continue;
        }
        let next = chars.next();
        let mut end = next.map_or(start + 1, |(i, c)| i + c.len_utf8());
        let c = match next.map(|(_, c)| c) {
            Some('"') => '"',
            Some('\\') => '\\',
            Some('/') => '/',
            Some('b') => '\u{8}',
            Some('f') => '\u{c}',
            Some('n') => '\n',
            Some('r') => '\r',
            Some('t') => '\t',
            Some('u') => {
                let mut digits = String::new();
                for (i, c) in chars.by_ref().take(4) {
                    end = i + c.len_utf8();
                    digits.push(c);
                }
                if digits.len() == 4 {
                    u32::from_str_radix(&digits, 16)
                        .ok()
                        .and_then(char::from_u32)
                        .unwrap_or('\u{fffd}')
                } else {
                    '\u{fffd}'
                }
            }
            _ => '\u{fffd}',
        };
        emit(c, start..end);
    }
}
