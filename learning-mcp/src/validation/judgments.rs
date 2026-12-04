use super::{AttemptMap, issue};
use crate::model::{
    Assistance, Dimension, Grading, Issue, Judgment, LocatedRecord, Outcome, Process, Record,
    Status, Topic,
};
use std::collections::BTreeSet;

pub(super) fn validate_topic_judgments<'records>(
    records: &'records [LocatedRecord],
    attempt_map: &AttemptMap<'records>,
    corrected: &BTreeSet<&'records str>,
    issues: &mut Vec<Issue>,
) {
    for located in records {
        if let Record::Topic(topic) = &located.record {
            for (judgment, dimension) in [
                (&topic.independent, Dimension::Independent),
                (&topic.retention, Dimension::Retention),
                (&topic.transfer, Dimension::Transfer),
            ] {
                validate_judgment(
                    judgment,
                    topic,
                    &located.path,
                    dimension,
                    attempt_map,
                    corrected,
                    issues,
                );
            }
        }
    }
}

fn validate_judgment<'records>(
    judgment: &Judgment,
    topic: &Topic,
    path: &str,
    dimension: Dimension,
    attempt_map: &AttemptMap<'records>,
    corrected: &BTreeSet<&'records str>,
    issues: &mut Vec<Issue>,
) {
    if judgment.status == Status::Unassessed {
        if !judgment.evidence.is_empty() {
            issue(
                issues,
                path,
                "judgment.unassessed",
                "unassessed judgments must have no supporting evidence",
            );
        }
        return;
    }
    if judgment
        .criterion
        .as_ref()
        .is_none_or(|criterion| criterion.trim().is_empty())
        || judgment.evidence.is_empty()
    {
        issue(
            issues,
            path,
            "judgment.evidence",
            "assessed judgments require a criterion and evidence IDs",
        );
    }
    let mut seen = BTreeSet::new();
    for evidence in &judgment.evidence {
        if !seen.insert(evidence) {
            issue(
                issues,
                path,
                "judgment.duplicate",
                format!("duplicate evidence {evidence}"),
            );
        }
        let valid = attempt_map.get(evidence.as_str()).is_some_and(|record| {
            record.attempt.topic == topic.id
                && record.session.subject == topic.subject
                && record.attempt.dimension == dimension
                && record.session.process == Process::Assess
                && record.attempt.assistance == Assistance::None
                && record.attempt.grading == Grading::Clear
                && !corrected.contains(evidence.as_str())
                && if judgment.status == Status::NeedsPractice {
                    record.attempt.outcome == Outcome::NeedsPractice
                } else {
                    record.attempt.outcome == Outcome::Pass
                }
        });
        if !valid {
            issue(
                issues,
                path,
                "judgment.unsupported",
                format!(
                    "{evidence} is missing, superseded, assisted, uncertain, or inappropriate for this judgment"
                ),
            );
        }
    }
}
