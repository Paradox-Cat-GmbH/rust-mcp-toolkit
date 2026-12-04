#[cfg(unix)]
use super::{is_dot_or_dotdot, open_directory_child, reopen_directory};
#[cfg(unix)]
use cmd_mcp::run_cmd_bounded_with_stdin;
#[cfg(unix)]
use git_support::{RepoIdentity, parse_origin};
#[cfg(unix)]
use std::path::{Component, Path};
#[cfg(unix)]
use std::time::Duration;
#[cfg(unix)]
use tokio::process::Command;

#[cfg(unix)]
use rustix::fd::OwnedFd;
#[cfg(unix)]
use rustix::fs::{Dir, FileType, Mode, OFlags, fstat, openat};
#[cfg(unix)]
use rustix::io::Errno;

/// Returns true when the environment variable name is a Git override that
/// must not reach child git processes: every inherited `GIT_*` variable can
/// redirect repository discovery or inject config values, including the
/// dynamically named `GIT_CONFIG_KEY_<N>` / `GIT_CONFIG_VALUE_<N>` pairs.
/// Non-Git environment such as PATH and HOME is retained.
fn is_git_environment_override(name: &std::ffi::OsStr) -> bool {
    name.as_encoded_bytes().starts_with(b"GIT_")
}

/// Builds a git subprocess command with a sanitized environment: all
/// inherited `GIT_*` variables (GIT_DIR, GIT_WORK_TREE, GIT_COMMON_DIR,
/// GIT_CONFIG_COUNT, GIT_CONFIG_PARAMETERS, dynamically named
/// GIT_CONFIG_KEY_*/VALUE_*, ...) are removed so they cannot redirect
/// repository discovery or inject configuration, while non-Git environment
/// such as PATH is retained. This is the only git command constructor used by
/// rm-mcp; it serves the per-request repository gate's origin parse (the
/// pinned config bytes fed to `git config --file -`). Deletion itself is
/// filesystem-only and spawns no subprocess at all.
#[cfg(unix)]
fn git_command() -> Command {
    let mut cmd = Command::new("git");
    for (name, _) in std::env::vars_os() {
        if is_git_environment_override(&name) {
            cmd.env_remove(name);
        }
    }
    cmd
}

/// Upper bound for the repository `config` file read through the pinned
/// common Git directory handle. Oversized or unreadable config fails closed;
/// the same bound applies to the config bytes fed to the child parser.
#[cfg(unix)]
const MAX_REPO_CONFIG_BYTES: usize = 128 * 1024;

/// Reads the configured values of `remote.origin.url` from the repository's
/// own `config` file only (rm-mcp/README.md "Request repository
/// authorization" section). The config bytes are read through the
/// already-open, pinned common Git directory handle with no-follow opens —
/// never through a mutable path string — and parsed by a bounded
/// `git config --file - --no-includes --get-all remote.origin.url` subprocess
/// fed those pinned bytes on stdin. `--file -` scopes the read to exactly the
/// supplied bytes, and `--no-includes` explicitly disables
/// `include`/`includeIf` expansion, so global/system config, include-expanded
/// values, `url.*.insteadOf` rewrites, and inherited GIT_* overrides can
/// neither supply nor replace the identity. The child runs with the
/// centralized GIT_* sanitization ([`git_command`]) and the bounded child
/// pattern with timeout and kill/wait cleanup
/// ([`run_cmd_bounded_with_stdin`]); the stdin feed itself is bounded by
/// [`MAX_REPO_CONFIG_BYTES`]. Absence (a key with no value, or no config
/// file) returns `None`; every other failure (unreadable or oversized config,
/// malformed config syntax, output overflow, timeout) is blocking rather than
/// being mistaken for a missing default.
#[cfg(unix)]
async fn read_pinned_common_config_origin_values(
    common_fd: &OwnedFd,
    timeout: Duration,
) -> Result<Option<Vec<String>>, String> {
    let config_bytes = match open_git_admin_entry(common_fd, "config") {
        Ok((fd, FileType::RegularFile)) => {
            read_bounded_fd_bytes(&fd, "config", MAX_REPO_CONFIG_BYTES)?
        }
        Ok((_fd, file_type)) => {
            return Err(format!(
                "the repository config entry is not a regular file ({file_type:?}); refusing"
            ));
        }
        Err(Errno::NOENT) => Vec::new(),
        Err(error) => {
            return Err(format!(
                "failed to open the repository config file: {error}"
            ));
        }
    };

    let mut cmd = git_command();
    cmd.arg("config")
        .arg("--file")
        .arg("-")
        .arg("--no-includes")
        .arg("--get-all")
        .arg("remote.origin.url");
    let command_name = "git config --file - --no-includes --get-all remote.origin.url";
    let output =
        run_cmd_bounded_with_stdin(&mut cmd, command_name, timeout, 64 * 1024, &config_bytes)
            .await
            .map_err(|error| format!("{error}; failed to resolve origin remote"))?;
    if !output.success {
        if output.stdout.trim().is_empty() && output.stderr.trim().is_empty() {
            return Ok(None);
        }
        let stderr = output.stderr.trim();
        return Err(if stderr.is_empty() {
            "Failed to resolve origin remote".to_string()
        } else {
            format!("Failed to resolve origin remote: {stderr}")
        });
    }
    if output.stdout_overflow || output.stderr_overflow {
        return Err("origin remote output exceeded the bounded protocol limit".to_string());
    }

    let values = output
        .stdout
        .lines()
        .map(str::trim)
        .map(str::to_string)
        .collect::<Vec<_>>();
    if values.is_empty() || values.iter().any(String::is_empty) {
        return Err("Failed to resolve origin remote: configured value is empty".to_string());
    }
    Ok(Some(values))
}

