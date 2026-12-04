use crate::validation_contract::RuleId;

use super::super::model::{EvaluationTracker, Issue};
use super::records::{contains_canonical_id, parse_requirement_record, parse_scenario_record};
use super::scan::{push_scan_issue, report_scan_problem};
use super::{ScanFileContext, ScanLine, ScanState};

impl ScanState {
    pub(super) fn scan_comment(
        &mut self,
        line: &ScanLine<'_>,
        context: &mut ScanFileContext<'_>,
        tracker: &mut EvaluationTracker,
        issues: &mut Vec<Issue>,
    ) {
        let trimmed = line.raw.trim_start();
        if trimmed.starts_with("// Spec:") {
            self.scan_legacy_spec(line, context, tracker, issues);
        } else if let Some(rest) = trimmed.strip_prefix("// Requirement:") {
            self.scan_requirement(rest, line, context, tracker, issues);
        } else if let Some(rest) = trimmed.strip_prefix("// Scenario:") {
            self.scan_scenario(rest, line, context, tracker, issues);
        } else if trimmed.starts_with("// - Link:") || trimmed.starts_with("// - Desc:") {
            push_scan_issue(
                context,
                Some(line.index + 1),
                RuleId::EvidenceLegacyMarkersRejected,
                "legacy `// - Link:`/`// - Desc:` 3-line markers are unsupported; use compact ` | ` + ` — ` grammar",
                tracker,
                issues,
            );
        } else if trimmed.starts_with("// Proves:") {
            self.scan_proves(trimmed, line, context, tracker, issues);
        } else if trimmed.starts_with("// Flow:") {
            self.scan_flow(trimmed, line, context, tracker, issues);
        } else {
            self.scan_other_comment(line, context, tracker, issues);
        }
    }

    fn scan_legacy_spec(
        &mut self,
        line: &ScanLine<'_>,
        context: &ScanFileContext<'_>,
        tracker: &EvaluationTracker,
        issues: &mut Vec<Issue>,
    ) {
        push_scan_issue(
            context,
            Some(line.index + 1),
            RuleId::EvidenceLegacyMarkersRejected,
            "legacy `// Spec:` markers are unsupported; use `// Requirement:` + `// Scenario:`",
            tracker,
            issues,
        );
        if let Some(spec) = self.pending_spec.take() {
            push_scan_issue(
                context,
                Some(spec.line),
                RuleId::EvidencePairAdjacency,
                "Requirement record must be immediately followed by a Scenario record",
                tracker,
                issues,
            );
        }
    }

    fn scan_requirement(
        &mut self,
        rest: &str,
        line: &ScanLine<'_>,
        context: &ScanFileContext<'_>,
        tracker: &EvaluationTracker,
        issues: &mut Vec<Issue>,
    ) {
        if !self.pending.is_empty() && !self.docs_valid {
            self.pending.clear();
            self.docs_state = 0;
            self.docs_started = false;
            self.docs_valid = true;
        }
        if self.docs_started {
            push_scan_issue(
                context,
                Some(line.index + 1),
                RuleId::EvidenceCanonicalDocs,
                "Requirement/Scenario groups must appear before human-readable docs; found Requirement after docs",
                tracker,
                issues,
            );
            self.docs_valid = false;
        }
        if let Some(spec) = self.pending_spec.take()
            && !self.requirement_used
        {
            push_scan_issue(
                context,
                Some(spec.line),
                RuleId::EvidencePairAdjacency,
                "Requirement record must be immediately followed by a Scenario record",
                tracker,
                issues,
            );
        }
        self.requirement_used = false;
        match parse_requirement_record(rest, line) {
            Ok(spec) => {
                self.pending_spec = Some(spec);
                self.skip_next_title = Some(line.index + 1);
            }
            Err(problem) => report_scan_problem(problem, context, tracker, issues),
        }
    }

    fn scan_scenario(
        &mut self,
        rest: &str,
        line: &ScanLine<'_>,
        context: &ScanFileContext<'_>,
        tracker: &EvaluationTracker,
        issues: &mut Vec<Issue>,
    ) {
        if self.docs_started {
            push_scan_issue(
                context,
                Some(line.index + 1),
                RuleId::EvidenceCanonicalDocs,
                "Requirement/Scenario groups must appear before human-readable docs; found Scenario after docs",
                tracker,
                issues,
            );
            self.docs_valid = false;
        }
        let Some(requirement) = self.pending_spec.take() else {
            push_scan_issue(
                context,
                Some(line.index + 1),
                RuleId::EvidencePairAdjacency,
                "Scenario record must immediately follow a Requirement record",
                tracker,
                issues,
            );
            return;
        };
        self.requirement_used = true;
        let parsed = parse_scenario_record(rest, line, &requirement, context.relative);
        self.pending_spec = Some(requirement);
        match parsed {
            Ok(annotation) => {
                self.pending.push(annotation);
                self.skip_next_title = Some(line.index + 1);
            }
            Err(problem) => report_scan_problem(problem, context, tracker, issues),
        }
    }

