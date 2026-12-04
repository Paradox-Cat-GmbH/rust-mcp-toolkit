#[cfg(unix)]
use super::{
    classify_entry_type, is_dot_or_dotdot, is_protected_cstr, open_directory_child,
    reopen_directory,
};
#[cfg(unix)]
use rustix::fd::OwnedFd;
#[cfg(unix)]
use rustix::fs::{AtFlags, Dir, FileType, statat, unlinkat};
#[cfg(unix)]
use rustix::io::Errno;
#[cfg(unix)]
use std::collections::HashSet;
#[cfg(unix)]
use std::ffi::{CStr, CString};
#[cfg(unix)]
use std::sync::Arc;

/// Iterative no-follow preflight replacing the previous recursive descent
/// (rm-mcp/README.md "Recursive rescans and bounded retries" section):
/// subdirectory handles are kept on an explicit heap stack instead of the
/// call stack, so arbitrarily deep trees cannot overflow the stack. The
/// dry run still never mutates anything at any depth — only no-follow
/// directory handles are opened and read. Entry types are resolved through
/// the shared classifier ([`classify_entry_type`]); the classifier is
/// injectable solely as a deterministic test seam and defaults to the real
/// one in production.
#[cfg(unix)]
pub(crate) fn preflight_recursive_dir(
    dirfd: &OwnedFd,
    protected: &HashSet<String>,
) -> Result<(), String> {
    preflight_recursive_dir_with(dirfd, protected, classify_entry_type)
}

#[cfg(unix)]
fn preflight_recursive_dir_with<C>(
    dirfd: &OwnedFd,
    protected: &HashSet<String>,
    classify_entry: C,
) -> Result<(), String>
where
    C: Fn(&OwnedFd, &CStr, FileType) -> rustix::io::Result<Option<FileType>>,
{
    let mut current = open_directory_child(dirfd, ".")
        .map_err(|e| format!("failed to open directory for preflight: {e}"))?;
    let mut stack: Vec<OwnedFd> = Vec::new();

    loop {
        let mut dir =
            Dir::read_from(&current).map_err(|e| format!("failed to enumerate directory: {e}"))?;

        while let Some(entry) = dir.read() {
            let entry = entry.map_err(|e| format!("failed to read directory entry: {e}"))?;
            let name = entry.file_name();
            if is_dot_or_dotdot(name) {
                continue;
            }

            if is_protected_cstr(name, protected) {
                return Err(format!(
                    "recursive removal blocked because protected component exists in subtree: {}",
                    name.to_string_lossy()
                ));
            }

            // Only a directory is opened and pushed onto the heap stack;
            // non-directories are left for the removal phase, and a DT_UNKNOWN
            // entry that vanished between the scan and the stat (ENOENT) is
            // disappeared and skippable, not an error.
            if let Some(FileType::Directory) = classify_entry(&current, name, entry.file_type())
                .map_err(|e| format!("failed to inspect entry {}: {}", name.to_string_lossy(), e))?
            {
                let child = open_directory_child(&current, name).map_err(|e| {
                    format!(
                        "failed to open child directory {}: {}",
                        name.to_string_lossy(),
                        e
                    )
                })?;
                stack.push(child);
            }
        }

        let Some(next) = stack.pop() else {
            return Ok(());
        };
        current = next;
    }
}

#[cfg(unix)]
pub(crate) fn ensure_dir_is_empty(dirfd: &OwnedFd) -> Result<(), String> {
    let mut dir = Dir::read_from(dirfd).map_err(|e| format!("failed to inspect directory: {e}"))?;

    while let Some(entry) = dir.read() {
        let entry = entry.map_err(|e| format!("failed to inspect directory: {e}"))?;
        let name = entry.file_name();
        if is_dot_or_dotdot(name) {
            continue;
        }
        return Err(format!(
            "directory is not empty: {}",
            name.to_string_lossy()
        ));
    }

    Ok(())
}

