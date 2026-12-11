//! Repository-independent, versioned instructions bundled with the server.
use serde_json::{Value, json};

pub(crate) fn spec_auth() -> Value {
    json!({"version": "1", "instruction": SPEC_AUTH,
        "capability_example": CAPABILITY_EXAMPLE, "evidence_example": EVIDENCE_EXAMPLE,
        "validation_contract": crate::validation_contract::build_validation_contract()})
}
pub(crate) fn task_auth() -> Value {
    json!({"version": "1", "instruction": TASK_AUTH, "roadmap_example": ROADMAP_EXAMPLE})
}
pub(crate) fn reconcile() -> Value {
    json!({"version": "1", "instruction": RECONCILE})
}

const SPEC_AUTH: &str = r#"Authority and selection
Authoritative observable-behavior contracts live in specs/<capability>/spec.md. specs/README.md is the generated capability dashboard; specs/roadmap.md is optional persistent repository task state. specs/.reconcile-marker records the last audited commit. No specification skill, installation, or skill-version marker is required. Author semantic sources directly with normal repository editing tools.
Run spec-cli commands directly or pass their literal arguments to the single spec_command MCP tool. Begin with --help; use <command> --help for options, spec-auth or task-auth for complete versioned guides, and reconcile only when explicitly requested by the user. Each response includes the complete guide, including applicable examples and validation contract; no local guide mirror is required. If a client clips its display, read its saved tool output.
Before planning repository-changing work, read this authority, specs/README.md and affected capability specs. Discover current inventory with list-capabilities → list-requirements --capability-code CODE → list-scenarios --requirement-code CODE, including direct evidence and implementation references. Queries are read-only and bypass the validate-only AGENTS gate. Explicit user requests define the task regardless of task state; autonomously select repository-defined work with next-task directly, without needing task-auth. Use task-auth when authoring optional persistent tasks, list-milestones → list-tasks --milestone-id ID for task discovery, reconcile only when explicitly requested by the user for the on-demand audit procedure, and validate as the structural gate. Setup only establishes the exact root AGENTS.md activation marker.

