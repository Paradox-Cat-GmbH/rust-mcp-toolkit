use clap::Parser;
use serde_json::{Value, json};

#[derive(Parser)]
#[command(
    name = "learning-cli",
    about = "Confined learning records. Begin with --help, then help for focused guides. Output is YAML; structural validity is not mastery.",
    disable_help_subcommand = true
)]
struct Cli {
    #[command(subcommand)]
    command: Action,
}
#[derive(clap::Subcommand)]
enum Action {
    /// Concise guidance index or a focused guide. Follow next_offset until null; no local mirror required.
    Help {
        #[arg(long)]
        section: Option<String>,
        /// Zero-based Unicode character offset within a selected guide.
        #[arg(long)]
        offset: Option<usize>,
        /// Characters per page, 1..2000; defaults to 2000.
        #[arg(long)]
        limit: Option<usize>,
    },
    /// Compact subject summaries and selected accepted curricula; never invented progress.
    ListSubjects {
        #[arg(long)]
        as_of: Option<String>,
    },
    /// Objectives, prerequisites and distinct evidence for an exact discovered subject ID.
    ListTopics {
        #[arg(long)]
        subject_id: String,
        #[arg(long)]
        as_of: Option<String>,
    },
    /// Due candidates, not permission to resume a session.
    DueReviews {
        #[arg(long)]
        as_of: Option<String>,
    },
    /// Validate records read-only by default; approved repair changes generated sections only.
    Validate {
        #[arg(long)]
        repair: bool,
        #[arg(long)]
        as_of: Option<String>,
    },
    /// Check pinned repository startup without scanning or writing records.
    CheckConfig,
}

pub fn run_cli() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let repository = match cmd_mcp::inherited_directory()? {
        Some((file, path)) => crate::Repository::from_inherited(file, path)?,
        None => crate::storage::Repository::open(&std::env::current_dir()?)
            .map_err(std::io::Error::other)?,
    };
    let as_of = match &cli.command {
        Action::ListSubjects { as_of }
        | Action::ListTopics { as_of, .. }
        | Action::DueReviews { as_of }
        | Action::Validate { as_of, .. } => as_of.as_deref(),
        _ => None,
    };
    let date = crate::reference_date(as_of);
    let mut result: Value = match date {
        Err(error) => {
            json!({"issues":[{"path":"request","line":null,"rule":"query.date","message":error,"fix":"Use ISO YYYY-MM-DD or omit as-of."}]})
        }
        Ok(date) => match cli.command {
            Action::Help {
                section,
                offset,
                limit,
            } => crate::help::guide(section.as_deref(), offset, limit),
            Action::ListSubjects { .. } => crate::subjects(&repository, date),
            Action::ListTopics { subject_id, .. } => crate::topics(&repository, &subject_id, date),
            Action::DueReviews { .. } => crate::reviews(&repository, date),
            Action::Validate { repair, .. } => crate::validate(&repository, repair, date),
            Action::CheckConfig => json!({"valid":true}),
        },
    };
    result["repository"] = json!(repository.canonical_path());
    cmd_mcp::emit_cli_output(&cmd_mcp::serialize_cli_structured(&result))
}