/// Opens a Git administrative entry (the repository `config` file or the
/// sandbox's own `.git` directory) beneath an already-open handle with
/// no-follow, non-blocking semantics and reports its exact file type.
/// `O_NONBLOCK` guarantees that opening a FIFO or other special entry can
/// never block waiting for a peer.
#[cfg(unix)]
fn open_git_admin_entry(
    dirfd: &OwnedFd,
    name: &str,
) -> Result<(OwnedFd, FileType), rustix::io::Errno> {
    let fd = openat(
        dirfd,
        name,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
        Mode::empty(),
    )?;
    let stat = fstat(&fd)?;
    let file_type = FileType::from_raw_mode(stat.st_mode);
    Ok((fd, file_type))
}

/// Reads the entire bounded contents of an already-open regular file handle.
/// Oversized content fails closed.
#[cfg(unix)]
fn read_bounded_fd_bytes(fd: &OwnedFd, name: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
    let mut content = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        match rustix::io::read(fd, &mut buf) {
            Ok(0) => break,
            Ok(n) => {
                content.extend_from_slice(&buf[..n]);
                if content.len() > max_bytes {
                    return Err(format!("{name} metadata exceeds the bounded read limit"));
                }
            }
            Err(error) => return Err(format!("failed to read {name} metadata: {error}")),
        }
    }
    Ok(content)
}

/// The pinned authorization handle chain captured per request for the
/// `--allow-repo` gate (rm-mcp/README.md "Request repository authorization"
/// section): the common Git directory handle is the ONLY anchor the origin
/// authorization reads through. A linked checkout also retains the exact
/// administrative directory and root `.git` file whose relationship was
/// validated, until that origin read finishes. Absolute metadata paths are
/// never reopened after capture, so later relocation cannot change the
/// authorization decision.
#[cfg(unix)]
struct PinnedRepositoryAuthorization {
    common_dir: OwnedFd,
    _worktree_admin_dir: Option<OwnedFd>,
    _worktree_gitfile: Option<OwnedFd>,
}

/// Maximum size of each linked-worktree metadata file read by the gate. These
/// files contain only paths, so the bound is intentionally much smaller than
/// the repository config limit.
#[cfg(unix)]
const MAX_GIT_METADATA_BYTES: usize = 8 * 1024;

/// Reads a linked-worktree metadata entry through an already-open directory
/// handle. Entries must be regular files and are opened with the shared
/// no-follow, non-blocking flags, so a symlink or special file fails closed.
#[cfg(unix)]
fn read_linked_worktree_metadata(dirfd: &OwnedFd, name: &str) -> Result<Vec<u8>, String> {
    let (fd, file_type) = open_git_admin_entry(dirfd, name)
        .map_err(|error| format!("failed to open linked-worktree {name} metadata: {error}"))?;
    if file_type != FileType::RegularFile {
        return Err(format!(
            "linked-worktree {name} metadata is not a regular file ({file_type:?}); refusing"
        ));
    }
    read_bounded_fd_bytes(&fd, name, MAX_GIT_METADATA_BYTES)
}