    fn scan_proves(
        &mut self,
        trimmed: &str,
        line: &ScanLine<'_>,
        context: &ScanFileContext<'_>,
        tracker: &EvaluationTracker,
        issues: &mut Vec<Issue>,
    ) {
        if self.pending.is_empty() && !self.docs_started {
            return;
        }
        if self.docs_state != 0 {
            push_scan_issue(
                context,
                Some(line.index + 1),
                RuleId::EvidenceCanonicalDocs,
                "misordered canonical docs: expected `// Flow:` but found `// Proves:`",
                tracker,
                issues,
            );
            self.docs_valid = false;
            return;
        }
        let suffix = trimmed.strip_prefix("// Proves:").unwrap().trim();
        if suffix.is_empty() {
            push_scan_issue(
                context,
                Some(line.index + 1),
                RuleId::EvidenceCanonicalDocs,
                "empty `// Proves:` documentation; must be non-empty and not contain requirement/scenario ID",
                tracker,
                issues,
            );
            self.docs_valid = false;
        } else if contains_canonical_id(suffix) {
            push_scan_issue(
                context,
                Some(line.index + 1),
                RuleId::EvidenceCanonicalDocs,
                "Proves must not contain requirement/scenario ID like (SPEC-001); describe the observable behavior without IDs",
                tracker,
                issues,
            );
            self.docs_valid = false;
        }
        self.docs_started = true;
        self.docs_state = 1;
    }

    fn scan_flow(
        &mut self,
        trimmed: &str,
        line: &ScanLine<'_>,
        context: &ScanFileContext<'_>,
        tracker: &EvaluationTracker,
        issues: &mut Vec<Issue>,
    ) {
        if self.pending.is_empty() && !self.docs_started {
            return;
        }
        if self.docs_state != 1 {
            push_scan_issue(
                context,
                Some(line.index + 1),
                RuleId::EvidenceCanonicalDocs,
                "misordered canonical docs: expected `// Proves:` before `// Flow:` and Flow must be last",
                tracker,
                issues,
            );
            self.docs_valid = false;
            return;
        }
        if trimmed.strip_prefix("// Flow:").unwrap().trim().is_empty() {
            push_scan_issue(
                context,
                Some(line.index + 1),
                RuleId::EvidenceCanonicalDocs,
                "empty `// Flow:` documentation; must be non-empty and last before test attributes",
                tracker,
                issues,
            );
            self.docs_valid = false;
        }
        self.docs_state = 2;
    }

    fn scan_other_comment(
        &mut self,
        line: &ScanLine<'_>,
        context: &ScanFileContext<'_>,
        tracker: &EvaluationTracker,
        issues: &mut Vec<Issue>,
    ) {
        if !self.pending.is_empty() {
            let message = match (self.docs_started, self.docs_state) {
                (false, _) => Some(
                    "missing canonical docs: expected `// Proves:` after Requirement/Scenario groups",
                ),
                (true, 1) => Some("missing `// Flow:` after `// Proves:`"),
                (true, 2) => Some(
                    "canonical docs must be immediately followed by test attribute/function; unrelated comment breaks consecutiveness",
                ),
                _ => None,
            };
            if let Some(message) = message {
                push_scan_issue(
                    context,
                    Some(line.index + 1),
                    RuleId::EvidenceCanonicalDocs,
                    message,
                    tracker,
                    issues,
                );
                self.docs_valid = false;
            }
            if let Some(spec) = self.pending_spec.take() {
                if !self.requirement_used {
                    push_scan_issue(
                        context,
                        Some(spec.line),
                        RuleId::EvidencePairAdjacency,
                        "Requirement record must be immediately followed by a Scenario record",
                        tracker,
                        issues,
                    );
                }
                self.requirement_used = false;
            }
            return;
        }
        if let Some(spec) = self.pending_spec.take() {
            if !self.requirement_used {
                push_scan_issue(
                    context,
                    Some(spec.line),
                    RuleId::EvidencePairAdjacency,
                    "Requirement record must be immediately followed by a Scenario record",
                    tracker,
                    issues,
                );
            }
            self.requirement_used = false;
        }
    }
}
