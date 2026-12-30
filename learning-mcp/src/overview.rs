use crate::{
    model::{Dataset, Issue, Plan, Record, Status, Subject, Topic},
    navigation, validation,
};
use chrono::NaiveDate;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};

type TopicIndex<'a> = HashMap<(&'a str, &'a str), (&'a Topic, &'a str)>;

fn build_topic_index(data: &Dataset) -> TopicIndex<'_> {
    data.records
        .iter()
        .filter_map(|record| match &record.record {
            Record::Topic(topic) => Some((
                (topic.subject.as_str(), topic.id.as_str()),
                (topic, record.path.as_str()),
            )),
            _ => None,
        })
        .collect()
}

fn text(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '`' => out.push_str("\\`"),
            '\\' => out.push_str("\\\\"),
            '|' => out.push_str("\\|"),
            '[' => out.push_str("\\["),
            ']' => out.push_str("\\]"),
            '\r' | '\n' => out.push(' '),
            other => out.push(other),
        }
    }
    out
}

fn selected_plan(subject: &Subject) -> Option<&Plan> {
    subject
        .active_plan
        .as_ref()
        .and_then(|id| subject.plans.iter().find(|plan| &plan.id == id))
        .or_else(|| subject.plans.last())
}

fn topic_rows_indexed(topics: &TopicIndex<'_>, subject: &Subject) -> Vec<Value> {
    let active: BTreeSet<_> = selected_plan(subject)
        .into_iter()
        .flat_map(|p| &p.topics)
        .map(|t| t.id.as_str())
        .collect();
    let mut definitions = BTreeMap::new();
    for plan in &subject.plans {
        for topic in &plan.topics {
            definitions.insert(topic.id.as_str(), topic);
        }
    }
    if let Some(plan) = selected_plan(subject) {
        for topic in &plan.topics {
            definitions.insert(topic.id.as_str(), topic);
        }
    }
    definitions
        .into_values()
        .map(|definition| {
            let detail = topics
                .get(&(subject.id.as_str(), definition.id.as_str()))
                .map(|(topic, _)| *topic);
            json!({
                "id": definition.id, "title": definition.title, "category": definition.category,
                "objective": definition.objective, "prerequisites": definition.prerequisites,
                "importance": definition.importance, "on_selected_plan": active.contains(definition.id.as_str()),
                "completion": detail.map(|t| &t.completion),
                "independent": detail.map(|t| &t.independent.status).unwrap_or(&Status::Unassessed),
                "retention": detail.map(|t| &t.retention.status).unwrap_or(&Status::Unassessed),
                "transfer": detail.map(|t| &t.transfer.status).unwrap_or(&Status::Unassessed),
                "next_review": detail.and_then(|t| t.next_review).map(|d| d.to_string()),
                "evidence": detail.map(|t| t.independent.evidence.iter().chain(&t.retention.evidence).chain(&t.transfer.evidence).collect::<BTreeSet<_>>()).unwrap_or_default(),
            })
        })
        .collect()
}

pub(crate) fn topic_rows(data: &Dataset, subject: &Subject) -> Vec<Value> {
    topic_rows_indexed(&build_topic_index(data), subject)
}

fn summary_indexed(
    data: &Dataset,
    today: NaiveDate,
    topics_index: &TopicIndex<'_>,
    attempts: &validation::AttemptMap<'_>,
) -> (Value, HashMap<String, Vec<Value>>) {
    let today_text = today.to_string();
    let mut subjects = Vec::new();
    let mut rows_by_subject = HashMap::new();
    for record in &data.records {
        if let Record::Subject(subject) = &record.record {
            let topics = topic_rows_indexed(topics_index, subject);
            let current: Vec<_> = topics
                .iter()
                .filter(|t| t["on_selected_plan"] == true)
                .collect();
            subjects.push(json!({
                "id": subject.id,
                "title": subject.title,
                "active_plan": subject.active_plan,
                "selected_plan": selected_plan(subject).map(|p| &p.id),
                "planned_topics": current.len(),
                "independently_demonstrated": current.iter().filter(|t| t["independent"] == "demonstrated").count(),
                "unassessed": current.iter().filter(|t| t["independent"] == "unassessed").count(),
                "due_reviews": topics.iter().filter(|t| t["next_review"].as_str().is_some_and(|d| d <= today_text.as_str())).count(),
                "overview": record.path,
                "ability": ability_summary(attempts, subject),
            }));
            rows_by_subject.insert(subject.id.clone(), topics);
        }
    }
    (
        json!({"as_of": today_text, "subjects": subjects}),
        rows_by_subject,
    )
}

