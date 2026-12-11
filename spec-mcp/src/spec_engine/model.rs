use crate::validation_contract::{RuleConstraints, RuleId};
use serde::Serialize;

#[derive(Debug, Clone)]
pub(crate) struct EvaluationTracker {
    passed: Vec<RuleId>,
}

impl EvaluationTracker {
    pub(crate) fn new() -> Self {
        Self { passed: Vec::new() }
    }
    pub(crate) fn mark(&mut self, rule: RuleId) {
        if !self.passed.contains(&rule) {
            self.passed.push(rule);
        }
    }
    pub(crate) fn snapshot(&self) -> Vec<String> {
        self.passed.iter().map(|r| r.as_str().to_string()).collect()
    }
}

#[derive(Debug, Serialize, Clone)]
pub(crate) struct Issue {
    pub level: &'static str,
    pub path: String,
    pub line: Option<usize>,
    pub message: String,
    pub rule_id: String,
    pub replacement: String,
    pub reason: String,
    pub rejection_reason: String,
    pub expected: String,
    pub observed: String,
    pub expected_raw_lines: Vec<String>,
    pub expected_prose: Vec<String>,
    pub expected_literals: Vec<String>,
    pub(crate) constraints: RuleConstraints,
    pub expected_structure: RuleConstraints,
    pub section: Option<String>,
    pub in_fenced_code: Option<bool>,
    pub fenced_context: Option<String>,
    pub indented: Option<bool>,
    pub list_prefix: Option<bool>,
    pub inline_code: Option<bool>,
    pub prose_only: Option<bool>,
    pub related_rules_passed: Vec<String>,
    pub fix: String,
}

#[derive(Debug, Serialize, Clone, Eq, PartialEq, Ord, PartialOrd)]
pub(crate) struct TestReference {
    pub path: String,
    pub symbol: String,
}

#[derive(Debug, Serialize, Clone, Eq, PartialEq, Ord, PartialOrd)]
pub(crate) struct RoadmapTaskReference {
    pub milestone_id: String,
    pub task_id: String,
    pub title: String,
    pub path: String,
}

#[derive(Debug, Serialize, Clone)]
pub(crate) struct RoadmapTask {
    pub id: String,
    pub title: String,
    pub completed: bool,
    pub anchor: String,
    #[serde(skip)]
    pub(super) description: String,
    #[serde(skip)]
    pub(super) implements: String,
    pub blocked_by: Vec<String>,
}

#[derive(Debug, Serialize, Clone)]
pub(crate) struct RoadmapMilestone {
    pub id: String,
    pub title: String,
    pub anchor: String,
    pub tasks: Vec<RoadmapTask>,
}

#[derive(Debug, Serialize, Clone)]
pub(crate) struct RoadmapView {
    pub path: String,
    pub milestones: Vec<RoadmapMilestone>,
    pub milestone_count: usize,
    pub task_count: usize,
    pub completed_task_count: usize,
}

#[derive(Debug, Serialize, Clone, Copy, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum EvidenceState {
    Direct,
    Uncovered,
}

#[derive(Debug, Serialize, Clone)]
pub(crate) struct ScenarioView {
    pub code: String,
    pub name: String,
    pub anchor: String,
    pub state: EvidenceState,
    pub direct_tests: Vec<TestReference>,
    pub implementation_roadmap: Vec<RoadmapTaskReference>,
    #[serde(skip)]
    pub(super) key: ScenarioKey,
    #[serde(skip)]
    pub(super) when_count: usize,
    #[serde(skip)]
    pub(super) then_count: usize,
    #[serde(skip)]
    pub(super) implementation_count: usize,
    #[serde(skip)]
    pub(super) tests_count: usize,
    #[serde(skip)]
    pub(super) implementation_lines: Vec<String>,
}

#[derive(Debug, Serialize, Clone)]
pub(crate) struct RequirementView {
    pub id: String,
    pub title: String,
    pub anchor: String,
    pub scenarios: Vec<ScenarioView>,
}

