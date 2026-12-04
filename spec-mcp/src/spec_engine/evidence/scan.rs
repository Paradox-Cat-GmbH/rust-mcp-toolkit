use std::collections::BTreeMap;
use std::path::Path;

use crate::validation_contract::RuleId;

use super::super::diagnostics::error_issue_with_snapshot;
use super::super::io::RepositoryIo;
use super::super::model::{CapabilityView, EvaluationTracker, Issue};
use super::index::{EvidenceKey, build_evidence_maps};
use super::records::ScanProblem;
use super::source::{SourceLexicalState, is_source_line_comment, mask_source_line};
use super::{ScanFileContext, ScanLine, ScanState};

pub(crate) fn scan_test_annotations(
    io: &RepositoryIo,
    scenario_index: &BTreeMap<EvidenceKey, Vec<(usize, usize, usize)>>,
    capabilities: &mut [CapabilityView],
    tracker: &mut EvaluationTracker,
    issues: &mut Vec<Issue>,
) {
    let files = match io.collect_source_files() {
        Ok(files) => files,
        Err(error) => {
            issues.push(error_issue_with_snapshot(
                RuleId::RepositoryReadError,
                ".",
                None,
                format!("scan test source files: {error}"),
                tracker.snapshot(),
            ));
            return;
        }
    };
    let maps = build_evidence_maps(capabilities);
    for relative in files {
        if relative.starts_with("target/") || relative.contains("/target/") {
            continue;
        }
        let extension = Path::new(&relative)
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or_default();
        let is_fixture = relative.split('/').any(|component| component == "fixtures");
        let is_test_boundary = super::source::is_test_boundary(&relative, extension) && !is_fixture;
        let content = match io.read_text(&relative) {
            Ok(content) => content,
            Err(error) => {
                issues.push(error_issue_with_snapshot(
                    RuleId::RepositoryReadError,
                    &relative,
                    None,
                    format!("read test source: {error}"),
                    tracker.snapshot(),
                ));
                continue;
            }
        };
        let mut scan_ctx = ScanFileContext {
            relative: &relative,
            extension,
            is_test_boundary,
            scenario_index,
            maps: &maps,
            capabilities,
        };
        scan_single_file(&content, &mut scan_ctx, tracker, issues);
    }
}

fn scan_single_file(
    content: &str,
    scan_ctx: &mut ScanFileContext<'_>,
    tracker: &mut EvaluationTracker,
    issues: &mut Vec<Issue>,
) {
    let lines = content.lines().collect::<Vec<_>>();
    let mut state = ScanState {
        docs_valid: true,
        ..ScanState::default()
    };
    let mut lexical_state = SourceLexicalState::default();

    for (index, raw) in lines.iter().enumerate() {
        let was_code = lexical_state.is_code();
        let is_line_comment = is_source_line_comment(raw, &lexical_state);
        let code = mask_source_line(raw, scan_ctx.extension, &mut lexical_state);
        if state.skip_next_title == Some(index) {
            state.skip_next_title = None;
            continue;
        }

        let line = ScanLine {
            lines: &lines,
            index,
            raw,
            code,
            was_code,
        };
        if is_line_comment {
            state.scan_comment(&line, scan_ctx, tracker, issues);
        } else {
            state.scan_code(&line, scan_ctx, tracker, issues);
        }
    }
    state.finish(scan_ctx, tracker, issues);
}

pub(super) fn push_scan_issue(
    context: &ScanFileContext<'_>,
    line: Option<usize>,
    rule: RuleId,
    message: impl Into<String>,
    tracker: &EvaluationTracker,
    issues: &mut Vec<Issue>,
) {
    issues.push(error_issue_with_snapshot(
        rule,
        context.relative,
        line,
        message,
        tracker.snapshot(),
    ));
}

pub(super) fn report_scan_problem(
    problem: ScanProblem,
    context: &ScanFileContext<'_>,
    tracker: &EvaluationTracker,
    issues: &mut Vec<Issue>,
) {
    push_scan_issue(
        context,
        problem.line,
        problem.rule,
        problem.message,
        tracker,
        issues,
    );
}
