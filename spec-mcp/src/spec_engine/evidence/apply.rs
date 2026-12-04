use std::collections::BTreeMap;

use crate::validation_contract::RuleId;

use super::super::diagnostics::error_issue_with_snapshot;
use super::super::model::{CapabilityView, EvaluationTracker, Issue, TestReference};
use super::index::EvidenceKey;
use super::records::RawAnnotation;

pub(super) struct AnnotationContext<'a> {
    pub(super) scenario_index: &'a BTreeMap<EvidenceKey, Vec<(usize, usize, usize)>>,
    pub(super) requirement_map: &'a BTreeMap<String, Vec<(String, String)>>,
    pub(super) scenario_code_map: &'a BTreeMap<String, Vec<(String, String, String)>>,
}

/*
 * The scanner deliberately performs lexical masking before it interprets
 * annotations, attributes, or declarations. This keeps marker-like text in
 * block comments/raw strings from becoming evidence and keeps declaration
 * lookup tied to actual source code rather than line-shaped text.
 */
fn validate_requirement_identity(
    annotation: &RawAnnotation,
    ctx: &AnnotationContext<'_>,
    tracker: &mut EvaluationTracker,
    issues: &mut Vec<Issue>,
) -> bool {
    // Full exact identity validation: requirement code, path, anchor, title; scenario code, path, anchor, title.
    if annotation.requirement_id.trim().is_empty() {
        let mut issue = error_issue_with_snapshot(
            RuleId::EvidenceRequirementIdAndTarget,
            &annotation.source_path,
            Some(annotation.line),
            "Requirement code is empty or whitespace-only",
            tracker.snapshot(),
        );
        issue.observed = annotation.requirement_id.clone();
        issue.replacement = "(REQUIREMENT-ID)".to_string();
        issues.push(issue);
        return false;
    }
    let Some(expected_list) = ctx.requirement_map.get(&annotation.requirement_id) else {
        let mut issue = error_issue_with_snapshot(
            RuleId::EvidenceRequirementIdAndTarget,
            &annotation.source_path,
            Some(annotation.line),
            format!("unknown requirement code `{}`", annotation.requirement_id),
            tracker.snapshot(),
        );
        issue.observed = annotation.requirement_id.clone();
        issue.replacement = "existing requirement ID".to_string();
        issues.push(issue);
        return false;
    };
    // For duplicate requirement IDs, the evidence is valid if it matches any of the expected entries.
    let mut matched = false;
    let mut first_expected: Option<(&String, &String)> = None;
    for (exp_path, exp_anchor) in expected_list {
        if annotation.requirement_target_path == *exp_path
            && annotation.requirement_target_anchor == *exp_anchor
        {
            matched = true;
            break;
        }
        if first_expected.is_none() {
            first_expected = Some((exp_path, exp_anchor));
        }
    }
    if !matched {
        let (expected_req_path, expected_req_anchor) = first_expected.unwrap();
        if annotation.requirement_target_path != *expected_req_path {
            let mut issue = error_issue_with_snapshot(
                RuleId::EvidenceRequirementIdAndTarget,
                &annotation.source_path,
                Some(annotation.line),
                format!(
                    "Requirement path `{}` does not match expected `{}` for requirement `{}`",
                    annotation.requirement_target_path,
                    expected_req_path,
                    annotation.requirement_id
                ),
                tracker.snapshot(),
            );
            issue.observed = annotation.requirement_target_path.clone();
            issue.replacement = expected_req_path.clone();
            issues.push(issue);
            return false;
        }
        if annotation.requirement_target_anchor != *expected_req_anchor {
            let mut issue = error_issue_with_snapshot(
                RuleId::EvidenceRequirementIdAndTarget,
                &annotation.source_path,
                Some(annotation.line),
                format!(
                    "Requirement anchor `{}` does not match expected `{}` for requirement `{}`",
                    annotation.requirement_target_anchor,
                    expected_req_anchor,
                    annotation.requirement_id
                ),
                tracker.snapshot(),
            );
            issue.observed = annotation.requirement_target_anchor.clone();
            issue.replacement = expected_req_anchor.clone();
            issues.push(issue);
            return false;
        }
    }
    true
}

pub(super) fn apply_annotation(
    mut annotation: RawAnnotation,
    symbol: &str,
    context: &AnnotationContext<'_>,
    capabilities: &mut [CapabilityView],
    tracker: &mut EvaluationTracker,
    issues: &mut Vec<Issue>,
) {
    annotation.symbol = symbol.to_string();
    if !validate_requirement_identity(&annotation, context, tracker, issues)
        || !validate_scenario_identity(&annotation, context, tracker, issues)
    {
        return;
    }
    apply_scenario_reference(annotation, context, capabilities, tracker, issues);
}

