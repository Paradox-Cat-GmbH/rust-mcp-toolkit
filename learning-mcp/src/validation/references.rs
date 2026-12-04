use super::{RecordIndex, cyclic, identity, issue, required};
use crate::model::{
    Assistance, Attempt, Dimension, Issue, LocatedRecord, Process, Record, Session, SessionStatus,
    Subject, Topic,
};
use chrono::NaiveDate;
use std::collections::{BTreeMap, BTreeSet};

pub(crate) struct AttemptRef<'a> {
    pub(crate) attempt: &'a Attempt,
    pub(crate) session: &'a Session,
    pub(crate) path: &'a str,
}
pub(crate) type AttemptMap<'a> = BTreeMap<&'a str, AttemptRef<'a>>;

struct AttemptState<'a> {
    ids: BTreeSet<&'a String>,
    corrected: BTreeSet<&'a str>,
    correction_graph: BTreeMap<&'a str, Vec<&'a str>>,
}

pub(crate) fn attempts(records: &[LocatedRecord]) -> AttemptMap<'_> {
    let mut map = BTreeMap::new();
    for record in records {
        if let Record::Session(session) | Record::Assessment(session) = &record.record {
            for attempt in &session.attempts {
                map.insert(
                    attempt.id.as_str(),
                    AttemptRef {
                        attempt,
                        session,
                        path: &record.path,
                    },
                );
            }
        }
    }
    map
}

pub(super) fn validate_linked_records<'records>(
    records: &'records [LocatedRecord],
    today: NaiveDate,
    index: &RecordIndex<'records>,
    attempt_map: &AttemptMap<'records>,
    issues: &mut Vec<Issue>,
) -> BTreeSet<&'records str> {
    let mut state = AttemptState {
        ids: BTreeSet::new(),
        corrected: BTreeSet::new(),
        correction_graph: BTreeMap::new(),
    };
    for located in records {
        let Some((subject_id, directory)) = record_directory(&located.record) else {
            continue;
        };
        let path = &located.path;
        let Some(subject) = index.subjects.get(subject_id) else {
            issue(
                issues,
                path,
                "subject.missing",
                format!("unknown subject {subject_id}"),
            );
            continue;
        };
        if let Some(folder) = index.folders.get(subject_id)
            && !path.starts_with(&format!("{folder}/{directory}/"))
        {
            issue(
                issues,
                path,
                "path.layout",
                format!("record must be inside {folder}/{directory}/"),
            );
        }
        match &located.record {
            Record::Topic(topic) => validate_topic_record(topic, subject, path, issues),
            Record::Session(_) | Record::Assessment(_) => {
                validate_session_record(located, subject, today, attempt_map, &mut state, issues);
            }
            Record::Subject(_) => {}
        }
    }
    if cyclic(&state.correction_graph) {
        issue(
            issues,
            "subjects",
            "correction.cycle",
            "correction references form a cycle",
        );
    }
    state.corrected
}

fn record_directory(record: &Record) -> Option<(&str, &'static str)> {
    match record {
        Record::Subject(_) => None,
        Record::Topic(topic) => Some((&topic.subject, "topics")),
        Record::Session(session) => Some((&session.subject, "sessions")),
        Record::Assessment(session) => Some((&session.subject, "assessments")),
    }
}

fn validate_topic_record(topic: &Topic, subject: &Subject, path: &str, issues: &mut Vec<Issue>) {
    if !subject
        .plans
        .iter()
        .any(|plan| plan.topics.iter().any(|planned| planned.id == topic.id))
    {
        issue(
            issues,
            path,
            "topic.missing",
            format!("topic {} is absent from subject plans", topic.id),
        );
    }
    if topic.next_review.is_some()
        && topic
            .review_policy
            .as_ref()
            .is_none_or(|value| value.trim().is_empty())
    {
        issue(
            issues,
            path,
            "review.policy",
            "a scheduled review requires a nonblank adjustable review_policy",
        );
    }
}

fn validate_session_record<'records>(
    located: &'records LocatedRecord,
    subject: &'records Subject,
    today: NaiveDate,
    attempt_map: &AttemptMap<'records>,
    state: &mut AttemptState<'records>,
    issues: &mut Vec<Issue>,
) {
    let (Record::Session(session) | Record::Assessment(session)) = &located.record else {
        return;
    };
    let path = &located.path;
    if matches!(located.record, Record::Assessment(_)) != (session.process == Process::Assess) {
        issue(
            issues,
            path,
            "session.process",
            "assessment records require process: assess; session records cannot use assess",
        );
    }
    required(issues, path, "approved_scope", &session.approved_scope);
    if session.date > today {
        issue(issues, path, "date.future", "session date is in the future");
    }
    if session.status == SessionStatus::Paused
        && session
            .checkpoint
            .as_ref()
            .is_none_or(|checkpoint| checkpoint.trim().is_empty())
    {
        issue(
            issues,
            path,
            "session.checkpoint",
            "paused sessions require a checkpoint",
        );
    }
    if let Some(plan) = &session.plan_revision
        && !subject.plans.iter().any(|candidate| &candidate.id == plan)
    {
        issue(
            issues,
            path,
            "plan.missing",
            format!("unknown plan revision {plan}"),
        );
    }
    if matches!(session.process, Process::Plan | Process::Review) && !session.attempts.is_empty() {
        issue(
            issues,
            path,
            "session.process",
            "planning/progress-review sessions cannot contain learner attempts; propose training or assessment separately",
        );
    }
    validate_attempts(session, subject, path, attempt_map, state, issues);
}

