use crate::{
    CmdResult, ProgressReporter, ToolMode, serialize_execution, serialize_execution_for_mode,
    serialize_json_execution,
};
use std::{
    ffi::OsString,
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::Duration,
};

const DIRECTORY_PATH: &str = "RUST_MCP_DIRECTORY_PATH";

fn canonical_regular_executable(candidate: &Path) -> Option<PathBuf> {
    let executable = candidate.canonicalize().ok()?;
    let metadata = fs::metadata(&executable).ok()?;
    if !metadata.is_file() || !has_executable_mode(&metadata) {
        return None;
    }
    Some(executable)
}

#[cfg(unix)]
fn has_executable_mode(metadata: &fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;

    metadata.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn has_executable_mode(_metadata: &fs::Metadata) -> bool {
    true
}

fn resolve_companion(binary: &str, startup_cwd: &Path) -> anyhow::Result<PathBuf> {
    let filename = format!("{binary}{}", std::env::consts::EXE_SUFFIX);
    if let Some(path) = std::env::var_os("PATH") {
        for directory in std::env::split_paths(&path) {
            let directory = if directory.as_os_str().is_empty() {
                startup_cwd.to_owned()
            } else if directory.is_absolute() {
                directory
            } else {
                startup_cwd.join(directory)
            };
            if let Some(executable) = canonical_regular_executable(&directory.join(&filename)) {
                return Ok(executable);
            }
        }
    }

    let sibling = std::env::current_exe()?.with_file_name(&filename);
    if let Some(executable) = canonical_regular_executable(&sibling) {
        return Ok(executable);
    }

    anyhow::bail!(
        "Missing companion CLI {filename}; place it on PATH or install it beside the MCP binary"
    )
}

fn cli_environment() -> Vec<(OsString, OsString)> {
    let mut environment: Vec<(OsString, OsString)> = std::env::vars_os()
        .filter(|(name, _)| {
            name != DIRECTORY_PATH
                && name != "RUST_MCP_CLI"
                && name != crate::output::OUTPUT_FORMAT_ENV
                && name != crate::cli_cancel::CANCEL_FILE
        })
        .collect();
    environment.push(("RUST_MCP_CLI".into(), "1".into()));
    environment
}

/// Literal arguments for the server-owned CLI. Begin with ["--help"].
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CliCommandRequest {
    pub args: Vec<String>,
}

/// A trusted companion executable, immutable startup options and working directory.
/// Requests can select commands, never the executable or startup configuration.
#[derive(Clone)]
pub struct CliWrapper {
    executable: PathBuf,
    startup_args: Vec<String>,
    protected_flags: Vec<&'static str>,
    cwd: PathBuf,
    timeout: Duration,
    prefix: &'static str,
    environment: Vec<(OsString, OsString)>,
    directory: Option<Arc<File>>,
    _startup_files: Vec<Arc<tempfile::NamedTempFile>>,
}

impl CliWrapper {
    pub fn new(
        binary: &str,
        startup_args: Vec<String>,
        protected_flags: Vec<&'static str>,
        timeout: Duration,
        prefix: &'static str,
    ) -> anyhow::Result<Self> {
        let startup_cwd = std::env::current_dir()?.canonicalize()?;
        let executable = resolve_companion(binary, &startup_cwd)?;
        Ok(Self::build(
            executable,
            startup_args,
            protected_flags,
            timeout,
            prefix,
            cli_environment(),
            startup_cwd,
        ))
    }

    /// Trusted startup construction for library consumers. MCP adapters use
    /// `new` with a fixed companion name; no executable path is a tool parameter.
    pub fn from_executable(
        executable: &std::path::Path,
        startup_args: Vec<String>,
        protected_flags: Vec<&'static str>,
        timeout: Duration,
        prefix: &'static str,
    ) -> anyhow::Result<Self> {
        let executable = executable.canonicalize()?;
        anyhow::ensure!(
            executable.is_file(),
            "Companion CLI must be a regular executable file"
        );
        let environment = cli_environment();
        let cwd = std::env::current_dir()?.canonicalize()?;
        Ok(Self::build(
            executable,
            startup_args,
            protected_flags,
            timeout,
            prefix,
            environment,
            cwd,
        ))
    }

    fn build(
        executable: PathBuf,
        startup_args: Vec<String>,
        protected_flags: Vec<&'static str>,
        timeout: Duration,
        prefix: &'static str,
        environment: Vec<(OsString, OsString)>,
        cwd: PathBuf,
    ) -> Self {
        Self {
            executable,
            startup_args,
            protected_flags,
            cwd,
            timeout,
            prefix,
            environment,
            directory: None,
            _startup_files: Vec::new(),
        }
    }

    /// Set a trusted startup environment value without modifying process-global
    /// environment. This is not exposed through command requests.
    pub fn with_environment(mut self, name: &str, value: &str) -> Self {
        self.environment.retain(|(key, _)| key != name);
        self.environment.push((name.into(), value.into()));
        self
    }

    /// Request JSON presentation from the trusted companion CLI.
    pub fn with_json_output(self) -> Self {
        self.with_environment(crate::output::OUTPUT_FORMAT_ENV, "json")
    }

    pub fn with_directory(mut self, directory: File, path: &str) -> anyhow::Result<Self> {
        anyhow::ensure!(
            directory.metadata()?.is_dir(),
            "Inherited capability must be a directory"
        );
        self.directory = Some(Arc::new(directory));
        self.environment.push((DIRECTORY_PATH.into(), path.into()));
        Ok(self)
    }

    pub fn with_ca(self, flag: &str, path: Option<&str>) -> anyhow::Result<Self> {
        if let Some(path) = path {
            let bytes = std::fs::read(path)
                .map_err(|_| anyhow::anyhow!("Cannot read configured CA certificate"))?;
            self.with_startup_file(flag, &bytes)
        } else {
            Ok(self)
        }
    }

    /// Replace one protected startup flag/value pair with a private immutable
    /// snapshot. The owner is shared by wrapper clones and survives every child
    /// invocation for the wrapper's lifetime.
    pub fn with_startup_file(mut self, flag: &str, bytes: &[u8]) -> anyhow::Result<Self> {
        anyhow::ensure!(
            self.protected_flags.contains(&flag),
            "Startup file option {flag} must be pinned"
        );
        let positions: Vec<_> = self
            .startup_args
            .iter()
            .enumerate()
            .filter_map(|(index, argument)| {
                let name = argument
                    .split_once('=')
                    .map_or(argument.as_str(), |(name, _)| name);
                (name == flag).then_some(index)
            })
            .collect();
        anyhow::ensure!(
            positions.len() == 1 && self.startup_args[positions[0]] == flag,
            "Startup file option {flag} must appear exactly once as a separate flag/value pair"
        );
        let value_index = positions[0] + 1;
        anyhow::ensure!(
            value_index < self.startup_args.len(),
            "Startup file option {flag} is missing its value"
        );

        let mut snapshot = tempfile::NamedTempFile::new()?;
        snapshot.write_all(bytes)?;
        snapshot.flush()?;
        self.startup_args[value_index] = snapshot
            .path()
            .to_str()
            .ok_or_else(|| anyhow::anyhow!("Startup snapshot temporary directory must be UTF-8"))?
            .to_owned();
        self._startup_files.push(Arc::new(snapshot));
        Ok(self)
    }

    /// Omit one trusted protected startup flag/value pair without changing the
    /// pinned executable, environment, cwd, capabilities or startup-file owners.
    pub fn without_startup_option(mut self, flag: &str) -> anyhow::Result<Self> {
        anyhow::ensure!(
            self.protected_flags.contains(&flag),
            "Startup option {flag} must be pinned"
        );
        let positions: Vec<_> = self
            .startup_args
            .iter()
            .enumerate()
            .filter_map(|(index, argument)| {
                let name = argument
                    .split_once('=')
                    .map_or(argument.as_str(), |(name, _)| name);
                (name == flag).then_some(index)
            })
            .collect();
        anyhow::ensure!(
            positions.len() == 1 && self.startup_args[positions[0]] == flag,
            "Startup option {flag} must appear exactly once as a separate flag/value pair"
        );
        let flag_index = positions[0];
        let value_index = flag_index + 1;
        anyhow::ensure!(
            value_index < self.startup_args.len(),
            "Startup option {flag} is missing its value"
        );
        let value = &self.startup_args[value_index];
        let value_name = value
            .split_once('=')
            .map_or(value.as_str(), |(name, _)| name);
        anyhow::ensure!(
            !value.is_empty()
                && !value.starts_with('-')
                && !self.protected_flags.contains(&value_name),
            "Startup option {flag} must be followed by its separate value"
        );

        self.startup_args.drain(flag_index..=value_index);
        Ok(self)
    }

    pub async fn execute(
        &self,
        args: &[String],
        progress: Option<Arc<dyn ProgressReporter>>,
    ) -> CmdResult {
        self.execute_with_cancellation(args, progress, tokio_util::sync::CancellationToken::new())
            .await
    }

    async fn execute_with_cancellation(
        &self,
        args: &[String],
        progress: Option<Arc<dyn ProgressReporter>>,
        cancellation: tokio_util::sync::CancellationToken,
    ) -> CmdResult {
        if args.len() > 256
            || args.iter().map(String::len).sum::<usize>() > 64 * 1024
            || args.iter().any(|arg| arg.contains('\0'))
        {
            return CmdResult::err("CLI arguments exceed the safe count/byte limit or contain NUL");
        }
        if std::env::current_dir()
            .and_then(|cwd| cwd.canonicalize())
            .ok()
            .as_ref()
            != Some(&self.cwd)
        {
            return CmdResult::err(
                "Server root pathname changed; its startup directory was moved or is unavailable. Reconnect or restart only this MCP server from the intended checkout.",
            );
        }
        for argument in args {
            let flag = argument.split('=').next().unwrap_or(argument);
            if self.protected_flags.contains(&flag) {
                return CmdResult::err(format!(
                    "Startup option {flag} is pinned by the MCP server and cannot be overridden; use --help for commands."
                ));
            }
        }
        let mut command = tokio::process::Command::new(&self.executable);
        // Inherit the process's pinned working directory, rather than reopening
        // its pathname (which could now identify a replacement directory).
        command
            .env_clear()
            .envs(self.environment.iter().cloned())
            .args(&self.startup_args)
            .args(args);
        let stdin = match &self.directory {
            Some(directory) => match directory.try_clone() {
                Ok(file) => Stdio::from(file),
                Err(error) => {
                    return CmdResult::err(format!("Cannot transfer pinned directory: {error}"));
                }
            },
            None => Stdio::null(),
        };
        crate::cli_cancel::execute(
            command,
            stdin,
            self.prefix,
            self.timeout,
            progress,
            cancellation,
        )
        .await
    }

    pub async fn run(
        &self,
        args: &[String],
        progress: Option<Arc<dyn ProgressReporter>>,
    ) -> String {
        serialize_execution(self.execute(args, progress).await)
    }

    /// Erase the execution future at the shared boundary: adapters only await a
    /// command result, not a copy of the subprocess lifecycle state machine.
    pub fn run_cancellable<'a>(
        &'a self,
        args: &'a [String],
        progress: Option<Arc<dyn ProgressReporter>>,
        cancellation: tokio_util::sync::CancellationToken,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = String> + Send + 'a>> {
        Box::pin(async move {
            serialize_execution(
                self.execute_with_cancellation(args, progress, cancellation)
                    .await,
            )
        })
    }

    /// Execute a CLI command and present its result according to the tool mode.
    pub fn run_cancellable_for_mode<'a>(
        &'a self,
        mode: ToolMode,
        args: &'a [String],
        progress: Option<Arc<dyn ProgressReporter>>,
        cancellation: tokio_util::sync::CancellationToken,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = String> + Send + 'a>> {
        Box::pin(async move {
            serialize_execution_for_mode(
                self.execute_with_cancellation(args, progress, cancellation)
                    .await,
                mode,
            )
        })
    }

    /// Return successful domain JSON directly, or a JSON execution envelope.
    pub fn run_domain_json_cancellable<'a>(
        &'a self,
        args: &'a [String],
        progress: Option<Arc<dyn ProgressReporter>>,
        cancellation: tokio_util::sync::CancellationToken,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = String> + Send + 'a>> {
        Box::pin(async move {
            let mut result = self
                .execute_with_cancellation(args, progress, cancellation)
                .await;
            if result.output.len() == 1
                && result.status.is_none()
                && let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&result.output[0])
            {
                let direct_success = result.is_success() && result.stderr.is_empty();
                let structured_domain_failure =
                    result.exit_code == Some(1) && is_json_failure_payload(&parsed);
                if (direct_success || structured_domain_failure)
                    && crate::output::json_string_len(&result.output[0]) <= crate::MCP_TEXT_LIMIT
                {
                    return result.output.remove(0);
                }
            }
            serialize_json_execution(result)
        })
    }

    pub fn check_configuration(
        &self,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<()>> + Send + '_>> {
        Box::pin(async move {
            let result = self.execute(&["check-config".into()], None).await;
            anyhow::ensure!(
                result.is_success(),
                "CLI startup configuration failed: {}; {}",
                result.error.as_deref().unwrap_or("nonzero exit"),
                result.stderr.join("\n")
            );
            Ok(())
        })
    }
}

