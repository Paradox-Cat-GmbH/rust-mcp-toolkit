#[cfg(unix)]
use super::RemoveRequest;
use cmd_mcp::resolve_effective_directory;
use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

#[cfg(unix)]
use rustix::fd::{AsFd, OwnedFd};
#[cfg(unix)]
use rustix::fs::{AtFlags, FileType, Mode, OFlags, openat, statat};
#[cfg(unix)]
use rustix::io::Errno;
#[cfg(unix)]
use std::ffi::CStr;
#[cfg(unix)]
use std::sync::Arc;

const DEFAULT_PROTECTED_NAME: &str = ".git";

#[cfg(unix)]
pub(crate) type SandboxRoot = Arc<OwnedFd>;

#[cfg(unix)]
/// Opens the per-request sandbox root: the canonicalized request directory as
/// a pinned no-follow directory handle. Every removal below the root is
/// fd-relative, so the canonical path is never re-resolved after this open.
fn open_request_root(path: &Path) -> Result<OwnedFd, String> {
    openat(
        rustix::fs::ABS,
        path,
        OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::empty(),
    )
    .map_err(|e| format!("failed to open sandbox root {}: {}", path.display(), e))
}

/// Resolves the request's removal root: the canonical path plus the pinned
/// no-follow handle opened from it.
#[cfg(unix)]
pub(crate) fn resolve_request_root(
    request: &RemoveRequest,
) -> Result<(SandboxRoot, PathBuf), String> {
    let path = resolve_effective_directory(request.cwd.as_deref())?;
    let fd = open_request_root(&path)?;
    Ok((Arc::new(fd), path))
}

pub(crate) fn validate_protected_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("protected names must not be empty".to_string());
    }

    let mut components = Path::new(name).components();
    match (components.next(), components.next()) {
        (Some(Component::Normal(_)), None) => Ok(()),
        _ => Err(format!(
            "invalid protected name {:?}: must be a single path component without separators, '.', or '..'",
            name
        )),
    }
}

fn normalize_protected_name(name: &str) -> String {
    name.to_ascii_lowercase()
}

pub(crate) fn validate_protected_names(protect: Vec<String>) -> Result<HashSet<String>, String> {
    let mut protected_set = HashSet::new();
    protected_set.insert(normalize_protected_name(DEFAULT_PROTECTED_NAME));

    for name in protect {
        validate_protected_name(&name)?;
        protected_set.insert(normalize_protected_name(&name));
    }

    Ok(protected_set)
}

fn reject_non_relative_request_path(path: &str) -> Result<(), String> {
    if path.is_empty() {
        return Err("path must not be empty".to_string());
    }

    // NUL is valid UTF-8, so it survives Path::components() and the
    // normalized spelling; the raw request spelling is scanned up front so
    // any NUL byte — in an intermediate component or the leaf — is rejected
    // before any filesystem resolution (rm-mcp/README.md "Relative paths
    // only" section).
    if path.as_bytes().contains(&b'\0') {
        return Err("path components may not contain NUL bytes".to_string());
    }

    // Path::components() normalizes interior '.' segments away ("a/./b"
    // reads as "a/b"), so the raw request spelling is scanned for '.' segments
    // before the normalized iteration below. The normalized iteration then
    // catches '..', absolute, and prefixed paths; because the raw scan already
    // rejects every '.' segment (including a leading one), the components()
    // CurDir branch can never fire and is intentionally absent.
    if path.split('/').any(|segment| segment == ".") {
        return Err("path may not contain '.' components".to_string());
    }

    for component in Path::new(path).components() {
        match component {
            Component::Normal(_) => {}
            Component::CurDir => unreachable!(
                "the raw '.'-segment scan above rejects every '.' spelling before components() runs"
            ),
            Component::ParentDir => return Err("path may not contain '..' components".to_string()),
            Component::RootDir | Component::Prefix(_) => {
                return Err("absolute or prefixed paths are not allowed".to_string());
            }
        }
    }

    Ok(())
}

fn is_protected_name(name: &str, protected: &HashSet<String>) -> bool {
    protected.contains(&normalize_protected_name(name))
}

pub(crate) fn validate_request_path(
    path: &str,
    protected: &HashSet<String>,
) -> Result<PathBuf, String> {
    reject_non_relative_request_path(path)?;

    let mut cleaned = PathBuf::new();
    for component in Path::new(path).components() {
        if let Component::Normal(name) = component {
            let name = name
                .to_str()
                .ok_or_else(|| "path components must be valid UTF-8".to_string())?;
            if is_protected_name(name, protected) {
                return Err(format!("path contains protected component: {}", name));
            }
            cleaned.push(name);
        }
    }

    if cleaned.as_os_str().is_empty() {
        return Err("path must name something below the sandbox root".to_string());
    }

    Ok(cleaned)
}

#[cfg(unix)]
pub(crate) fn is_protected_cstr(name: &CStr, protected: &HashSet<String>) -> bool {
    std::str::from_utf8(name.to_bytes()).is_ok_and(|name| is_protected_name(name, protected))
}

#[cfg(unix)]
pub(crate) fn is_dot_or_dotdot(name: &CStr) -> bool {
    matches!(name.to_bytes(), b"." | b"..")
}

#[cfg(unix)]
pub(crate) fn open_directory_child<Fd: AsFd, P: rustix::path::Arg>(
    dirfd: Fd,
    path: P,
) -> rustix::io::Result<OwnedFd> {
    openat(
        dirfd,
        path,
        OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::empty(),
    )
}

#[cfg(unix)]
pub(crate) fn reopen_directory(dirfd: &OwnedFd) -> Result<OwnedFd, String> {
    open_directory_child(dirfd, ".")
        .map_err(|e| format!("failed to reopen directory for rescans: {e}"))
}

/// Resolves the type of a scanned directory entry for the recursive scans
/// (rm-mcp/README.md "Type-specific unlink race resistance" section). The
/// type reported by readdir is trusted when it is known; a `DT_UNKNOWN` entry
/// is resolved with an fd-relative no-follow stat of the current entry
/// (never a path lookup, so it cannot be redirected through a symlink).
/// `Ok(None)` reports an entry that vanished between the scan and the stat
/// (ENOENT) — disappeared and skippable by both the recursive preflight and
/// the removal scan — while every other stat error is preserved for the
/// caller.
#[cfg(unix)]
pub(crate) fn classify_entry_type(
    dirfd: &OwnedFd,
    name: &CStr,
    ty: FileType,
) -> rustix::io::Result<Option<FileType>> {
    if ty != FileType::Unknown {
        return Ok(Some(ty));
    }

    match statat(dirfd, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => Ok(Some(FileType::from_raw_mode(stat.st_mode))),
        Err(Errno::NOENT) => Ok(None),
        Err(error) => Err(error),
    }
}

#[cfg(unix)]
fn relative_components(path: &Path) -> Vec<String> {
    path.components()
        .map(|component| match component {
            Component::Normal(name) => name.to_string_lossy().into_owned(),
            _ => unreachable!("path is validated before this function is called"),
        })
        .collect()
}

#[cfg(unix)]
pub(crate) fn resolve_parent_dir(
    root: &OwnedFd,
    relative: &Path,
) -> Result<(OwnedFd, String), String> {
    let mut components = relative_components(relative);
    let leaf = components
        .pop()
        .ok_or_else(|| "path must name something below the sandbox root".to_string())?;

    let mut current = reopen_directory(root)?;

    for component in components {
        current = open_directory_child(&current, component.as_str())
            .map_err(|e| format!("failed to open directory component {}: {}", component, e))?;
    }

    Ok((current, leaf))
}