/// Parses one UTF-8 path line, allowing the single final newline Git writes
/// while rejecting embedded newlines, carriage returns, NULs, and empty
/// values instead of trimming potentially significant path bytes.
#[cfg(unix)]
fn parse_git_metadata_path(bytes: &[u8], name: &str) -> Result<String, String> {
    let value = std::str::from_utf8(bytes)
        .map_err(|_| format!("linked-worktree {name} metadata is not valid UTF-8"))?;
    let value = value.strip_suffix('\n').unwrap_or(value);
    if value.is_empty()
        || value.contains('\n')
        || value.contains('\r')
        || value.as_bytes().contains(&b'\0')
    {
        return Err(format!("malformed linked-worktree {name} metadata"));
    }
    Ok(value.to_string())
}

#[cfg(unix)]
fn parse_gitfile_admin_path(bytes: &[u8]) -> Result<String, String> {
    let value = parse_git_metadata_path(bytes, ".git gitfile")?;
    value
        .strip_prefix("gitdir: ")
        .filter(|path| !path.is_empty())
        .map(str::to_string)
        .ok_or_else(|| "malformed linked-worktree .git gitfile".to_string())
}

#[cfg(unix)]
fn open_filesystem_root() -> Result<OwnedFd, String> {
    openat(
        rustix::fs::ABS,
        "/",
        OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::empty(),
    )
    .map_err(|error| format!("failed to open filesystem root for Git metadata: {error}"))
}

/// Opens a metadata directory path one component at a time from a pinned
/// base (for relative paths) or the pinned filesystem root (for absolute
/// paths). No component is resolved through a symlink and no canonicalized
/// metadata string is reopened.
#[cfg(unix)]
fn open_metadata_directory_path(
    base: &OwnedFd,
    path: &str,
    description: &str,
) -> Result<OwnedFd, String> {
    if path.is_empty() || path.as_bytes().contains(&b'\0') {
        return Err(format!("malformed linked-worktree {description} path"));
    }

    let path = Path::new(path);
    let mut current = if path.is_absolute() {
        open_filesystem_root()?
    } else {
        reopen_directory(base)?
    };

    for component in path.components() {
        let opened = match component {
            Component::RootDir => continue,
            Component::Normal(name) => open_directory_child(&current, name),
            Component::CurDir => open_directory_child(&current, "."),
            Component::ParentDir => open_directory_child(&current, ".."),
            Component::Prefix(_) => {
                return Err(format!(
                    "linked-worktree {description} path has an unsupported prefix"
                ));
            }
        };
        current = opened.map_err(|error| {
            format!(
                "failed to open linked-worktree {description} path component {:?}: {error}",
                component.as_os_str()
            )
        })?;
    }

    Ok(current)
}

/// Opens the regular file named by a metadata path with component-wise
/// no-follow traversal, returning its pinned parent and exact leaf name as
/// well as the file. Relative backlink paths are based at the pinned
/// administrative directory; absolute paths start at `/`.
#[cfg(unix)]
fn open_metadata_regular_file_path(
    base: &OwnedFd,
    path: &str,
    description: &str,
) -> Result<(OwnedFd, String, OwnedFd), String> {
    if path.is_empty() || path.as_bytes().contains(&b'\0') {
        return Err(format!("malformed linked-worktree {description} path"));
    }

    let components = Path::new(path).components().collect::<Vec<_>>();
    let Some(Component::Normal(leaf)) = components.last() else {
        return Err(format!(
            "malformed linked-worktree {description} path: expected a file"
        ));
    };
    let absolute = Path::new(path).is_absolute();
    let mut parent = if absolute {
        open_filesystem_root()?
    } else {
        reopen_directory(base)?
    };

    for component in &components[..components.len() - 1] {
        let opened = match component {
            Component::RootDir => continue,
            Component::Normal(name) => open_directory_child(&parent, *name),
            Component::CurDir => open_directory_child(&parent, "."),
            Component::ParentDir => open_directory_child(&parent, ".."),
            Component::Prefix(_) => {
                return Err(format!(
                    "linked-worktree {description} path has an unsupported prefix"
                ));
            }
        };
        parent = opened.map_err(|error| {
            format!(
                "failed to open linked-worktree {description} path component {:?}: {error}",
                component.as_os_str()
            )
        })?;
    }

    let leaf = leaf
        .to_str()
        .ok_or_else(|| format!("linked-worktree {description} path is not valid UTF-8"))?;
    let (file, file_type) = open_git_admin_entry(&parent, leaf)
        .map_err(|error| format!("failed to open linked-worktree {description}: {error}"))?;
    if file_type != FileType::RegularFile {
        return Err(format!(
            "linked-worktree {description} is not a regular file ({file_type:?}); refusing"
        ));
    }
    Ok((parent, leaf.to_string(), file))
}