pub(crate) fn summary(data: &Dataset, today: NaiveDate) -> Value {
    let topics_index = build_topic_index(data);
    let attempts = validation::attempts(&data.records);
    summary_indexed(data, today, &topics_index, &attempts).0
}

fn ability_summary(attempts: &validation::AttemptMap<'_>, subject: &Subject) -> Value {
    let Some(review) = subject.current_ability() else {
        return Value::Null;
    };
    let measured: BTreeSet<_> = review
        .evidence
        .iter()
        .filter_map(|id| attempts.get(id.as_str()).map(|r| r.attempt.topic.as_str()))
        .collect();
    let total = selected_plan(subject).map_or(0, |p| p.topics.len());
    json!({
        "level": review.level, "evaluated_on": review.evaluated_on.to_string(),
        "plan_revision": review.plan_revision, "criteria": review.criteria,
        "rationale": review.rationale, "uncertainty": review.uncertainty,
        "evidence": review.evidence, "assessed_topics": measured.len(), "planned_topics": total
    })
}

fn topic_label(
    topics: &TopicIndex<'_>,
    subject: &Subject,
    id: &str,
    label: &str,
    from: &str,
) -> String {
    match topics.get(&(subject.id.as_str(), id)) {
        Some((_, path)) => format!("[{}]({})", text(label), navigation::relative(from, path)),
        None => text(label),
    }
}

pub(crate) fn due(data: &Dataset, today: NaiveDate) -> Vec<Value> {
    let topics_index = build_topic_index(data);
    let today_text = today.to_string();
    let mut rows = Vec::new();
    for record in &data.records {
        if let Record::Subject(subject) = &record.record {
            for mut topic in topic_rows_indexed(&topics_index, subject) {
                if topic["next_review"]
                    .as_str()
                    .is_some_and(|d| d <= today_text.as_str())
                {
                    topic["subject"] = json!(subject.id);
                    rows.push(topic);
                }
            }
        }
    }
    rows.sort_by(|a, b| {
        a["next_review"]
            .as_str()
            .cmp(&b["next_review"].as_str())
            .then_with(|| a["id"].as_str().cmp(&b["id"].as_str()))
    });
    rows
}

fn section(
    existing: Option<&[u8]>,
    path: &str,
    title: &str,
    marker: &str,
    body: &str,
) -> Result<Vec<u8>, Issue> {
    let start = format!("<!-- LEARNING-MCP:{marker}:START -->");
    let initial = format!(
        "# {}\n\n{start}\n<!-- LEARNING-MCP:{marker}:END -->\n",
        text(title)
    );
    let source = match existing {
        Some(bytes) => std::str::from_utf8(bytes).map_err(|_| {
            Issue::new(
                path,
                "generated.utf8",
                "generated target is not UTF-8",
                "Save the target as UTF-8.",
            )
        })?,
        None => &initial,
    };
    let invalid = || {
        Issue::new(
            path,
            "generated.markers",
            "expected one standalone ordered generated marker pair outside code fences and raw HTML contexts",
            "After reviewing the authored wrapper, use one documented marker pair in visible Markdown; remove/escape raw HTML before the end marker or put examples in code fences. Authored content is never replaced automatically.",
        )
    };
    let (a, b) = navigation::bounds(source, marker).ok_or_else(invalid)?;
    Ok(format!(
        "{}\n{}\n{}",
        &source[..a + start.len()],
        body.trim_end(),
        &source[b..]
    )
    .into_bytes())
}