fn validate_scenario_identity(
    annotation: &RawAnnotation,
    context: &AnnotationContext<'_>,
    tracker: &EvaluationTracker,
    issues: &mut Vec<Issue>,
) -> bool {
    if annotation.scenario_code.trim().is_empty()
        || annotation.scenario_code == "()"
        || annotation.scenario_code.trim() == "()"
    {
        let mut issue = error_issue_with_snapshot(
            RuleId::EvidenceRequirementIdAndTarget,
            &annotation.source_path,
            Some(annotation.line),
            "Scenario code is empty or whitespace-only",
            tracker.snapshot(),
        );
        issue.observed = annotation.scenario_code.clone();
        issue.replacement = "(REQUIREMENT-ID-a)".to_string();
        issues.push(issue);
        return false;
    }
    let Some(candidates) = context.scenario_code_map.get(&annotation.scenario_code) else {
        let code_inner = annotation
            .scenario_code
            .trim()
            .strip_prefix('(')
            .and_then(|value| value.strip_suffix(')'))
            .unwrap_or("");
        let prefix_ok = code_inner.starts_with(&format!("{}-", annotation.requirement_id));
        let rule = if prefix_ok {
            RuleId::EvidenceScenarioTitleExact
        } else {
            RuleId::EvidenceRequirementIdAndTarget
        };
        let mut issue = error_issue_with_snapshot(
            rule,
            &annotation.source_path,
            Some(annotation.line),
            format!(
                "unknown scenario code `{}` for requirement `{}`",
                annotation.scenario_code, annotation.requirement_id
            ),
            tracker.snapshot(),
        );
        issue.observed = annotation.scenario_code.clone();
        issue.replacement = "existing scenario code".to_string();
        issues.push(issue);
        return false;
    };
    validate_scenario_candidates(annotation, candidates, tracker, issues)
}

fn validate_scenario_candidates(
    annotation: &RawAnnotation,
    candidates: &[(String, String, String)],
    tracker: &EvaluationTracker,
    issues: &mut Vec<Issue>,
) -> bool {
    let fully_matching: Vec<_> = candidates
        .iter()
        .filter(|(requirement_id, path, anchor)| {
            requirement_id == &annotation.requirement_id
                && path == &annotation.scenario_target_path
                && anchor == &annotation.scenario_target_anchor
        })
        .collect();
    match fully_matching.len() {
        1 => true,
        count if count > 1 => {
            issues.push(error_issue_with_snapshot(
                RuleId::EvidenceRequirementIdAndTarget,
                &annotation.source_path,
                Some(annotation.line),
                format!(
                    "ambiguous scenario code `{}` for requirement `{}` at `{}#{}`; the linked evidence must resolve to exactly one scenario",
                    annotation.scenario_code,
                    annotation.requirement_id,
                    annotation.scenario_target_path,
                    annotation.scenario_target_anchor
                ),
                tracker.snapshot(),
            ));
            false
        }
        _ => validate_scenario_candidate_mismatch(annotation, candidates, tracker, issues),
    }
}

fn validate_scenario_candidate_mismatch(
    annotation: &RawAnnotation,
    candidates: &[(String, String, String)],
    tracker: &EvaluationTracker,
    issues: &mut Vec<Issue>,
) -> bool {
    let matching_requirement: Vec<_> = candidates
        .iter()
        .filter(|(requirement_id, _, _)| requirement_id == &annotation.requirement_id)
        .collect();
    let chosen = if let Some(candidate) = matching_requirement.first() {
        *candidate
    } else {
        &candidates[0]
    };
    let (code_requirement, expected_path, expected_anchor) = chosen;
    if code_requirement != &annotation.requirement_id {
        let mut issue = error_issue_with_snapshot(
            RuleId::EvidenceRequirementIdAndTarget,
            &annotation.source_path,
            Some(annotation.line),
            format!(
                "scenario code `{}` prefix must be `{}`, got requirement `{}`",
                annotation.scenario_code, code_requirement, annotation.requirement_id
            ),
            tracker.snapshot(),
        );
        issue.observed = annotation.scenario_code.clone();
        issue.replacement = format!("({code_requirement})");
        issues.push(issue);
        return false;
    }
    if annotation.scenario_target_path != *expected_path {
        let mut issue = error_issue_with_snapshot(
            RuleId::EvidenceScenarioTitleExact,
            &annotation.source_path,
            Some(annotation.line),
            format!(
                "Scenario path `{}` does not match expected `{}` for code `{}`",
                annotation.scenario_target_path, expected_path, annotation.scenario_code
            ),
            tracker.snapshot(),
        );
        issue.observed = annotation.scenario_target_path.clone();
        issue.replacement = expected_path.clone();
        issues.push(issue);
        return false;
    }
    if annotation.scenario_target_anchor != *expected_anchor {
        let mut issue = error_issue_with_snapshot(
            RuleId::EvidenceScenarioTitleExact,
            &annotation.source_path,
            Some(annotation.line),
            format!(
                "Scenario anchor `{}` does not match expected `{}` for code `{}`",
                annotation.scenario_target_anchor, expected_anchor, annotation.scenario_code
            ),
            tracker.snapshot(),
        );
        issue.observed = annotation.scenario_target_anchor.clone();
        issue.replacement = expected_anchor.clone();
        issues.push(issue);
        return false;
    }
    let mut issue = error_issue_with_snapshot(
        RuleId::EvidenceScenarioTitleExact,
        &annotation.source_path,
        Some(annotation.line),
        format!(
            "scenario code `{}` does not fully match any candidate for requirement `{}`",
            annotation.scenario_code, annotation.requirement_id
        ),
        tracker.snapshot(),
    );
    issue.observed = annotation.scenario_code.clone();
    issues.push(issue);
    false
}