/// Outcome of a plain-unlink attempt that raced with concurrent mutation of
/// the same entry (rm-mcp/README.md "Type-specific unlink race resistance"
/// section).
#[cfg(unix)]
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum UnlinkOutcome {
    /// The entry was removed by this call.
    Removed,
    /// The entry no longer exists; treat the removal as completed.
    Disappeared,
    /// The entry is currently a directory; route it through directory-aware
    /// handling instead.
    ReplacedByDirectory,
    /// The no-follow stat needed to classify an EPERM failed (other than
    /// NOENT); the caller reports the inspection failure.
    InspectFailed(Errno),
    /// Any other failure, including a genuine EPERM on a non-directory
    /// entry, preserved for the caller's error response.
    Failed(Errno),
}

/// Classifies a plain `unlinkat` attempt that may have raced with concurrent
/// mutation. Linux reports unlinking a directory as EISDIR; macOS reports it
/// as EPERM, so an EPERM is reclassified with an fd-relative no-follow stat
/// of the CURRENT entry (rm-mcp/README.md "Type-specific unlink race
/// resistance" section): only a directory is routed to the directory case,
/// and a genuine permission failure on a non-directory entry stays a
/// permission failure.
#[cfg(unix)]
pub(crate) fn classify_unlink_attempt(
    dirfd: &OwnedFd,
    name: &CStr,
    unlink_result: rustix::io::Result<()>,
) -> UnlinkOutcome {
    match unlink_result {
        Ok(()) => UnlinkOutcome::Removed,
        Err(Errno::NOENT) => UnlinkOutcome::Disappeared,
        Err(Errno::ISDIR) => UnlinkOutcome::ReplacedByDirectory,
        Err(Errno::PERM) => match statat(dirfd, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) => {
                if FileType::from_raw_mode(stat.st_mode) == FileType::Directory {
                    UnlinkOutcome::ReplacedByDirectory
                } else {
                    UnlinkOutcome::Failed(Errno::PERM)
                }
            }
            Err(Errno::NOENT) => UnlinkOutcome::Disappeared,
            Err(error) => UnlinkOutcome::InspectFailed(error),
        },
        Err(error) => UnlinkOutcome::Failed(error),
    }
}

/// Outcome of removing an emptied directory entry whose parent scan has
/// already completed.
#[cfg(unix)]
#[derive(Debug, PartialEq, Eq)]
enum EmptyDirectoryUnlinkOutcome {
    /// The directory was removed by this call.
    Removed,
    /// The entry no longer exists; treat the removal as completed.
    Disappeared,
    /// New entries appeared after the last scan; leave the entry for the
    /// parent's next scan, which re-descends with a fresh rescan budget.
    NotEmpty,
    /// The entry was replaced by a non-directory; leave it for the parent's
    /// next scan, which redispatches the replacement as a plain unlink.
    ReplacedByNonDirectory,
    /// Any other failure.
    Failed(Errno),
}

#[cfg(unix)]
fn classify_empty_directory_unlink(
    unlink_result: rustix::io::Result<()>,
) -> EmptyDirectoryUnlinkOutcome {
    match unlink_result {
        Ok(()) => EmptyDirectoryUnlinkOutcome::Removed,
        Err(Errno::NOENT) => EmptyDirectoryUnlinkOutcome::Disappeared,
        Err(Errno::NOTEMPTY) => EmptyDirectoryUnlinkOutcome::NotEmpty,
        Err(Errno::NOTDIR) => EmptyDirectoryUnlinkOutcome::ReplacedByNonDirectory,
        Err(error) => EmptyDirectoryUnlinkOutcome::Failed(error),
    }
}

