//! Confined native attachment staging and private, sanitized command output.
use cmd_mcp::{CmdResult, run_cmd_bounded, serialize_bounded};
use git_support::RepoIdentity;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
#[cfg(unix)]
use std::os::{
    fd::{FromRawFd, IntoRawFd},
    unix::{ffi::OsStrExt, fs::OpenOptionsExt},
};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;
use tempfile::{TempDir, tempdir};
use tokio::process::Command;

const MAX_ATTACHMENTS: usize = 5;
const MAX_ATTACHMENT_BYTES: u64 = 25 * 1024 * 1024;
const MAX_ATTACHMENT_TOTAL_BYTES: u64 = 50 * 1024 * 1024;
const SUPPORTED_ATTACHMENT_EXTENSIONS: &[&str] =
    &["png", "jpg", "jpeg", "gif", "webp", "mp4", "mov", "webm"];

#[cfg(unix)]
fn open_attachment_nofollow(
    root: &Path,
    root_handle: Option<&File>,
    relative: &Path,
) -> Result<File, String> {
    let components: Result<Vec<_>, String> =
        relative
            .components()
            .try_fold(Vec::new(), |mut components, component| {
                match component {
                    Component::Normal(name) => components.push(name.to_owned()),
                    Component::CurDir => {}
                    Component::ParentDir => {
                        return Err("attachment paths may not contain '..'".into());
                    }
                    Component::RootDir | Component::Prefix(_) => {
                        return Err("attachment paths must be relative to --upload-root".into());
                    }
                }
                Ok(components)
            });
    let components = components?;
    let names: Result<Vec<_>, String> = components
        .iter()
        .map(|component| {
            std::ffi::CString::new(component.as_bytes())
                .map_err(|_| "attachment path contains a NUL byte".into())
        })
        .collect();
    let names = names?;
    let mut directory = if let Some(root_handle) = root_handle {
        root_handle
            .try_clone()
            .map_err(|e| format!("cannot clone upload root handle: {e}"))?
            .into_raw_fd()
    } else {
        let root_name = std::ffi::CString::new(root.as_os_str().as_bytes())
            .map_err(|_| "attachment root contains a NUL byte")?;
        // SAFETY: `root_name` is NUL-terminated and remains alive for the call.
        unsafe {
            libc::open(
                root_name.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC | libc::O_NOFOLLOW,
            )
        }
    };
    if directory < 0 {
        return Err(format!("cannot open upload root {}", root.display()));
    }
    for (index, name) in names.iter().enumerate() {
        let is_last = index + 1 == components.len();
        // O_NONBLOCK prevents a malicious FIFO from hanging before the file-type check.
        let flags = libc::O_RDONLY
            | libc::O_CLOEXEC
            | libc::O_NOFOLLOW
            | libc::O_NONBLOCK
            | if is_last { 0 } else { libc::O_DIRECTORY };
        // SAFETY: `directory` is an owned open fd and `name` is a NUL-terminated component.
        let next = unsafe { libc::openat(directory, name.as_ptr(), flags) };
        // SAFETY: `directory` is owned here and is closed exactly once before it is replaced.
        unsafe {
            libc::close(directory);
        }
        if next < 0 {
            return Err(format!(
                "cannot securely open attachment component {}",
                name.to_string_lossy()
            ));
        }
        directory = next;
        if is_last {
            // SAFETY: `directory` is the successful openat result; ownership transfers to File.
            return Ok(unsafe { File::from_raw_fd(directory) });
        }
    }
    // SAFETY: `directory` is the owned root descriptor and no earlier return transferred it.
    unsafe {
        libc::close(directory);
    }
    Err("attachment path is empty".into())
}

#[cfg(not(unix))]
fn open_attachment_nofollow(
    _root: &Path,
    _root_handle: Option<&File>,
    _relative: &Path,
) -> Result<File, String> {
    Err("attachment uploads are unsupported on this platform".into())
}

pub(super) struct PreparedAttachmentUpload {
    _staging_dir: TempDir,
    staged_paths: Vec<PathBuf>,
}

