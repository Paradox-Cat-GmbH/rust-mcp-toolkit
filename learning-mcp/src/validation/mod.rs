use crate::model::{Issue, LocatedRecord, Subject};
use chrono::NaiveDate;
use std::collections::BTreeMap;

mod ability;
mod judgments;
mod records;
mod references;

pub(crate) use references::{AttemptMap, attempts};

struct RecordIndex<'a> {
    subjects: BTreeMap<&'a str, &'a Subject>,
    folders: BTreeMap<&'a str, &'a str>,
    objectives: BTreeMap<&'a str, &'a str>,
    topic_owners: BTreeMap<&'a str, &'a str>,
}

pub(crate) fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id.as_bytes()[0].is_ascii_lowercase()
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b))
}
fn issue(issues: &mut Vec<Issue>, path: &str, rule: &str, message: impl Into<String>) {
    issues.push(Issue::new(path, rule, message, "Correct the authored frontmatter; preserve historical evidence and use the authoring guide."));
}
fn required(issues: &mut Vec<Issue>, path: &str, field: &str, value: &str) {
    if value.trim().is_empty() {
        issue(
            issues,
            path,
            "field.empty",
            format!("{field} must not be blank"),
        );
    }
}
fn identity(issues: &mut Vec<Issue>, path: &str, id: &str) {
    if !valid_id(id) {
        issue(
            issues,
            path,
            "id.format",
            format!("invalid ID {id:?}; use lowercase ASCII IDs (max 128 bytes)"),
        );
    }
}
fn cyclic(graph: &BTreeMap<&str, Vec<&str>>) -> bool {
    let mut indegree: BTreeMap<&str, usize> = graph.keys().map(|key| (*key, 0)).collect();
    for targets in graph.values() {
        for target in targets {
            if let Some(n) = indegree.get_mut(target) {
                *n += 1;
            }
        }
    }
    let mut queue: Vec<_> = indegree
        .iter()
        .filter(|(_, n)| **n == 0)
        .map(|(k, _)| *k)
        .collect();
    let mut count = 0;
    while let Some(node) = queue.pop() {
        count += 1;
        if let Some(targets) = graph.get(node) {
            for target in targets {
                if let Some(n) = indegree.get_mut(target) {
                    *n -= 1;
                    if *n == 0 {
                        queue.push(target);
                    }
                }
            }
        }
    }
    count != graph.len()
}

pub(crate) fn validate_records(records: &[LocatedRecord], today: NaiveDate) -> Vec<Issue> {
    let mut issues = Vec::new();
    let index = records::validate_subject_records(records, today, &mut issues);
    let attempt_map = attempts(records);
    let corrected =
        references::validate_linked_records(records, today, &index, &attempt_map, &mut issues);
    ability::validate_ability_reviews(records, today, &attempt_map, &corrected, &mut issues);
    judgments::validate_topic_judgments(records, &attempt_map, &corrected, &mut issues);
    issues
}