/// Opens a child directory for a removal frame. A disappearance (ENOENT) is
/// completed/skippable, and a directory replaced by a non-directory (ENOTDIR)
/// or a symlink (ELOOP — the no-follow open spelling of the same replacement
/// race) drops the frame so the parent's bounded rescan redispatches the
/// replacement as a plain unlink (rm-mcp/README.md "Type-specific unlink race
/// resistance" section). Nothing here ever follows a symlink.
#[cfg(unix)]
fn open_child_frame_directory(parent: &OwnedFd, name: &CStr) -> Result<Option<OwnedFd>, String> {
    match open_directory_child(parent, name) {
        Ok(dirfd) => Ok(Some(dirfd)),
        Err(Errno::NOENT) => Ok(None),
        Err(Errno::NOTDIR) | Err(Errno::LOOP) => Ok(None),
        Err(error) => Err(format!(
            "failed to open child directory {}: {}",
            name.to_string_lossy(),
            error
        )),
    }
}

/// Per-directory rescan budget under concurrent mutation (rm-mcp/README.md
/// "Recursive rescans and bounded retries" section): each scan pass of a
/// directory consumes one unit, and a directory whose budget is exhausted
/// aborts the removal with the retry-limit error instead of retrying
/// forever. The bound covers both transient `NOTEMPTY` races and nested
/// child-open replacement/disappearance races, which return to the parent's
/// bounded rescan.
#[cfg(unix)]
const MAX_RESCAN_PASSES: usize = 16;

/// One pending directory removal in the iterative descent that replaces the
/// previous recursive `remove_dir_contents` call stack: remove the contents
/// of `dirfd`, then unlink `name` from `parent` once it is empty (the root
/// frame has no parent — the caller unlinks the top-level directory itself).
/// `dirfd` opens lazily on the frame's first cycle so only one child handle
/// is open per level, and sibling frames share the parent handle through
/// `Arc`, so a tree of any depth or width holds the same number of open
/// handles as the recursive implementation. `remaining_passes` is the bounded
/// rescan budget for this directory, mirroring the recursive per-directory
/// `MAX_RESCAN_PASSES` loop.
#[cfg(unix)]
struct RemoveFrame {
    dirfd: Option<Arc<OwnedFd>>,
    parent_and_name: Option<(Arc<OwnedFd>, CString)>,
    remaining_passes: usize,
}

#[cfg(unix)]
pub(crate) fn remove_dir_contents(
    dirfd: &OwnedFd,
    protected: &HashSet<String>,
) -> Result<(), String> {
    remove_dir_contents_with(
        dirfd,
        protected,
        classify_entry_type,
        open_child_frame_directory,
    )
}