#[cfg(unix)]
fn same_file_identity(left: &OwnedFd, right: &OwnedFd) -> Result<bool, String> {
    let left =
        fstat(left).map_err(|error| format!("failed to inspect Git metadata handle: {error}"))?;
    let right =
        fstat(right).map_err(|error| format!("failed to inspect Git metadata handle: {error}"))?;
    Ok(left.st_dev == right.st_dev && left.st_ino == right.st_ino)
}

/// Requires the pinned administrative directory to be reachable as one of
/// the common directory's direct `worktrees/<id>` entries. Both the registry
/// directory and each candidate are opened relative to pinned handles without
/// following symlinks.
#[cfg(unix)]
fn verify_registered_worktree_admin(
    common_dir: &OwnedFd,
    admin_dir: &OwnedFd,
) -> Result<(), String> {
    let worktrees_dir = open_directory_child(common_dir, "worktrees")
        .map_err(|error| format!("repository has no readable worktrees registry: {error}"))?;
    let mut entries = Dir::read_from(&worktrees_dir)
        .map_err(|error| format!("failed to enumerate linked-worktree registry: {error}"))?;

    while let Some(entry) = entries.read() {
        let entry =
            entry.map_err(|error| format!("failed to read linked-worktree registry: {error}"))?;
        let name = entry.file_name();
        if is_dot_or_dotdot(name) {
            continue;
        }

        let candidate = match open_directory_child(&worktrees_dir, name) {
            Ok(candidate) => candidate,
            Err(Errno::NOENT | Errno::NOTDIR | Errno::LOOP) => continue,
            Err(error) => {
                return Err(format!(
                    "failed to inspect linked-worktree registry entry {}: {error}",
                    name.to_string_lossy()
                ));
            }
        };
        if same_file_identity(&candidate, admin_dir)? {
            return Ok(());
        }
    }

    Err(
        "linked-worktree administrative directory is not registered under the common repository"
            .to_string(),
    )
}

/// Captures the common Git directory for a linked checkout. The request
/// root's `.git` file selects an administrative directory, that directory's
/// relative/absolute `commondir` selects the common directory, and the common
/// directory must register the exact administrative handle under
/// `worktrees/<id>`. Finally, the admin `gitdir` backlink must resolve to the
/// exact `.git` entry under the pinned request-root directory: its opened
/// parent, exact leaf name, and regular file identity must all match. A copied,
/// repointed, or hardlinked gitfile elsewhere cannot borrow another
/// worktree's origin identity.
#[cfg(unix)]
fn capture_linked_worktree_common_dir(
    sandbox_root: &OwnedFd,
    gitfile: &OwnedFd,
) -> Result<(OwnedFd, OwnedFd), String> {
    let gitfile_bytes = read_bounded_fd_bytes(gitfile, ".git gitfile", MAX_GIT_METADATA_BYTES)?;
    let admin_path = parse_gitfile_admin_path(&gitfile_bytes)?;
    let admin_dir = open_metadata_directory_path(sandbox_root, &admin_path, "git directory")?;

    let commondir_bytes = read_linked_worktree_metadata(&admin_dir, "commondir")?;
    let commondir_path = parse_git_metadata_path(&commondir_bytes, "commondir")?;
    let common_dir = open_metadata_directory_path(&admin_dir, &commondir_path, "common directory")?;
    verify_registered_worktree_admin(&common_dir, &admin_dir)?;

    let backlink_bytes = read_linked_worktree_metadata(&admin_dir, "gitdir")?;
    let backlink_path = parse_git_metadata_path(&backlink_bytes, "gitdir backlink")?;
    let (backlink_parent, backlink_leaf, backlink) =
        open_metadata_regular_file_path(&admin_dir, &backlink_path, "gitdir backlink")?;
    let backlink_matches_request_root = backlink_leaf == ".git"
        && same_file_identity(&backlink_parent, sandbox_root)?
        && same_file_identity(&backlink, gitfile)?;
    if !backlink_matches_request_root {
        return Err(
            "linked-worktree gitdir backlink does not identify the request root .git entry"
                .to_string(),
        );
    }

    Ok((common_dir, admin_dir))
}

