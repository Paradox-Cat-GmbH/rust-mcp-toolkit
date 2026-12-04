mod authority;
mod setup_engine;
mod spec_engine;
mod validation_contract;

use clap::Parser;
use cmd_mcp::{COMMAND_TIMEOUT, resolve_effective_directory, run_cmd_bounded};
use git_support::{RepoIdentity, normalize_allowed_repos, parse_origin};
use serde_json::{Value, json};
use std::path::Path;

#[derive(Parser)]
#[command(
    name = "spec-cli",
    about = "Repository specifications. Start with --help, then help for focused authority. Validate repairs generated surfaces; setup writes only the activation marker.",
    disable_help_subcommand = true
)]
struct Cli {
    /// Startup authorization identities, checked against each selected repository origin.
    #[arg(long)]
    allow_repo: Vec<String>,
    /// Repository directory; invalid directories never fall back.
    #[arg(long, global = true)]
    cwd: Option<String>,
    #[command(subcommand)]
    command: Action,
}
#[derive(clap::Subcommand)]
enum Action {
    /// Succinct guide index or a selected bounded authority page; follow next_offset.
    Help {
        #[arg(long)]
        section: Option<String>,
        #[arg(long)]
        offset: Option<usize>,
        #[arg(long)]
        limit: Option<usize>,
    },
    /// Compact capabilities with covered/uncovered counts and coverage percent (never written to generated files).
    #[command(visible_alias = "list")]
    ListCapabilities,
    /// Exact capability's requirements, covered/uncovered counts and coverage percent.
    ListRequirements {
        #[arg(long)]
        capability_code: Option<String>,
    },
    /// Direct scenario evidence under an exact unambiguous requirement code.
    ListScenarios {
        #[arg(long)]
        requirement_code: Option<String>,
    },
    /// Ordered milestones from the optional roadmap.
    ListMilestones,
    /// Ordered tasks under an exact milestone ID.
    ListTasks {
        #[arg(long)]
        milestone_id: Option<String>,
    },
    /// First unfinished repository-defined task; no reservation or mutation.
    NextTask,
    /// Validate sources/evidence; repair generated surfaces. Returns totals with coverage, not the detailed hierarchy.
    Validate,
    /// Idempotently ensure only the exact AGENTS activation marker.
    Setup,
    /// Check startup authorization syntax without repository access or writes.
    CheckConfig,
}

fn value(response: impl serde::Serialize) -> Value {
    serde_json::to_value(response).expect("Specification response is serializable")
}

fn help(section: Option<&str>, offset: Option<usize>, limit: Option<usize>) -> Value {
    let error = |message: &str| json!({"issues":[{"path":"request","line":null,"rule":"help.query","message":message,"fix":"Use help without selectors for sections; select an exact section and offset/limit (1..2000 characters)."}]});
    let Some(section) = section else {
        if offset.is_some() || limit.is_some() {
            return error("Paging requires a section");
        }
        return json!({"version":"1","sections":["spec-auth","task-auth","reconcile"],"instructions":"Use help --section SECTION to read spec-auth before repository-changing work, task-auth for optional roadmap authoring, and reconcile for the ordered audit procedure. These are help sections, not standalone commands. Agents author semantic sources directly; setup writes only activation and validate repairs only generated surfaces. Independent review, production-boundary tests and successful validation remain separate gates. Use --help and <command> --help for commands; follow selected help next_offset until null."});
    };
    let guide = match section {
        "spec-auth" => authority::spec_auth(),
        "task-auth" => authority::task_auth(),
        "reconcile" => authority::reconcile(),
        _ => return error("Unknown help section"),
    };
    let text = cmd_mcp::serialize_structured(&guide);
    let total = text.chars().count();
    let offset = offset.unwrap_or(0);
    let limit = limit.unwrap_or(2000);
    if offset >= total || !(1..=2000).contains(&limit) {
        return error("Invalid help page range");
    }
    let instructions: String = text.chars().skip(offset).take(limit).collect();
    let end = offset + instructions.chars().count();
    json!({"version":"1","section":section,"instructions":instructions,"offset":offset,"total_chars":total,"next_offset":(end < total).then_some(end)})
}

