#![forbid(unsafe_code)]

mod model;
mod navigation;
mod overview;
mod server;
mod storage;
mod validation;

use chrono::{NaiveDate, Utc};
use model::{Dataset, Issue, Record};
use serde_json::{Value, json};
pub use server::{LearningCodemodeServer, LearningServer};
pub use storage::Repository;

mod cli;
mod help;
pub use cli::run_cli;

pub(crate) fn reference_date(value: Option<&str>) -> Result<NaiveDate, String> {
    match value {
        None => Ok(Utc::now().date_naive()),
        Some(value) => {
            let date = NaiveDate::parse_from_str(value, "%Y-%m-%d").map_err(|e| e.to_string())?;
            if date.to_string() != value {
                return Err("as_of must be YYYY-MM-DD".into());
            }
            Ok(date)
        }
    }
}
pub(crate) fn load(repository: &Repository, today: NaiveDate) -> Dataset {
    let mut data = repository.scan();
    if data.issues.is_empty() {
        data.issues
            .extend(validation::validate_records(&data.records, today));
    }
    if data.issues.is_empty() {
        let issues = navigation::validate(&data);
        data.issues.extend(issues);
    }
    for issue in &mut data.issues {
        if issue.line.is_some() {
            continue;
        }
        // Only assign unambiguous top-level locations; never guess nested/missing fields.
        let field = match issue.rule.as_str() {
            "schema.version" => "schema_version",
            "subject.missing" => "subject",
            "plan.active" => "active_plan",
            "review.policy" => "next_review",
            "session.process" => "process",
            "session.checkpoint" => "status",
            "date.future" if issue.message.contains("session date") => "date",
            _ => continue,
        };
        if let Some(bytes) = data.sources.get(&issue.path)
            && let Ok(source) = std::str::from_utf8(bytes)
        {
            let prefix = format!("{field}:");
            let lines: Vec<_> = source
                .lines()
                .enumerate()
                .skip(1)
                .take_while(|(_, line)| *line != "---")
                .filter(|(_, line)| line.starts_with(&prefix))
                .map(|(index, _)| index + 1)
                .collect();
            if lines.len() == 1 {
                issue.line = Some(lines[0]);
            }
        }
    }
    data
}
pub(crate) fn validate(repository: &Repository, repair: bool, today: NaiveDate) -> Value {
    let data = load(repository, today);
    if !data.issues.is_empty() {
        return json!({"valid":false,"repaired":false,"changed_paths":[],"issues":data.issues});
    }
    let changes = match overview::generate(&data, today) {
        Ok(changes) => changes,
        Err(issues) => {
            return json!({"valid":false,"repaired":false,"changed_paths":[],"issues":issues});
        }
    };
    let totals = overview::summary(&data, today);
    if !repair && !changes.is_empty() {
        let issues: Vec<_> = changes.keys().map(|path| Issue::new(path,"generated.stale","generated section is missing or stale","Within the approved save scope, call validate with repair: true; authored evidence is not changed.")).collect();
        return json!({"valid":false,"repaired":false,"changed_paths":[],"pending_paths":changes.keys().collect::<Vec<_>>(),"issues":issues,"summary":totals});
    }
    if repair {
        match repository.repair(&data, &changes) {
            Ok(paths) => {
                json!({"valid":true,"repaired":!paths.is_empty(),"changed_paths":paths,"issues":[],"summary":totals})
            }
            Err((paths, error)) => {
                json!({"valid":false,"repaired":!paths.is_empty(),"changed_paths":paths,"issues":[Issue::new("subjects","io.repair",error,"Review the reported changed files and filesystem state, then retry; partial I/O repairs are not rolled back.")]})
            }
        }
    } else {
        json!({"valid":true,"repaired":false,"changed_paths":[],"issues":[],"summary":totals})
    }
}
pub(crate) fn subjects(repository: &Repository, today: NaiveDate) -> Value {
    let data = load(repository, today);
    if !data.issues.is_empty() {
        return json!({"issues":data.issues});
    }
    json!({"issues":[],"data":overview::summary(&data,today)})
}
pub(crate) fn topics(repository: &Repository, subject_id: &str, today: NaiveDate) -> Value {
    if !validation::valid_id(subject_id) {
        return json!({"issues":[Issue::new("subjects","query.subject","invalid subject ID","Use an exact ID from list_subjects, not a path.")]});
    }
    let data = load(repository, today);
    if !data.issues.is_empty() {
        return json!({"issues":data.issues});
    }
    let subject = data.records.iter().find_map(|r| match &r.record {
        Record::Subject(subject) if subject.id == subject_id => Some(subject),
        _ => None,
    });
    match subject {
        Some(subject) => {
            json!({"issues":[],"data":{"subject":subject_id,"topics":overview::topic_rows(&data,subject)}})
        }
        None => {
            json!({"issues":[Issue::new("subjects","query.subject","unknown subject ID","Use an exact ID from list_subjects.")]})
        }
    }
}
pub(crate) fn reviews(repository: &Repository, today: NaiveDate) -> Value {
    let data = load(repository, today);
    if !data.issues.is_empty() {
        return json!({"issues":data.issues});
    }
    json!({"issues":[],"data":{"as_of":today.to_string(),"reviews":overview::due(&data,today)}})
}
