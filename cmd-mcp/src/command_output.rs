//! Shared subprocess lifecycle; capture and result formatting live in `output`.
use crate::output::Capture;
use crate::{
    CallTimer, CmdResult, PROGRESS_CHANNEL_CAPACITY, ProgressReporter, checked_command_deadline,
};
use std::{process::Stdio, sync::Arc, time::Duration};
use tokio::{io::AsyncReadExt, process::Command};

const PIPE_BUFFER_BYTES: usize = 64 * 1024;

/// Execute once with closed stdin and concurrently drain both pipes. A deadline
/// covers both child and inherited pipes; cancellation kills the direct child.
pub async fn run_cmd(
    cmd: &mut Command,
    prefix: &'static str,
    tool_name: &str,
    timeout: Duration,
    progress: Option<Arc<dyn ProgressReporter>>,
) -> CmdResult {
    run_cmd_with_stdin(cmd, prefix, tool_name, timeout, progress, Stdio::null()).await
}

/// Execute a server-owned CLI with trusted stdin (for an inherited directory
/// capability). Ordinary command wrappers continue to use closed stdin.
pub async fn run_cmd_with_stdin(
    cmd: &mut Command,
    prefix: &'static str,
    tool_name: &str,
    timeout: Duration,
    progress: Option<Arc<dyn ProgressReporter>>,
    stdin: Stdio,
) -> CmdResult {
    let _timer = CallTimer::new(prefix, &format!("{tool_name}.run_cmd"));
    let deadline = match checked_command_deadline(timeout) {
        Ok(deadline) => deadline,
        Err(error) => return CmdResult::err(format!("Invalid timeout for {tool_name}: {error}")),
    };
    let mut child = match cmd
        .kill_on_drop(true)
        .stdin(stdin)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(error) => return CmdResult::err(format!("Failed to execute {tool_name}: {error}")),
    };
    let mut capture = Capture::default();
    let mut stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let mut out_buf = vec![0u8; PIPE_BUFFER_BYTES];
    let mut err_buf = vec![0u8; PIPE_BUFFER_BYTES];
    let mut out_done = false;
    let mut err_done = false;
    let mut exited = false;
    let mut result = CmdResult::default();
    let (progress_tx, progress_task) = match progress {
        Some(reporter) => {
            let (tx, mut rx) = tokio::sync::mpsc::channel::<String>(PROGRESS_CHANNEL_CAPACITY);
            let task = tokio::spawn(async move {
                let mut count = 0;
                while let Some(message) = rx.recv().await {
                    count += 1;
                    reporter.notify_progress(count as f64, message).await;
                }
            });
            (Some(tx), Some(task))
        }
        None => (None, None),
    };
    struct Delivery(Option<tokio::task::JoinHandle<()>>);
    impl Drop for Delivery {
        fn drop(&mut self) {
            if let Some(task) = &self.0 {
                task.abort();
            }
        }
    }
    let _delivery = Delivery(progress_task);
    let drained = tokio::time::timeout_at(deadline, async {
        while !exited || !out_done || !err_done {
            tokio::select! {
                status = child.wait(), if !exited => {
                    exited = true;
                    match status {
                        Ok(status) => {
                            result.exit_code = status.code();
                            if !status.success() {
                                result.error = Some(match status.code() {
                                    Some(code) => format!("{tool_name} failed (exit {code})"),
                                    None => format!("{tool_name} terminated by signal"),
                                });
                                if status.code().is_none() { result.status = Some("signaled".into()); }
                            }
                        }
                        Err(error) => {
                            result.status = Some("wait_failed".into());
                            result.error = Some(format!("Failed to wait for {tool_name}: {error}"));
                        }
                    }
                }
                read = stdout.read(&mut out_buf), if !out_done => {
                    accept(read, false, &out_buf, &mut out_done, &mut capture, &mut result, progress_tx.as_ref());
                }
                read = stderr.read(&mut err_buf), if !err_done => {
                    accept(read, true, &err_buf, &mut err_done, &mut capture, &mut result, progress_tx.as_ref());
                }
            }
        }
    }).await;
    if drained.is_err() {
        result.status = Some("timed_out".into());
        result.error = Some(if exited {
            format!(
                "{tool_name} timed out while draining output after {} seconds; output is incomplete",
                timeout.as_secs()
            )
        } else {
            format!(
                "{tool_name} timed out after {} seconds; output is incomplete",
                timeout.as_secs()
            )
        });
        let _ = child.start_kill();
        let _ = tokio::time::timeout(Duration::from_secs(1), child.wait()).await;
    }
    capture.finish(result)
}

fn accept(
    read: std::io::Result<usize>,
    stderr: bool,
    buffer: &[u8],
    done: &mut bool,
    capture: &mut Capture,
    result: &mut CmdResult,
    progress: Option<&tokio::sync::mpsc::Sender<String>>,
) {
    match read {
        Ok(0) => *done = true,
        Ok(count) => {
            capture.push(stderr, &buffer[..count]);
            if let Some(tx) = progress
                && let Ok(permit) = tx.try_reserve()
            {
                permit.send(String::from_utf8_lossy(&buffer[..count.min(1500)]).into_owned());
            }
        }
        Err(error) => {
            *done = true;
            result.status = Some("capture_failed".into());
            result.error = Some(format!(
                "Output capture failed; output is incomplete: {error}"
            ));
        }
    }
}