async fn root(
    cwd: Option<&str>,
    allowed: &[RepoIdentity],
) -> Result<spec_engine::RepositoryIo, String> {
    let root = resolve_effective_directory(cwd)?;
    if !allowed.is_empty() {
        authorize(&root, allowed).await?;
    }
    spec_engine::RepositoryIo::open(&root).map_err(|error| {
        format!(
            "Invalid cwd {}: cannot open repository directory: {error}",
            root.display()
        )
    })
}

fn git_authorization_command() -> tokio::process::Command {
    let mut command = tokio::process::Command::new("git");
    // Keep PATH, HOME, and other authentication environment; remove Git's
    // repository/config override namespace regardless of its casing.
    for (name, _) in std::env::vars_os() {
        if name
            .as_encoded_bytes()
            .get(..4)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"GIT_"))
        {
            command.env_remove(name);
        }
    }
    command
}

async fn authorize(root: &Path, allowed: &[RepoIdentity]) -> Result<(), String> {
    let mut command = git_authorization_command();
    command
        .current_dir(root)
        .args(["remote", "get-url", "origin"]);
    let output = run_cmd_bounded(
        &mut command,
        "git remote get-url origin",
        COMMAND_TIMEOUT,
        64 * 1024,
    )
    .await
    .map_err(|_| "failed to resolve the request repository origin".to_string())?;
    if !output.success {
        return Err("failed to resolve the request repository origin".into());
    }
    if output.stdout_overflow || output.stderr_overflow {
        return Err("request repository origin output exceeded the bounded protocol limit".into());
    }
    let origin = output.stdout.trim();
    let identity = parse_origin(origin)
        .ok_or_else(|| "request repository origin is not a valid Git identity".to_string())?;
    if allowed.iter().any(|allowed| allowed == &identity) {
        Ok(())
    } else {
        Err("request repository origin does not match any --allow-repo value".into())
    }
}

pub async fn run_cli() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let allowed = normalize_allowed_repos(cli.allow_repo).map_err(anyhow::Error::msg)?;
    let result = match cli.command {
        Action::Help {
            section,
            offset,
            limit,
        } => help(section.as_deref(), offset, limit),
        Action::CheckConfig => json!({"valid":true}),
        command => match root(cli.cwd.as_deref(), &allowed).await {
            Err(error) => match command {
                Action::Validate => value(spec_engine::invalid_request("cwd", error)),
                Action::Setup => value(setup_engine::invalid_setup_request("cwd", error)),
                _ => value(spec_engine::invalid_list_request("cwd", error)),
            },
            Ok(root) => match command {
                Action::ListCapabilities => value(spec_engine::list_capabilities(&root)),
                Action::ListRequirements { capability_code } => value(
                    spec_engine::list_requirements(&root, capability_code.as_deref().unwrap_or("")),
                ),
                Action::ListScenarios { requirement_code } => value(spec_engine::list_scenarios(
                    &root,
                    requirement_code.as_deref().unwrap_or(""),
                )),
                Action::ListMilestones => value(spec_engine::task_query(
                    &root,
                    spec_engine::TaskQuery::Milestones,
                )),
                Action::ListTasks { milestone_id } => value(spec_engine::task_query(
                    &root,
                    spec_engine::TaskQuery::Tasks(milestone_id.as_deref().unwrap_or("")),
                )),
                Action::NextTask => {
                    value(spec_engine::task_query(&root, spec_engine::TaskQuery::Next))
                }
                Action::Validate => value(spec_engine::validate(&root)),
                Action::Setup => value(setup_engine::setup(&root)),
                _ => unreachable!("Repository-independent actions handled above"),
            },
        },
    };
    cmd_mcp::emit_cli_output(&cmd_mcp::serialize_cli_structured(&result))
}
