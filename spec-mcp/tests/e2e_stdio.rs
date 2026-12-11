//! Black-box MCP contract tests. All calls execute the production stdio server.
#![expect(
    clippy::too_many_lines,
    reason = "consolidated end-to-end scenarios are long by design"
)]

#[path = "../../cmd-mcp/tests/support/git_fixture.rs"]
mod git_fixture;
#[path = "../../cmd-mcp/tests/support/cli_response.rs"]
mod structured_response;
use rmcp::model::CallToolRequestParams;
use serde_json::{Value, json};
use std::{fs, path::Path};
use tempfile::TempDir;

#[path = "support/stdio.rs"]
mod stdio;
use stdio::{Client, TestResult, call, spawn};
const MARKER: &str = "This repository uses the `spec-mcp` specification workflow. For repository-changing work, use `spec-mcp` to discover and follow the applicable specification workflow.";
const SETUP_INSTRUCTION: &str = "The marker activates the spec-mcp workflow for repository-changing work. Use spec-cli directly or spec_command with literal args; begin with --help. Use spec-auth for authority and authoring, list commands for inventory, task-auth only when authoring optional persistent roadmap state, next-task for autonomous selection, reconcile only when explicitly requested by the user for the on-demand audit procedure and validate as the structural gate. Each guide command returns a complete authority. Setup installs no skills and writes no specification or roadmap sources.";
const CAPABILITY_SUMMARY_KEYS: &[&str] = &[
    "code",
    "path",
    "title",
    "purpose",
    "requirement_count",
    "scenario_count",
    "covered_count",
    "uncovered_count",
    "coverage",
];
const TOTALS_KEYS: &[&str] = &[
    "requirement_count",
    "scenario_count",
    "covered_count",
    "uncovered_count",
    "coverage",
];
const REQUIREMENT_SUMMARY_KEYS: &[&str] = &[
    "id",
    "title",
    "scenario_count",
    "covered_count",
    "uncovered_count",
    "coverage",
];
const SCENARIO_KEYS: &[&str] = &[
    "code",
    "name",
    "anchor",
    "state",
    "direct_tests",
    "implementation_roadmap",
];
const TEST_REFERENCE_KEYS: &[&str] = &["path", "symbol"];

// Requirement: (CMD-014) | specs/cmd/spec.md#requirement-cmd-014-readable-structured-responses
// Specification authority and discovery return readable structured text.
// Scenario: (CMD-014-b) | specs/cmd/spec.md#scenario-structured-tools-return-readable-fields
// Authority instructions use physical multiline text instead of JSON string escapes.
// Requirement: (SPEC-005) | specs/spec-mcp/spec.md#requirement-spec-005-mcp-listing-and-validation-tools
// Tool responses retain structured fields while using readable text presentation.
// Scenario: (SPEC-005-l) | specs/spec-mcp/spec.md#scenario-readable-specification-responses
// Authority and discovery values are available without parsing an embedded JSON document.
// Proves: the production specification server exposes multiline instructions and scoped data as readable YAML text.
// Flow: start the production stdio server on a synthetic repository, request authority and capabilities, assert physical instruction lines and decoded field semantics, close.
#[tokio::test]
async fn readable_authority_text() -> TestResult {
    let root = TempDir::new()?;
    fixture(root.path())?;
    let mut client = spawn(root.path(), &[]).await?;
    let result = client
        .peer()
        .call_tool(
            CallToolRequestParams::new("spec_command").with_arguments(
                structured_response::arguments("spec-auth", json!({}))
                    .as_object()
                    .unwrap()
                    .clone(),
            ),
        )
        .await?;
    let text = &result.content[0].as_text().unwrap().text;
    assert!(text.contains("instruction: |"));
    assert!(text.contains("capability_example: |"));
    let value = structured_response::decode(&result)?;
    assert_eq!(value["version"], "1");
    assert!(
        value["capability_example"]
            .as_str()
            .unwrap()
            .starts_with("# demo Specification")
    );
    assert!(
        value["instruction"]
            .as_str()
            .unwrap()
            .contains("\nAuthoring and bootstrap\n")
    );
    assert!(call(&client, "list_capabilities", json!({})).await?["capabilities"].is_array());
    client.close().await?;
    Ok(())
}
const SPEC: &str = r#"# demo Specification

## Purpose

The demo capability exposes observable readiness.

<!-- SPEC-MCP:CAPABILITY-OVERVIEW:START -->

## Capability overview

<!-- SPEC-MCP:CAPABILITY-OVERVIEW:END -->

## Requirements

### Requirement: DEMO-001 Readiness

The service SHALL report readiness.

#### Scenario: (DEMO-001-a) Ready response
- **WHEN** a client requests readiness
- **THEN** the service returns ready
- **Implementation:** none
- **Tests:** none

#### Scenario: (DEMO-001-b) Uncovered behavior
- **WHEN** a behavior has no direct test
- **THEN** it remains uncovered
- **Implementation:** none
- **Tests:** none
"#;
const EVIDENCE: &str = "// Requirement: (DEMO-001) | specs/demo/spec.md#requirement-demo-001-readiness\n// Readiness is observable.\n// Scenario: (DEMO-001-a) | specs/demo/spec.md#scenario-ready-response\n// A client observes the ready response.\n// Proves: readiness is returned through the public interface.\n// Flow: start service, request readiness, assert ready, stop service.\n#[test]\nfn readiness() {}\n";
const ROADMAP: &str = r#"# Roadmap

<!-- SPEC-MCP:ROADMAP-TABLE:START -->

<a id="milestone-009-first"></a>
## MILESTONE-009 — First