pub(crate) fn generate(
    data: &Dataset,
    today: NaiveDate,
) -> Result<BTreeMap<String, Vec<u8>>, Vec<Issue>> {
    let topics_index = build_topic_index(data);
    let attempt_map = validation::attempts(&data.records);
    let (inventory, rows_by_subject) = summary_indexed(data, today, &topics_index, &attempt_map);
    let mut expected = BTreeMap::new();
    let mut issues = Vec::new();
    let overall = overview_table(&inventory, today);
    expected.insert(
        "subjects/README.md".to_string(),
        ("Learning overview".to_string(), "OVERVIEW", overall),
    );
    let today_text = today.to_string();
    for record in &data.records {
        if let Record::Subject(subject) = &record.record {
            let folder = record
                .path
                .strip_suffix("/overview.md")
                .expect("validated subject layout");
            let subject_rows = &rows_by_subject[&subject.id];
            let body = subject_progress(
                data,
                today,
                &today_text,
                subject,
                subject_rows,
                &topics_index,
                &attempt_map,
                folder,
            );
            expected.insert(
                format!("{folder}/progress.md"),
                (format!("{} progress", subject.title), "PROGRESS", body),
            );
        }
    }
    for path in data.targets.keys() {
        if !expected.contains_key(path) {
            issues.push(Issue::new(
                path,
                "generated.orphan",
                "progress file has no corresponding subject overview",
                "Restore its subject record or move the non-learning file outside subjects/.",
            ));
        }
    }
    let mut changes = BTreeMap::new();
    let mut generated_bytes = 0;
    for (path, (title, marker, body)) in expected {
        let old = data.targets.get(&path).and_then(|v| v.as_deref());
        match section(old, &path, &title, marker, &body) {
            Ok(bytes) => {
                generated_bytes += bytes.len();
                if bytes.len() as u64 > crate::storage::MAX_FILE {
                    issues.push(Issue::new(
                        &path,
                        "limit.generated",
                        "generated file would exceed the 1 MiB limit",
                        "Reduce the subject size or authored wrapper before repairing.",
                    ));
                }
                if old != Some(bytes.as_slice()) {
                    changes.insert(path, bytes);
                }
            }
            Err(issue) => issues.push(issue),
        }
    }
    if generated_bytes + data.sources.values().map(Vec::len).sum::<usize>()
        > crate::storage::MAX_TOTAL
    {
        issues.push(Issue::new(
            "subjects",
            "limit.generated",
            "generated output would exceed the 32 MiB dataset limit",
            "Reduce or archive the active dataset before repairing.",
        ));
    }
    if issues.is_empty() {
        Ok(changes)
    } else {
        Err(issues)
    }
}

fn overview_table(inventory: &Value, today: NaiveDate) -> String {
    let mut overall = format!(
        "As of **{today}**. Counts describe recorded evidence, not a calibrated mastery score. Ability is an AI-evaluated rubric level, not curriculum completion or a cross-subject ranking.\n\n| Subject / curriculum | Progress | AI-evaluated ability | Active plan | Planned topics | Independently demonstrated | Unassessed | Reviews due |\n| --- | --- | --- | --- | ---: | ---: | ---: | ---: |\n"
    );
    for row in inventory["subjects"]
        .as_array()
        .expect("summary subjects is an array")
    {
        let overview = row["overview"]
            .as_str()
            .expect("overview path")
            .strip_prefix("subjects/")
            .expect("learning path");
        let progress = overview.strip_suffix("overview.md").unwrap().to_string() + "progress.md";
        let ability = if row["ability"].is_null() {
            "unassessed".to_string()
        } else {
            format!(
                "{} ({}; {}/{} topics assessed)",
                text(row["ability"]["level"].as_str().unwrap()),
                row["ability"]["evaluated_on"].as_str().unwrap(),
                row["ability"]["assessed_topics"],
                row["ability"]["planned_topics"]
            )
        };
        overall.push_str(&format!("| [{}]({}) | [Progress]({progress}) | [{ability}]({progress}#measured-ability) | {} | {} | {} | {} | {} |\n", text(row["title"].as_str().unwrap_or_default()), overview, text(row["active_plan"].as_str().unwrap_or("draft only")), row["planned_topics"], row["independently_demonstrated"], row["unassessed"], row["due_reviews"]));
    }
    overall
}

