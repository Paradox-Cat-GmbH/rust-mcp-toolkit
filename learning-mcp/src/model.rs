use chrono::NaiveDate;
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::BTreeMap;

fn date<'de, D: Deserializer<'de>>(de: D) -> Result<NaiveDate, D::Error> {
    let value = String::deserialize(de)?;
    let parsed = NaiveDate::parse_from_str(&value, "%Y-%m-%d").map_err(serde::de::Error::custom)?;
    if parsed.to_string() != value {
        return Err(serde::de::Error::custom("use an ISO date: YYYY-MM-DD"));
    }
    Ok(parsed)
}

fn optional_date<'de, D: Deserializer<'de>>(de: D) -> Result<Option<NaiveDate>, D::Error> {
    let value = Option::<String>::deserialize(de)?;
    value
        .map(|value| {
            let parsed =
                NaiveDate::parse_from_str(&value, "%Y-%m-%d").map_err(serde::de::Error::custom)?;
            if parsed.to_string() != value {
                return Err(serde::de::Error::custom("use an ISO date: YYYY-MM-DD"));
            }
            Ok(parsed)
        })
        .transpose()
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum Record {
    Subject(Subject),
    Topic(Topic),
    Session(Session),
    Assessment(Session),
}
impl Record {
    pub(crate) fn version(&self) -> u32 {
        match self {
            Self::Subject(v) => v.schema_version,
            Self::Topic(v) => v.schema_version,
            Self::Session(v) | Self::Assessment(v) => v.schema_version,
        }
    }
    pub(crate) fn id(&self) -> &str {
        match self {
            Self::Subject(v) => &v.id,
            Self::Topic(v) => &v.id,
            Self::Session(v) | Self::Assessment(v) => &v.id,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Subject {
    pub(crate) schema_version: u32,
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) active_plan: Option<String>,
    pub(crate) plans: Vec<Plan>,
    #[serde(default)]
    pub(crate) ability_reviews: Vec<AbilityReview>,
}
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AbilityReview {
    pub(crate) plan_revision: String,
    #[serde(deserialize_with = "date")]
    pub(crate) evaluated_on: NaiveDate,
    pub(crate) level: AbilityLevel,
    pub(crate) criteria: String,
    pub(crate) evidence: Vec<String>,
    pub(crate) rationale: String,
    pub(crate) uncertainty: String,
}
#[derive(Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum AbilityLevel {
    Developing,
    Foundational,
    Proficient,
    Advanced,
}
impl Subject {
    /// Reviews are authored in date order; array order disambiguates same-day reviews.
    pub(crate) fn current_ability(&self) -> Option<&AbilityReview> {
        self.ability_reviews
            .iter()
            .rev()
            .find(|review| self.active_plan.as_ref() == Some(&review.plan_revision))
    }
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Plan {
    pub(crate) id: String,
    pub(crate) status: PlanStatus,
    #[serde(default, deserialize_with = "optional_date")]
    pub(crate) accepted_on: Option<NaiveDate>,
    pub(crate) goal: String,
    pub(crate) scope: String,
    pub(crate) topics: Vec<Objective>,
}
#[derive(Debug, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PlanStatus {
    Draft,
    Accepted,
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Objective {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) category: Vec<String>,
    pub(crate) objective: String,
    pub(crate) prerequisites: Vec<String>,
    pub(crate) importance: Importance,
}
#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Importance {
    Core,
    Optional,
    GoalSpecific,
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Topic {
    pub(crate) schema_version: u32,
    pub(crate) id: String,
    pub(crate) subject: String,
    pub(crate) completion: Completion,
    pub(crate) independent: Judgment,
    pub(crate) retention: Judgment,
    pub(crate) transfer: Judgment,
    #[serde(default, deserialize_with = "optional_date")]
    pub(crate) next_review: Option<NaiveDate>,
    pub(crate) review_policy: Option<String>,
}
#[derive(Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Completion {
    NotStarted,
    InProgress,
    Completed,
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Judgment {
    pub(crate) status: Status,
    pub(crate) criterion: Option<String>,
    pub(crate) evidence: Vec<String>,
}
#[derive(Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Status {
    Unassessed,
    NeedsPractice,
    Provisional,
    Demonstrated,
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Session {
    pub(crate) schema_version: u32,
    pub(crate) id: String,
    pub(crate) subject: String,
    #[serde(deserialize_with = "date")]
    pub(crate) date: NaiveDate,
    pub(crate) process: Process,
    pub(crate) status: SessionStatus,
    pub(crate) plan_revision: Option<String>,
    pub(crate) approved_scope: String,
    pub(crate) checkpoint: Option<String>,
    pub(crate) attempts: Vec<Attempt>,
}
#[derive(Debug, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Process {
    Plan,
    Train,
    Assess,
    Review,
}
#[derive(Debug, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SessionStatus {
    Active,
    Paused,
    Finished,
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Attempt {
    pub(crate) id: String,
    pub(crate) topic: String,
    pub(crate) dimension: Dimension,
    pub(crate) task: String,
    pub(crate) response: String,
    #[expect(
        dead_code,
        reason = "required versioned input field: deserialization validates its value even though later validation does not inspect it"
    )]
    pub(crate) response_kind: ResponseKind,
    pub(crate) assistance: Assistance,
    pub(crate) assistance_notes: Option<String>,
    pub(crate) criteria: String,
    pub(crate) outcome: Outcome,
    pub(crate) grading: Grading,
    pub(crate) rationale: String,
    pub(crate) confidence: Option<u8>,
    pub(crate) prior_attempt: Option<String>,
    pub(crate) intervening_exposure: Option<String>,
    pub(crate) novel_context: Option<String>,
    pub(crate) correction_of: Option<String>,
}
#[derive(Debug, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Dimension {
    Practice,
    Independent,
    Retention,
    Transfer,
}
#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ResponseKind {
    Verbatim,
    Summary,
}
#[derive(Debug, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Assistance {
    None,
    Hint,
    WorkedExample,
    Other,
}
#[derive(Debug, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Outcome {
    Pass,
    NeedsPractice,
    Inconclusive,
}
#[derive(Debug, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Grading {
    Clear,
    Uncertain,
}
#[derive(Debug)]
pub(crate) struct LocatedRecord {
    pub(crate) path: String,
    pub(crate) record: Record,
}
#[derive(Debug, Serialize)]
pub(crate) struct Issue {
    pub(crate) path: String,
    pub(crate) line: Option<usize>,
    pub(crate) rule: String,
    pub(crate) message: String,
    pub(crate) fix: String,
}
impl Issue {
    pub(crate) fn new(path: &str, rule: &str, message: impl Into<String>, fix: &str) -> Self {
        Self {
            path: path.into(),
            line: None,
            rule: rule.into(),
            message: message.into(),
            fix: fix.into(),
        }
    }
}
#[derive(Default)]
pub(crate) struct Dataset {
    pub(crate) records: Vec<LocatedRecord>,
    pub(crate) sources: BTreeMap<String, Vec<u8>>,
    pub(crate) targets: BTreeMap<String, Option<Vec<u8>>>,
    pub(crate) issues: Vec<Issue>,
}
impl Dataset {
    pub(crate) fn issue(&mut self, path: &str, rule: &str, message: impl Into<String>, fix: &str) {
        self.issues.push(Issue::new(path, rule, message, fix));
    }
}
