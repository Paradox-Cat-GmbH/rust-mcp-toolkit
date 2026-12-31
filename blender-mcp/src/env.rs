use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::process::Command;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

const SCRUBBED_EXACT: &[&str] = &[
    "LD_PRELOAD",
    "DYLD_INSERT_LIBRARIES",
    "PYTHONSTARTUP",
    "TOKEN",
    "SECRET",
    "API_KEY",
    "PASSWORD",
    "PASSWD",
    "CREDENTIALS",
    "AUTHORIZATION",
    "NETRC",
];

const SCRUBBED_PREFIXES: &[&str] = &[
    "AWS_",
    "AZURE_",
    "GCP_",
    "GOOGLE_APPLICATION_",
    "GITHUB_",
    "GH_",
    "GITLAB_",
    "BITBUCKET_",
    "OPENAI_",
    "ANTHROPIC_",
    "GEMINI_",
    "COHERE_",
    "HUGGING_FACE_",
    "HF_TOKEN",
    "SSH_",
    "GPG_",
    "NPM_",
    "YARN_",
    "CARGO_REGISTRY_",
    "DOCKER_",
    "KUBE",
    "JIRA_",
    "CONFLUENCE_",
    "SONAR_",
    "GERRIT_",
    "ZUUL_",
    "SLACK_",
    "DISCORD_",
    "STRIPE_",
    "TWILIO_",
    "SENDGRID_",
    "SENTRY_",
    "DATADOG_",
    "VAULT_",
    "OP_SESSION_",
];

const SCRUBBED_SUFFIXES: &[&str] = &[
    "_TOKEN",
    "_SECRET",
    "_API_KEY",
    "_ACCESS_KEY",
    "_PRIVATE_KEY",
    "_PASSWORD",
    "_PASSWD",
    "_CREDENTIALS",
    "_AUTH",
    "_BEARER",
    "_COOKIE",
    "_SESSION_KEY",
];

/// Isolated per-invocation temporary directory removed automatically when the
/// Blender invocation finishes (including on failure or timeout).
pub(crate) struct JobTempDir {
    path: PathBuf,
}

impl JobTempDir {
    fn create() -> Result<Self, String> {
        let base = std::env::temp_dir();
        let pid = std::process::id();
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        for _ in 0..16 {
            let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
            let candidate = base.join(format!("blender-mcp-{pid}-{nanos}-{seq}"));
            match create_private_dir(&candidate) {
                Ok(()) => return Ok(Self { path: candidate }),
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(err) => {
                    return Err(format!(
                        "failed to create isolated job temp directory {}: {err}",
                        candidate.display()
                    ));
                }
            }
        }
        Err("failed to create isolated job temp directory after retries".to_string())
    }
}

impl Drop for JobTempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn create_private_dir(path: &Path) -> std::io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)
}

pub(crate) fn prepare_blender_command(
    args: &[String],
    effective_cwd: &Path,
) -> Result<(Command, JobTempDir), String> {
    let job_tmp = JobTempDir::create()?;
    let mut cmd = Command::new("blender");
    cmd.args(args);
    cmd.current_dir(effective_cwd);
    for (key, _) in std::env::vars_os() {
        if let Some(name) = key.to_str()
            && should_scrub_env_var(name)
        {
            cmd.env_remove(&key);
        }
    }
    cmd.env("TMPDIR", &job_tmp.path);
    cmd.env("TEMP", &job_tmp.path);
    cmd.env("TMP", &job_tmp.path);
    Ok((cmd, job_tmp))
}

fn should_scrub_env_var(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    SCRUBBED_EXACT.contains(&upper.as_str())
        || SCRUBBED_PREFIXES
            .iter()
            .any(|prefix| upper.starts_with(prefix))
        || SCRUBBED_SUFFIXES
            .iter()
            .any(|suffix| upper.ends_with(suffix))
}
