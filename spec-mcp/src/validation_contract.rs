//! Central validation metadata used by diagnostics and the specification authority.
use serde::Serialize;

pub(crate) const ACTIVATION_MARKER: &str = "This repository uses the `spec-mcp` specification workflow. For repository-changing work, use `spec-mcp` to discover and follow the applicable specification workflow.";

/// An exact standalone routing marker, not a quoted or fenced example.
pub(crate) fn has_activation_marker(content: &str) -> bool {
    let mut fence: Option<(char, usize)> = None;
    let mut html_comment = false;
    for line in content.lines() {
        let trimmed = line.trim_start();
        let ch = trimmed.chars().next().unwrap_or(' ');
        let count = trimmed.chars().take_while(|c| *c == ch).count();
        if let Some((open, length)) = fence {
            if ch == open && count >= length && trimmed[count..].trim().is_empty() {
                fence = None;
            }
        } else if html_comment || line.contains("<!--") {
            let mut remainder = line;
            loop {
                let delimiter = if html_comment { "-->" } else { "<!--" };
                let Some(position) = remainder.find(delimiter) else {
                    break;
                };
                html_comment = !html_comment;
                remainder = &remainder[position + delimiter.len()..];
            }
        } else if matches!(ch, '`' | '~') && count >= 3 {
            fence = Some((ch, count));
        } else if line == ACTIVATION_MARKER {
            return true;
        }
    }
    false
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(usize)]
pub(crate) enum RuleId {
    AgentsActivationMarker,
    RepositorySpecsDirectory,
    CapabilityHeading,
    CapabilityPurpose,
    CapabilityRequirementsSection,
    RequirementIdentifierTitle,
    ScenarioHeading,
    ScenarioBulletsWhenThen,
    ScenarioBulletsImplementationTests,
    ScenarioSlugUniqueness,
    EvidencePairAdjacency,
    EvidenceRequirementIdAndTarget,
    EvidenceScenarioTitleExact,
    EvidenceTestAttachment,
    EvidenceLegacyMarkersRejected,
    EvidenceCanonicalDocs,
    OverviewCapabilityOverviewMarkers,
    OverviewDashboardGeneration,
    RoadmapTitleAndBlock,
    RoadmapMilestoneHeading,
    RoadmapTaskItem,
    RoadmapTaskBullets,
    RoadmapTaskBlockedBy,
    RoadmapAnchorStability,
    ImplementationRoadmapReference,
    RepositoryReadError,
    SelectorsCapabilityCode,
    SelectorsRequirementCode,
    SelectorsMilestoneId,
}

type RuleDefinition = (&'static str, &'static str, &'static str, &'static str);