/// Copy from no-follow descriptors to private immutable-to-the-caller paths.
/// Keep TempDir alive through the command; every return path cleans up copies.
pub(super) fn prepare_attachment_upload(
    upload_root: &Path,
    root_handle: Option<&File>,
    repo: &RepoIdentity,
    attachments: &[String],
) -> Result<Option<PreparedAttachmentUpload>, String> {
    if attachments.is_empty() {
        return Ok(None);
    }
    if attachments.len() > MAX_ATTACHMENTS {
        return Err(format!("at most {MAX_ATTACHMENTS} attachments are allowed"));
    }
    if repo.host != "github.com" {
        return Err("attachments require github.com; native gh --attach does not support enterprise repositories".into());
    }
    let staging_dir =
        tempdir().map_err(|e| format!("cannot create private upload staging directory: {e}"))?;
    let mut declared_total_bytes = 0u64;
    let mut actual_total_bytes = 0u64;
    let mut staged_paths = Vec::with_capacity(attachments.len());
    for (index, attachment) in attachments.iter().enumerate() {
        let relative = Path::new(attachment);
        if relative.as_os_str().is_empty() || relative.is_absolute() {
            return Err(format!(
                "attachment path must be relative to --upload-root: {attachment}"
            ));
        }
        if relative
            .components()
            .any(|component| matches!(component, Component::ParentDir))
        {
            return Err(format!(
                "attachment path may not contain traversal: {attachment}"
            ));
        }
        let extension = relative
            .extension()
            .and_then(|extension| extension.to_str())
            .filter(|extension| {
                SUPPORTED_ATTACHMENT_EXTENSIONS
                    .iter()
                    .any(|allowed| extension.eq_ignore_ascii_case(allowed))
            })
            .ok_or_else(|| format!("unsupported attachment extension: {attachment}"))?;
        let mut source = open_attachment_nofollow(upload_root, root_handle, relative)?;
        let metadata = source
            .metadata()
            .map_err(|e| format!("cannot stat attachment {attachment}: {e}"))?;
        if !metadata.is_file() {
            return Err(format!("attachment is not a regular file: {attachment}"));
        }
        if metadata.len() > MAX_ATTACHMENT_BYTES {
            return Err(format!(
                "attachment exceeds the per-file limit of {MAX_ATTACHMENT_BYTES} bytes: {attachment}"
            ));
        }
        declared_total_bytes = declared_total_bytes
            .checked_add(metadata.len())
            .ok_or("attachment size total overflow")?;
        if declared_total_bytes > MAX_ATTACHMENT_TOTAL_BYTES {
            return Err(format!(
                "attachments exceed the aggregate limit of {MAX_ATTACHMENT_TOTAL_BYTES} bytes"
            ));
        }
        let mut contents = Vec::with_capacity(metadata.len().min(MAX_ATTACHMENT_BYTES) as usize);
        Read::by_ref(&mut source)
            .take(MAX_ATTACHMENT_BYTES + 1)
            .read_to_end(&mut contents)
            .map_err(|e| format!("cannot read attachment {attachment}: {e}"))?;
        if contents.len() as u64 > MAX_ATTACHMENT_BYTES {
            return Err(format!(
                "attachment grew beyond the per-file limit: {attachment}"
            ));
        }
        actual_total_bytes = actual_total_bytes
            .checked_add(contents.len() as u64)
            .ok_or("attachment size total overflow")?;
        if actual_total_bytes > MAX_ATTACHMENT_TOTAL_BYTES {
            return Err(format!(
                "attachments exceed the aggregate limit of {MAX_ATTACHMENT_TOTAL_BYTES} bytes"
            ));
        }
        let staged_path = staging_dir
            .path()
            .join(format!("attachment-{index}.{extension}"));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        options.mode(0o600);
        let mut staged = options
            .open(&staged_path)
            .map_err(|e| format!("cannot create staged attachment: {e}"))?;
        staged
            .write_all(&contents)
            .map_err(|e| format!("cannot stage attachment {attachment}: {e}"))?;
        staged_paths.push(staged_path);
    }
    Ok(Some(PreparedAttachmentUpload {
        _staging_dir: staging_dir,
        staged_paths,
    }))
}

const MAX_UPLOAD_DIAGNOSTIC_BYTES: usize = 1024;
const UPLOAD_REDACTED: &str = "[REDACTED]";

fn truncate_utf8_beginning(value: &str, max_bytes: usize) -> String {
    if value.len() <= max_bytes {
        return value.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !value.is_char_boundary(end) {
        end -= 1;
    }
    value[..end].to_string()
}

fn redact_upload_credentials(text: &str) -> String {
    let mut credentials = [
        "GH_SESSION_TOKEN",
        "GH_TOKEN",
        "GITHUB_TOKEN",
        "GH_ENTERPRISE_TOKEN",
        "GITHUB_ENTERPRISE_TOKEN",
    ]
    .into_iter()
    .filter_map(|variable| std::env::var(variable).ok())
    .filter(|secret| !secret.is_empty())
    .collect::<Vec<_>>();
    credentials.sort_by_key(|secret| std::cmp::Reverse(secret.len()));

    let mut redacted = text.to_string();
    for secret in credentials {
        let json = serde_json::to_string(&secret).expect("credential string is JSON-serializable");
        let json_escaped = &json[1..json.len() - 1];
        let percent_encoded = percent_encode_credential(&secret, true);
        let percent_encoded_lowercase = percent_encode_credential(&secret, false);
        for representation in [
            secret.as_str(),
            json_escaped,
            percent_encoded.as_str(),
            percent_encoded_lowercase.as_str(),
        ] {
            if !representation.is_empty() {
                redacted = redacted.replace(representation, UPLOAD_REDACTED);
            }
        }
    }
    redacted
}

fn percent_encode_credential(secret: &str, uppercase: bool) -> String {
    let digits = if uppercase {
        b"0123456789ABCDEF"
    } else {
        b"0123456789abcdef"
    };
    let mut encoded = String::with_capacity(secret.len());
    for byte in secret.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(char::from(byte));
        } else {
            encoded.push('%');
            encoded.push(char::from(digits[(byte >> 4) as usize]));
            encoded.push(char::from(digits[(byte & 0x0f) as usize]));
        }
    }
    encoded
}

