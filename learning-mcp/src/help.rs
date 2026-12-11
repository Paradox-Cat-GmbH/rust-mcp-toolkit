use serde_json::{Value, json};

const SECTIONS: [(&str, &str, &str); 5] = [
    (
        "plan",
        "Curriculum revisions, acceptance and planning records",
        include_str!("../docs/plan.md"),
    ),
    (
        "train",
        "Coached practice, assistance and checkpoints",
        include_str!("../docs/train.md"),
    ),
    (
        "assess",
        "Independent, retention and transfer evidence",
        include_str!("../docs/assess.md"),
    ),
    (
        "review",
        "Progress, due reviews and rubric ability",
        include_str!("../docs/review.md"),
    ),
    (
        "record_format",
        "Shared schemas, navigation and generated validation",
        include_str!("../docs/learning-format.md"),
    ),
];

pub(super) fn guide(section: Option<&str>, offset: Option<usize>, limit: Option<usize>) -> Value {
    let invalid = |message: &str| json!({"issues":[{"path":"request","line":null,"rule":"help.query","message":message,"fix":"Run guide for sections; select an exact --section, use --offset within its character count and --limit from 1 to 2000."}]});
    let Some(section) = section else {
        if offset.is_some() || limit.is_some() {
            return invalid("Paging requires a section.");
        }
        return json!({
            "schema_version":1,
            "instructions":include_str!("../docs/help.md"),
            "sections":SECTIONS.iter().map(|(name, description, _)| json!({"section":name,"description":description})).collect::<Vec<_>>(),
            "issues":[]
        });
    };
    let Some((_, _, text)) = SECTIONS.iter().find(|(name, _, _)| *name == section) else {
        return invalid("Unknown help section.");
    };
    let offset = offset.unwrap_or(0);
    let limit = limit.unwrap_or(2000);
    let total_chars = text.chars().count();
    if !(1..=2000).contains(&limit) || offset >= total_chars {
        return invalid("Invalid help page range.");
    }
    let instructions: String = text.chars().skip(offset).take(limit).collect();
    let end = offset + instructions.chars().count();
    json!({"schema_version":1,"section":section,"instructions":instructions,"offset":offset,"total_chars":total_chars,"next_offset":(end < total_chars).then_some(end),"issues":[]})
}