fn apply_scenario_reference(
    annotation: RawAnnotation,
    context: &AnnotationContext<'_>,
    capabilities: &mut [CapabilityView],
    tracker: &EvaluationTracker,
    issues: &mut Vec<Issue>,
) {
    let key = EvidenceKey {
        requirement_id: annotation.requirement_id.clone(),
        target_path: annotation.scenario_target_path.clone(),
        target_anchor: annotation.scenario_target_anchor.clone(),
    };
    let Some(locations) = context.scenario_index.get(&key) else {
        report_unknown_scenario_link(&annotation, context, tracker, issues);
        return;
    };
    if locations.len() != 1 {
        issues.push(error_issue_with_snapshot(
            RuleId::EvidenceRequirementIdAndTarget,
            &annotation.source_path,
            Some(annotation.line),
            format!(
                "ambiguous scenario code `{}` for requirement `{}` at `{}#{}`; the linked evidence must resolve to exactly one scenario",
                annotation.scenario_code,
                annotation.requirement_id,
                annotation.scenario_target_path,
                annotation.scenario_target_anchor
            ),
            tracker.snapshot(),
        ));
        return;
    }
    let &(capability_index, requirement_index, scenario_index) =
        locations.first().expect("scenario locations are non-empty");
    let scenario = &mut capabilities[capability_index].requirements[requirement_index].scenarios
        [scenario_index];
    let reference = TestReference {
        path: annotation.source_path,
        symbol: annotation.symbol,
    };
    if !scenario.direct_tests.contains(&reference) {
        scenario.direct_tests.push(reference);
    }
}

fn report_unknown_scenario_link(
    annotation: &RawAnnotation,
    context: &AnnotationContext<'_>,
    tracker: &EvaluationTracker,
    issues: &mut Vec<Issue>,
) {
    let requirement_exists = context
        .scenario_index
        .keys()
        .any(|candidate| candidate.requirement_id == annotation.requirement_id);
    let linked_scenario_exists = context.scenario_index.keys().any(|candidate| {
        candidate.target_path == annotation.scenario_target_path
            && candidate.target_anchor == annotation.scenario_target_anchor
    });
    let (rule, message) = if !linked_scenario_exists {
        (
            RuleId::EvidenceRequirementIdAndTarget,
            format!(
                "unknown scenario link `{}#{}` for requirement `{}`",
                annotation.scenario_target_path,
                annotation.scenario_target_anchor,
                annotation.requirement_id
            ),
        )
    } else if requirement_exists {
        (
            RuleId::EvidenceScenarioTitleExact,
            format!(
                "scenario `{}#{}` does not match requirement `{}`",
                annotation.scenario_target_path,
                annotation.scenario_target_anchor,
                annotation.requirement_id
            ),
        )
    } else {
        (
            RuleId::EvidenceRequirementIdAndTarget,
            format!(
                "requirement identifier `{}` does not match linked scenario `{}#{}`",
                annotation.requirement_id,
                annotation.scenario_target_path,
                annotation.scenario_target_anchor
            ),
        )
    };
    issues.push(error_issue_with_snapshot(
        rule,
        &annotation.source_path,
        Some(annotation.line),
        message,
        tracker.snapshot(),
    ));
}