// Keep this array in the same order as RuleId; its index is the repr(usize) discriminant.
const RULE_DEFINITIONS: [RuleDefinition; 29] = [
    (
        "agents.activation-marker",
        "AGENTS.md",
        "activation",
        ACTIVATION_MARKER,
    ),
    (
        "repository.specs-directory",
        "specs",
        "directory",
        "Create a readable specs/ directory and author specs/<capability>/spec.md using help --section spec-auth. validate creates specs/README.md; no roadmap is required.",
    ),
    (
        "capability.spec.heading",
        "specs/<capability>/spec.md",
        "H1",
        "Use exactly one physical line `# <capability> Specification` matching the directory name, without indentation or trailing spaces.",
    ),
    (
        "capability.spec.purpose",
        "specs/<capability>/spec.md",
        "## Purpose",
        "Add ## Purpose with nonempty observable capability purpose prose.",
    ),
    (
        "capability.spec.requirements-section",
        "specs/<capability>/spec.md",
        "## Requirements",
        "Add ## Requirements followed by at least one requirement and scenario; see help --section spec-auth.",
    ),
    (
        "requirement.identifier-title",
        "specs/<capability>/spec.md",
        "### Requirement:",
        "Use `### Requirement: DEMO-001 Evidence` with a stable nonempty ID and title, then normative observable-behavior prose.",
    ),
    (
        "scenario.heading",
        "specs/<capability>/spec.md",
        "#### Scenario:",
        "Use `#### Scenario: (DEMO-001-a) Direct behavior`; prefix matches its requirement and suffix is lowercase a..z, aa..; anchors derive from title only.",
    ),
    (
        "scenario.bullets-when-then",
        "specs/<capability>/spec.md",
        "#### Scenario:",
        "Add nonempty `- **WHEN** ...` and `- **THEN** ...` bullets describing observable conditions and results.",
    ),
    (
        "scenario.bullets-implementation-tests",
        "specs/<capability>/spec.md",
        "#### Scenario:",
        "Add exactly one `- **Implementation:**` and one `- **Tests:**` bullet after WHEN/THEN. Use Markdown source/test links or `none`; prose links alone do not establish direct coverage.",
    ),
    (
        "scenario.slug-uniqueness",
        "specs/<capability>/spec.md",
        "#### Scenario:",
        "Give scenarios unique title-derived anchors within their capability; preserve existing stable identities unless intentionally changing behavior.",
    ),
    (
        "evidence.pair-adjacency",
        "production-boundary tests",
        "evidence",
        "Use consecutive Requirement 2-line and Scenario 2-line records followed by one Proves/Flow set immediately above the test; see help --section spec-auth for evidence_example.",
    ),
    (
        "evidence.requirement-id-and-target",
        "production-boundary tests",
        "evidence",
        "Resolve the exact requirement ID and specs/<capability>/spec.md#requirement-<anchor>. Use `// Requirement: (ID) | path#anchor` followed by a nonempty concise description.",
    ),
    (
        "evidence.scenario-title-exact",
        "production-boundary tests",
        "evidence",
        "Resolve one exact scenario code and specs/<capability>/spec.md#scenario-<title-anchor>. Use `// Scenario: (ID-a) | path#anchor` followed by a nonempty concise description. Description is not identity; scenario anchors exclude codes.",
    ),
    (
        "evidence.test-attachment",
        "production-boundary tests",
        "evidence",
        "Attach canonical evidence directly above a recognized Rust tests/ or Kotlin test declaration; only recognized test attributes may intervene. Exercise a production binary, MCP/stdio/HTTP, or external-process boundary, never inline unit tests.",
    ),
    (
        "evidence.legacy-markers-rejected",
        "production-boundary tests",
        "evidence",
        "Replace old // Spec: and labeled 3-line markers with the canonical Requirement/Scenario 2-line records and one Proves/Flow set from help --section spec-auth.",
    ),
    (
        "evidence.canonical-docs",
        "production-boundary tests",
        "evidence",
        "After all evidence groups add exactly one nonempty `// Proves:` without requirement/scenario IDs, then one nonempty `// Flow:` last. No blank, unrelated, title-shaped, or code interruptions. Describe the whole test's setup, production calls, assertions, cleanup.",
    ),
    (
        "overview.capability-overview-markers",
        "specs/<capability>/spec.md",
        "## Capability overview",
        "Include exactly one complete SPEC-MCP:CAPABILITY-OVERVIEW:START/END HTML comment pair containing ## Capability overview. validate owns its table and the standalone backlink after H1; preserve authored prose outside markers.",
    ),
    (
        "overview.dashboard-generation",
        "specs/README.md",
        "generated dashboard",
        "Repair unmatched or duplicated owned generated markers. validate generates the capability dashboard without a Table of Contents and preserves curated content outside markers.",
    ),
    (
        "roadmap.title-and-block",
        "specs/roadmap.md",
        "# Roadmap",
        "When the optional roadmap exists, use # Roadmap and exactly one SPEC-MCP:ROADMAP-TABLE:START/END HTML comment pair; see help --section task-auth.",
    ),
    (
        "roadmap.milestone-heading",
        "specs/roadmap.md",
        "milestone",
        "Use `## MILESTONE-001 — Title` preceded by `<a id=\"milestone-001-title\"></a>` on its own line; keep unique stable milestone IDs in authored order.",
    ),
    (
        "roadmap.task-item",
        "specs/roadmap.md",
        "task",
        "Use `- [ ] **TASK-001 — Title**` or `- [x] **TASK-001 — Title**` preceded by its own-line task anchor. Task IDs are unique within their milestone; no visible task link/status decoration.",
    ),
    (
        "roadmap.task-bullets",
        "specs/roadmap.md",
        "task",
        "Each task needs a nonblank indented description bullet, an `  - Implements: [label](spec-relative-path#anchor)` bullet, and a `  - Blocked-by: ...` bullet; see help --section task-auth.",
    ),
    (
        "roadmap.task-blocked-by",
        "specs/roadmap.md",
        "task",
        "Each task must include a `  - Blocked-by: ...` bullet. Evaluate which earlier tasks (`MILESTONE-ID/TASK-ID`), full milestones (`MILESTONE-ID`), or `external: <ref>` blockers must precede it and list them comma-separated, or use `  - Blocked-by: None` when unblocked.",
    ),
    (
        "roadmap.anchor-stability",
        "specs/roadmap.md",
        "anchors",
        "Use canonical invisible milestone-<milestone-id>-<title> and task-<milestone-id>-<task-id> anchors, with lowercase slug components and no duplicate IDs.",
    ),
    (
        "implementation.roadmap-reference",
        "specs/<capability>/spec.md",
        "Implementation",
        "Link an existing task using `[MILESTONE-001/TASK-001](../roadmap.md#task-milestone-001-task-001)`; never link an inline README roadmap or missing task.",
    ),
    (
        "repository.read-error",
        "repository",
        "request",
        "Supply a readable directory via cwd, correct the reported filesystem/read error, and, when --allow-repo is configured, ensure its origin matches an allowed repository. Do not fall back to another repository.",
    ),
    (
        "selectors.capability-code",
        "request",
        "capability_code",
        "Supply one exact capability_code from list-capabilities; no fuzzy matching.",
    ),
    (
        "selectors.requirement-code",
        "request",
        "requirement_code",
        "Supply one exact unambiguous requirement_code from list-requirements; resolve duplicate identities rather than choosing one.",
    ),
    (
        "selectors.milestone-id",
        "request",
        "milestone_id",
        "Supply one exact milestone_id from list-milestones; missing, unknown, or ambiguous IDs are rejected without fallback.",
    ),
];

