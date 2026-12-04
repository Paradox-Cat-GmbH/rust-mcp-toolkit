# AGENTS.md

This repository uses the `spec-mcp` specification workflow. For repository-changing work, use `spec-mcp` to discover and follow the applicable specification workflow.

## Agent coordination

- Keep planning separate from implementation, and keep builder work bounded to
  the supplied product task.
- Review implementation independently rather than treating review as builder
  continuation.
- Preserve unrelated edits, untracked work, and user decisions; do not broaden
  a task to clean up adjacent files or history.

## Product test policy

- Verify product functionality through black-box/integration E2E tests at
  production boundaries. Do not add inline unit-test modules or unit-test
  functions in production crates.
- Tests under `*/tests/` are allowed only when they exercise a production
  binary, MCP/stdio/HTTP boundary, or external process boundary. Test fixtures
  that intentionally generate black-box input may remain even when their
  executable entry uses a test harness.
- Requirement/Scenario evidence comments must point to direct
  black-box/integration E2E tests, never inline production-module unit symbols.
  Each credited production-boundary test uses a Requirement 2-line record followed by one or more Scenario 2-line records above the test. Resolve the exact requirement ID, target link, and scenario code/path/anchor from the capability spec; direct evidence is per scenario, so a requirement-only reference never covers every scenario. Old or malformed markers fail closed with a diagnostic and must be corrected rather than bypassed.

## Verification

- Run focused checks during implementation and repair.
- Before the one final full suite, record independent review and freeze the
  source revision and changed-path/diff scope. Bind evidence to that revision
  and scope.
- Source changes invalidate source-scoped evidence and the freeze. Docs-only
  changes do not require rerunning source checks when source identity is
  unchanged; record the dependency distinction.
- Apply the repository checks as applicable:
  `cargo check --all-targets`, `cargo test`,
  `cargo clippy --all-targets --all-features -- -D warnings`,
  `cargo fmt --all -- --check`, and the repository-owned `spec-mcp validate`
  MCP tool over its supported transport.