/// Iterative replacement for the recursive descent: frames live on an
/// explicit heap stack of open no-follow handles instead of the call
/// stack, so arbitrarily deep trees cannot overflow the stack while
/// NOFOLLOW opens, protected-name checks, error text, and the bounded
/// per-directory rescan budget behave exactly as before (rm-mcp/README.md
/// "Recursive rescans and bounded retries" section). Each cycle is one
/// rescan pass: scan the directory, unlink non-directory entries, push a
/// frame per subdirectory (in scan order), and spend one budget unit; the
/// frame's next cycle re-scans the directory, which is the recursive
/// pass-end emptiness re-check. A subdirectory frame unlinks its own entry
/// from its parent once its contents are gone; a `NOTEMPTY` unlink means
/// concurrent mutation added entries after the last scan, so the entry is
/// left in place and the parent's next scan re-descends with a fresh
/// budget — exactly the recursive `NOTEMPTY => continue` behavior.
///
/// The entry-type classifier and the nested child-open/replacement point
/// (`open_child_frame`) are injectable solely as deterministic test seams
/// (forced `DT_UNKNOWN` + ENOENT disappearances, forced ENOTDIR/ELOOP child
/// replacements); production passes the real classifier and
/// [`open_child_frame_directory`], so the seams compile away.
#[cfg(unix)]
fn remove_dir_contents_with<C, O>(
    dirfd: &OwnedFd,
    protected: &HashSet<String>,
    classify_entry: C,
    open_child_frame: O,
) -> Result<(), String>
where
    C: Fn(&OwnedFd, &CStr, FileType) -> rustix::io::Result<Option<FileType>>,
    O: Fn(&OwnedFd, &CStr) -> Result<Option<OwnedFd>, String>,
{
    let mut stack: Vec<RemoveFrame> = vec![RemoveFrame {
        dirfd: Some(Arc::new(reopen_directory(dirfd)?)),
        parent_and_name: None,
        remaining_passes: MAX_RESCAN_PASSES,
    }];

    while let Some(mut frame) = stack.pop() {
        if frame.dirfd.is_none() {
            let (parent, name) = frame
                .parent_and_name
                .as_ref()
                .expect("only the root frame is created with an open handle");
            match open_child_frame(parent.as_ref(), name)? {
                Some(dirfd) => frame.dirfd = Some(Arc::new(dirfd)),
                // The entry disappeared or was replaced by a non-directory
                // before this frame ran: treat as completed/skippable and let
                // the parent's bounded rescan redispatch any replacement.
                None => continue,
            }
        }
        let dirfd = frame.dirfd.as_deref().expect("opened above");
        let actions = scan_directory_actions(dirfd, protected, &classify_entry)?;

        if actions.is_empty() {
            finish_empty_frame(frame)?;
            continue;
        }

        let parent = frame.dirfd.as_ref().expect("opened above").clone();
        let children = process_remove_actions(dirfd, parent, actions)?;

        // This pass consumed one budget unit; the bound is the per-directory
        // retry ceiling under concurrent mutation, exactly as in the
        // recursive per-pass loop.
        frame.remaining_passes -= 1;
        if frame.remaining_passes == 0 {
            return Err(
                "directory changed concurrently while being removed; retry limit exceeded"
                    .to_string(),
            );
        }

        // Re-push this frame below its subdirectory frames: the next cycle
        // re-scans this directory after the children complete (the recursive
        // pass-end emptiness re-check), and a skipped `NOTEMPTY` entry is
        // re-descended then. Children are pushed in reverse so they pop in
        // scan order, matching the recursive descent order.
        stack.push(frame);
        for child in children.into_iter().rev() {
            stack.push(child);
        }
    }

    Ok(())
}

#[cfg(unix)]
fn scan_directory_actions<C>(
    dirfd: &OwnedFd,
    protected: &HashSet<String>,
    classify_entry: &C,
) -> Result<Vec<(CString, FileType)>, String>
where
    C: Fn(&OwnedFd, &CStr, FileType) -> rustix::io::Result<Option<FileType>>,
{
    let scan_dir = reopen_directory(dirfd)?;
    let mut directory = Dir::read_from(&scan_dir)
        .map_err(|error| format!("failed to enumerate directory: {error}"))?;
    let mut actions = Vec::new();
    while let Some(entry) = directory.read() {
        let entry = entry.map_err(|error| format!("failed to read directory entry: {error}"))?;
        let name = entry.file_name();
        if is_dot_or_dotdot(name) {
            continue;
        }
        if is_protected_cstr(name, protected) {
            return Err(format!(
                "recursive removal blocked because protected component exists in subtree: {}",
                name.to_string_lossy()
            ));
        }
        let ty = classify_entry(dirfd, name, entry.file_type()).map_err(|error| {
            format!(
                "failed to inspect entry {}: {error}",
                name.to_string_lossy()
            )
        })?;
        // A DT_UNKNOWN entry whose fd-relative statat returned ENOENT vanished
        // between the scan and stat: disappeared and skippable, not an error.
        if let Some(ty) = ty {
            actions.push((name.to_owned(), ty));
        }
    }
    Ok(actions)
}