fn validate_attempts<'records>(
    session: &'records Session,
    subject: &'records Subject,
    path: &str,
    attempt_map: &AttemptMap<'records>,
    state: &mut AttemptState<'records>,
    issues: &mut Vec<Issue>,
) {
    for attempt in &session.attempts {
        validate_attempt_basics(attempt, session, subject, path, &mut state.ids, issues);
        validate_attempt_history(attempt, session, path, attempt_map, state, issues);
    }
}

fn validate_attempt_basics<'records>(
    attempt: &'records Attempt,
    session: &'records Session,
    subject: &'records Subject,
    path: &str,
    attempt_ids: &mut BTreeSet<&'records String>,
    issues: &mut Vec<Issue>,
) {
    identity(issues, path, &attempt.id);
    if !attempt_ids.insert(&attempt.id) {
        issue(
            issues,
            path,
            "attempt.duplicate",
            format!("duplicate attempt {}", attempt.id),
        );
    }
    if !subject
        .plans
        .iter()
        .filter(|plan| {
            session
                .plan_revision
                .as_ref()
                .is_none_or(|id| &plan.id == id)
        })
        .any(|plan| plan.topics.iter().any(|topic| topic.id == attempt.topic))
    {
        issue(
            issues,
            path,
            "topic.missing",
            format!(
                "attempt {} references a topic absent from its subject/plan",
                attempt.id
            ),
        );
    }
    for (field, value) in [
        ("task", &attempt.task),
        ("response", &attempt.response),
        ("criteria", &attempt.criteria),
        ("rationale", &attempt.rationale),
    ] {
        required(issues, path, field, value);
    }
    if session.process != Process::Assess && attempt.dimension != Dimension::Practice {
        issue(
            issues,
            path,
            "attempt.dimension",
            "training attempts must be practice, not independent assessment",
        );
    }
    if attempt.assistance != Assistance::None
        && attempt
            .assistance_notes
            .as_ref()
            .is_none_or(|notes| notes.trim().is_empty())
    {
        issue(
            issues,
            path,
            "attempt.assistance",
            "assisted attempts require assistance_notes",
        );
    }
    if attempt
        .confidence
        .is_some_and(|confidence| confidence > 100)
    {
        issue(
            issues,
            path,
            "attempt.confidence",
            "confidence must be 0..100 or omitted; it is not correctness",
        );
    }
    if attempt.dimension == Dimension::Transfer
        && attempt
            .novel_context
            .as_ref()
            .is_none_or(|context| context.trim().is_empty())
    {
        issue(
            issues,
            path,
            "transfer.context",
            "transfer attempts require a stated novel_context",
        );
    }
}

fn validate_attempt_history<'records>(
    attempt: &'records Attempt,
    session: &'records Session,
    path: &str,
    attempt_map: &AttemptMap<'records>,
    state: &mut AttemptState<'records>,
    issues: &mut Vec<Issue>,
) {
    if attempt.dimension == Dimension::Retention {
        match attempt
            .prior_attempt
            .as_deref()
            .and_then(|id| attempt_map.get(id))
        {
            Some(prior)
                if prior.attempt.topic == attempt.topic
                    && prior.session.subject == session.subject
                    && prior.session.date < session.date => {}
            _ => issue(
                issues,
                path,
                "retention.delay",
                "retention requires prior_attempt for the same subject and topic on an earlier date",
            ),
        }
        if attempt
            .intervening_exposure
            .as_ref()
            .is_none_or(|exposure| exposure.trim().is_empty())
        {
            issue(
                issues,
                path,
                "retention.exposure",
                "retention requires intervening_exposure (use unknown when unknown)",
            );
        }
    }
    let mut edges = Vec::new();
    if let Some(original) = &attempt.correction_of {
        state.corrected.insert(original.as_str());
        edges.push(original.as_str());
        match attempt_map.get(original.as_str()) {
            Some(prior)
                if prior.attempt.topic == attempt.topic
                    && prior.session.subject == session.subject
                    && prior.attempt.dimension == attempt.dimension
                    && prior.session.date <= session.date
                    && original != &attempt.id => {}
            _ => issue(
                issues,
                path,
                "correction.reference",
                "correction_of must identify a prior attempt of the same subject, topic and dimension",
            ),
        }
    }
    state.correction_graph.insert(attempt.id.as_str(), edges);
}