fn single_line_upload_detail(value: &str) -> String {
    let mut rendered = String::with_capacity(value.len());
    let mut pending_separator = false;
    for character in value.chars() {
        if character == '\n' || character == '\r' {
            pending_separator = true;
        } else if character.is_control() {
            if !rendered.ends_with(' ') && !rendered.ends_with("; ") {
                rendered.push(' ');
            }
        } else {
            if pending_separator {
                if !rendered.is_empty() && !rendered.ends_with("; ") {
                    rendered.push_str("; ");
                }
                pending_separator = false;
            }
            rendered.push(character);
        }
    }
    let mut collapsed = rendered.replace("; ; ", "; ");
    while collapsed.contains("; ; ") {
        collapsed = collapsed.replace("; ; ", "; ");
    }
    collapsed
        .trim()
        .trim_matches([';', ',', ' '])
        .trim()
        .to_string()
}

fn sanitized_upload_failure_detail(
    stderr: &str,
    stdout: &str,
    staged_paths: &[PathBuf],
) -> Option<String> {
    let raw = if stderr.trim().is_empty() {
        stdout.trim()
    } else {
        stderr.trim()
    };
    if raw.is_empty() {
        return None;
    }
    let mut staged_redacted = raw.to_string();
    for path in staged_paths {
        let display = path.to_string_lossy();
        if !display.is_empty() {
            staged_redacted = staged_redacted.replace(display.as_ref(), UPLOAD_REDACTED);
        }
        if let Some(parent) = path.parent() {
            let display = parent.to_string_lossy();
            if !display.is_empty() {
                staged_redacted = staged_redacted.replace(display.as_ref(), UPLOAD_REDACTED);
            }
        }
    }
    let redacted = redact_upload_credentials(&staged_redacted);
    let single_line = single_line_upload_detail(&redacted);
    let bounded = truncate_utf8_beginning(&single_line, MAX_UPLOAD_DIAGNOSTIC_BYTES);
    let bounded = bounded
        .trim()
        .trim_matches([';', ',', ' '])
        .trim()
        .to_string();
    if bounded.is_empty() {
        None
    } else {
        Some(bounded)
    }
}

pub(super) fn add_attachment_args(cmd: &mut Command, prepared: &PreparedAttachmentUpload) {
    for path in &prepared.staged_paths {
        cmd.arg("--attach").arg(path);
    }
}

pub(super) async fn run_attachment_write(
    cmd: &mut Command,
    prepared: &PreparedAttachmentUpload,
    tool: &str,
    timeout: Duration,
) -> String {
    const WARNING: &str = "The issue or pull request may already have been created or updated, and some attachments may have uploaded. Inspect GitHub before retrying; do not retry blindly. Requires native gh --attach support (gh 2.99.0+), authenticated via gh auth login or GH_TOKEN/GITHUB_TOKEN/GH_ENTERPRISE_TOKEN/GITHUB_ENTERPRISE_TOKEN.";
    let output = match run_cmd_bounded(cmd, tool, timeout, 64 * 1024).await {
        Ok(output) => output,
        Err(error) => {
            let detail = sanitized_upload_failure_detail(&error, "", &prepared.staged_paths)
                .unwrap_or_default();
            return serialize_bounded(CmdResult::err(format!("{detail}; {WARNING}")));
        }
    };
    if !output.success || output.stdout_overflow || output.stderr_overflow {
        let mut detail =
            sanitized_upload_failure_detail(&output.stderr, &output.stdout, &prepared.staged_paths)
                .unwrap_or_else(|| "no diagnostic output".into());
        if output.stdout_overflow || output.stderr_overflow {
            detail = format!("command output exceeded the 64 KiB per-stream bound; {detail}");
        }
        let mut result = CmdResult::err(format!("{tool} --attach failed: {detail}; {WARNING}"));
        if let Some(stdout) =
            sanitized_upload_failure_detail("", &output.stdout, &prepared.staged_paths)
        {
            result.output = vec![stdout];
        }
        return serialize_bounded(result);
    }
    let stdout = sanitized_upload_failure_detail("", &output.stdout, &prepared.staged_paths)
        .unwrap_or_default();
    let stderr = sanitized_upload_failure_detail(&output.stderr, "", &prepared.staged_paths)
        .unwrap_or_default();
    serialize_bounded(CmdResult {
        output: if stdout.is_empty() {
            vec![]
        } else {
            vec![stdout]
        },
        stderr: if stderr.is_empty() {
            vec![]
        } else {
            vec![stderr]
        },
        exit_code: Some(0),
        ..CmdResult::default()
    })
}
