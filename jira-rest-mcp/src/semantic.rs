use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

const STRIP_PREFIXES: &[&str] = &["/rest/api/2/", "/rest/api/3/", "/rest/"];

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct DownloadRequest {
    /// Positive numeric Jira attachment ID.
    pub(super) attachment_id: String,
    /// New ASCII basename under the pinned download root.
    pub(super) save_as: String,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct SemanticAssignRequest {
    /// Jira issue key or positive numeric issue ID.
    pub(super) issue: String,
}

fn usable_operation_id(operation_id: &str) -> bool {
    let trimmed = operation_id.trim();
    if trimmed.is_empty()
        || matches!(
            trimmed.to_ascii_lowercase().as_str(),
            "get" | "list" | "read"
        )
    {
        return false;
    }
    !trimmed.rsplit_once('_').is_some_and(|(head, tail)| {
        !head.is_empty() && !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit())
    })
}

fn is_reserved_name(name: &str) -> bool {
    matches!(
        name,
        "jira_command"
            | "jira_catalog"
            | "jira_get"
            | "jira_jql_watch"
            | "jira_download_attachment"
            | "jira_assign_self"
    )
}

fn preview_tool_name(path: &str, operation_id: Option<&str>) -> String {
    let spec = cmd_mcp::RestEndpointToolSpec {
        path_template: path.to_owned(),
        operation_id: operation_id.map(str::to_owned),
        description: String::new(),
        path_params: Vec::new(),
        query_params: Vec::new(),
        strip_prefixes: STRIP_PREFIXES,
    };
    cmd_mcp::RestToolRegistry::build("jira", vec![spec]).list_tools()[0]
        .name
        .to_string()
}

fn make_param(parameter: &Value) -> cmd_mcp::RestEndpointParam {
    cmd_mcp::RestEndpointParam {
        name: parameter["name"].as_str().unwrap_or_default().to_owned(),
        description: parameter["description"]
            .as_str()
            .map(|s| s.chars().take(512).collect()),
        required: parameter["required"].as_bool().unwrap_or(false),
        schema: parameter["schema"].as_object().cloned(),
    }
}

pub(crate) fn rest_tools(bytes: &[u8]) -> anyhow::Result<cmd_mcp::RestToolRegistry> {
    let catalog = crate::catalog::Catalog::from_bytes(bytes).map_err(anyhow::Error::msg)?;
    let mut normalized_op_counts: BTreeMap<String, usize> = BTreeMap::new();
    for entry in &catalog.entries {
        if !crate::policy::safe_template(&entry.path)
            || !crate::policy::endpoint_status(&entry.path).0
        {
            continue;
        }
        if let Some(op_id) = catalog.document["paths"][&entry.source_path]["get"]["operationId"]
            .as_str()
            .filter(|id| usable_operation_id(id))
        {
            let name = preview_tool_name(&entry.path, Some(op_id));
            *normalized_op_counts.entry(name).or_default() += 1;
        }
    }
    let mut clean_specs = Vec::new();
    let mut fallback_specs = Vec::new();
    let mut reserved_clean = BTreeSet::new();
    for entry in &catalog.entries {
        if !crate::policy::safe_template(&entry.path)
            || !crate::policy::endpoint_status(&entry.path).0
        {
            continue;
        }
        let item = &catalog.document["paths"][&entry.source_path];
        let operation = &item["get"];
        let parameters = crate::catalog::merged_parameters(&catalog.document, item, operation)
            .map_err(anyhow::Error::msg)?;
        let mut path_params = Vec::new();
        for name in cmd_mcp::extract_path_params(&entry.path) {
            path_params.push(
                parameters
                    .iter()
                    .find(|p| p["in"] == "path" && p["name"] == name)
                    .map(|p| make_param(p))
                    .unwrap_or(cmd_mcp::RestEndpointParam {
                        name,
                        description: None,
                        required: true,
                        schema: None,
                    }),
            );
        }
        let query_params = parameters
            .iter()
            .filter(|p| p["in"] == "query")
            .map(|p| make_param(p))
            .collect();
        let description = operation["summary"]
            .as_str()
            .or_else(|| operation["description"].as_str())
            .unwrap_or("Read a Jira REST endpoint")
            .chars()
            .take(512)
            .collect();
        let clean_op = operation["operationId"]
            .as_str()
            .filter(|id| usable_operation_id(id))
            .and_then(|id| {
                let name = preview_tool_name(&entry.path, Some(id));
                (normalized_op_counts.get(&name).copied().unwrap_or(0) == 1
                    && !is_reserved_name(&name))
                .then(|| (id.to_owned(), name))
            });
        let (operation_id, is_clean) = match clean_op {
            Some((id, name)) => {
                reserved_clean.insert(name);
                (Some(id), true)
            }
            None => (None, false),
        };
        let spec = cmd_mcp::RestEndpointToolSpec {
            path_template: entry.path.clone(),
            operation_id,
            description,
            path_params,
            query_params,
            strip_prefixes: STRIP_PREFIXES,
        };
        if is_clean {
            clean_specs.push(spec);
        } else {
            fallback_specs.push(spec);
        }
    }
    for spec in &mut fallback_specs {
        let name = preview_tool_name(&spec.path_template, spec.operation_id.as_deref());
        if is_reserved_name(&name) || reserved_clean.contains(&name) {
            spec.operation_id = Some(format!("read_{name}"));
        }
    }
    clean_specs.extend(fallback_specs);
    Ok(cmd_mcp::RestToolRegistry::build("jira", clean_specs))
}
