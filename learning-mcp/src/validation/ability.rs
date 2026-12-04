use super::{AttemptMap, issue, required};
use crate::model::{
    AbilityLevel, AbilityReview, Assistance, Dimension, Grading, Issue, LocatedRecord, Outcome,
    Plan, PlanStatus, Process, Record, Subject,
};
use chrono::NaiveDate;
use std::collections::BTreeSet;

struct AbilityValidation<'records, 'state> {
    today: NaiveDate,
    attempt_map: &'state AttemptMap<'records>,
    corrected: &'state BTreeSet<&'records str>,
    issues: &'state mut Vec<Issue>,
}

pub(super) fn validate_ability_reviews<'records>(
    records: &'records [LocatedRecord],
    today: NaiveDate,
    attempt_map: &AttemptMap<'records>,
    corrected: &BTreeSet<&'records str>,
    issues: &mut Vec<Issue>,
) {
    let mut context = AbilityValidation {
        today,
        attempt_map,
        corrected,
        issues,
    };
    for located in records {
        if let Record::Subject(subject) = &located.record {
            validate_subject_ability_reviews(subject, &located.path, &mut context);
        }
    }
}

fn validate_subject_ability_reviews(
    subject: &Subject,
    path: &str,
    context: &mut AbilityValidation<'_, '_>,
) {
    let mut previous_date = None;
    for review in &subject.ability_reviews {
        validate_ability_review(review, subject, path, previous_date, context);
        previous_date = Some(review.evaluated_on);
    }
}

fn validate_ability_review(
    review: &AbilityReview,
    subject: &Subject,
    path: &str,
    previous_date: Option<NaiveDate>,
    context: &mut AbilityValidation<'_, '_>,
) {
    for (name, value) in [
        ("ability criteria", &review.criteria),
        ("ability rationale", &review.rationale),
        ("ability uncertainty", &review.uncertainty),
    ] {
        required(context.issues, path, name, value);
    }
    if review.evaluated_on > context.today
        || previous_date.is_some_and(|date| date > review.evaluated_on)
    {
        issue(
            context.issues,
            path,
            "ability.date",
            "ability reviews must be in nondecreasing date order and not in the future",
        );
    }
    let plan = subject
        .plans
        .iter()
        .find(|plan| plan.id == review.plan_revision && plan.status == PlanStatus::Accepted);
    if plan.is_none() {
        issue(
            context.issues,
            path,
            "ability.plan",
            "ability review must identify an accepted curriculum revision",
        );
    }
    if plan
        .and_then(|plan| plan.accepted_on)
        .is_some_and(|date| date > review.evaluated_on)
    {
        issue(
            context.issues,
            path,
            "ability.date",
            "ability review cannot precede curriculum acceptance",
        );
    }
    if review.evidence.is_empty() {
        issue(
            context.issues,
            path,
            "ability.evidence",
            "ability rating requires actual assessment attempt IDs; completion is not evidence",
        );
    }
    let current = subject
        .current_ability()
        .is_some_and(|current| std::ptr::eq(current, review));
    let passing = validate_ability_evidence(review, subject, plan, current, path, context);
    if review.level != AbilityLevel::Developing && !passing {
        issue(
            context.issues,
            path,
            "ability.evidence",
            "positive ability levels require passing assessment evidence; the validator does not decide whether the level criteria are met",
        );
    }
}

fn validate_ability_evidence(
    review: &AbilityReview,
    subject: &Subject,
    plan: Option<&Plan>,
    current: bool,
    path: &str,
    context: &mut AbilityValidation<'_, '_>,
) -> bool {
    let mut seen = BTreeSet::new();
    let mut passing = false;
    for evidence in &review.evidence {
        if !seen.insert(evidence) {
            issue(
                context.issues,
                path,
                "ability.evidence",
                format!("duplicate ability evidence {evidence}"),
            );
        }
        let valid = context
            .attempt_map
            .get(evidence.as_str())
            .is_some_and(|record| {
                passing |= record.attempt.outcome == Outcome::Pass;
                record.session.subject == subject.id
                    && record.session.process == Process::Assess
                    && record.attempt.dimension != Dimension::Practice
                    && record.attempt.assistance == Assistance::None
                    && record.attempt.grading == Grading::Clear
                    && record.attempt.outcome != Outcome::Inconclusive
                    && record.session.date <= review.evaluated_on
                    && plan.is_some_and(|plan| {
                        plan.topics
                            .iter()
                            .any(|topic| topic.id == record.attempt.topic)
                    })
                    && (!current || !context.corrected.contains(evidence.as_str()))
            });
        if !valid {
            issue(
                context.issues,
                path,
                "ability.evidence",
                format!(
                    "{evidence} is missing, from another subject, outside the reviewed plan/date, assisted, practice, uncertain, inconclusive, or superseded for the current rating"
                ),
            );
        }
    }
    passing
}