/// Captures the request authorization handle from the request root before any
/// authorization decision. A primary checkout pins its `.git` directory
/// directly. A linked checkout must pass the complete registered admin/common
/// directory and backlink checks before its pinned common directory can supply
/// the origin; malformed, foreign, or unregistered metadata fails closed.
#[cfg(unix)]
fn capture_request_repository_chain(
    sandbox_root: &OwnedFd,
    sandbox_root_path: &Path,
) -> Result<PinnedRepositoryAuthorization, String> {
    let (git_entry, file_type) = open_git_admin_entry(sandbox_root, ".git").map_err(|error| {
        format!(
            "request directory {} has no readable .git entry: {error}",
            sandbox_root_path.display()
        )
    })?;
    let authorization = match file_type {
        FileType::Directory => PinnedRepositoryAuthorization {
            common_dir: git_entry,
            _worktree_admin_dir: None,
            _worktree_gitfile: None,
        },
        FileType::RegularFile => {
            let (common_dir, admin_dir) =
                capture_linked_worktree_common_dir(sandbox_root, &git_entry).map_err(|error| {
                    format!(
                        "request directory {} has invalid linked-worktree metadata: {error}",
                        sandbox_root_path.display()
                    )
                })?;
            PinnedRepositoryAuthorization {
                common_dir,
                _worktree_admin_dir: Some(admin_dir),
                _worktree_gitfile: Some(git_entry),
            }
        }
        _ => {
            return Err(format!(
                "request directory {} is not a primary repository or linked-worktree root ({file_type:?} .git entry)",
                sandbox_root_path.display()
            ));
        }
    };
    Ok(authorization)
}

/// Authorizes the captured repository handle: the origin remote must resolve
/// unambiguously to exactly one allowed repository (rm-mcp/README.md "Request
/// repository authorization" section). The configured URL is read from the
/// repository's own `config` file through the PINNED common Git directory
/// handle and parsed by
/// `git config --file - --no-includes --get-all remote.origin.url` fed those
/// pinned bytes on stdin (never `git remote get-url`, never multi-scope
/// config, never a path string), so global config, `include`/`includeIf`
/// expansion, `url.*.insteadOf` rewrites, and inherited GIT_* overrides
/// cannot hide or replace the identity. The URL must carry explicit host
/// identity in a supported URL form; hostless or local paths are rejected.
#[cfg(unix)]
async fn authorize_pinned_repository_chain(
    chain: &PinnedRepositoryAuthorization,
    allowed_repos: &[RepoIdentity],
    timeout: Duration,
) -> Result<(), String> {
    let origin_urls = read_pinned_common_config_origin_values(&chain.common_dir, timeout)
        .await?
        .ok_or_else(|| {
            "origin remote has no configured URL; request repository authorization requires an unambiguous origin"
                .to_string()
        })?;
    // Origin values may contain credentials or other sensitive URL components.
    // Keep diagnostics limited to the failure reason and, for ambiguity, count.
    if origin_urls.len() != 1 {
        return Err(format!(
            "origin remote has ambiguous destinations: expected exactly one configured URL, found {}",
            origin_urls.len()
        ));
    }
    let origin = parse_origin(&origin_urls[0]).ok_or_else(|| {
        "configured origin URL has no explicit host identity in a supported URL form".to_string()
    })?;
    if !allowed_repos.iter().any(|allowed| allowed == &origin) {
        return Err("configured origin identity does not match any --allow-repo value".to_string());
    }

    Ok(())
}

/// Per-request repository gate, applied when one or more `--allow-repo`
/// values are configured (rm-mcp/README.md "Request repository
/// authorization" section): the request directory must be a primary or
/// registered linked-worktree root of ONE repository whose pinned
/// common-config origin resolves unambiguously to an allowed identity;
/// anything else fails the request closed. When no `--allow-repo` is supplied this gate does not run at all
/// and the legacy sandbox mode applies to any request directory.
///
/// The captured request root handle is the trust anchor: the primary `.git`
/// directory or verified linked-worktree metadata chain is pinned before any
/// authorization decision, and the origin authorization consumes only the
/// pinned common-directory descriptor. The only subprocess is
/// the bounded, environment-sanitized origin parse (pinned config bytes fed to
/// `git config --file -`); any command error, unresolvable or ambiguous origin,
/// or identity mismatch fails the request closed.
#[cfg(unix)]
pub(crate) async fn authorize_request_repository(
    sandbox_root: &OwnedFd,
    sandbox_root_path: &Path,
    allowed_repos: &[RepoIdentity],
    timeout: Duration,
) -> Result<(), String> {
    let chain = capture_request_repository_chain(sandbox_root, sandbox_root_path)?;
    authorize_pinned_repository_chain(&chain, allowed_repos, timeout).await
}