/// Transfer a directory through the child's standard-input handle so it works
/// on Unix and Windows without leaking unrelated handles. CLI commands never
/// read user input from stdin. The marker is set only by the MCP wrapper.
pub fn inherited_directory() -> anyhow::Result<Option<(File, String)>> {
    let Some(path) = std::env::var_os(DIRECTORY_PATH) else {
        return Ok(None);
    };
    let path = path
        .into_string()
        .map_err(|_| anyhow::anyhow!("Inherited directory path must be UTF-8"))?;
    #[cfg(unix)]
    let file = {
        use std::os::fd::AsFd;
        File::from(std::io::stdin().as_fd().try_clone_to_owned()?)
    };
    #[cfg(windows)]
    let file = {
        use std::os::windows::io::AsHandle;
        File::from(std::io::stdin().as_handle().try_clone_to_owned()?)
    };
    anyhow::ensure!(
        file.metadata()?.is_dir(),
        "Inherited stdin is not a directory capability"
    );
    anyhow::ensure!(
        std::path::Path::new(&path).is_absolute(),
        "Inherited directory path must be absolute"
    );
    Ok(Some((file, path)))
}

fn is_json_failure_payload(value: &serde_json::Value) -> bool {
    let Some(object) = value.as_object() else {
        return false;
    };
    object.get("error").is_some_and(|v| !v.is_null())
        || object.get("status").is_some_and(|v| !v.is_null())
        || object.get("valid").and_then(serde_json::Value::as_bool) == Some(false)
        || object
            .get("issues")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|issues| !issues.is_empty())
}

/// Domain CLIs retain complete YAML/JSON values and signal unsuccessful operations
/// with a real nonzero process exit code. Help is printed by Clap itself.
pub fn emit_cli_output(text: &str) -> anyhow::Result<()> {
    std::io::stdout().lock().write_all(text.as_bytes())?;
    let failed = if crate::output::cli_json_output() {
        serde_json::from_str::<serde_json::Value>(text)
            .ok()
            .is_some_and(|value| is_json_failure_payload(&value))
    } else {
        // This text is emitted by our canonical YAML serializers, not an external
        // CLI or remote body. Inspect only their unindented diagnostic records;
        // reparsing a complete 16 MiB body would duplicate memory and delay cleanup.
        // Remote strings are scalar-quoted/indented by the serializer and cannot
        // introduce root records here.
        text.lines().any(|line| {
            (line.starts_with("error:") && line != "error: null")
                || (line.starts_with("status:") && line != "status: null")
                || line == "valid: false"
                || line == "issues:"
        })
    };
    anyhow::ensure!(!failed, "Command failed; see stdout diagnostics");
    Ok(())
}
