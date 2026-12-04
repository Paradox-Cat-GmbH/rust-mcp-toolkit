use crate::validation_contract::RuleId;

use super::super::model::{EvaluationTracker, Issue};
use super::apply::{AnnotationContext, apply_annotation};
use super::scan::push_scan_issue;
use super::source::{function_symbol, is_annotation_line, is_test_annotation};
use super::{ScanFileContext, ScanLine, ScanState};

impl ScanState {
    pub(super) fn scan_code(
        &mut self,
        line: &ScanLine<'_>,
        context: &mut ScanFileContext<'_>,
        tracker: &mut EvaluationTracker,
        issues: &mut Vec<Issue>,
    ) {
        let trimmed = line.code.trim();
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
        if trimmed.is_empty() {
            self.scan_blank_line(line, context, tracker, issues);
            return;
        }
        if is_test_annotation(trimmed, context.extension) {
            self.test_attribute = true;
            return;
        }
        if let Some(symbol) = function_symbol(trimmed, context.extension) {
            self.scan_function(&symbol, line, context, tracker, issues);
            return;
        }
        if !is_annotation_line(trimmed, context.extension) {
            self.scan_other_code(trimmed, line, context, tracker, issues);
        }
    }

    fn scan_blank_line(
        &mut self,
        line: &ScanLine<'_>,
        context: &ScanFileContext<'_>,
        tracker: &EvaluationTracker,
        issues: &mut Vec<Issue>,
    ) {
        if !line.was_code
            || (self.pending_spec.is_none() && self.pending.is_empty() && !self.docs_started)
        {
            return;
        }
        self.docs_valid = false;
        if let Some(spec) = self.pending_spec.as_ref()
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
        if !self.pending.is_empty() {
            let message = match (self.docs_started, self.docs_state) {
                (false, _) => Some(
                    "missing canonical docs: expected `// Proves:` after Requirement/Scenario groups",
                ),
                (true, 1) => Some("missing `// Flow:` after `// Proves:`"),
                (true, 2) => Some(
                    "canonical docs must be immediately followed by test attribute/function; blank line breaks consecutiveness",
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
            }
        } else if self.docs_started && self.docs_state != 2 {
            let message = if self.docs_state == 1 {
                "missing `// Flow:` after `// Proves:`"
            } else {
                "missing canonical docs: expected `// Proves:` after Requirement/Scenario groups"
            };
            push_scan_issue(
                context,
                Some(line.index + 1),
                RuleId::EvidenceCanonicalDocs,
                message,
                tracker,
                issues,
            );
        }
        if let Some(spec) = self.pending_spec.take() {
            if self.requirement_used {
                self.pending_spec = Some(spec);
            } else {
                self.requirement_used = false;
            }
        }
    }

    fn scan_function(
        &mut self,
        symbol: &str,
        line: &ScanLine<'_>,
        context: &mut ScanFileContext<'_>,
        tracker: &mut EvaluationTracker,
        issues: &mut Vec<Issue>,
    ) {
        if self.test_attribute && context.is_test_boundary {
            if !self.pending.is_empty() && self.docs_state != 2 {
                self.report_missing_docs(Some(line.index + 1), context, tracker, issues);
                self.clear_pending_docs();
                self.test_attribute = false;
                return;
            }
            if !self.docs_valid {
                self.clear_pending_docs();
                self.test_attribute = false;
                return;
            }
            let annotation_context = AnnotationContext {
                scenario_index: context.scenario_index,
                requirement_map: &context.maps.requirement_map,
                scenario_code_map: &context.maps.scenario_code_map,
            };
            for annotation in self.pending.drain(..) {
                apply_annotation(
                    annotation,
                    symbol,
                    &annotation_context,
                    context.capabilities,
                    tracker,
                    issues,
                );
            }
            self.docs_state = 0;
            self.docs_started = false;
        } else if !self.pending.is_empty() {
            if self.docs_state != 2 {
                self.report_missing_docs(Some(line.index + 1), context, tracker, issues);
            } else {
                push_scan_issue(
                    context,
                    Some(line.index + 1),
                    RuleId::EvidenceTestAttachment,
                    "Requirement record is not attached to a test function",
                    tracker,
                    issues,
                );
            }
            self.clear_pending_docs();
        }
        self.test_attribute = false;
    }

    fn scan_other_code(
        &mut self,
        trimmed: &str,
        line: &ScanLine<'_>,
        context: &ScanFileContext<'_>,
        tracker: &EvaluationTracker,
        issues: &mut Vec<Issue>,
    ) {
        self.test_attribute = false;
        if self.pending.is_empty() {
            self.clear_pending_docs();
            return;
        }
        if self.docs_state != 2 {
            if !self.docs_started {
                if !trimmed.contains("fn ") && !trimmed.contains("fun ") {
                    push_scan_issue(
                        context,
                        Some(line.index + 1),
                        RuleId::EvidenceCanonicalDocs,
                        "missing canonical docs: expected `// Proves:` after Requirement/Scenario groups",
                        tracker,
                        issues,
                    );
                    self.clear_pending_docs();
                }
            } else {
                push_scan_issue(
                    context,
                    Some(line.index + 1),
                    RuleId::EvidenceCanonicalDocs,
                    "missing `// Flow:` after `// Proves:`",
                    tracker,
                    issues,
                );
                self.clear_pending_docs();
            }
        } else {
            push_scan_issue(
                context,
                Some(line.index + 1),
                RuleId::EvidenceCanonicalDocs,
                "canonical docs must be immediately followed by test attribute/function; code breaks consecutiveness",
                tracker,
                issues,
            );
            self.clear_pending_docs();
        }
    }

    fn report_missing_docs(
        &self,
        line: Option<usize>,
        context: &ScanFileContext<'_>,
        tracker: &EvaluationTracker,
        issues: &mut Vec<Issue>,
    ) {
        if !self.docs_started {
            push_scan_issue(
                context,
                line,
                RuleId::EvidenceCanonicalDocs,
                "missing canonical docs: expected `// Proves:` after Requirement/Scenario groups",
                tracker,
                issues,
            );
        } else if self.docs_state == 1 {
            push_scan_issue(
                context,
                line,
                RuleId::EvidenceCanonicalDocs,
                "missing `// Flow:` after `// Proves:`",
                tracker,
                issues,
            );
        }
    }

    fn clear_pending_docs(&mut self) {
        self.pending.clear();
        self.docs_state = 0;
        self.docs_started = false;
        self.docs_valid = true;
    }

    pub(super) fn finish(
        &mut self,
        context: &ScanFileContext<'_>,
        tracker: &EvaluationTracker,
        issues: &mut Vec<Issue>,
    ) {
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
        if self.pending.is_empty() {
            return;
        }
        if self.docs_state == 2 {
            push_scan_issue(
                context,
                None,
                RuleId::EvidenceTestAttachment,
                "Requirement record is not attached to a test function",
                tracker,
                issues,
            );
        } else {
            self.report_missing_docs(None, context, tracker, issues);
        }
    }
}