#[derive(Debug, Serialize, Clone)]
pub(crate) struct CapabilityView {
    pub path: String,
    pub title: String,
    pub purpose: String,
    pub requirements: Vec<RequirementView>,
    pub requirement_count: usize,
    pub scenario_count: usize,
    pub covered_count: usize,
    pub uncovered_count: usize,
    pub coverage: u32,
}

#[derive(Debug, Serialize, Clone)]
pub(crate) struct Totals {
    pub requirement_count: usize,
    pub scenario_count: usize,
    pub covered_count: usize,
    pub uncovered_count: usize,
    pub coverage: u32,
}

#[derive(Debug, Serialize, Clone)]
pub(crate) struct RepositoryView {
    pub specs_root: String,
    pub overview: String,
    pub roadmap: Option<RoadmapView>,
    pub capabilities: Vec<CapabilityView>,
    pub totals: Totals,
}

#[derive(Debug, Serialize, Clone)]
pub(crate) struct CapabilitySummary {
    pub code: String,
    pub path: String,
    pub title: String,
    pub purpose: String,
    pub requirement_count: usize,
    pub scenario_count: usize,
    pub covered_count: usize,
    pub uncovered_count: usize,
    pub coverage: u32,
}

#[derive(Debug, Serialize, Clone)]
pub(crate) struct RequirementSummary {
    pub id: String,
    pub title: String,
    pub scenario_count: usize,
    pub covered_count: usize,
    pub uncovered_count: usize,
    pub coverage: u32,
}

#[derive(Debug, Serialize)]
pub(crate) struct CapabilityList {
    pub capabilities: Vec<CapabilitySummary>,
    pub totals: Totals,
}

#[derive(Debug, Serialize)]
pub(crate) struct RequirementList {
    pub capability: CapabilitySummary,
    pub requirements: Vec<RequirementSummary>,
}

#[derive(Debug, Serialize)]
pub(crate) struct ScenarioList {
    pub capability: CapabilitySummary,
    pub requirement: RequirementSummary,
    pub scenarios: Vec<ScenarioView>,
}

#[derive(Debug, Serialize)]
pub(crate) struct ListError {
    pub issues: Vec<Issue>,
}

#[derive(Debug, Serialize)]
pub(crate) struct ValidationFailure {
    pub path: String,
    pub line: Option<usize>,
    pub message: String,
    pub fix: String,
    pub rule_id: String,
    pub section: Option<String>,
    pub related_rules_passed: Vec<String>,
    pub expected: String,
    pub observed: String,
    pub rejection_reason: String,
    pub reason: String,
    pub replacement: String,
    pub expected_raw_lines: Vec<String>,
    pub expected_prose: Vec<String>,
    pub expected_literals: Vec<String>,
    pub(crate) constraints: RuleConstraints,
    pub expected_structure: RuleConstraints,
    pub in_fenced_code: Option<bool>,
    pub fenced_context: Option<String>,
    pub indented: Option<bool>,
    pub list_prefix: Option<bool>,
    pub inline_code: Option<bool>,
    pub prose_only: Option<bool>,
    pub level: &'static str,
}

#[derive(Debug, Serialize)]
pub(crate) struct OperationResponse {
    pub valid: bool,
    pub repaired: bool,
    pub failure: Option<ValidationFailure>,
    pub issues: Vec<Issue>,
    pub totals: Option<Totals>,
    #[serde(skip)]
    pub tracker: Option<EvaluationTracker>,
}

#[derive(Debug, Serialize)]
#[serde(untagged)]
pub(crate) enum CapabilityListResponse {
    Success(CapabilityList),
    Error(ListError),
}

#[derive(Debug, Serialize)]
#[serde(untagged)]
pub(crate) enum RequirementListResponse {
    Success(RequirementList),
    Error(ListError),
}

#[derive(Debug, Serialize)]
#[serde(untagged)]
pub(crate) enum ScenarioListResponse {
    Success(Box<ScenarioList>),
    Error(ListError),
}

#[derive(Debug, Clone, Eq, PartialEq, Ord, PartialOrd)]
pub(super) struct ScenarioKey {
    pub(super) path: String,
    pub(super) anchor: String,
}
