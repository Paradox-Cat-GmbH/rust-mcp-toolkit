use std::path::Path;
use std::time::Duration;

pub(crate) fn recorded_child_pid(path: &Path) -> u32 {
    std::fs::read_to_string(path)
        .expect("fake gh wrote its pid")
        .trim()
        .parse()
        .expect("fake gh pid is numeric")
}

pub(crate) async fn wait_for_child_exit(pid: u32) {
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            // SAFETY: signal zero only checks whether this fake child is present.
            if unsafe { libc::kill(pid as libc::pid_t, 0) } != 0 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("native fake child {pid} was not stopped"));
}