#[allow(
    clippy::too_many_arguments,
    reason = "passes pre-indexed dataset projections to avoid redundant scans"
)]
fn subject_progress(
    data: &Dataset,
    today: NaiveDate,
    today_text: &str,
    subject: &Subject,
    rows: &[Value],
    topics: &TopicIndex<'_>,
    attempt_map: &validation::AttemptMap<'_>,
    folder: &str,
) -> String {
    let plan = selected_plan(subject).expect("validated nonempty plan");
    let progress_path = format!("{folder}/progress.md");
    let mut body = format!(
        "[← All subjects](../README.md) · [Subject curriculum](overview.md)\n\nAs of **{today}**. Selected curriculum: **{}** ({}). Prior revisions and archived-topic evidence are retained in authored records.\n\n## Curriculum\n\n| Category | Topic / objective | Prerequisites | Role |\n| --- | --- | --- | --- |\n",
        text(&plan.id),
        if subject.active_plan.is_some() {
            "accepted"
        } else {
            "draft; not yet accepted"
        }
    );
    body.push_str(&curriculum_table(topics, subject, plan, &progress_path));
    body.push_str(&evidence_table(
        topics,
        subject,
        rows,
        attempt_map,
        folder,
        &progress_path,
    ));
    body.push_str(&review_table(
        topics,
        today_text,
        subject,
        rows,
        &progress_path,
    ));
    body.push_str(&ability_report(subject, attempt_map, &progress_path));
    body.push_str(&record_links(data, subject, &progress_path));
    body
}

fn curriculum_table(
    topics: &TopicIndex<'_>,
    subject: &Subject,
    plan: &Plan,
    progress_path: &str,
) -> String {
    let mut body = String::new();
    for topic in &plan.topics {
        body.push_str(&format!(
            "| {} | **{}** (`{}`): {} | {} | {} |\n",
            text(&topic.category.join(" → ")),
            topic_label(topics, subject, &topic.id, &topic.title, progress_path),
            text(&topic.id),
            text(&topic.objective),
            text(&topic.prerequisites.join(", ")),
            serde_json::to_value(&topic.importance)
                .unwrap_or(Value::Null)
                .as_str()
                .unwrap_or("unknown")
        ));
    }
    body
}

