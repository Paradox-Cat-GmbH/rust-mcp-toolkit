use super::authorization::run_preflight_git;
use std::path::Path;
use std::time::Duration;
use tokio::sync::OnceCell;

/// A request-scoped snapshot of the same effective config Git's `--get-all`
/// reads (system, global, repository, worktree and enabled includes, in order).
pub(crate) struct GitConfig<'a> {
    cwd: Option<&'a Path>,
    timeout: Duration,
    entries: OnceCell<Option<Vec<(String, String)>>>,
}

impl<'a> GitConfig<'a> {
    pub(crate) fn new(cwd: Option<&'a Path>, timeout: Duration) -> Self {
        Self {
            cwd,
            timeout,
            entries: OnceCell::new(),
        }
    }

    async fn entries(&self) -> &Option<Vec<(String, String)>> {
        self.entries
            .get_or_init(|| async {
                let description = "resolve git configuration";
                let output = run_preflight_git(
                    self.cwd,
                    &["config", "--null", "--list"],
                    description,
                    self.timeout,
                )
                .await
                .ok()?;
                if !output.success {
                    return None;
                }
                if output.stdout.is_empty() {
                    return Some(Vec::new());
                }
                let records = output.stdout.strip_suffix('\0')?;
                records
                    .split('\0')
                    .map(|record| {
                        let (key, value) = record.split_once('\n').unwrap_or((record, ""));
                        // Bounded output is decoded lossily. Do not let an invalid
                        // byte in a key alias a valid U+FFFD in a requested name.
                        if key.is_empty() || key.contains('\u{fffd}') {
                            return None;
                        }
                        Some((key.to_string(), value.to_string()))
                    })
                    .collect()
            })
            .await
    }

    async fn query_values(
        &self,
        key: &str,
        description: &str,
    ) -> Result<Option<Vec<String>>, String> {
        let description = format!("resolve {description}");
        let output = run_preflight_git(
            self.cwd,
            &["config", "--null", "--get-all", key],
            &description,
            self.timeout,
        )
        .await?;
        if !output.success {
            if output.stdout.is_empty() && output.stderr.is_empty() {
                return Ok(None);
            }
            let stderr = output.stderr.trim();
            return Err(if stderr.is_empty() {
                format!("Failed to {description}")
            } else {
                format!("Failed to {description}: {stderr}")
            });
        }
        let values = output.stdout.strip_suffix('\0').ok_or_else(|| {
            format!("Failed to {description}: malformed NUL-delimited config output")
        })?;
        Ok(Some(values.split('\0').map(str::to_string).collect()))
    }

    pub(crate) async fn values(
        &self,
        key: &str,
        description: &str,
    ) -> Result<Option<Vec<String>>, String> {
        // A large or undecodable unrelated key must not either change exact-key
        // behavior or alias a requested subsection. Fall back to Git's parser.
        let Some(entries) = self.entries().await else {
            return self.query_values(key, description).await;
        };
        // Git normalizes section and variable names, but subsection names are
        // case-sensitive (and may themselves contain dots).
        let Some((section, rest)) = key.split_once('.') else {
            return Ok(None);
        };
        let (subsection, variable) = rest
            .rsplit_once('.')
            .map_or((None, rest), |(s, v)| (Some(s), v));
        let values: Vec<_> = entries
            .iter()
            .filter_map(|(candidate, value)| {
                let (candidate_section, rest) = candidate.split_once('.')?;
                let (candidate_subsection, candidate_variable) = rest
                    .rsplit_once('.')
                    .map_or((None, rest), |(s, v)| (Some(s), v));
                (section.eq_ignore_ascii_case(candidate_section)
                    && subsection == candidate_subsection
                    && variable.eq_ignore_ascii_case(candidate_variable))
                .then(|| value.clone())
            })
            .collect();
        Ok((!values.is_empty()).then_some(values))
    }

    pub(crate) async fn optional(
        &self,
        key: &str,
        description: &str,
    ) -> Result<Option<String>, String> {
        let value = self
            .values(key, description)
            .await?
            .and_then(|mut values| values.pop());
        if value.as_ref().is_some_and(String::is_empty) {
            return Err(format!(
                "Failed to resolve {description}: configured value is empty"
            ));
        }
        Ok(value)
    }
}