impl RuleId {
    pub(crate) fn as_str(self) -> &'static str {
        self.definition().0
    }

    fn definition(self) -> RuleDefinition {
        RULE_DEFINITIONS[self as usize]
    }

    pub(crate) fn all() -> &'static [Self] {
        &[
            Self::AgentsActivationMarker,
            Self::RepositorySpecsDirectory,
            Self::CapabilityHeading,
            Self::CapabilityPurpose,
            Self::CapabilityRequirementsSection,
            Self::RequirementIdentifierTitle,
            Self::ScenarioHeading,
            Self::ScenarioBulletsWhenThen,
            Self::ScenarioBulletsImplementationTests,
            Self::ScenarioSlugUniqueness,
            Self::EvidencePairAdjacency,
            Self::EvidenceRequirementIdAndTarget,
            Self::EvidenceScenarioTitleExact,
            Self::EvidenceTestAttachment,
            Self::EvidenceLegacyMarkersRejected,
            Self::EvidenceCanonicalDocs,
            Self::OverviewCapabilityOverviewMarkers,
            Self::OverviewDashboardGeneration,
            Self::RoadmapTitleAndBlock,
            Self::RoadmapMilestoneHeading,
            Self::RoadmapTaskItem,
            Self::RoadmapTaskBullets,
            Self::RoadmapTaskBlockedBy,
            Self::RoadmapAnchorStability,
            Self::ImplementationRoadmapReference,
            Self::RepositoryReadError,
            Self::SelectorsCapabilityCode,
            Self::SelectorsRequirementCode,
            Self::SelectorsMilestoneId,
        ]
    }
}

impl std::fmt::Display for RuleId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Default, Serialize)]
pub(crate) struct RuleConstraints {
    pub consecutive: Option<bool>,
    pub unindented: Option<bool>,
    pub not_list_items: Option<bool>,
    pub outside_fences: Option<bool>,
    pub adjacency: Option<String>,
    pub indentation: Option<String>,
    pub markdown_context: Option<String>,
    pub heading_count: Option<String>,
    pub allowed_placement: Option<String>,
    pub required_prose: Vec<String>,
    pub description: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct RuleExample {
    pub content: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct ValidationRule {
    pub rule_id: String,
    pub path: String,
    pub section: String,
    pub status: String,
    pub required_raw_lines: Vec<String>,
    pub required_literals: Vec<String>,
    pub(crate) constraints: RuleConstraints,
    pub accepted_examples: Vec<RuleExample>,
    pub rejected_examples: Vec<RuleExample>,
    pub replacement: String,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct ValidationContract {
    pub rules: Vec<ValidationRule>,
}

pub(crate) fn build_validation_contract() -> ValidationContract {
    let mut rules: Vec<_> = RuleId::all()
        .iter()
        .map(|id| {
            let (rule_id, path, section, instruction) = id.definition();
            let marker = *id == RuleId::AgentsActivationMarker;
            ValidationRule {
                rule_id: rule_id.into(),
                path: path.into(),
                section: section.into(),
                status: if path == "specs/roadmap.md" {
                    "conditional"
                } else {
                    "required"
                }
                .into(),
                required_raw_lines: if marker {
                    vec![ACTIVATION_MARKER.into()]
                } else {
                    vec![]
                },
                required_literals: vec![],
                constraints: RuleConstraints {
                    unindented: marker.then_some(true),
                    outside_fences: marker.then_some(true),
                    description: Some(instruction.into()),
                    ..Default::default()
                },
                accepted_examples: vec![],
                rejected_examples: vec![],
                replacement: instruction.into(),
            }
        })
        .collect();
    rules.sort_by(|a, b| a.rule_id.cmp(&b.rule_id));
    ValidationContract { rules }
}