Authoring and bootstrap
With no specs, run setup if needed, create specs/<capability>/spec.md using capability_example and author the first real observable requirement/scenario directly. Do not port unrelated docs or invent contracts from internal implementation details. For migration inventory existing spec/plan/task sources, preserve observable requirements, scenarios, evidence and curated tasks, convert to canonical sources and validate successfully before deleting superseded inputs; run reconcile only when explicitly requested by the user. Report ambiguous mappings rather than guessing.
Each capability has exactly one canonical physical H1 matching its directory (# demo Specification, no leading/trailing spaces), nonempty ## Purpose, a complete capability-overview marker pair containing ## Capability overview, and ## Requirements. Requirements use stable IDs and normative SHALL/MUST observable-behavior prose, not internal algorithms. Scenarios use stable (REQUIREMENT-ID-a) codes (lowercase a..z, aa..) and nonempty titles; WHEN gives conditions and THEN observable results. Keep exactly one Implementation and Tests bullet per scenario, with Markdown source/test links or none. Preserve existing IDs, scenario names and behavioral prose unless the task or objective audit requires correction. Requirement anchors are requirement-<lowercase-id>-<title-slug>; scenario anchors are scenario-<title-slug> WITHOUT the code. Keep title-derived anchors unique within a capability; use queries to resolve exact identities, not fuzzy descriptions.

Evidence
Credit only direct black-box/integration E2E tests at production binary, MCP/stdio/HTTP, or external-process boundaries, never inline unit tests. Spec Tests links and requirement-only records do not establish coverage. Recognized locations: Rust tests/ and Kotlin .kt/.kts under src/test, src/androidTest, src/commonTest, src/testFixtures. Use evidence_example immediately above the actual test declaration, with only recognized test attributes intervening. A Requirement 2-line record contains exact ID and path#requirement-anchor separated by exact ` | `, then a concise nonempty description; follow it with one or more Scenario 2-line records, each containing exact code and path#scenario-anchor and its own concise nonempty description. Each resolves exactly one existing scenario under that requirement; descriptions are not identity. Multiple scenarios need separate adjacent records or repeated groups. ALL groups precede exactly ONE consecutive // Proves: and // Flow: set describing the WHOLE test. Proves is nonempty and contains no requirement/scenario ID; Flow is nonempty, LAST, and describes real setup, production-boundary calls, assertions, cleanup. No blank, unrelated, title-shaped or code interruptions. Align nested comments with declarations; indentation is not validated. Strings, block comments and fenced examples are not evidence. Legacy // Spec: and old 3-line markers, unknown/ambiguous identities, mismatched links, noncanonical ordering and missing docs fail closed. Parser recognition does not prove a production boundary; inspect and run the real tests separately.

Generated versus authored surfaces
Author requirements, scenarios, evidence and optional curated roadmap content directly. Never hand-edit generated tables. validate owns capability overview tables, the exact standalone [← All specifications](../README.md) backlink immediately after H1, generated specs/README.md dashboard sections without a Table of Contents, and optional roadmap navigation/checklist layout. It preserves curated task descriptions, Implements links, order and check states. Generated tables render structural requirement/scenario counts only; covered counts and coverage are never written to files. Coverage is directly evidenced scenarios / all scenarios rounded to the nearest whole percent, never an implementation percentage, and is returned by validate totals and listing queries. Missing README is generated; missing roadmap is not fabricated.

Workflow and validation
For repositories using spec-mcp, acceptance criteria MUST include successful validation through spec-cli or spec_command with literal validate arguments before completion.
During normal code authoring, update affected specs, optional roadmap and test coverage evidence linkages directly as part of the change, implement and test, obtain independent reviewer review, and run validate without running reconcile. Without an independent reviewer perform and document the review gate before validation. Run reconcile ONLY when explicitly requested by the user to reconcile any implied spec changes or test coverage linkages since the last reconciliation. Only update behavioral prose/evidence for observable changes or objectively demonstrated audit drift; preserve unrelated edits. validate checks exact activation marker, canonical sources/evidence, optional roadmap and cross-references before generated writes. On valid:false inspect failure.fix first, then all issues path/line/rule diagnostics, repair and rerun. Success returns failure:null, valid/repaired and compact totals; use listing commands for hierarchy. When coverage changed, report the validate totals and affected list-capabilities covered/scenario counts with coverage in the pull request description. Repeated validation must be stable. validate does not run product tests, author semantic sources, reconcile evidence or advance the marker. Run applicable checks separately and bind evidence to tested source revision/scope."#;

const CAPABILITY_EXAMPLE: &str = r#"# demo Specification

[← All specifications](../README.md)

## Purpose

The demo capability reports readiness to clients.

<!-- SPEC-MCP:CAPABILITY-OVERVIEW:START -->

## Capability overview

<!-- SPEC-MCP:CAPABILITY-OVERVIEW:END -->

## Requirements

### Requirement: DEMO-001 Readiness

The service SHALL report readiness through its public interface.

#### Scenario: (DEMO-001-a) Ready response
- **WHEN** a client requests readiness from a running service
- **THEN** the service returns a ready response
- **Implementation:** none
- **Tests:** none
"#;

const EVIDENCE_EXAMPLE: &str = r#"// Requirement: (DEMO-001) | specs/demo/spec.md#requirement-demo-001-readiness
// Readiness is observable through the public service interface.
// Scenario: (DEMO-001-a) | specs/demo/spec.md#scenario-ready-response
// A running service returns a ready response.
// Proves: clients observe readiness through the production interface.
// Flow: start the production service, request readiness, assert the ready response, stop the service.
"#;

const TASK_AUTH: &str = r#"Optional persistent task authority
specs/roadmap.md is optional authoritative repository task state, DISTINCT from the agent's execution plan/task list and task Definition of Done. No roadmap is needed for specs, validation or explicit user requests. Author/edit it directly with normal repository editing tools; no mutation API or skill. Use spec-auth for capability/evidence rules and validate for the shared structural gate. Commands run through spec-cli directly or spec_command with literal args.
Bootstrap with roadmap_example: # Roadmap and exactly one marker-wrapped roadmap block. Author milestones in intended execution order as ## MILESTONE-ID — title, preceded by an own-line invisible milestone-<id>-<title> anchor (lowercase slug). Under each milestone author ordered - [ ] / - [x] checklist items with plain bold TASK-ID — title and no visible title link/status symbol. Each task has an own-line task-<milestone-id>-<task-id> anchor, nonblank indented description bullet, concise Implements Markdown link and required Blocked-by bullet. Use Blocked-by: None when unblocked, or list comma-separated MILESTONE-ID/TASK-ID tasks, full MILESTONE-ID milestones and optional external: <ref> blockers. IDs are stable; milestone IDs are unique and task IDs unique within each milestone. Descriptions, Implements links, blockers, check states and order are authored; validate regenerates layout/navigation from the shared parsed model without inventing work or changing curated meaning. Completion is the checkbox; milestone completion is only an internal aggregate, not displayed status. Verify completion conditions before checking tasks, not merely selection or implementation presence. Capability Implementation bullets may link existing tasks using [MILESTONE-001/TASK-001](../roadmap.md#task-milestone-001-task-001), never inline README roadmap references.
Each roadmap task MUST represent an independently deliverable pull request. Definition-of-Done substeps and implementation, testing, review, verification or acceptance-checklist steps within a pull request belong in the execution plan or completion criteria, not as separate persisted roadmap tasks.
Discover compact milestone identities/titles/anchors/task and completion counts with list-milestones, then ordered tasks with list-tasks --milestone-id ID. Discovery does not select work. next-task returns all unblocked and external-only blocked incomplete tasks in authored milestone/task order. It notes external blockers so agents check if possible whether they are still blocked and update specs/roadmap.md accordingly. Its descriptions, Implements links and canonical paths suffice to consume work without task-auth. Explicit user requests always take precedence. next-task does not mutate/reserve tasks or invent work from uncovered specs. Absent, all-complete or all-blocked roadmaps report no repository-defined next task; malformed roadmap returns issues without guessing.
Keep repository state current when present without conflating it with execution checklists or DoD. During authoring and after implementation/tests and review, update affected specs/tasks/evidence directly and run validate without running reconcile. Obtain independent reviewer review, or perform and document the review gate without one. Run reconcile only when explicitly requested by the user. Preserve unrelated curated content; inspect failure.fix and all issues on failure."#;

const ROADMAP_EXAMPLE: &str = r#"# Roadmap

<!-- SPEC-MCP:ROADMAP-TABLE:START -->

<a id="milestone-001-readiness"></a>
## MILESTONE-001 — Readiness

<a id="task-milestone-001-task-001"></a>
- [ ] **TASK-001 — Expose readiness**
  - Implement and verify the public ready response.
  - Implements: [Readiness](demo/spec.md#requirement-demo-001-readiness)
  - Blocked-by: None

<!-- SPEC-MCP:ROADMAP-TABLE:END -->
"#;

const RECONCILE: &str = r#"Canonical marker-aware reconciliation (agent-executed instruction, not a semantic engine)
Run reconcile ONLY when explicitly requested by the user to audit and reconcile any implied spec changes or test coverage linkages since the last reconciliation. During normal code authoring, update specs and test coverage evidence linkages directly and run validate without running reconcile.
Use spec-auth for canonical authoring/evidence and task-auth when authoring roadmap state; run through spec-cli or spec_command literal args. Follow this procedure with normal repository, Git, discovery, editing and validation tools. Receiving this instruction does not inspect Git, modify files or certify an audit.
1. Read specs/.reconcile-marker. The marker commit may be squash-merged, so the recorded full SHA may no longer exist in Git history. If the SHA exists in current Git history, use it as the effective base; otherwise resolve the effective base from the commit that last added/updated specs/.reconcile-marker in history (e.g., git log -n 1 --format=%H -- specs/.reconcile-marker) and REPORT that squash-resolved base. If the marker is missing, malformed, or has no commit history yet, resolve a deterministic base from the default branch (main or master, e.g., git merge-base main HEAD or git merge-base master HEAD, whichever exists) and REPORT that initialization choice; if neither is available report the blocker, never silently substitute an unrelated base. Record effective base and HEAD.
2. Audit <effective-base>..HEAD plus staged, unstaged AND untracked changes. Classify source behavior, E2E evidence, spec prose, generated overview, roadmap and unrelated files. Inspect existing scenarios and all applicable production-boundary tests, not just changed literal lines; preserve unrelated edits.
3. Spec→tests FIRST: for every existing scenario inspect applicable production-boundary E2E tests' setup/calls/assertions/cleanup against observable WHEN/THEN semantics. When a test objectively covers a scenario but lacks its canonical Requirement/Scenario evidence record, add the exact existing link/record IMMEDIATELY without duplication. Continue the complete pass after each local repair; never defer objective fixes until audit completion.
4. Tests→spec SECOND, after the first full pass: for every applicable production-boundary E2E test inspect Flow/body setup, production calls, assertions, cleanup and Proves. For every objectively demonstrated behavior (a) add the exact existing Requirement/Scenario evidence record immediately if the covering scenario exists but the record is missing; otherwise (b) author the missing requirement/scenario in the appropriate capability spec using spec-auth, then add its canonical record immediately without duplication. Author ONLY objectively demonstrated production/user-facing behavior. REPORT ambiguous capability mapping/wording instead of guessing. Continue through the entire range plus working tree after every repair; preserve existing prose except objectively required definitions/corrections and never casually broaden requirements or invent coverage.
5. Interleave objective repairs to navigation, evidence identities/links/docs, roadmap references/task metadata and generated overview mechanics as found. Preserve curated roadmap content, unrelated edits, stable identities and canonical Proves/Flow documentation; verify it describes the whole test accurately. Delegate generated capability/dashboard/roadmap layout repair to validate. Missing, unknown, ambiguous, malformed or interrupted evidence fails closed; requirement-only or fuzzy references never establish coverage.
6. After BOTH complete ordered passes run validate. On valid:false inspect failure.fix first and all issues, repair and rerun; recheck affected audit conclusions after repairs. Advance specs/.reconcile-marker to audited HEAD full SHA ONLY after complete audit and validation succeed with NO unresolved judgment/blocker. Include uncommitted working-tree edits in the audit and report that scope. Never advance on partial/failed audit or equate receiving this instruction or merely validating with completing reconciliation.
7. Report prior marker, effective range/HEAD, staged/unstaged/untracked scope, both passes, repairs, unresolved judgments, validation result and marker advancement. A successful audit does not replace running product tests."#;
