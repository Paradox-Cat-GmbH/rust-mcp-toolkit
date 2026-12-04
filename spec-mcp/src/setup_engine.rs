//! Setup owns only the concise repository routing marker.
use super::spec_engine::RepositoryIo;
use crate::{spec_engine, validation_contract};
use serde_json::{Value, json};

pub(crate) fn invalid_setup_request(path: &str, error: String) -> Value {
    json!(spec_engine::invalid_list_request(path, error))
}

pub(crate) fn setup(io: &RepositoryIo) -> Value {
    let mut content = match io.read_optional_text("AGENTS.md") {
        Ok(Some(content)) => content,
        Ok(None) => String::new(),
        Err(error) => {
            return invalid_setup_request("AGENTS.md", format!("read AGENTS.md: {error}"));
        }
    };
    let changed = !validation_contract::has_activation_marker(&content);
    if changed {
        // Put the routing paragraph first, so an unclosed fence in existing text cannot hide it.
        content = format!("{}\n\n{content}", validation_contract::ACTIVATION_MARKER);
        if let Err(error) = io.write_atomically("AGENTS.md", content.as_bytes()) {
            return invalid_setup_request("AGENTS.md", format!("write activation marker: {error}"));
        }
    }
    json!({
        "path": "AGENTS.md", "changed": changed,
        "activation_marker": validation_contract::ACTIVATION_MARKER,
        "instruction": "The marker activates the spec-mcp workflow for repository-changing work. Use spec-cli directly or spec_command with literal args; begin with --help. Use help --section spec-auth for authority and authoring, list commands for inventory, help --section task-auth only when authoring optional persistent roadmap state, next-task for autonomous selection, help --section reconcile for the audit procedure and validate as the structural gate. Follow help next_offset until null for complete authority values. Setup installs no skills and writes no specification or roadmap sources."
    })
}
