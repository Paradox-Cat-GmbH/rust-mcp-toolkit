use super::{RecordIndex, cyclic, identity, issue, required};
use crate::model::{Issue, LocatedRecord, Plan, PlanStatus, Record, Subject};
use chrono::NaiveDate;
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn validate_subject_records<'records>(
    records: &'records [LocatedRecord],
    today: NaiveDate,
    issues: &mut Vec<Issue>,
) -> RecordIndex<'records> {
    let mut index = RecordIndex {
        subjects: BTreeMap::new(),
        folders: BTreeMap::new(),
        objectives: BTreeMap::new(),
        topic_owners: BTreeMap::new(),
    };
    let mut ids = BTreeSet::new();
    for located in records {
        let path = &located.path;
        let record = &located.record;
        identity(issues, path, record.id());
        if !ids.insert(record.id()) {
            issue(
                issues,
                path,
                "id.duplicate",
                format!("duplicate record ID {}", record.id()),
            );
        }
        if record.version() != 1 {
            issue(
                issues,
                path,
                "schema.version",
                "only schema_version: 1 is supported",
            );
        }
        if let Record::Subject(subject) = record {
            validate_subject(subject, path, today, &mut index, issues);
        }
    }
    index
}

fn validate_subject<'records>(
    subject: &'records Subject,
    path: &'records str,
    today: NaiveDate,
    index: &mut RecordIndex<'records>,
    issues: &mut Vec<Issue>,
) {
    index.subjects.insert(subject.id.as_str(), subject);
    match path.strip_suffix("/overview.md") {
        Some(parent) => {
            if parent.split('/').count() != 2 {
                issue(
                    issues,
                    path,
                    "path.layout",
                    "subject must be subjects/<slug>/overview.md",
                );
            }
            index.folders.insert(subject.id.as_str(), parent);
        }
        None => issue(
            issues,
            path,
            "path.layout",
            "subject must be named overview.md",
        ),
    }
    required(issues, path, "title", &subject.title);
    if subject.plans.is_empty() {
        issue(
            issues,
            path,
            "plan.empty",
            "subject needs at least one draft or accepted plan",
        );
    }
    let mut plan_ids = BTreeSet::new();
    for plan in &subject.plans {
        identity(issues, path, &plan.id);
        if !plan_ids.insert(&plan.id) {
            issue(
                issues,
                path,
                "plan.duplicate",
                format!("duplicate plan {}", plan.id),
            );
        }
        validate_plan(plan, subject, path, today, index, issues);
    }
    validate_active_plan(subject, path, issues);
}

fn validate_plan<'records>(
    plan: &'records Plan,
    subject: &'records Subject,
    path: &str,
    today: NaiveDate,
    index: &mut RecordIndex<'records>,
    issues: &mut Vec<Issue>,
) {
    required(issues, path, "goal", &plan.goal);
    required(issues, path, "scope", &plan.scope);
    if (plan.status == PlanStatus::Accepted) != plan.accepted_on.is_some() {
        issue(
            issues,
            path,
            "plan.acceptance",
            "accepted plans require accepted_on; drafts must not declare acceptance",
        );
    }
    if plan.accepted_on.is_some_and(|date| date > today) {
        issue(
            issues,
            path,
            "date.future",
            "plan acceptance is in the future",
        );
    }
    if plan.topics.is_empty() {
        issue(
            issues,
            path,
            "plan.empty",
            format!("plan {} has no topics", plan.id),
        );
    }
    let graph = validate_plan_topics(plan, subject, path, index, issues);
    validate_prerequisites(plan, path, &graph, issues);
    if cyclic(&graph) {
        issue(
            issues,
            path,
            "prerequisite.cycle",
            format!("plan {} has a prerequisite cycle", plan.id),
        );
    }
}

fn validate_plan_topics<'records>(
    plan: &'records Plan,
    subject: &'records Subject,
    path: &str,
    index: &mut RecordIndex<'records>,
    issues: &mut Vec<Issue>,
) -> BTreeMap<&'records str, Vec<&'records str>> {
    let mut graph = BTreeMap::new();
    for topic in &plan.topics {
        identity(issues, path, &topic.id);
        if let Some(owner) = index.topic_owners.insert(&topic.id, &subject.id)
            && owner != subject.id
        {
            issue(
                issues,
                path,
                "topic.ownership",
                format!(
                    "topic {} is defined by multiple subjects; topic IDs must have one subject owner",
                    topic.id
                ),
            );
        }
        if !topic.id.starts_with(&format!("{}.", subject.id)) {
            issue(
                issues,
                path,
                "topic.namespace",
                format!("{} must start with {}.", topic.id, subject.id),
            );
        }
        required(issues, path, "topic.title", &topic.title);
        required(issues, path, "topic.objective", &topic.objective);
        if topic.category.is_empty()
            || topic
                .category
                .iter()
                .any(|category| category.trim().is_empty())
        {
            issue(
                issues,
                path,
                "topic.category",
                "each topic requires a nonblank category path",
            );
        }
        if let Some(previous) = index.objectives.insert(&topic.id, &topic.objective)
            && previous != topic.objective
        {
            issue(
                issues,
                path,
                "topic.identity",
                format!(
                    "objective changed under stable ID {}; use a new ID for a different objective",
                    topic.id
                ),
            );
        }
        if graph
            .insert(
                topic.id.as_str(),
                topic.prerequisites.iter().map(String::as_str).collect(),
            )
            .is_some()
        {
            issue(
                issues,
                path,
                "topic.duplicate",
                format!("duplicate topic {} in plan {}", topic.id, plan.id),
            );
        }
    }
    graph
}

fn validate_prerequisites(
    plan: &Plan,
    path: &str,
    graph: &BTreeMap<&str, Vec<&str>>,
    issues: &mut Vec<Issue>,
) {
    for topic in &plan.topics {
        let mut seen = BTreeSet::new();
        for prerequisite in &topic.prerequisites {
            if !graph.contains_key(prerequisite.as_str()) {
                issue(
                    issues,
                    path,
                    "prerequisite.missing",
                    format!(
                        "{} references missing prerequisite {prerequisite} in {}",
                        topic.id, plan.id
                    ),
                );
            }
            if !seen.insert(prerequisite) {
                issue(
                    issues,
                    path,
                    "prerequisite.duplicate",
                    format!("{} repeats prerequisite {prerequisite}", topic.id),
                );
            }
        }
    }
}

fn validate_active_plan(subject: &Subject, path: &str, issues: &mut Vec<Issue>) {
    if let Some(active) = &subject.active_plan {
        if !subject
            .plans
            .iter()
            .any(|plan| &plan.id == active && plan.status == PlanStatus::Accepted)
        {
            issue(
                issues,
                path,
                "plan.active",
                "active_plan must reference an accepted plan",
            );
        }
    } else if subject
        .plans
        .iter()
        .any(|plan| plan.status == PlanStatus::Accepted)
    {
        issue(
            issues,
            path,
            "plan.active",
            "a subject with accepted plans must select an active_plan",
        );
    }
}
