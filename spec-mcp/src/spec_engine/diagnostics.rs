use crate::validation_contract::RuleId;

use super::model::{
    EvaluationTracker, Issue, ListError, OperationResponse, RepositoryView, ValidationFailure,
};

pub(crate) fn invalid_request(
    path: impl Into<String>,
    message: impl Into<String>,
) -> OperationResponse {
    validation_response(
        false,
        false,
        vec![error_issue(
            RuleId::RepositoryReadError,
            path,
            None,
            message,
        )],
        None,
    )
}

pub(crate) fn invalid_list_request(
    path: impl Into<String>,
    message: impl Into<String>,
) -> ListError {
    ListError {
        issues: vec![error_issue(
            RuleId::RepositoryReadError,
            path,
            None,
            message,
        )],
    }
}

pub(super) fn validation_response(
    valid: bool,
    repaired: bool,
    mut issues: Vec<Issue>,
    repository: Option<RepositoryView>,
) -> OperationResponse {
    sort_issues(&mut issues);
    let failure = if valid {
        None
    } else {
        let first = issues
            .iter()
            .find(|issue| issue.level == "error")
            .unwrap_or_else(|| {
                panic!("failed validation must have at least one typed error issue")
            });
        Some(ValidationFailure {
            path: first.path.clone(),
            line: first.line,
            message: first.message.clone(),
            fix: first.replacement.clone(),
            rule_id: first.rule_id.clone(),
            section: first.section.clone(),
            related_rules_passed: first.related_rules_passed.clone(),
            expected: first.expected.clone(),
            observed: first.observed.clone(),
            rejection_reason: first.rejection_reason.clone(),
            reason: first.reason.clone(),
            replacement: first.replacement.clone(),
            expected_raw_lines: first.expected_raw_lines.clone(),
            expected_prose: first.expected_prose.clone(),
            expected_literals: first.expected_literals.clone(),
            constraints: first.constraints.clone(),
            expected_structure: first.expected_structure.clone(),
            in_fenced_code: first.in_fenced_code,
            fenced_context: first.fenced_context.clone(),
            indented: first.indented,
            list_prefix: first.list_prefix,
            inline_code: first.inline_code,
            prose_only: first.prose_only,
            level: first.level,
        })
    };
    let totals = repository.map(|repo| repo.totals);
    OperationResponse {
        valid,
        repaired,
        failure,
        issues,
        totals,
        tracker: None,
    }
}

pub(super) fn mark_rule_if_ok(tracker: &mut EvaluationTracker, issues: &[Issue], rule: RuleId) {
    if !issues
        .iter()
        .any(|i| i.rule_id == rule.as_str() && i.level == "error")
    {
        tracker.mark(rule);
    }
}

pub(super) fn has_errors(issues: &[Issue]) -> bool {
    issues.iter().any(|issue| issue.level == "error")
}

fn issue_rank(issue: &Issue) -> u8 {
    let rid = &issue.rule_id;
    if rid.starts_with("repository.")
        || rid.starts_with("capability.")
        || rid.starts_with("requirement.")
    {
        0
    } else if rid.starts_with("agents.") || rid.starts_with("scenario.") {
        1
    } else if rid.starts_with("evidence.") {
        2
    } else if rid.starts_with("roadmap.") || rid.starts_with("implementation.") {
        3
    } else if rid.starts_with("overview.") {
        4
    } else {
        10
    }
}

pub(super) fn sort_issues(issues: &mut [Issue]) {
    issues.sort_by(|a, b| {
        let ra = issue_rank(a);
        let rb = issue_rank(b);
        ra.cmp(&rb)
            .then_with(|| a.path.cmp(&b.path))
            .then_with(|| a.line.unwrap_or(0).cmp(&b.line.unwrap_or(0)))
            .then_with(|| a.rule_id.cmp(&b.rule_id))
    });
}

pub(super) fn error_issue(
    rule: RuleId,
    path: impl Into<String>,
    line: Option<usize>,
    message: impl Into<String>,
) -> Issue {
    error_issue_with_snapshot(rule, path, line, message, Vec::new())
}

pub(super) fn error_issue_with_snapshot(
    rule: RuleId,
    path: impl Into<String>,
    line: Option<usize>,
    message: impl Into<String>,
    snapshot: Vec<String>,
) -> Issue {
    let path = path.into();
    let message = message.into();
    let contract = crate::validation_contract::build_validation_contract();
    let rule_def = contract
        .rules
        .iter()
        .find(|r| r.rule_id == rule.as_str())
        .unwrap_or_else(|| panic!("contract must contain rule_id {}", rule.as_str()));
    // Contract lookup must expect invariant, no fallback.
    let replacement = rule_def.replacement.clone();
    let reason = rule_def
        .constraints
        .description
        .clone()
        .unwrap_or_else(|| replacement.clone());
    let expected_raw_lines = rule_def.required_raw_lines.clone();
    let expected_prose = rule_def.constraints.required_prose.clone();
    let expected_literals = rule_def.required_literals.clone();
    let constraints = rule_def.constraints.clone();
    let expected_structure = rule_def.constraints.clone();
    let section = if rule_def.section.is_empty() {
        None
    } else {
        Some(rule_def.section.clone())
    };
    let expected = if !expected_raw_lines.is_empty() {
        expected_raw_lines.join("\n")
    } else if !expected_literals.is_empty() {
        expected_literals.join("\n")
    } else if !expected_prose.is_empty() {
        expected_prose.join("\n")
    } else {
        replacement.clone()
    };
    // observed and rejection_reason initially mirror message context; callers may override via direct struct mutation for precise observed context
    Issue {
        level: "error",
        path: path.clone(),
        line,
        message: message.clone(),
        rule_id: rule.as_str().to_string(),
        replacement: replacement.clone(),
        reason: reason.clone(),
        rejection_reason: message.clone(),
        expected: expected.clone(),
        observed: message.clone(),
        expected_raw_lines,
        expected_prose,
        expected_literals,
        constraints: constraints.clone(),
        expected_structure,
        section,
        in_fenced_code: Some(false),
        fenced_context: None,
        indented: Some(false),
        list_prefix: Some(false),
        inline_code: Some(false),
        prose_only: Some(false),
        related_rules_passed: snapshot,
        fix: replacement.clone(),
    }
}
