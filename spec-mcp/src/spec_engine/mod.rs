const GENERATED_START: &str = "<!-- SPEC-MCP:GENERATED:START -->";
const GENERATED_END: &str = "<!-- SPEC-MCP:GENERATED:END -->";
const CAPABILITY_OVERVIEW_START: &str = "<!-- SPEC-MCP:CAPABILITY-OVERVIEW:START -->";
const CAPABILITY_OVERVIEW_END: &str = "<!-- SPEC-MCP:CAPABILITY-OVERVIEW:END -->";
const ROADMAP_PATH: &str = "specs/roadmap.md";
const ROADMAP_TABLE_START: &str = "<!-- SPEC-MCP:ROADMAP-TABLE:START -->";
const ROADMAP_TABLE_END: &str = "<!-- SPEC-MCP:ROADMAP-TABLE:END -->";
const LEGACY_ROADMAP_START: &str = "<!-- SPEC-MCP:ROADMAP:START -->";
const LEGACY_ROADMAP_END: &str = "<!-- SPEC-MCP:ROADMAP:END -->";
const CAPABILITY_OVERVIEW_HEADING: &str = "## Capability overview";
const ROADMAP_TITLE: &str = "# Roadmap";
const DASHBOARD_HEADING: &str = "## Capability dashboard";
const LEGACY_ROADMAP_HEADING: &str = "## Roadmap";
const OVERVIEW_TITLE: &str = "# System Specifications";
const OVERVIEW_DESCRIPTION: &str =
    "The authoritative specification of every capability is linked from the dashboard below.";
const LEGACY_RELATED_START: &str = "<!-- SPEC-MCP:RELATED:START -->";
const LEGACY_RELATED_END: &str = "<!-- SPEC-MCP:RELATED:END -->";
const LEGACY_RELATED_HEADING: &str = "## Related specifications";

mod diagnostics;
mod evidence;
mod io;
mod model;
mod queries;
mod rendering;
mod repository;
mod roadmap;
mod spec_parser;

pub(crate) use diagnostics::{invalid_list_request, invalid_request};
pub(crate) use io::RepositoryIo;
pub(crate) use queries::{
    TaskQuery, list_capabilities, list_requirements, list_scenarios, task_query,
};
pub(crate) use repository::validate;