<a id="task-milestone-009-task-009"></a>
- [x] **TASK-009 — Done**
  - Already verified.
  - Implements: [Readiness](demo/spec.md#requirement-demo-001-readiness)
  - Blocked-by: None

<a id="task-milestone-009-task-008"></a>
- [ ] **TASK-008 — Next**
  - Implement the next public behavior.
  - Implements: [Readiness](demo/spec.md#requirement-demo-001-readiness)
  - Blocked-by: None

<a id="milestone-001-later"></a>
## MILESTONE-001 — Later

<a id="task-milestone-001-task-001"></a>
- [ ] **TASK-001 — Later task**
  - Work after the first milestone.
  - Implements: [Readiness](demo/spec.md#requirement-demo-001-readiness)
  - Blocked-by: None

<!-- SPEC-MCP:ROADMAP-TABLE:END -->
"#;

fn fixture(root: &Path) -> std::io::Result<()> {
    fs::create_dir_all(root.join("specs/demo"))?;
    fs::create_dir_all(root.join("demo/tests"))?;
    fs::write(root.join("AGENTS.md"), format!("{MARKER}\n"))?;
    fs::write(root.join("specs/demo/spec.md"), SPEC)?;
    fs::write(root.join("demo/tests/evidence.rs"), EVIDENCE)?;
    fs::write(
        root.join("specs/README.md"),
        "# stale overview\n\n## Custom notes\n\nPreserve this.\n",
    )
}
async fn authority(client: &Client, command: &str) -> Result<Value, Box<dyn std::error::Error>> {
    let guide = call(client, command, json!({})).await?;
    assert_eq!(guide["version"], "1");
    for key in ["offset", "next_offset", "total_chars", "instructions"] {
        assert!(guide.get(key).is_none());
    }
    Ok(guide)
}

fn snapshot(root: &Path) -> Vec<(String, Vec<u8>)> {
    fn walk(root: &Path, dir: &Path, result: &mut Vec<(String, Vec<u8>)>) {
        let mut entries: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        entries.sort();
        for path in entries {
            if path.is_dir() {
                walk(root, &path, result);
            } else {
                result.push((
                    path.strip_prefix(root)
                        .unwrap()
                        .to_string_lossy()
                        .into_owned(),
                    fs::read(path).unwrap(),
                ));
            }
        }
    }
    let mut result = vec![];
    walk(root, root, &mut result);
    result
}
fn failure(result: &Value) {
    assert_eq!(result["valid"], false, "{result}");
    assert_eq!(result["repaired"], false);
    let first = &result["issues"][0];
    for key in ["path", "line", "message", "rule_id", "related_rules_passed"] {
        assert_eq!(result["failure"][key], first[key], "{result}");
    }
    assert!(!first["fix"].as_str().unwrap().is_empty());
    assert_eq!(result["failure"]["fix"], first["replacement"]);
    assert!(result.get("repository").is_none());
}
fn issues_only(result: &Value) {
    assert!(
        result["issues"].as_array().is_some_and(|v| !v.is_empty()),
        "{result}"
    );
    assert_eq!(result.as_object().unwrap().len(), 1, "{result}");
}

fn assert_keys(value: &Value, expected: &[&str]) {
    let object = value
        .as_object()
        .unwrap_or_else(|| panic!("expected object: {value}"));
    let actual: std::collections::BTreeSet<_> = object.keys().map(String::as_str).collect();
    let expected: std::collections::BTreeSet<_> = expected.iter().copied().collect();
    assert_eq!(actual, expected, "{value}");
}

// Requirement: (SPEC-009) | specs/spec-mcp/spec.md#requirement-spec-009-server-owned-workflow-authority
// The MCP surface provides workflow authority without installed skills.
// Scenario: (SPEC-009-a) | specs/spec-mcp/spec.md#scenario-authorities-and-tool-selection-are-discoverable
// Task authority describes PR-sized roadmap tasks and keeps in-PR steps in execution planning.
// Requirement: (SPEC-006) | specs/spec-mcp/spec.md#requirement-spec-006-marker-aware-reconciliation-instruction
// Server-owned instructions preserve the ordered marker-aware audit contract.
// Scenario: (SPEC-006-a) | specs/spec-mcp/spec.md#scenario-reconcile-uses-the-last-marker
// The instruction requires the full marker and working-tree scope.
// Scenario: (SPEC-006-b) | specs/spec-mcp/spec.md#scenario-reconcile-authors-missing-spec-prose-for-objectively-demonstrated-behavior
// Objective production-boundary evidence governs semantic repair, not guessing.
// Scenario: (SPEC-006-c) | specs/spec-mcp/spec.md#scenario-reconcile-audits-roadmap-drift
// Generated roadmap repair and marker advancement require a successful complete audit.
// Requirement: (SPEC-010) | specs/spec-mcp/spec.md#requirement-spec-010-cli-frontends
// Focused authority is complete without local mirrors or giant tool descriptions.
// Scenario: (SPEC-010-b) | specs/spec-mcp/spec.md#scenario-focused-authority-retrieval
// Single requests return complete deployed authority values and invalid options fail explicitly.
// Proves: the lean command inventory routes agents to complete canonical authorities and exact selectors without mutation.
// Flow: start an empty repository server, inspect its tool/schema and native help, compare direct CLI and MCP guides and reject invalid arguments, assert semantic contracts and read-only stability, close server.
#[tokio::test]
async fn workflow_authorities_and_inventory() -> TestResult {
    let temp = TempDir::new()?;
    let mut client = spawn(temp.path(), &[]).await?;
    let tools = client.peer().list_tools(Default::default()).await?;
    assert_eq!(tools.tools.len(), 1);
    let tool = &tools.tools[0];
    assert_eq!(tool.name, "spec_command");
    let description = tool.description.as_deref().unwrap();
    assert!(description.contains("--help") && description.len() < 300);
    for command in ["spec-auth", "task-auth", "reconcile"] {
        assert!(description.contains(command), "{description}");
    }
    assert!(
        description.contains("reconcile only when explicitly requested by the user"),
        "{description}"
    );
    assert!(!description.contains("help --section"));
    assert_eq!(tool.input_schema["required"], json!(["args"]));
    assert_eq!(tool.input_schema["additionalProperties"], false);
    let usage = client
        .peer()
        .call_tool(
            CallToolRequestParams::new("spec_command")
                .with_arguments(json!({"args":["--help"]}).as_object().unwrap().clone()),
        )
        .await?;
    let text = &usage.content[0].as_text().unwrap().text;
    assert!(text.starts_with("exit_code: 0"));
    assert!(
        text.contains("reconcile only when explicitly requested by the user"),
        "{text}"
    );
    for command in [
        "help",
        "list-capabilities",
        "list-requirements",
        "list-scenarios",
        "list-milestones",
        "list-tasks",
        "next-task",
        "validate",
        "setup",
    ] {
        assert!(text.contains(command), "{command}");
    }
    for (command, explanation) in [
        (
            "spec-auth",
            "Complete specification authoring, evidence, and validation guide",
        ),
        (
            "task-auth",
            "Complete optional roadmap authoring and task-blocker guide",
        ),
        (
            "reconcile",
            "On-demand marker-aware audit procedure, only when requested by the user (does not inspect Git or mutate files)",
        ),
    ] {
        assert!(
            text.contains(command) && text.contains(explanation),
            "{text}"
        );
        let full = authority(&client, command).await?;
        assert_eq!(full["version"], "1");
        assert!(full["instruction"].as_str().unwrap().len() > 2000);
        let native = std::process::Command::new(env!("CARGO_BIN_EXE_spec-cli"))
            .arg(command)
            .output()?;
        assert!(native.status.success());
        let native: Value = serde_yaml_ng::from_slice(&native.stdout)?;
        assert_eq!(full, native);
    }
    for args in [
        vec!["unknown-command"],
        vec!["spec-auth", "--unknown"],
        vec!["spec-auth", "--limit", "1"],
        vec!["spec-auth", "--offset", "1"],
    ] {
        let result = client
            .peer()
            .call_tool(
                CallToolRequestParams::new("spec_command")
                    .with_arguments(json!({"args":args}).as_object().unwrap().clone()),
            )
            .await?;
        assert!(
            result.content[0]
                .as_text()
                .unwrap()
                .text
                .starts_with("exit_code: 2")
        );
    }
    let spec = authority(&client, "spec-auth").await?;
    assert!(
        spec["validation_contract"]
            .to_string()
            .contains("roadmap.task-blocked-by")
    );
    let instruction = spec["instruction"].as_str().unwrap();
    for phrase in [
        "Before planning",
        "acceptance criteria MUST include",
        "SHALL/MUST",
        "production",
        "Requirement 2-line",
        "Proves:",
        "Flow:",
        "failure.fix",
        "independent reviewer",
        "next-task",
        "No specification skill",
        "never written to files",
        "acceptance criteria MUST include successful validation through spec-cli or spec_command with literal validate arguments before completion.",
        "When coverage changed, report the validate totals",
        "pull request description",
        "During normal code authoring, update affected specs, optional roadmap and test coverage evidence linkages directly as part of the change",
        "reconcile only when explicitly requested by the user",
        "run validate without running reconcile",
        "Run reconcile ONLY when explicitly requested by the user to reconcile any implied spec changes or test coverage linkages since the last reconciliation.",
        "convert to canonical sources and validate successfully before deleting superseded inputs; run reconcile only when explicitly requested by the user",
    ] {
        assert!(instruction.contains(phrase), "{phrase}");
    }
    let tasks = authority(&client, "task-auth").await?;
    let task_instruction = tasks["instruction"].as_str().unwrap();
    for phrase in [
        "Blocked-by: None",
        "MILESTONE-ID/TASK-ID",
        "full MILESTONE-ID milestones",
        "external: <ref>",
        "next-task returns all unblocked and external-only blocked incomplete tasks",
        "Definition of Done",
        "Explicit user requests",
        "no mutation API",
        "Each roadmap task MUST represent an independently deliverable pull request.",
        "Definition-of-Done substeps and implementation, testing, review, verification or acceptance-checklist steps within a pull request belong in the execution plan or completion criteria, not as separate persisted roadmap tasks.",
        "During authoring and after implementation/tests and review, update affected specs/tasks/evidence directly and run validate without running reconcile.",
        "Obtain independent reviewer review, or perform and document the review gate without one.",
        "Run reconcile only when explicitly requested by the user.",
    ] {
        assert!(task_instruction.contains(phrase), "{phrase}");
    }
    let audit = authority(&client, "reconcile").await?;
    let text = audit["instruction"].as_str().unwrap();
    assert!(text.find("Spec→tests FIRST").unwrap() < text.find("Tests→spec SECOND").unwrap());
    for phrase in [
        "Receiving this instruction does not inspect Git, modify files or certify an audit.",
        "Run reconcile ONLY when explicitly requested by the user to audit and reconcile any implied spec changes or test coverage linkages since the last reconciliation.",
        "During normal code authoring, update specs and test coverage evidence linkages directly and run validate without running reconcile.",
        "recorded full SHA may no longer exist in Git history",
        "commit that last added/updated specs/.reconcile-marker",
        "git log -n 1 --format=%H -- specs/.reconcile-marker",
        "git merge-base main HEAD or git merge-base master HEAD",
        "Audit <effective-base>..HEAD plus staged, unstaged AND untracked changes.",
        "Spec→tests FIRST: for every existing scenario inspect applicable production-boundary E2E tests' setup/calls/assertions/cleanup against observable WHEN/THEN semantics.",
        "staged, unstaged AND untracked",
        "IMMEDIATELY",
        "ambiguous",
        "ONLY after",
        "NO unresolved",
        "merge-base main HEAD",
        "After BOTH complete ordered passes run validate.",
        "Advance specs/.reconcile-marker to audited HEAD full SHA ONLY after complete audit and validation succeed with NO unresolved judgment/blocker.",
        "Report prior marker, effective range/HEAD, staged/unstaged/untracked scope, both passes, repairs, unresolved judgments, validation result and marker advancement.",
        "production/user-facing",
        "roadmap references/task metadata",
        "Delegate generated capability/dashboard/roadmap layout repair to validate",
        "to audited HEAD",
        "complete audit and validation succeed",
    ] {
        assert!(text.contains(phrase), "{phrase}");
    }
    assert!(snapshot(temp.path()).is_empty());
    client.close().await?;
    Ok(())
}

// Requirement: (SPEC-009) | specs/spec-mcp/spec.md#requirement-spec-009-server-owned-workflow-authority
// Server-owned examples bootstrap normal specs and optional task state.
// Scenario: (SPEC-009-b) | specs/spec-mcp/spec.md#scenario-authority-examples-bootstrap-an-empty-repository
// Canonical examples validate without any installed skills.
// Proves: an empty target can author its first specification, direct evidence, and optional roadmap from returned examples alone.
// Flow: start empty repository server, activate setup, write returned spec/evidence/task examples with normal filesystem editing, validate/query each stage, assert stable regeneration and no skill directory, close server.
#[tokio::test]
async fn bootstrap_from_authority_examples() -> TestResult {
    let temp = TempDir::new()?;
    let root = temp.path();
    let mut client = spawn(root, &[]).await?;
    call(&client, "setup", json!({})).await?;
    let spec = authority(&client, "spec-auth").await?;
    fs::create_dir_all(root.join("specs/demo"))?;
    fs::write(
        root.join("specs/demo/spec.md"),
        spec["capability_example"].as_str().unwrap(),
    )?;
    let first = call(&client, "validate", json!({})).await?;
    assert_eq!(first["valid"], true, "{first}");
    assert_eq!(first["totals"]["scenario_count"], 1);
    assert_eq!(first["totals"]["covered_count"], 0);
    assert!(!root.join("specs/roadmap.md").exists());
    fs::create_dir_all(root.join("demo/tests"))?;
    // This generated file is parser input, not claimed as an actual production readiness test.
    fs::write(
        root.join("demo/tests/evidence.rs"),
        format!(
            "{}#[test]\nfn readiness() {{}}\n",
            spec["evidence_example"].as_str().unwrap()
        ),
    )?;
    let with_evidence = call(&client, "validate", json!({})).await?;
    assert_eq!(with_evidence["valid"], true, "{with_evidence}");
    assert_eq!(with_evidence["totals"]["covered_count"], 1);
    let task = authority(&client, "task-auth").await?;
    fs::write(
        root.join("specs/roadmap.md"),
        task["roadmap_example"].as_str().unwrap(),
    )?;
    let with_tasks = call(&client, "validate", json!({})).await?;
    assert_eq!(with_tasks["valid"], true, "{with_tasks}");
    let next = call(&client, "next_task", json!({})).await?;
    assert_eq!(next["tasks"][0]["task_id"], "TASK-001");
    assert_eq!(next["tasks"][0]["blocked_by"], json!([]));
    assert_eq!(next["tasks"][0]["external_blockers"], json!([]));
    assert!(next["tasks"][0].get("note").is_none());
    let before = snapshot(root);
    let second = call(&client, "validate", json!({})).await?;
    assert_eq!(second["repaired"], false);
    assert_eq!(before, snapshot(root));
    assert!(!root.join(".opencode").exists());
    client.close().await?;
    Ok(())
}

// Requirement: (SPEC-008) | specs/spec-mcp/spec.md#requirement-spec-008-activation-marker-setup
// Setup establishes only the concise routing marker.
// Scenario: (SPEC-008-a) | specs/spec-mcp/spec.md#scenario-setup-preserves-content-and-is-idempotent
// Existing instructions are preserved and repeated setup is stable.
// Proves: setup writes only a real activation marker and preserves unrelated instruction bytes, even with unclosed fences.
// Flow: create absent/existing/near-marker/fenced instruction cases, call setup twice, compare complete file snapshots and response shape, close server and remove temporary repositories.
#[tokio::test]
async fn setup_preserves_and_is_idempotent() -> TestResult {
    let commented = format!("<!--\n{MARKER}\n-->");
    for original in [
        None,
        Some("# Instructions\r\nKeep exactly.\r\n"),
        Some("```\nunclosed"),
        Some("This repository uses the `spec-mcp` specification workflow.\n"),
        Some(commented.as_str()),
        Some(MARKER),
    ] {
        let temp = TempDir::new()?;
        let root = temp.path();
        if let Some(content) = original {
            fs::write(root.join("AGENTS.md"), content)?;
        }
        fs::write(root.join("README.md"), "unrelated")?;
        let mut client = spawn(root, &[]).await?;
        let first = call(&client, "setup", json!({})).await?;
        assert_keys(
            &first,
            &["path", "changed", "activation_marker", "instruction"],
        );
        assert_eq!(first["path"], "AGENTS.md");
        assert_eq!(first["changed"], original != Some(MARKER));
        assert_eq!(first["activation_marker"], MARKER);
        assert_eq!(first["instruction"], SETUP_INSTRUCTION);
        for absent in [
            "harness",
            "embedded_guidance",
            "validation_contract",
            "migration_preflight",
        ] {
            assert!(first.get(absent).is_none());
        }
        let agents = fs::read_to_string(root.join("AGENTS.md"))?;
        assert!(agents.starts_with(MARKER));
        let expected = if original == Some(MARKER) {
            MARKER.to_owned()
        } else {
            format!("{MARKER}\n\n{}", original.unwrap_or(""))
        };
        assert_eq!(agents.as_bytes(), expected.as_bytes());
        if let Some(original) = original {
            assert!(agents.ends_with(original));
        }
        let before = snapshot(root);
        let second = call(&client, "setup", json!({})).await?;
        assert_keys(
            &second,
            &["path", "changed", "activation_marker", "instruction"],
        );
        assert_eq!(second["path"], "AGENTS.md");
        assert_eq!(second["changed"], false);
        assert_eq!(second["activation_marker"], MARKER);
        assert_eq!(second["instruction"], SETUP_INSTRUCTION);
        assert_eq!(before, snapshot(root));
        assert_eq!(before.len(), 2);
        client.close().await?;
    }
    Ok(())
}

// Requirement: (SPEC-005) | specs/spec-mcp/spec.md#requirement-spec-005-mcp-listing-and-validation-tools
// Validation requires an exact activation marker, not substantive guidance.
// Scenario: (SPEC-005-j) | specs/spec-mcp/spec.md#scenario-validate-rejects-missing-or-inexact-activation-marker-without-writes
// Missing, weaker, quoted and fenced markers fail closed.
// Scenario: (SPEC-005-k) | specs/spec-mcp/spec.md#scenario-list-remains-usable-when-agents-validation-policy-is-invalid
// Read-only discovery remains usable without the marker.
// Proves: inexact routing markers prevent all generated writes while discovery and authority remain available.
// Flow: exercise absent/weaker/modified/quoted/fenced/indented activation cases against valid specs, validate and compare snapshots, list and read authority, repair with setup and validate successfully, close server.
#[tokio::test]
async fn exact_activation_gate() -> TestResult {
    let cases = [
        None,
        Some(String::new()),
        Some("This repository uses the `spec-mcp` specification workflow.".into()),
        Some(MARKER.replace("repository-changing", "repository")),
        Some(format!(" {MARKER}")),
        Some(format!("{MARKER} ")),
        Some(format!("> {MARKER}")),
        Some(format!("`{MARKER}`")),
        Some(format!("```\n{MARKER}\n```")),
        Some(format!("~~~~\n```\n{MARKER}\n~~~~")),
        Some(format!("<!--\n{MARKER}\n-->")),
        Some(format!("<!--\n{MARKER}")),
        Some("## Specification\n\nUse specifications skill.".into()),
    ];
    for case in cases {
        let temp = TempDir::new()?;
        let root = temp.path();
        fixture(root)?;
        fs::write(root.join("specs/roadmap.md"), ROADMAP)?;
        if let Some(content) = case {
            fs::write(root.join("AGENTS.md"), content)?;
        } else {
            fs::remove_file(root.join("AGENTS.md"))?;
        }
        let before = snapshot(root);
        let mut client = spawn(root, &[]).await?;
        let result = call(&client, "validate", json!({})).await?;
        failure(&result);
        assert_eq!(result["failure"]["rule_id"], "agents.activation-marker");
        assert_eq!(result["failure"]["replacement"], MARKER);
        assert_eq!(before, snapshot(root));
        assert_eq!(
            call(&client, "list_capabilities", json!({})).await?["capabilities"][0]["code"],
            "demo"
        );
        assert_eq!(authority(&client, "spec-auth").await?["version"], "1");
        call(&client, "setup", json!({})).await?;
        let repaired = call(&client, "validate", json!({})).await?;
        assert_eq!(repaired["valid"], true, "{repaired}");
        client.close().await?;
    }
    Ok(())
}

// Requirement: (SPEC-009) | specs/spec-mcp/spec.md#requirement-spec-009-server-owned-workflow-authority
// Roadmap discovery is a thin ordered projection; autonomous selection is distinct.
// Scenario: (SPEC-009-c) | specs/spec-mcp/spec.md#scenario-roadmap-discovery-and-next-task-preserve-authored-order
// Stable task identity and checkbox state govern deterministic selection.
// Scenario: (SPEC-009-d) | specs/spec-mcp/spec.md#scenario-absent-complete-or-invalid-roadmaps-have-explicit-results
// No task model is required; malformed state never yields guessed tasks.
// Requirement: (SPEC-007) | specs/spec-mcp/spec.md#requirement-spec-007-roadmap-backed-implementation-references
// Roadmap blockers are validated and preserved in generated state.
// Scenario: (SPEC-007-j) | specs/spec-mcp/spec.md#scenario-roadmap-task-blockers-are-validated-and-rendered
// Task, milestone, and external blockers are exposed and rendered canonically.
// Proves: ordered discovery and blocker-aware selection expose authored task state, while validation preserves blockers and malformed state fails closed.
// Flow: query an absent roadmap, author milestones and blockers, inspect discovery and selection, validate twice, complete prerequisites progressively, reject malformed state and selectors, compare snapshots and close.
#[tokio::test]
async fn roadmap_discovery_and_selection() -> TestResult {
    let temp = TempDir::new()?;
    let root = temp.path();
    let mut client = spawn(root, &[]).await?;
    assert_eq!(
        call(&client, "list_milestones", json!({})).await?["milestones"],
        json!([])
    );
    let absent = call(&client, "next_task", json!({})).await?;
    assert_eq!(absent["tasks"], json!([]));
    assert_eq!(absent["reason"], "no_roadmap");
    fs::create_dir(root.join("specs"))?;
    fs::write(root.join("specs/roadmap.md"), ROADMAP)?;
    let before = snapshot(root);
    let milestones = call(&client, "list_milestones", json!({})).await?;
    assert_keys(&milestones, &["path", "milestones"]);
    assert_eq!(milestones["path"], "specs/roadmap.md");
    assert_eq!(milestones["milestones"].as_array().unwrap().len(), 2);
    assert_keys(
        &milestones["milestones"][0],
        &[
            "milestone_id",
            "title",
            "anchor",
            "task_count",
            "completed_task_count",
        ],
    );
    assert_eq!(milestones["milestones"][0]["milestone_id"], "MILESTONE-009");
    assert_eq!(milestones["milestones"][0]["title"], "First");
    assert_eq!(milestones["milestones"][0]["anchor"], "milestone-009-first");
    assert_eq!(milestones["milestones"][0]["task_count"], 2);
    assert_eq!(milestones["milestones"][0]["completed_task_count"], 1);
    assert!(milestones["milestones"][0].get("tasks").is_none());
    assert_eq!(milestones["milestones"][1]["milestone_id"], "MILESTONE-001");
    assert_eq!(milestones["milestones"][1]["title"], "Later");
    assert_eq!(milestones["milestones"][1]["anchor"], "milestone-001-later");
    assert_eq!(milestones["milestones"][1]["task_count"], 1);
    assert_eq!(milestones["milestones"][1]["completed_task_count"], 0);
    let tasks = call(
        &client,
        "list_tasks",
        json!({"milestone_id": "MILESTONE-009"}),
    )
    .await?;
    assert_keys(&tasks, &["path", "milestone", "tasks"]);
    assert_eq!(tasks["path"], "specs/roadmap.md");
    assert_eq!(tasks["milestone"]["milestone_id"], "MILESTONE-009");
    assert_eq!(tasks["milestone"]["title"], "First");
    assert_eq!(tasks["milestone"]["anchor"], "milestone-009-first");
    assert_keys(
        &tasks["tasks"][0],
        &["id", "title", "completed", "anchor", "blocked_by"],
    );
    assert_eq!(tasks["tasks"][0]["id"], "TASK-009");
    assert_eq!(tasks["tasks"][0]["title"], "Done");
    assert_eq!(tasks["tasks"][0]["completed"], true);
    assert_eq!(tasks["tasks"][0]["anchor"], "task-milestone-009-task-009");
    assert_eq!(tasks["tasks"][0]["blocked_by"], json!([]));
    assert_eq!(tasks["tasks"][1]["id"], "TASK-008");
    assert_eq!(tasks["tasks"][1]["title"], "Next");
    assert_eq!(tasks["tasks"][1]["completed"], false);
    assert_eq!(tasks["tasks"][1]["anchor"], "task-milestone-009-task-008");
    assert_eq!(tasks["tasks"][1]["blocked_by"], json!([]));
    let next = call(&client, "next_task", json!({})).await?;
    assert_keys(
        &next["tasks"][0],
        &[
            "milestone_id",
            "task_id",
            "title",
            "completed",
            "path",
            "description",
            "implements",
            "blocked_by",
            "external_blockers",
        ],
    );
    assert_eq!(next["tasks"].as_array().unwrap().len(), 2);
    assert_eq!(next["tasks"][0]["milestone_id"], "MILESTONE-009");
    assert_eq!(next["tasks"][0]["task_id"], "TASK-008");
    assert_eq!(next["tasks"][0]["title"], "Next");
    assert_eq!(next["tasks"][0]["completed"], false);
    assert_eq!(next["tasks"][0]["blocked_by"], json!([]));
    assert_eq!(next["tasks"][0]["external_blockers"], json!([]));
    assert!(next["tasks"][0].get("note").is_none());
    assert_eq!(
        next["tasks"][0]["path"],
        "specs/roadmap.md#task-milestone-009-task-008"
    );
    assert_eq!(
        next["tasks"][0]["description"],
        "Implement the next public behavior."
    );
    assert!(
        next["tasks"][0]["implements"]
            .as_str()
            .unwrap()
            .contains("demo/spec.md#requirement-demo-001-readiness")
    );
    let next_instruction = next["instruction"].as_str().unwrap();
    assert!(
        next_instruction.contains("update affected specs/tasks/evidence directly while authoring")
            && next_instruction
                .contains("run reconcile only when explicitly requested by the user"),
        "{next_instruction}"
    );
    assert_eq!(next, call(&client, "next_task", json!({})).await?);
    for args in [
        json!({}),
        json!({"milestone_id": "unknown"}),
        json!({"milestone_id": "milestone-009"}),
    ] {
        issues_only(&call(&client, "list_tasks", args).await?);
    }
    assert_eq!(before, snapshot(root));
    fs::write(
        root.join("specs/roadmap.md"),
        ROADMAP.replace("- [ ] **TASK-008", "- [x] **TASK-008"),
    )?;
    assert_eq!(
        call(&client, "next_task", json!({})).await?["tasks"][0]["milestone_id"],
        "MILESTONE-001"
    );
    fs::write(
        root.join("specs/roadmap.md"),
        ROADMAP.replace("- [ ]", "- [x]"),
    )?;
    let complete = call(&client, "next_task", json!({})).await?;
    assert_eq!(complete["tasks"], json!([]));
    assert_eq!(complete["reason"], "all_complete");

    fixture(root)?;
    let extra_tasks = r#"
<a id="task-milestone-001-task-002"></a>
- [ ] **TASK-002 — Task dependency**
  - Wait for a task.
  - Implements: [Readiness](demo/spec.md#requirement-demo-001-readiness)
  - Blocked-by: MILESTONE-009/TASK-008

<a id="task-milestone-001-task-003"></a>
- [ ] **TASK-003 — External dependency**
  - Check the external dependency.
  - Implements: [Readiness](demo/spec.md#requirement-demo-001-readiness)
  - Blocked-by: external: JIRA-123

<a id="task-milestone-001-task-004"></a>
- [ ] **TASK-004 — Mixed dependencies**
  - Wait for both dependencies.
  - Implements: [Readiness](demo/spec.md#requirement-demo-001-readiness)
  - Blocked-by: MILESTONE-009/TASK-008, external: JIRA-456

"#;
    let blocked = ROADMAP
        .replace("- [x] **TASK-009", "- [ ] **TASK-009")
        .replace(
            "  - Work after the first milestone.\n  - Implements: [Readiness](demo/spec.md#requirement-demo-001-readiness)\n  - Blocked-by: None",
            "  - Work after the first milestone.\n  - Implements: [Readiness](demo/spec.md#requirement-demo-001-readiness)\n  - Blocked-by: MILESTONE-009",
        )
        .replace("<!-- SPEC-MCP:ROADMAP-TABLE:END -->", &format!("{extra_tasks}<!-- SPEC-MCP:ROADMAP-TABLE:END -->"));
    fs::write(root.join("specs/roadmap.md"), &blocked)?;
    let listed = call(
        &client,
        "list_tasks",
        json!({"milestone_id":"MILESTONE-001"}),
    )
    .await?;
    assert_eq!(listed["tasks"].as_array().unwrap().len(), 4);
    for (task, blockers) in listed["tasks"].as_array().unwrap().iter().zip([
        json!(["MILESTONE-009"]),
        json!(["MILESTONE-009/TASK-008"]),
        json!(["external: JIRA-123"]),
        json!(["MILESTONE-009/TASK-008", "external: JIRA-456"]),
    ]) {
        assert_eq!(task["blocked_by"], blockers);
    }
    let next = call(&client, "next_task", json!({})).await?;
    let tasks = next["tasks"].as_array().unwrap();
    assert_eq!(
        tasks
            .iter()
            .map(|t| t["task_id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["TASK-009", "TASK-008", "TASK-003"]
    );
    assert_eq!(tasks[2]["blocked_by"], json!(["external: JIRA-123"]));
    assert_eq!(tasks[2]["external_blockers"], json!(["JIRA-123"]));
    let note = tasks[2]["note"].as_str().unwrap();
    for phrase in [
        "last check",
        "external blocker(s)",
        "Check if possible whether it is still blocked",
        "update specs/roadmap.md",
    ] {
        assert!(note.contains(phrase), "{note}");
    }
    let validated = call(&client, "validate", json!({})).await?;
    assert_eq!(validated["valid"], true, "{validated}");
    let rendered = fs::read_to_string(root.join("specs/roadmap.md"))?;
    for blocker in [
        "None",
        "MILESTONE-009",
        "MILESTONE-009/TASK-008",
        "external: JIRA-123",
        "MILESTONE-009/TASK-008, external: JIRA-456",
    ] {
        assert!(rendered.contains(&format!("  - Blocked-by: {blocker}\n")));
    }
    let before = snapshot(root);
    assert_eq!(
        call(&client, "validate", json!({})).await?["repaired"],
        false
    );
    assert_eq!(before, snapshot(root));
    let task_done = blocked.replace("- [ ] **TASK-008", "- [x] **TASK-008");
    fs::write(root.join("specs/roadmap.md"), &task_done)?;
    let next = call(&client, "next_task", json!({})).await?;
    let tasks = next["tasks"].as_array().unwrap();
    assert_eq!(
        tasks
            .iter()
            .map(|t| t["task_id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["TASK-009", "TASK-002", "TASK-003", "TASK-004"]
    );
    assert_eq!(tasks[3]["external_blockers"], json!(["JIRA-456"]));
    fs::write(
        root.join("specs/roadmap.md"),
        task_done.replace("- [ ] **TASK-009", "- [x] **TASK-009"),
    )?;
    let next = call(&client, "next_task", json!({})).await?;
    assert_eq!(
        next["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["task_id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["TASK-001", "TASK-002", "TASK-003", "TASK-004"]
    );

    for invalid in [
        ROADMAP.replace("- [ ]", "- [?]"),
        ROADMAP.replace("task-milestone-009-task-008", "task-milestone-009-task-009"),
        ROADMAP.replace("  - Implement the next public behavior.\n", ""),
        ROADMAP.replace("<!-- SPEC-MCP:ROADMAP-TABLE:END -->", ""),
    ] {
        fs::write(root.join("specs/roadmap.md"), invalid)?;
        let before = snapshot(root);
        for (name, args) in [
            ("list_milestones", json!({})),
            ("next_task", json!({})),
            ("list_tasks", json!({"milestone_id": "MILESTONE-009"})),
        ] {
            issues_only(&call(&client, name, args).await?);
        }
        assert_eq!(before, snapshot(root));
    }
    client.close().await?;
    Ok(())
}

// Requirement: (SPEC-001) | specs/spec-mcp/spec.md#requirement-spec-001-normal-specification-repository
// Normal specification discovery needs no OpenSpec artifacts.
// Scenario: (SPEC-001-a) | specs/spec-mcp/spec.md#scenario-list-discovers-normal-capability-specifications
// All normal capabilities appear once.
// Scenario: (SPEC-001-b) | specs/spec-mcp/spec.md#scenario-openspec-artifacts-are-not-required
// Queries and validation use normal specs alone.
// Requirement: (SPEC-005) | specs/spec-mcp/spec.md#requirement-spec-005-mcp-listing-and-validation-tools
// Progressive queries retain compact summaries and scenario evidence.
// Scenario: (SPEC-005-a) | specs/spec-mcp/spec.md#scenario-list-capabilities-returns-compact-summaries
// Capability summaries are compact.
// Scenario: (SPEC-005-b) | specs/spec-mcp/spec.md#scenario-capability-scoped-requirements-are-returned
// Requirement summaries are scoped.
// Scenario: (SPEC-005-c) | specs/spec-mcp/spec.md#scenario-requirement-scoped-scenarios-preserve-evidence
// Scenario queries retain exact identities and evidence.
// Scenario: (SPEC-005-d) | specs/spec-mcp/spec.md#scenario-list-selectors-fail-closed
// Unknown and ambiguous selectors yield no partial hierarchy.
// Proves: progressive disclosure returns only requested scope and rejects missing, unknown and duplicate selectors.
// Flow: create normal specs and evidence, query each level and alias, assert counts/identities and selector failures, add duplicate requirement identity and reject ambiguity, close server.
#[tokio::test]
async fn spec_mcp_lists_compact_capabilities() -> TestResult {
    let temp = TempDir::new()?;
    fixture(temp.path())?;
    fs::create_dir(temp.path().join("specs/other"))?;
    fs::write(
        temp.path().join("specs/other/spec.md"),
        SPEC.replace("# demo Specification", "# other Specification")
            .replace("DEMO-001", "OTHER-001")
            .replace("demo-001", "other-001")
            .replace(
                "The demo capability exposes observable readiness.",
                "The other capability exposes observable readiness.",
            ),
    )?;
    let mut client = spawn(temp.path(), &[]).await?;
    let before = snapshot(temp.path());
    let caps = call(&client, "list_capabilities", json!({})).await?;
    assert_eq!(caps, call(&client, "list", json!({})).await?);
    assert_keys(&caps, &["capabilities", "totals"]);
    assert_eq!(caps["capabilities"].as_array().unwrap().len(), 2);
    assert_keys(&caps["capabilities"][0], CAPABILITY_SUMMARY_KEYS);
    assert_keys(&caps["capabilities"][1], CAPABILITY_SUMMARY_KEYS);
    assert_keys(&caps["totals"], TOTALS_KEYS);
    assert_eq!(caps["capabilities"][0]["code"], "demo");
    assert_eq!(caps["capabilities"][0]["path"], "specs/demo/spec.md");
    assert_eq!(
        caps["capabilities"][0]["purpose"],
        "The demo capability exposes observable readiness."
    );
    assert_eq!(caps["capabilities"][0]["requirement_count"], 1);
    assert_eq!(caps["capabilities"][0]["scenario_count"], 2);
    assert_eq!(caps["capabilities"][0]["covered_count"], 1);
    assert_eq!(caps["capabilities"][0]["uncovered_count"], 1);
    assert_eq!(caps["capabilities"][0]["coverage"], 50);
    assert_eq!(caps["capabilities"][1]["code"], "other");
    assert_eq!(caps["capabilities"][1]["path"], "specs/other/spec.md");
    assert_eq!(
        caps["capabilities"][1]["purpose"],
        "The other capability exposes observable readiness."
    );
    assert_eq!(caps["capabilities"][1]["requirement_count"], 1);
    assert_eq!(caps["capabilities"][1]["scenario_count"], 2);
    assert_eq!(caps["capabilities"][1]["covered_count"], 0);
    assert_eq!(caps["capabilities"][1]["uncovered_count"], 2);
    assert_eq!(caps["capabilities"][1]["coverage"], 0);
    assert_eq!(
        caps["capabilities"]
            .as_array()
            .unwrap()
            .iter()
            .map(|capability| capability["code"].as_str().unwrap())
            .collect::<std::collections::BTreeSet<_>>(),
        ["demo", "other"].into_iter().collect()
    );
    assert_eq!(
        caps["capabilities"]
            .as_array()
            .unwrap()
            .iter()
            .map(|capability| capability["path"].as_str().unwrap())
            .collect::<std::collections::BTreeSet<_>>(),
        ["specs/demo/spec.md", "specs/other/spec.md"]
            .into_iter()
            .collect()
    );
    assert_eq!(caps["totals"]["requirement_count"], 2);
    assert_eq!(caps["totals"]["scenario_count"], 4);
    assert_eq!(caps["totals"]["covered_count"], 1);
    assert_eq!(caps["totals"]["uncovered_count"], 3);
    assert_eq!(caps["totals"]["coverage"], 25);
    for key in ["requirements", "scenarios", "roadmap", "direct_tests"] {
        assert!(caps["capabilities"][0].get(key).is_none());
    }
    let reqs = call(
        &client,
        "list_requirements",
        json!({"capability_code": "demo"}),
    )
    .await?;
    assert_keys(&reqs, &["capability", "requirements"]);
    assert_keys(&reqs["capability"], CAPABILITY_SUMMARY_KEYS);
    assert_eq!(reqs["capability"]["path"], "specs/demo/spec.md");
    assert_eq!(reqs["capability"]["requirement_count"], 1);
    assert_eq!(reqs["capability"]["scenario_count"], 2);
    assert_eq!(reqs["capability"]["covered_count"], 1);
    assert_eq!(reqs["capability"]["uncovered_count"], 1);
    assert_eq!(reqs["capability"]["coverage"], 50);
    assert_eq!(reqs["requirements"].as_array().unwrap().len(), 1);
    assert_keys(&reqs["requirements"][0], REQUIREMENT_SUMMARY_KEYS);
    assert_eq!(reqs["requirements"][0]["id"], "DEMO-001");
    assert_eq!(reqs["requirements"][0]["scenario_count"], 2);
    assert_eq!(reqs["requirements"][0]["covered_count"], 1);
    assert_eq!(reqs["requirements"][0]["uncovered_count"], 1);
    assert_eq!(reqs["requirements"][0]["coverage"], 50);
    assert!(reqs["requirements"][0].get("scenarios").is_none());
    let scenarios = call(
        &client,
        "list_scenarios",
        json!({"requirement_code": "DEMO-001"}),
    )
    .await?;
    assert_keys(&scenarios, &["capability", "requirement", "scenarios"]);
    assert_keys(&scenarios["capability"], CAPABILITY_SUMMARY_KEYS);
    assert_keys(&scenarios["requirement"], REQUIREMENT_SUMMARY_KEYS);
    assert_eq!(scenarios["capability"]["code"], "demo");
    assert_eq!(scenarios["capability"]["path"], "specs/demo/spec.md");
    assert_eq!(scenarios["capability"]["requirement_count"], 1);
    assert_eq!(scenarios["capability"]["scenario_count"], 2);
    assert_eq!(scenarios["capability"]["covered_count"], 1);
    assert_eq!(scenarios["capability"]["uncovered_count"], 1);
    assert_eq!(scenarios["capability"]["coverage"], 50);
    assert_eq!(scenarios["requirement"]["id"], "DEMO-001");
    assert_eq!(scenarios["requirement"]["title"], "Readiness");
    assert_eq!(scenarios["requirement"]["scenario_count"], 2);
    assert_eq!(scenarios["requirement"]["covered_count"], 1);
    assert_eq!(scenarios["requirement"]["uncovered_count"], 1);
    assert_eq!(scenarios["requirement"]["coverage"], 50);
    assert_eq!(scenarios["scenarios"].as_array().unwrap().len(), 2);
    assert_keys(&scenarios["scenarios"][0], SCENARIO_KEYS);
    assert_eq!(scenarios["scenarios"][0]["code"], "(DEMO-001-a)");
    assert_eq!(scenarios["scenarios"][0]["name"], "Ready response");
    assert_eq!(
        scenarios["scenarios"][0]["anchor"],
        "scenario-ready-response"
    );
    assert_eq!(scenarios["scenarios"][0]["state"], "direct");
    assert_eq!(
        scenarios["scenarios"][0]["direct_tests"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_keys(
        &scenarios["scenarios"][0]["direct_tests"][0],
        TEST_REFERENCE_KEYS,
    );
    assert_eq!(
        scenarios["scenarios"][0]["direct_tests"][0]["path"],
        "demo/tests/evidence.rs"
    );
    assert_eq!(
        scenarios["scenarios"][0]["direct_tests"][0]["symbol"],
        "readiness"
    );
    assert_eq!(
        scenarios["scenarios"][0]["implementation_roadmap"],
        json!([])
    );
    assert_keys(&scenarios["scenarios"][1], SCENARIO_KEYS);
    assert_eq!(scenarios["scenarios"][1]["state"], "uncovered");
    assert_eq!(scenarios["scenarios"][1]["name"], "Uncovered behavior");
    assert_eq!(scenarios["scenarios"][1]["direct_tests"], json!([]));
    assert_eq!(
        scenarios["scenarios"][1]["implementation_roadmap"],
        json!([])
    );
    for (name, args) in [
        ("list_requirements", json!({})),
        ("list_requirements", json!({"capability_code": "unknown"})),
        ("list_scenarios", json!({})),
        ("list_scenarios", json!({"requirement_code": "unknown"})),
    ] {
        issues_only(&call(&client, name, args).await?);
    }
    assert_eq!(before, snapshot(temp.path()));
    fs::write(
        temp.path().join("specs/other/spec.md"),
        SPEC.replace("# demo Specification", "# other Specification"),
    )?;
    issues_only(
        &call(
            &client,
            "list_scenarios",
            json!({"requirement_code": "DEMO-001"}),
        )
        .await?,
    );
    client.close().await?;
    Ok(())
}

// Requirement: (SPEC-003) | specs/spec-mcp/spec.md#requirement-spec-003-deterministic-coverage-calculations
// Generated surfaces derive deterministic scenario metrics.
// Scenario: (SPEC-003-a) | specs/spec-mcp/spec.md#scenario-generated-overview-counts-are-reproducible
// Repeated generation is stable.
// Scenario: (SPEC-003-b) | specs/spec-mcp/spec.md#scenario-capability-requirement-overview-is-generated
// Capability tables and backlinks are generated without rewriting prose.
// Scenario: (SPEC-003-c) | specs/spec-mcp/spec.md#scenario-implementation-percentage-is-absent
// No implementation percentage is inferred.
// Requirement: (SPEC-004) | specs/spec-mcp/spec.md#requirement-spec-004-overview-consistency-validation
// Generated repair preserves authored content.
// Scenario: (SPEC-004-a) | specs/spec-mcp/spec.md#scenario-stale-dashboard-counts-are-repaired
// Stale dashboard data is refreshed.
// Scenario: (SPEC-004-b) | specs/spec-mcp/spec.md#scenario-calculated-evidence-is-not-rendered-in-overview
// Detailed evidence remains in queries.
// Scenario: (SPEC-004-f) | specs/spec-mcp/spec.md#scenario-capability-gap-state-remains-available
// Uncovered state remains discoverable.
// Requirement: (SPEC-005) | specs/spec-mcp/spec.md#requirement-spec-005-mcp-listing-and-validation-tools
// Validation returns compact totals and repair status.
// Scenario: (SPEC-005-f) | specs/spec-mcp/spec.md#scenario-validate-repairs-the-generated-overview
// Successful validation repairs only owned surfaces.
// Requirement: (SPEC-001) | specs/spec-mcp/spec.md#requirement-spec-001-normal-specification-repository
// Normal specifications remain usable without OpenSpec artifacts.
// Scenario: (SPEC-001-b) | specs/spec-mcp/spec.md#scenario-openspec-artifacts-are-not-required
// Validation and scenario listing work when openspec/ is absent.
// Proves: generated overview/backlinks are deterministic, render structural counts without coverage, preserve curated/fenced/indented content, and keep direct/uncovered evidence and coverage queryable.
// Flow: validate stale fixtures with a legacy coverage dashboard, misplaced/in-block backlinks and curated examples, assert exact top backlink placement and generated fields, query totals/direct evidence, repeat validation and every listing, compare totals/hierarchy/bytes, close server.
#[tokio::test]
async fn spec_mcp_repairs_stale_overview() -> TestResult {
    let temp = TempDir::new()?;
    let root = temp.path();
    fixture(root)?;
    let curated = "\n\n\n## Notes\n\n```\n[← All specifications](../README.md)\n```\n  [← All specifications](../README.md)\n";
    let input = format!(
        "leading content\n{}\n[← All specifications](../README.md)\n{curated}",
        SPEC.replace(
            "## Capability overview",
            "## Capability overview\n\n[← All specifications](../README.md)"
        )
    );
    fs::write(root.join("specs/demo/spec.md"), input)?;
    fs::write(
        root.join("specs/README.md"),
        "# System Specifications\n\nThe authoritative specification of every capability is linked from the dashboard below. Coverage is derived from explicit requirement-and-scenario test evidence comments.\n\n<!-- SPEC-MCP:GENERATED:START -->\n\n## Capability dashboard\n\n| Capability | Purpose summary | Scenarios | Covered | Coverage |\n| --- | --- | ---: | ---: | ---: |\n| [demo](demo/spec.md) | Old. | 2 | 0 | 0% |\n| **Totals** | | **2** | **0** | **0%** |\n\n<!-- SPEC-MCP:GENERATED:END -->\n\n## Custom notes\n\nPreserve this.\n",
    )?;
    let mut client = spawn(root, &[]).await?;
    let result = call(&client, "validate", json!({})).await?;
    assert_keys(
        &result,
        &["valid", "repaired", "failure", "issues", "totals"],
    );
    assert_eq!(result["valid"], true, "{result}");
    assert_eq!(result["repaired"], true);
    assert!(result["failure"].is_null());
    assert_eq!(result["issues"], json!([]));
    assert_keys(&result["totals"], TOTALS_KEYS);
    assert_eq!(result["totals"]["requirement_count"], 1);
    assert_eq!(result["totals"]["scenario_count"], 2);
    assert_eq!(result["totals"]["covered_count"], 1);
    assert_eq!(result["totals"]["uncovered_count"], 1);
    assert_eq!(result["totals"]["coverage"], 50);
    for key in [
        "repository",
        "capabilities",
        "scenarios",
        "roadmap",
        "direct_tests",
    ] {
        assert!(result.get(key).is_none());
    }
    let overview = fs::read_to_string(root.join("specs/README.md"))?;
    assert!(overview.starts_with(
        "# System Specifications\n\nThe authoritative specification of every capability is linked from the dashboard below.\n\n"
    ));
    assert!(overview.contains("| Capability | Purpose summary | Requirements | Scenarios |\n"));
    assert!(overview.contains(
        "| [demo](demo/spec.md) | The demo capability exposes observable readiness. | 1 | 2 |\n"
    ));
    assert!(overview.contains("Preserve this."));
    for absent in [
        "## Table of Contents",
        "direct_tests",
        "demo/tests/evidence.rs",
        "DEMO-001-a",
        "Implementation %",
        "Totals",
        "Covered",
        "Coverage",
        "%",
    ] {
        assert!(!overview.contains(absent));
    }
    let spec = fs::read_to_string(root.join("specs/demo/spec.md"))?;
    let backlink = "[← All specifications](../README.md)";
    assert!(spec.starts_with(&format!(
        "leading content\n# demo Specification\n\n{backlink}\n\n"
    )));
    assert_eq!(spec.matches(backlink).count(), 3, "{spec}");
    assert!(spec.contains(curated));
    let overview_start = spec
        .find("<!-- SPEC-MCP:CAPABILITY-OVERVIEW:START -->")
        .unwrap();
    let overview_end = spec
        .find("<!-- SPEC-MCP:CAPABILITY-OVERVIEW:END -->")
        .unwrap();
    assert!(!spec[overview_start..overview_end].contains(backlink));
    assert!(spec.contains(
        "| Requirement | Scenarios |\n| --- | ---: |\n| [DEMO-001 Readiness](#requirement-demo-001-readiness) | 2 |\n"
    ));
    for absent in ["Covered", "Coverage", "%"] {
        assert!(!spec.contains(absent));
    }
    assert!(!spec.contains("demo/tests/evidence.rs"));
    assert!(spec.contains(SPEC.split("## Requirements").nth(1).unwrap()));
    assert!(!root.join("specs/roadmap.md").exists());

    let capabilities = call(&client, "list_capabilities", json!({})).await?;
    assert_keys(&capabilities, &["capabilities", "totals"]);
    assert_eq!(capabilities["capabilities"].as_array().unwrap().len(), 1);
    assert_eq!(
        capabilities["capabilities"][0]["path"],
        "specs/demo/spec.md"
    );
    assert_eq!(capabilities["capabilities"][0]["requirement_count"], 1);
    assert_eq!(capabilities["capabilities"][0]["scenario_count"], 2);
    assert_eq!(capabilities["capabilities"][0]["covered_count"], 1);
    assert_eq!(capabilities["capabilities"][0]["uncovered_count"], 1);
    assert_eq!(capabilities["capabilities"][0]["coverage"], 50);
    assert_eq!(capabilities["totals"], result["totals"]);
    let requirements = call(
        &client,
        "list_requirements",
        json!({"capability_code": "demo"}),
    )
    .await?;
    assert_eq!(requirements["requirements"].as_array().unwrap().len(), 1);
    assert_eq!(requirements["requirements"][0]["id"], "DEMO-001");
    assert_eq!(requirements["requirements"][0]["scenario_count"], 2);
    assert_eq!(requirements["requirements"][0]["covered_count"], 1);
    assert_eq!(requirements["requirements"][0]["uncovered_count"], 1);
    assert_eq!(requirements["requirements"][0]["coverage"], 50);
    let scenarios = call(
        &client,
        "list_scenarios",
        json!({"requirement_code": "DEMO-001"}),
    )
    .await?;
    assert_eq!(scenarios["scenarios"].as_array().unwrap().len(), 2);
    assert_eq!(scenarios["scenarios"][0]["state"], "direct");
    assert_eq!(
        scenarios["scenarios"][0]["direct_tests"][0]["path"],
        "demo/tests/evidence.rs"
    );
    assert_eq!(
        scenarios["scenarios"][0]["direct_tests"][0]["symbol"],
        "readiness"
    );
    assert_eq!(scenarios["scenarios"][1]["state"], "uncovered");
    assert_eq!(scenarios["scenarios"][1]["direct_tests"], json!([]));
    let before = snapshot(root);
    let second = call(&client, "validate", json!({})).await?;
    assert_keys(
        &second,
        &["valid", "repaired", "failure", "issues", "totals"],
    );
    assert_eq!(second["valid"], true, "{second}");
    assert_eq!(second["repaired"], false);
    assert!(second["failure"].is_null());
    assert_eq!(second["issues"], json!([]));
    assert_eq!(second["totals"], result["totals"]);
    assert_eq!(
        capabilities,
        call(&client, "list_capabilities", json!({})).await?
    );
    assert_eq!(
        requirements,
        call(
            &client,
            "list_requirements",
            json!({"capability_code": "demo"}),
        )
        .await?
    );
    assert_eq!(
        scenarios,
        call(
            &client,
            "list_scenarios",
            json!({"requirement_code": "DEMO-001"}),
        )
        .await?
    );
    assert_eq!(before, snapshot(root));
    client.close().await?;
    Ok(())
}

// Requirement: (SPEC-001) | specs/spec-mcp/spec.md#requirement-spec-001-normal-specification-repository
// Invalid scenario structure prevents generated repair.
// Scenario: (SPEC-001-c) | specs/spec-mcp/spec.md#scenario-missing-then-bullet-prevents-writes
// Missing THEN fails closed.
// Requirement: (SPEC-004) | specs/spec-mcp/spec.md#requirement-spec-004-overview-consistency-validation
// Invalid inputs never modify generated files.
// Scenario: (SPEC-004-d) | specs/spec-mcp/spec.md#scenario-invalid-input-prevents-generated-writes
// Malformed specs and markers prevent every generated write.
// Proves: malformed headings, scenario bullets and overview markers leave all repository files untouched.
// Flow: mutate each schema field in temporary repositories, validate over stdio, assert actionable structured errors and complete snapshot equality, close each server.
#[tokio::test]
async fn spec_mcp_rejects_malformed_spec_without_writing_overview() -> TestResult {
    for input in [
        SPEC.replace("- **THEN** the service returns ready\n", ""),
        SPEC.replace("# demo Specification", "# demo Specification "),
        SPEC.replace("# demo Specification", "# demo"),
        format!("# demo Specification\n{SPEC}"),
        SPEC.replace("<!-- SPEC-MCP:CAPABILITY-OVERVIEW:END -->", ""),
        SPEC.replace("(DEMO-001-a)", "(OTHER-001-a)"),
        SPEC.replace("- **Tests:** none\n", ""),
    ] {
        let temp = TempDir::new()?;
        fixture(temp.path())?;
        fs::write(temp.path().join("specs/demo/spec.md"), input)?;
        let before = snapshot(temp.path());
        let mut client = spawn(temp.path(), &[]).await?;
        failure(&call(&client, "validate", json!({})).await?);
        assert_eq!(before, snapshot(temp.path()));
        client.close().await?;
    }
    Ok(())
}

// Requirement: (SPEC-002) | specs/spec-mcp/spec.md#requirement-spec-002-test-evidence-comments
// Canonical records validate exact identities and documentation placement.
// Scenario: (SPEC-002-b) | specs/spec-mcp/spec.md#scenario-legacy-evidence-markers-are-rejected
// Legacy evidence fails closed.
// Scenario: (SPEC-002-c) | specs/spec-mcp/spec.md#scenario-invalid-evidence-fails-validation
// Noncanonical and mismatched evidence is never credited.
// Requirement: (SPEC-005) | specs/spec-mcp/spec.md#requirement-spec-005-mcp-listing-and-validation-tools
// Every validation diagnostic references centralized authority metadata.
// Scenario: (SPEC-005-g) | specs/spec-mcp/spec.md#scenario-validate-failures-expose-the-first-issue-and-an-actionable-fix
// Failures mirror the first issue with an actionable fix.
// Proves: canonical evidence rules reject identity, adjacency, documentation and lexical near misses with structured errors and no writes.
// Flow: mutate one evidence field/placement per fixture, call authority and validate over stdio, assert rule IDs resolve in the returned contract and all files remain unchanged, close servers.
#[tokio::test]
async fn spec_mcp_rejects_invalid_evidence_without_writing_overview() -> TestResult {
    let mut cases = vec![
        "// Spec: full specs/demo/spec.md#scenario-ready-response\n#[test]\nfn old() {}\n".into(),
        EVIDENCE.replace("(DEMO-001) |", "(UNKNOWN-001) |"),
        EVIDENCE.replace("#requirement-demo-001-readiness", "#requirement-wrong"),
        EVIDENCE.replace("(DEMO-001-a)", "(DEMO-001-z)"),
        EVIDENCE.replace("(DEMO-001-a)", "(OTHER-001-a)"),
        EVIDENCE.replace("(DEMO-001-a)", "(DEMO-001-1)"),
        EVIDENCE.replace(
            "specs/demo/spec.md#scenario",
            "specs/other/spec.md#scenario",
        ),
        EVIDENCE.replace("#scenario-ready-response", "#scenario-wrong"),
        EVIDENCE.replace("// Readiness is observable.\n", ""),
        EVIDENCE.replace("// Readiness is observable.", "//"),
        EVIDENCE.replace(
            "// A client observes the ready response.",
            "// Proves: reserved",
        ),
        EVIDENCE.replace(
            "// Proves: readiness is returned through the public interface.\n",
            "",
        ),
        EVIDENCE.replace(
            "// Proves: readiness is returned through the public interface.",
            "// Proves:",
        ),
        EVIDENCE.replace(
            "// Proves: readiness is returned through the public interface.",
            "// Proves: (DEMO-001-a) is tested.",
        ),
        EVIDENCE.replace(
            "// Flow: start service, request readiness, assert ready, stop service.",
            "// Flow:",
        ),
        EVIDENCE.replace("// Proves:", "// proves:"),
        EVIDENCE.replace(
            "// Flow: start service, request readiness, assert ready, stop service.",
            "// Flow: start service\n// Proves: duplicate",
        ),
        EVIDENCE.replace(
            "// Proves: readiness is returned through the public interface.",
            "// Flow: first\n// Proves: second",
        ),
        EVIDENCE.replace("#[test]", "#[test_helper]"),
    ];
    for interruption in [
        "\n",
        "// unrelated\n",
        "// Title — unrelated\n",
        "let x = 1;\n",
    ] {
        cases.push(EVIDENCE.replace("#[test]", &format!("{interruption}#[test]")));
    }
    for input in cases {
        let temp = TempDir::new()?;
        fixture(temp.path())?;
        fs::write(temp.path().join("demo/tests/evidence.rs"), &input)?;
        let before = snapshot(temp.path());
        let mut client = spawn(temp.path(), &[]).await?;
        let contract = authority(&client, "spec-auth").await?;
        let result = call(&client, "validate", json!({})).await?;
        assert_eq!(result["valid"], false, "input: {input}\nresult: {result}");
        failure(&result);
        for issue in result["issues"].as_array().unwrap() {
            assert!(
                contract["validation_contract"]["rules"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|r| r["rule_id"] == issue["rule_id"]),
                "{result}"
            );
            for field in [
                "expected",
                "observed",
                "replacement",
                "rejection_reason",
                "constraints",
            ] {
                assert!(issue.get(field).is_some());
            }
        }
        assert_eq!(before, snapshot(temp.path()), "{input}");
        client.close().await?;
    }
    Ok(())
}

// Requirement: (SPEC-002) | specs/spec-mcp/spec.md#requirement-spec-002-test-evidence-comments
// Canonical direct evidence supports multi-scenario groups and lexical masking.
// Scenario: (SPEC-002-a) | specs/spec-mcp/spec.md#scenario-scenario-evidence-is-classified
// Exact records attach to recognized production-boundary test declarations.
// Scenario: (SPEC-002-d) | specs/spec-mcp/spec.md#scenario-kotlin-android-test-evidence-is-classified
// Kotlin test locations use the same evidence grammar.
// Proves: canonical multi-scenario evidence and Kotlin declarations are classified while string/block/fence decoys are ignored.
// Flow: generate Rust and nested Kotlin parser inputs with real and masked evidence, validate/query direct tests and symbols over stdio, assert counts, close servers.
#[tokio::test]
async fn spec_mcp_lists_kotlin_android_test_evidence() -> TestResult {
    let second = "// Scenario: (DEMO-001-b) | specs/demo/spec.md#scenario-uncovered-behavior\n// Another behavior — non-title descriptions are valid.\n";
    for location in [
        "demo/tests/evidence.rs",
        "demo/src/test/kotlin/Ready.kt",
        "demo/src/androidTest/kotlin/Ready.kt",
        "demo/src/commonTest/kotlin/Ready.kts",
        "demo/src/testFixtures/kotlin/Ready.kt",
    ] {
        let temp = TempDir::new()?;
        fixture(temp.path())?;
        fs::remove_file(temp.path().join("demo/tests/evidence.rs"))?;
        let path = temp.path().join(location);
        fs::create_dir_all(path.parent().unwrap())?;
        let docs = EVIDENCE
            .split("#[test]")
            .next()
            .unwrap()
            .replace("// Proves:", &format!("{second}// Proves:"));
        let input = if location.ends_with(".rs") {
            format!(
                "/*\n{EVIDENCE}\n*/\nconst DECOY: &str = r#\"{EVIDENCE}\"#;\n{docs}#[tokio::test]\nasync fn readiness() {{}}\n"
            )
        } else {
            format!(
                "class ReadinessTest {{\n{}    @org.junit.Test\n    fun readiness() {{}}\n}}\n",
                docs.lines()
                    .map(|l| format!("    {l}\n"))
                    .collect::<String>()
            )
        };
        fs::write(path, input)?;
        let mut client = spawn(temp.path(), &[]).await?;
        let result = call(&client, "validate", json!({})).await?;
        assert_eq!(result["valid"], true, "{location}: {result}");
        assert_eq!(result["totals"]["covered_count"], 2);
        let scenarios = call(
            &client,
            "list_scenarios",
            json!({"requirement_code": "DEMO-001"}),
        )
        .await?;
        assert_eq!(
            scenarios["scenarios"][0]["direct_tests"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            scenarios["scenarios"][0]["direct_tests"][0]["path"],
            location
        );
        assert_eq!(
            scenarios["scenarios"][1]["direct_tests"][0]["symbol"],
            "readiness"
        );
        client.close().await?;
    }
    Ok(())
}

// Requirement: (SPEC-007) | specs/spec-mcp/spec.md#requirement-spec-007-roadmap-backed-implementation-references
// Roadmap generation preserves authored task state and resolves implementation references.
// Scenario: (SPEC-007-a) | specs/spec-mcp/spec.md#scenario-roadmap-tasks-and-implementation-references-are-listed
// Scenario queries expose resolved references.
// Scenario: (SPEC-007-b) | specs/spec-mcp/spec.md#scenario-roadmap-table-status-and-anchors-are-parsed
// Multiple milestones and checkbox states preserve order.
// Scenario: (SPEC-007-e) | specs/spec-mcp/spec.md#scenario-roadmap-summary-table-is-generated-and-idempotent
// Regeneration is stable without curated loss.
// Scenario: (SPEC-007-f) | specs/spec-mcp/spec.md#scenario-legacy-inline-roadmap-is-removed-from-the-overview
// Old inline roadmap is not authoritative.
// Scenario: (SPEC-007-g) | specs/spec-mcp/spec.md#scenario-specs-overview-table-of-contents-is-omitted
// Dashboard navigation does not include a generated ToC.
// Requirement: (SPEC-004) | specs/spec-mcp/spec.md#requirement-spec-004-overview-consistency-validation
// Legacy overview sections are removed without curated loss.
// Scenario: (SPEC-004-c) | specs/spec-mcp/spec.md#scenario-related-specifications-block-is-removed
// Related block is removed idempotently.
// Requirement: (SPEC-005) | specs/spec-mcp/spec.md#requirement-spec-005-mcp-listing-and-validation-tools
// Capability summaries omit roadmap data even when tasks and references exist.
// Scenario: (SPEC-005-e) | specs/spec-mcp/spec.md#scenario-list-capabilities-omits-roadmap-details
// Task details remain in scoped queries, not capability summaries.
// Proves: complete task titles, canonical paths/anchors, scoped roadmap omissions, and generated Markdown shape survive repair while legacy inline overview sections are removed.
// Flow: write multiple milestones, a linked implementation, and noncanonical roadmap spacing, validate and assert regenerated Markdown, query every roadmap projection and reference field, repeat and compare snapshots, close server.
#[tokio::test]
async fn spec_mcp_repairs_roadmap_overview() -> TestResult {
    let temp = TempDir::new()?;
    let root = temp.path();
    fixture(root)?;
    let stale_roadmap = ROADMAP.replace(
        "\n\n<a id=\"milestone-009-first\"></a>",
        "\n\n\n<a id=\"milestone-009-first\"></a>",
    );
    fs::write(root.join("specs/roadmap.md"), stale_roadmap)?;
    fs::write(root.join("specs/demo/spec.md"), SPEC.replacen("- **Implementation:** none", "- **Implementation:** [MILESTONE-009/TASK-008](../roadmap.md#task-milestone-009-task-008)", 1))?;
    fs::write(
        root.join("specs/README.md"),
        "# stale overview\n\n## Custom notes\n\nKeep this.\n\n<!-- SPEC-MCP:ROADMAP:START -->\n## Roadmap\nold non-authority\n<!-- SPEC-MCP:ROADMAP:END -->\n\n<!-- SPEC-MCP:RELATED:START -->\n## Related specifications\nold links\n<!-- SPEC-MCP:RELATED:END -->\n",
    )?;
    let mut client = spawn(root, &[]).await?;
    let result = call(&client, "validate", json!({})).await?;
    assert_keys(
        &result,
        &["valid", "repaired", "failure", "issues", "totals"],
    );
    assert_eq!(result["valid"], true, "{result}");
    assert_eq!(result["repaired"], true, "{result}");
    assert!(result["failure"].is_null());
    assert_eq!(result["issues"], json!([]));
    let capabilities = call(&client, "list_capabilities", json!({})).await?;
    assert_keys(&capabilities, &["capabilities", "totals"]);
    assert!(capabilities.get("roadmap").is_none());
    assert!(capabilities["capabilities"][0].get("roadmap").is_none());
    assert!(
        capabilities["capabilities"][0]
            .get("implementation_roadmap")
            .is_none()
    );
    let requirements = call(
        &client,
        "list_requirements",
        json!({"capability_code": "demo"}),
    )
    .await?;
    assert_keys(&requirements, &["capability", "requirements"]);
    assert!(requirements["capability"].get("roadmap").is_none());
    assert!(
        requirements["capability"]
            .get("implementation_roadmap")
            .is_none()
    );
    assert_eq!(requirements["requirements"].as_array().unwrap().len(), 1);
    assert!(requirements["requirements"][0].get("roadmap").is_none());
    assert!(
        requirements["requirements"][0]
            .get("implementation_roadmap")
            .is_none()
    );
    let milestones = call(&client, "list_milestones", json!({})).await?;
    assert_eq!(milestones["path"], "specs/roadmap.md");
    assert_eq!(milestones["milestones"][0]["milestone_id"], "MILESTONE-009");
    assert_eq!(milestones["milestones"][0]["title"], "First");
    assert_eq!(milestones["milestones"][0]["anchor"], "milestone-009-first");
    assert_eq!(milestones["milestones"][1]["milestone_id"], "MILESTONE-001");
    assert_eq!(milestones["milestones"][1]["title"], "Later");
    assert_eq!(milestones["milestones"][1]["anchor"], "milestone-001-later");
    let tasks = call(
        &client,
        "list_tasks",
        json!({"milestone_id": "MILESTONE-009"}),
    )
    .await?;
    assert_eq!(tasks["path"], "specs/roadmap.md");
    assert_eq!(tasks["tasks"][0]["id"], "TASK-009");
    assert_eq!(tasks["tasks"][0]["title"], "Done");
    assert_eq!(tasks["tasks"][0]["completed"], true);
    assert_eq!(tasks["tasks"][0]["blocked_by"], json!([]));
    assert_eq!(tasks["tasks"][1]["id"], "TASK-008");
    assert_eq!(tasks["tasks"][1]["title"], "Next");
    assert_eq!(tasks["tasks"][1]["completed"], false);
    assert_eq!(tasks["tasks"][1]["blocked_by"], json!([]));
    assert_eq!(tasks["tasks"][0]["anchor"], "task-milestone-009-task-009");
    assert_eq!(tasks["tasks"][1]["anchor"], "task-milestone-009-task-008");
    let scenarios = call(
        &client,
        "list_scenarios",
        json!({"requirement_code": "DEMO-001"}),
    )
    .await?;
    assert_eq!(
        scenarios["scenarios"][0]["implementation_roadmap"][0]["milestone_id"],
        "MILESTONE-009"
    );
    assert_eq!(
        scenarios["scenarios"][0]["implementation_roadmap"][0]["task_id"],
        "TASK-008"
    );
    assert_eq!(
        scenarios["scenarios"][0]["implementation_roadmap"][0]["title"],
        "Next"
    );
    assert_eq!(
        scenarios["scenarios"][0]["implementation_roadmap"][0]["path"],
        "specs/roadmap.md#task-milestone-009-task-008"
    );
    assert_keys(
        &scenarios["scenarios"][0]["implementation_roadmap"][0],
        &["milestone_id", "task_id", "title", "path"],
    );
    let overview = fs::read_to_string(root.join("specs/README.md"))?;
    for absent in [
        "SPEC-MCP:ROADMAP",
        "Related specifications",
        "Table of Contents",
        "## Roadmap",
        "MILESTONE-009",
    ] {
        assert!(!overview.contains(absent));
    }
    assert!(overview.contains("Keep this."));
    let rendered_roadmap = ROADMAP.replace(
        "\n\n<!-- SPEC-MCP:ROADMAP-TABLE:END -->",
        "\n\n\n<!-- SPEC-MCP:ROADMAP-TABLE:END -->",
    );
    assert_eq!(
        fs::read_to_string(root.join("specs/roadmap.md"))?,
        rendered_roadmap
    );
    assert!(ROADMAP.contains("<a id=\"milestone-009-first\"></a>\n## MILESTONE-009 — First\n"));
    assert!(
        ROADMAP.contains("<a id=\"task-milestone-009-task-008\"></a>\n- [ ] **TASK-008 — Next**\n")
    );
    assert!(ROADMAP.contains("  - Implement the next public behavior.\n"));
    assert_eq!(
        rendered_roadmap.matches("  - Blocked-by: None\n").count(),
        3
    );
    assert!(
        ROADMAP
            .contains("  - Implements: [Readiness](demo/spec.md#requirement-demo-001-readiness)\n")
    );
    let before = snapshot(root);
    let repeated = call(&client, "validate", json!({})).await?;
    assert_eq!(repeated["valid"], true, "{repeated}");
    assert_eq!(repeated["repaired"], false);
    assert_eq!(repeated["totals"], result["totals"]);
    assert_eq!(repeated["issues"], json!([]));
    assert_eq!(before, snapshot(root));
    client.close().await?;
    Ok(())
}

// Requirement: (SPEC-007) | specs/spec-mcp/spec.md#requirement-spec-007-roadmap-backed-implementation-references
// Optional roadmap state and references are validated fail closed.
// Scenario: (SPEC-007-c) | specs/spec-mcp/spec.md#scenario-malformed-roadmap-table-rows-are-rejected
// Malformed headings/items/anchors are rejected.
// Scenario: (SPEC-007-d) | specs/spec-mcp/spec.md#scenario-missing-roadmap-task-descriptions-are-rejected
// A task needs a nonblank curated description.
// Scenario: (SPEC-007-i) | specs/spec-mcp/spec.md#scenario-invalid-roadmap-references-prevent-writes
// References must resolve to existing tasks.
// Scenario: (SPEC-007-j) | specs/spec-mcp/spec.md#scenario-roadmap-task-blockers-are-validated-and-rendered
// Missing, invalid, self-referential, and cyclic blockers fail closed.
// Requirement: (SPEC-004) | specs/spec-mcp/spec.md#requirement-spec-004-overview-consistency-validation
// Invalid owned legacy markers also prevent writes.
// Scenario: (SPEC-004-e) | specs/spec-mcp/spec.md#scenario-malformed-legacy-roadmap-markers-prevent-writes
// Malformed legacy owned blocks cannot be silently discarded.
// Proves: malformed roadmap structure, invalid blockers, unresolved references, and unmatched or duplicate legacy roadmap markers stop all generated writes.
// Flow: inject malformed tasks, blockers, references and legacy markers, call validate over stdio, assert diagnostics and compare complete snapshots, close servers.
#[tokio::test]
async fn spec_mcp_rejects_malformed_roadmap_without_writing() -> TestResult {
    let variants = [
        ROADMAP.replace("## MILESTONE-009 — First", "## MILESTONE-009 First"),
        ROADMAP.replace("- [ ]", "- [?]"),
        ROADMAP.replace("**TASK-008 — Next**", "**[TASK-008](#bad) — Next**"),
        ROADMAP.replace("task-milestone-009-task-008", "unstable"),
        ROADMAP.replace("  - Implement the next public behavior.\n", ""),
        ROADMAP.replace(
            "  - Implements: [Readiness](demo/spec.md#requirement-demo-001-readiness)\n",
            "",
        ),
    ];
    for (index, roadmap) in variants
        .into_iter()
        .chain([ROADMAP.to_owned(), ROADMAP.to_owned(), ROADMAP.to_owned()])
        .enumerate()
    {
        let temp = TempDir::new()?;
        fixture(temp.path())?;
        fs::write(temp.path().join("specs/roadmap.md"), roadmap)?;
        if index == 6 {
            fs::write(
                temp.path().join("specs/demo/spec.md"),
                SPEC.replacen(
                    "- **Implementation:** none",
                    "- **Implementation:** [missing](../roadmap.md#task-missing)",
                    1,
                ),
            )?;
        }
        if index == 7 {
            fs::write(
                temp.path().join("specs/README.md"),
                "<!-- SPEC-MCP:ROADMAP:START -->\n",
            )?;
        }
        if index == 8 {
            fs::write(
                temp.path().join("specs/README.md"),
                "<!-- SPEC-MCP:ROADMAP:START -->\nfirst block\n<!-- SPEC-MCP:ROADMAP:END -->\n\n<!-- SPEC-MCP:ROADMAP:START -->\nsecond block\n<!-- SPEC-MCP:ROADMAP:END -->\n",
            )?;
        }
        let before = snapshot(temp.path());
        let mut client = spawn(temp.path(), &[]).await?;
        let result = call(&client, "validate", json!({})).await?;
        failure(&result);
        if index >= 7 {
            assert!(
                result["failure"]["message"]
                    .as_str()
                    .unwrap()
                    .contains("legacy inline roadmap markers are incomplete or duplicated"),
                "{result}"
            );
        }
        assert_eq!(before, snapshot(temp.path()));
        client.close().await?;
    }
    let task_008_bullet = "  - Implement the next public behavior.\n  - Implements: [Readiness](demo/spec.md#requirement-demo-001-readiness)\n  - Blocked-by: None";
    let blocked_by = |value: &str| {
        ROADMAP.replace(
            task_008_bullet,
            &task_008_bullet.replace("Blocked-by: None", &format!("Blocked-by: {value}")),
        )
    };
    let cycle = blocked_by("MILESTONE-009/TASK-009").replacen(
        "Blocked-by: None",
        "Blocked-by: MILESTONE-009/TASK-008",
        1,
    );
    let variants = [
        ROADMAP.replacen("  - Blocked-by: None\n", "", 1),
        blocked_by("MILESTONE-999"),
        blocked_by("MILESTONE-001/TASK-999"),
        blocked_by("MILESTONE-009/TASK-008"),
        blocked_by("MILESTONE-009"),
        cycle,
        blocked_by("None, external: JIRA-123"),
        blocked_by("external:"),
    ];
    let temp = TempDir::new()?;
    fixture(temp.path())?;
    let mut client = spawn(temp.path(), &[]).await?;
    for (index, roadmap) in variants.into_iter().enumerate() {
        fs::write(temp.path().join("specs/roadmap.md"), roadmap)?;
        let before = snapshot(temp.path());
        let result = call(&client, "validate", json!({})).await?;
        failure(&result);
        let issue = result["issues"]
            .as_array()
            .unwrap()
            .iter()
            .find(|issue| issue["rule_id"] == "roadmap.task-blocked-by")
            .unwrap_or_else(|| panic!("{result}"));
        if index == 0 {
            let fix = issue["fix"].as_str().unwrap();
            for phrase in ["Evaluate", "tasks", "milestones", "external:"] {
                assert!(fix.contains(phrase), "{fix}");
            }
        }
        assert_eq!(before, snapshot(temp.path()));
    }
    client.close().await?;
    Ok(())
}

// Requirement: (SPEC-007) | specs/spec-mcp/spec.md#requirement-spec-007-roadmap-backed-implementation-references
// Roadmap state remains optional.
// Scenario: (SPEC-007-h) | specs/spec-mcp/spec.md#scenario-missing-roadmap-file-remains-optional
// Missing README is generated without fabricating roadmap work.
// Proves: validation creates the missing README without creating optional roadmap state.
// Flow: create valid specs, remove README, validate twice, assert success, README creation, roadmap absence and a stable second result, close server.
#[tokio::test]
async fn spec_mcp_creates_missing_specs_overview_empty_state() -> TestResult {
    let temp = TempDir::new()?;
    fixture(temp.path())?;
    fs::remove_file(temp.path().join("specs/README.md"))?;
    let mut client = spawn(temp.path(), &[]).await?;
    let result = call(&client, "validate", json!({})).await?;
    assert_keys(
        &result,
        &["valid", "repaired", "failure", "issues", "totals"],
    );
    assert_eq!(result["valid"], true, "{result}");
    assert_eq!(result["issues"], json!([]));
    assert!(temp.path().join("specs/README.md").is_file());
    assert!(!temp.path().join("specs/roadmap.md").exists());
    let overview = fs::read_to_string(temp.path().join("specs/README.md"))?;
    assert!(overview.contains("## Capability dashboard"));
    for absent in [
        "Table of Contents",
        "## Roadmap",
        "SPEC-MCP:ROADMAP",
        "MILESTONE-",
        "TASK-",
    ] {
        assert!(!overview.contains(absent), "{absent}: {overview}");
    }
    let before = snapshot(temp.path());
    let repeated = call(&client, "validate", json!({})).await?;
    assert_eq!(repeated["valid"], true, "{repeated}");
    assert_eq!(repeated["repaired"], false);
    assert_eq!(repeated["totals"], result["totals"]);
    assert_eq!(repeated["issues"], json!([]));
    assert_eq!(before, snapshot(temp.path()));
    assert!(!temp.path().join("specs/roadmap.md").exists());
    client.close().await?;
    Ok(())
}

// Requirement: (SPEC-004) | specs/spec-mcp/spec.md#requirement-spec-004-overview-consistency-validation
// Independent preparation failures prevent every generated write.
// Scenario: (SPEC-004-d) | specs/spec-mcp/spec.md#scenario-invalid-input-prevents-generated-writes
// Multiple malformed capability overviews accumulate diagnostics before repair.
// Requirement: (SPEC-005) | specs/spec-mcp/spec.md#requirement-spec-005-mcp-listing-and-validation-tools
// Complete diagnostics retain deterministic failure ordering.
// Scenario: (SPEC-005-g) | specs/spec-mcp/spec.md#scenario-validate-failures-expose-the-first-issue-and-an-actionable-fix
// The first ordered issue is mirrored in failure.
// Proves: validation collects independent capability preparation errors deterministically and leaves the whole repository unchanged.
// Flow: create two capabilities with malformed generated overview blocks and stale dashboard/roadmap, validate twice over stdio, assert both ordered paths and complete issue equality, compare snapshots, close server.
#[tokio::test]
async fn spec_mcp_accumulates_capability_preparation_failures() -> TestResult {
    let temp = TempDir::new()?;
    let root = temp.path();
    fixture(root)?;
    fs::create_dir(root.join("specs/other"))?;
    fs::write(
        root.join("specs/demo/spec.md"),
        SPEC.replace("<!-- SPEC-MCP:CAPABILITY-OVERVIEW:END -->", ""),
    )?;
    fs::write(root.join("specs/other/spec.md"), SPEC.replace("# demo Specification", "# other Specification").replace("DEMO-001", "OTHER-001").replace("<!-- SPEC-MCP:CAPABILITY-OVERVIEW:START -->", "<!-- SPEC-MCP:CAPABILITY-OVERVIEW:START -->\n<!-- SPEC-MCP:CAPABILITY-OVERVIEW:START -->"))?;
    fs::write(root.join("specs/roadmap.md"), ROADMAP)?;
    let before = snapshot(root);
    let mut client = spawn(root, &[]).await?;
    let first = call(&client, "validate", json!({})).await?;
    failure(&first);
    let paths: Vec<_> = first["issues"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["rule_id"] == "overview.capability-overview-markers")
        .map(|i| i["path"].as_str().unwrap())
        .collect();
    assert_eq!(paths, ["specs/demo/spec.md", "specs/other/spec.md"]);
    assert_eq!(first["failure"]["path"], "specs/demo/spec.md");
    assert_eq!(first, call(&client, "validate", json!({})).await?);
    assert_eq!(before, snapshot(root));
    client.close().await?;
    Ok(())
}

fn git(root: &Path, args: &[&str]) {
    let output = git_fixture::git_command(root).args(args).output().unwrap();
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn git_output(root: &Path, args: &[&str]) -> String {
    let output = git_fixture::git_command(root).args(args).output().unwrap();
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

// Requirement: (SPEC-005) | specs/spec-mcp/spec.md#requirement-spec-005-mcp-listing-and-validation-tools
// Repository requests select a linked worktree independently of the server startup root.
// Scenario: (SPEC-005-h) | specs/spec-mcp/spec.md#scenario-request-cwd-selects-the-spec-repository
// A .git-file worktree is selected by --cwd; invalid cwd never falls back to the process repository.
// Scenario: (SPEC-005-i) | specs/spec-mcp/spec.md#scenario-request-allow-repo-authorizes-the-selected-repository
// The linked worktree's effective origin is checked against the startup allow-list.
// Requirement: (SPEC-008) | specs/spec-mcp/spec.md#requirement-spec-008-activation-marker-setup
// Setup uses shared repository selection and authorization.
// Scenario: (SPEC-008-b) | specs/spec-mcp/spec.md#scenario-setup-rejects-invalid-or-unauthorized-targets-without-writes
// Invalid/unauthorized setup never writes a marker.
// Proves: all repository tools fail closed on invalid cwd/origin and operate only on an authorized linked worktree, not the primary or process checkout.
// Flow: create an allowed primary repository and .git-file worktree with a worktree-specific origin plus a denied checkout, send each production command with invalid/denied/linked --cwd, assert selected data and confined repair, then close.
#[tokio::test]
async fn spec_mcp_enforces_allow_repo_for_request_cwd() -> TestResult {
    let process = TempDir::new()?;
    let allowed = TempDir::new()?;
    let allowed_worktree_parent = TempDir::new()?;
    let allowed_worktree = allowed_worktree_parent.path().join("linked");
    let denied = TempDir::new()?;
    fixture(allowed.path())?;
    fs::write(allowed.path().join("specs/roadmap.md"), ROADMAP)?;
    git(allowed.path(), &["init"]);
    git(
        allowed.path(),
        &["config", "extensions.worktreeConfig", "true"],
    );
    git(allowed.path(), &["add", "."]);
    git(
        allowed.path(),
        &[
            "-c",
            "user.name=Spec MCP E2E",
            "-c",
            "user.email=spec-mcp-e2e@example.invalid",
            "commit",
            "-m",
            "repository fixture",
        ],
    );
    git(
        allowed.path(),
        &[
            "worktree",
            "add",
            "--detach",
            allowed_worktree.to_str().unwrap(),
            "HEAD",
        ],
    );
    git(
        &allowed_worktree,
        &[
            "config",
            "--worktree",
            "remote.origin.url",
            "https://github.com/owner/repo.git",
        ],
    );
    assert!(allowed_worktree.join(".git").is_file());
    assert_eq!(
        git_output(&allowed_worktree, &["remote", "get-url", "origin"]),
        "https://github.com/owner/repo.git"
    );

    fixture(denied.path())?;
    fs::write(denied.path().join("specs/roadmap.md"), ROADMAP)?;
    git(denied.path(), &["init"]);
    git(
        denied.path(),
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/other/repo.git",
        ],
    );

    let mut client = spawn(process.path(), &["owner/repo"]).await?;
    let tools = [
        ("setup", json!({})),
        ("validate", json!({})),
        ("list", json!({})),
        ("list_capabilities", json!({})),
        ("list_requirements", json!({"capability_code": "demo"})),
        ("list_scenarios", json!({"requirement_code": "DEMO-001"})),
        ("list_milestones", json!({})),
        ("list_tasks", json!({"milestone_id": "MILESTONE-009"})),
        ("next_task", json!({})),
    ];
    for (name, args) in tools {
        for target in [process.path().join("missing"), denied.path().to_owned()] {
            let before = snapshot(denied.path());
            let primary_before = snapshot(allowed.path());
            let worktree_before = snapshot(&allowed_worktree);
            let mut request = args.clone();
            request["cwd"] = json!(target);
            let result = call(&client, name, request).await?;
            if name == "validate" {
                failure(&result);
            } else {
                issues_only(&result);
            }
            assert_eq!(before, snapshot(denied.path()));
            assert_eq!(primary_before, snapshot(allowed.path()));
            assert_eq!(worktree_before, snapshot(&allowed_worktree));
            assert!(snapshot(process.path()).is_empty());
        }
        let primary_before = snapshot(allowed.path());
        let worktree_before = snapshot(&allowed_worktree);
        let mut request = args;
        request["cwd"] = json!(allowed_worktree);
        let result = call(&client, name, request).await?;
        assert!(
            result
                .get("issues")
                .is_none_or(|i| i.as_array().unwrap().is_empty()),
            "{name}: {result}"
        );
        match name {
            "setup" => assert_eq!(result["changed"], false, "{result}"),
            "validate" => {
                assert_eq!(result["valid"], true, "{result}");
                assert_eq!(result["totals"]["scenario_count"], 2, "{result}");
            }
            "list" | "list_capabilities" => {
                assert_eq!(result["capabilities"][0]["code"], "demo", "{result}");
            }
            "list_requirements" => {
                assert_eq!(result["requirements"][0]["id"], "DEMO-001", "{result}");
            }
            "list_scenarios" => {
                assert_eq!(result["scenarios"][0]["code"], "(DEMO-001-a)", "{result}");
            }
            "list_milestones" => {
                assert_eq!(
                    result["milestones"].as_array().unwrap().len(),
                    2,
                    "{result}"
                );
            }
            "list_tasks" => assert_eq!(result["tasks"][0]["id"], "TASK-009", "{result}"),
            "next_task" => assert_eq!(result["tasks"][0]["task_id"], "TASK-008", "{result}"),
            _ => unreachable!("unknown repository tool {name}"),
        }
        assert_eq!(primary_before, snapshot(allowed.path()));
        if name == "validate" {
            assert_ne!(worktree_before, snapshot(&allowed_worktree));
        } else {
            assert_eq!(worktree_before, snapshot(&allowed_worktree));
        }
    }
    assert_eq!(authority(&client, "spec-auth").await?["version"], "1");
    assert!(snapshot(process.path()).is_empty());
    client.close().await?;
    Ok(())
}

#[cfg(unix)]
// Requirement: (SPEC-008) | specs/spec-mcp/spec.md#requirement-spec-008-activation-marker-setup
// Setup must not mutate a symlink target or non-file instruction path.
// Scenario: (SPEC-008-c) | specs/spec-mcp/spec.md#scenario-setup-rejects-nonregular-instruction-files
// Nonregular AGENTS paths fail closed.
// Proves: setup cannot write through an AGENTS symlink or directory.
// Flow: create external instruction file, point AGENTS symlink at it then replace with directory, call setup and assert errors and unchanged external bytes, close server.
#[tokio::test]
async fn setup_rejects_nonregular_agents() -> TestResult {
    let temp = TempDir::new()?;
    let external = TempDir::new()?;
    let target = external.path().join("instructions");
    fs::write(&target, "Keep this")?;
    std::os::unix::fs::symlink(&target, temp.path().join("AGENTS.md"))?;
    let mut client = spawn(temp.path(), &[]).await?;
    issues_only(&call(&client, "setup", json!({})).await?);
    assert_eq!(fs::read_to_string(target)?, "Keep this");
    fs::remove_file(temp.path().join("AGENTS.md"))?;
    fs::create_dir(temp.path().join("AGENTS.md"))?;
    issues_only(&call(&client, "setup", json!({})).await?);
    client.close().await?;
    Ok(())
}

// Requirement: (TRANS-001) | specs/transport/spec.md#requirement-trans-001-stdio-default-transport
// The default stdio transport serves MCP calls.
// Scenario: (TRANS-001-a) | specs/transport/spec.md#scenario-a-server-started-without-bind-serves-over-stdio
// No bind flag is needed to serve specification calls.
// Proves: the actual repository validates idempotently over the default stdio transport.
// Flow: start the production server at workspace root, validate twice, assert success and unchanged generated second result, close server.
#[tokio::test]
async fn spec_mcp_validates_actual_repository_over_stdio() -> TestResult {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut client = spawn(root, &[]).await?;
    let first = call(&client, "validate", json!({})).await?;
    assert_eq!(first["valid"], true, "{first}");
    let second = call(&client, "validate", json!({})).await?;
    assert_eq!(second["valid"], true, "{second}");
    assert_eq!(second["repaired"], false);
    client.close().await?;
    Ok(())
}
