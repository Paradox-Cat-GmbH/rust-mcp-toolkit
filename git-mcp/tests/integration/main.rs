#![forbid(unsafe_code)]
#![cfg(unix)]
#![expect(
    clippy::too_many_lines,
    reason = "consolidated end-to-end scenarios are long by design"
)]

mod common;
mod complete_output;
mod e2e_baseline_workflow;
mod e2e_cherry_pick;
#[path = "../e2e_rebase_lease.rs"]
mod e2e_rebase_lease;
mod e2e_stash_apply;
mod tool_mode;