#[cfg(unix)]
fn finish_empty_frame(frame: RemoveFrame) -> Result<(), String> {
    if let Some((parent, name)) = frame.parent_and_name {
        match classify_empty_directory_unlink(unlinkat(parent.as_ref(), &name, AtFlags::REMOVEDIR))
        {
            EmptyDirectoryUnlinkOutcome::Removed
            | EmptyDirectoryUnlinkOutcome::Disappeared
            | EmptyDirectoryUnlinkOutcome::NotEmpty
            | EmptyDirectoryUnlinkOutcome::ReplacedByNonDirectory => {}
            EmptyDirectoryUnlinkOutcome::Failed(error) => {
                return Err(format!(
                    "failed to remove directory {}: {}",
                    name.to_string_lossy(),
                    error
                ));
            }
        }
    }
    Ok(())
}

#[cfg(unix)]
fn process_remove_actions(
    dirfd: &OwnedFd,
    parent: Arc<OwnedFd>,
    actions: Vec<(CString, FileType)>,
) -> Result<Vec<RemoveFrame>, String> {
    let mut children = Vec::new();
    for (name, ty) in actions {
        match ty {
            FileType::Directory => children.push(RemoveFrame {
                dirfd: None,
                parent_and_name: Some((parent.clone(), name)),
                remaining_passes: MAX_RESCAN_PASSES,
            }),
            _ => match classify_unlink_attempt(
                dirfd,
                &name,
                unlinkat(dirfd, &name, AtFlags::empty()),
            ) {
                UnlinkOutcome::Removed | UnlinkOutcome::Disappeared => {}
                // A non-directory replaced by a directory is descended as a
                // fresh frame with its own rescan budget.
                UnlinkOutcome::ReplacedByDirectory => children.push(RemoveFrame {
                    dirfd: None,
                    parent_and_name: Some((parent.clone(), name)),
                    remaining_passes: MAX_RESCAN_PASSES,
                }),
                UnlinkOutcome::InspectFailed(error) => {
                    return Err(format!(
                        "failed to inspect entry {} after unlink permission error: {}",
                        name.to_string_lossy(),
                        error
                    ));
                }
                UnlinkOutcome::Failed(error) => {
                    return Err(format!(
                        "failed to remove entry {}: {}",
                        name.to_string_lossy(),
                        error
                    ));
                }
            },
        }
    }
    Ok(children)
}

/// Removes the top-level directory entry `name` from `parentfd`. When the
/// directory is concurrently replaced by a non-directory before the rmdir
/// (ENOTDIR), the replacement is redispatched through plain unlink so the
/// race completes instead of failing (rm-mcp/README.md "Type-specific unlink
/// race resistance" section).
#[cfg(unix)]
pub(crate) fn remove_directory_entry(parentfd: &OwnedFd, name: &CStr) -> Result<(), String> {
    match classify_empty_directory_unlink(unlinkat(parentfd, name, AtFlags::REMOVEDIR)) {
        EmptyDirectoryUnlinkOutcome::Removed => Ok(()),
        EmptyDirectoryUnlinkOutcome::Disappeared => {
            Err(format!("path does not exist: {}", name.to_string_lossy()))
        }
        EmptyDirectoryUnlinkOutcome::NotEmpty => Err(format!(
            "failed to remove directory {}: {}",
            name.to_string_lossy(),
            Errno::NOTEMPTY
        )),
        EmptyDirectoryUnlinkOutcome::ReplacedByNonDirectory => {
            // The directory was replaced by a non-directory entry between
            // the directory open and this rmdir; unlink the replacement.
            match unlinkat(parentfd, name, AtFlags::empty()) {
                Ok(()) => Ok(()),
                Err(Errno::NOENT) => {
                    Err(format!("path does not exist: {}", name.to_string_lossy()))
                }
                Err(error) => Err(format!(
                    "failed to remove {}: {}",
                    name.to_string_lossy(),
                    error
                )),
            }
        }
        EmptyDirectoryUnlinkOutcome::Failed(error) => Err(format!(
            "failed to remove directory {}: {}",
            name.to_string_lossy(),
            error
        )),
    }
}
