#[cfg(unix)]
mod approval;
#[cfg(unix)]
mod removal;
#[cfg(unix)]
mod repository;
#[cfg(unix)]
mod sandbox;
#[cfg(unix)]
mod server;

#[cfg(unix)]
pub(crate) use approval::ApprovalStore;
#[cfg(unix)]
pub(crate) use approval::{ApprovalToken, approval_store_lock_error};
#[cfg(unix)]
pub(crate) use removal::{
    UnlinkOutcome, classify_unlink_attempt, ensure_dir_is_empty, preflight_recursive_dir,
    remove_dir_contents, remove_directory_entry,
};
#[cfg(unix)]
pub(crate) use repository::authorize_request_repository;
#[cfg(unix)]
pub(crate) use sandbox::SandboxRoot;
#[cfg(unix)]
pub(crate) use sandbox::{
    classify_entry_type, is_dot_or_dotdot, is_protected_cstr, open_directory_child,
    reopen_directory, resolve_parent_dir, resolve_request_root, validate_protected_names,
    validate_request_path,
};
#[cfg(unix)]
pub(crate) use server::RemoveRequest;
#[cfg(unix)]
pub(crate) use server::run;

#[cfg(not(unix))]
pub(crate) async fn run() -> anyhow::Result<()> {
    anyhow::bail!("rm-mcp is supported on Unix platforms only")
}
