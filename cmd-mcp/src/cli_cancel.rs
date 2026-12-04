//! Cooperative cancellation for server-owned CLIs. Existing external CLI
//! wrappers retain their ordinary kill-on-drop execution contract.
use crate::{CmdResult, ProgressReporter, run_cmd_with_stdin};
use std::{future::Future, process::Stdio, sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;

pub(crate) const CANCEL_FILE: &str = "RUST_MCP_CANCEL_FILE";
const CLEANUP_GRACE: Duration = Duration::from_secs(5);

/// Synchronous writers check this between bounded writes and atomic publications.
/// A missing/unreadable parent-owned marker fails closed, never continues writes.
pub fn cli_cancelled() -> bool {
    std::env::var_os(CANCEL_FILE)
        .is_some_and(|path| std::fs::metadata(path).map_or(true, |metadata| metadata.len() != 0))
}

pub async fn cancellable_cli<F: Future>(operation: F) -> anyhow::Result<F::Output> {
    if std::env::var_os(CANCEL_FILE).is_none() {
        return Ok(operation.await);
    }
    tokio::select! {
        biased;
        _ = async { loop { if cli_cancelled() { break; } tokio::time::sleep(Duration::from_millis(5)).await; } } => {
            anyhow::bail!("CLI command cancelled; owned cleanup attempted")
        }
        result = operation => Ok(result),
    }
}

struct CancelOnDrop(CancellationToken);
impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

pub(crate) async fn execute(
    mut command: tokio::process::Command,
    stdin: Stdio,
    prefix: &'static str,
    timeout: Duration,
    progress: Option<Arc<dyn ProgressReporter>>,
    cancellation: CancellationToken,
) -> CmdResult {
    if cancellation.is_cancelled() {
        return CmdResult::err("CLI command cancelled before execution");
    }
    let marker = match tempfile::NamedTempFile::new() {
        Ok(marker) => marker,
        Err(error) => {
            return CmdResult::err(format!("Cannot establish CLI cancellation scope: {error}"));
        }
    };
    command.env(CANCEL_FILE, marker.path());
    let dropped = CancellationToken::new();
    let _guard = CancelOnDrop(dropped.clone());
    // The task owns both the child and its pipes. Dropping the request signals
    // cleanup instead of dropping (and hard-killing) the execution future.
    let job = tokio::spawn(async move {
        let output = run_cmd_with_stdin(
            &mut command,
            prefix,
            "cli",
            timeout + CLEANUP_GRACE,
            progress,
            stdin,
        );
        tokio::pin!(output);
        let status = tokio::select! {
            biased;
            result = &mut output => return result,
            _ = cancellation.cancelled() => "cancelled",
            _ = dropped.cancelled() => "cancelled",
            _ = tokio::time::sleep(timeout) => "timed_out",
        };
        let signalled = marker.as_file().set_len(1).is_ok();
        let mut result = match tokio::time::timeout(CLEANUP_GRACE, &mut output).await {
            Ok(result) => result,
            Err(_) => {
                // Dropping output now kills the direct child; this is only the
                // bounded fallback after cooperative cleanup was attempted.
                return CmdResult {
                    status: Some(status.into()),
                    error: Some(format!(
                        "CLI {status}; cooperative cleanup did not finish within 5 seconds; forced termination, inspect writer state"
                    )),
                    ..Default::default()
                };
            }
        };
        result.status = Some(status.into());
        result.error = Some(if signalled {
            format!(
                "CLI {status}; cooperative cancellation requested and CLI exited; output may be incomplete; {}",
                result.error.as_deref().unwrap_or("no process error")
            )
        } else {
            format!("CLI {status}; cancellation signal failed; inspect writer state")
        });
        result
    });
    match job.await {
        Ok(result) => result,
        Err(error) => CmdResult::err(format!("CLI execution task failed: {error}")),
    }
}
