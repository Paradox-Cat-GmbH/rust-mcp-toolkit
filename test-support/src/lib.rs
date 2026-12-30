//! Shared black-box E2E test infrastructure for the workspace.
//!
//! All helpers operate strictly across production binary, CLI, stdio, or HTTP boundaries.

pub mod cli_contract;
#[cfg(unix)]
pub mod complete_stdio;
pub mod git;
pub mod mcp;
pub mod process;
pub mod responses;
pub mod tls_mock;
#[cfg(unix)]
pub mod tool_mode;