fn evidence_table(
    topics: &TopicIndex<'_>,
    subject: &Subject,
    rows: &[Value],
    attempt_map: &validation::AttemptMap<'_>,
    folder: &str,
    progress_path: &str,
) -> String {
    let mut body = String::from(
        "\n## Evidence-backed progress\n\nMissing detail records mean unassessed, not failed. Provisional and demonstrated are local criterion-based judgments, not probabilities.\n\n| Topic | On selected plan | Completion | Independent | Retention | Transfer | Evidence |\n| --- | --- | --- | --- | --- | --- | --- |\n",
    );
    let prefix = format!("{folder}/");
    for row in rows {
        let evidence = row["evidence"]
            .as_array()
            .map(|ids| {
                ids.iter()
                    .filter_map(|id| {
                        let id = id.as_str()?;
                        let attempt = attempt_map.get(id)?;
                        let relative = attempt.path.strip_prefix(&prefix)?;
                        Some(format!("[{}]({relative})", text(id)))
                    })
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_default();
        let id = row["id"].as_str().unwrap();
        body.push_str(&format!(
            "| {} | {} | {} | {} | {} | {} | {} |\n",
            topic_label(topics, subject, id, id, progress_path),
            row["on_selected_plan"],
            row["completion"].as_str().unwrap_or("unrecorded"),
            row["independent"].as_str().unwrap_or("unassessed"),
            row["retention"].as_str().unwrap_or("unassessed"),
            row["transfer"].as_str().unwrap_or("unassessed"),
            evidence
        ));
    }
    body
}

fn review_table(
    topics: &TopicIndex<'_>,
    today_text: &str,
    subject: &Subject,
    rows: &[Value],
    progress_path: &str,
) -> String {
    let mut body = String::from(
        "\n## Reviews due\n\nReview dates are adjustable policy choices, not automatic authorization to start a session.\n\n| Topic | Due |\n| --- | --- |\n",
    );
    let mut due_rows: Vec<&Value> = rows
        .iter()
        .filter(|row| row["next_review"].as_str().is_some_and(|d| d <= today_text))
        .collect();
    due_rows.sort_by(|a, b| {
        a["next_review"]
            .as_str()
            .cmp(&b["next_review"].as_str())
            .then_with(|| a["id"].as_str().cmp(&b["id"].as_str()))
    });
    for row in due_rows {
        let id = row["id"].as_str().unwrap();
        body.push_str(&format!(
            "| {} | {} |\n",
            topic_label(topics, subject, id, id, progress_path),
            row["next_review"].as_str().unwrap_or_default()
        ));
    }
    body
}

fn ability_report(
    subject: &Subject,
    attempt_map: &validation::AttemptMap<'_>,
    progress_path: &str,
) -> String {
    let mut body = String::from(
        "\n## Measured ability\n\nAI-evaluated rubric level, separate from curriculum coverage and learner confidence. It describes cited assessment evidence, not a calibrated score, all-topic mastery, or a cross-subject ranking.\n\n",
    );
    let ability = ability_summary(attempt_map, subject);
    if ability.is_null() {
        body.push_str("**Unassessed** for the accepted curriculum. No ability level is inferred from completion or from missing evidence.\n");
    } else {
        body.push_str(&format!("**{}** — evaluated {} for `{}`; **{}/{} topics assessed** by the cited evidence. Other topics remain unassessed.\n\n- **Criteria:** {}\n- **Rationale:** {}\n- **Uncertainty / limitations:** {}\n- **Evidence:** {}\n", text(ability["level"].as_str().unwrap()), ability["evaluated_on"].as_str().unwrap(), text(ability["plan_revision"].as_str().unwrap()), ability["assessed_topics"], ability["planned_topics"], text(ability["criteria"].as_str().unwrap()), text(ability["rationale"].as_str().unwrap()), text(ability["uncertainty"].as_str().unwrap()), subject.current_ability().unwrap().evidence.iter().map(|id| format!("[{}]({})", text(id), navigation::relative(progress_path, attempt_map[id.as_str()].path))).collect::<Vec<_>>().join(", ")));
    }
    body
}

fn record_links(data: &Dataset, subject: &Subject, progress_path: &str) -> String {
    let mut body = String::from(
        "\n## Learning records\n\nAll existing topic, session, and assessment records, including archived topics and records without attempts. Labels are metadata, not learner responses.\n\n",
    );
    for child in &data.records {
        let (child_subject, kind) = match &child.record {
            Record::Subject(_) => continue,
            Record::Topic(topic) => (&topic.subject, "Topic"),
            Record::Session(session) => (&session.subject, "Session"),
            Record::Assessment(session) => (&session.subject, "Assessment"),
        };
        if child_subject == &subject.id {
            body.push_str(&format!(
                "- {kind}: [{}]({})\n",
                text(child.record.id()),
                navigation::relative(progress_path, &child.path)
            ));
        }
    }
    body
}
