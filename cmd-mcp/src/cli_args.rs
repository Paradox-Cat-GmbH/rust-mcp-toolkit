/// The same progressive endpoint catalog interface for all four REST CLIs.
#[derive(Debug, clap::Args, serde::Serialize)]
pub struct CatalogArgs {
    /// Case-insensitive substring over endpoint summaries.
    #[arg(long)]
    pub search: Option<String>,
    /// Exact category from the overview.
    #[arg(long)]
    pub category: Option<String>,
    /// Exact endpoint template; exclusive with search/category/paging.
    #[arg(long)]
    pub path: Option<String>,
    /// Zero-based summary offset.
    #[arg(long)]
    pub offset: Option<usize>,
    /// Summary page size; the catalog enforces its documented maximum.
    #[arg(long)]
    pub limit: Option<usize>,
}

impl CatalogArgs {
    pub fn request<T: serde::de::DeserializeOwned>(self) -> anyhow::Result<T> {
        Ok(serde_json::from_value(serde_json::to_value(self)?)?)
    }
}

/// Preserve raw values (including equals signs); HTTP clients encode them once.
pub fn query_values(
    values: Vec<String>,
) -> anyhow::Result<std::collections::BTreeMap<String, String>> {
    let mut result = std::collections::BTreeMap::new();
    for value in values {
        let (key, value) = value
            .split_once('=')
            .ok_or_else(|| anyhow::anyhow!("Use KEY=VALUE for query/path parameters"))?;
        anyhow::ensure!(
            !key.is_empty() && !result.contains_key(key),
            "Query/path parameter keys must be nonempty and unique"
        );
        result.insert(key.to_owned(), value.to_owned());
    }
    Ok(result)
}

/// Extend the existing endpoint metadata with literal CLI examples. The domain
/// path/query examples remain intact; no command strings or shell quoting.
pub fn add_cli_examples(value: &mut serde_json::Value, executable: &str, tool: &str) {
    fn args(input: &serde_json::Value) -> Vec<String> {
        let mut args = vec!["get".into()];
        for name in ["path", "attachment_id", "save_as"] {
            if let Some(value) = input[name].as_str() {
                args.extend([format!("--{}", name.replace('_', "-")), value.to_owned()]);
            }
        }
        for (name, flag) in [
            ("query", "--query"),
            ("path_parameters", "--path-parameter"),
        ] {
            if let Some(values) = input[name].as_object() {
                for (key, value) in values {
                    if let Some(value) = value.as_str() {
                        args.extend([flag.into(), format!("{key}={value}")]);
                    }
                }
            }
        }
        args
    }
    let mut usage = if crate::output::cli_json_output() {
        let prefix = tool.strip_suffix("_command").unwrap_or(tool);
        let mut tools = serde_json::json!({
            "catalog": format!("{prefix}_catalog"),
            "get": format!("{prefix}_get"),
        });
        if value.get("attachment_example").is_some() {
            tools["download_attachment"] =
                serde_json::json!(format!("{prefix}_download_attachment"));
        }
        serde_json::json!({
            "executable": executable,
            "codemode_tools": tools,
            "help_args": ["--help"],
            "catalog_args": ["catalog"],
        })
    } else {
        serde_json::json!({"executable":executable,"tool":tool,"help_args":["--help"],"catalog_args":["catalog"]})
    };
    for (key, target) in [
        ("get_example", "get_args"),
        ("attachment_example", "attachment_args"),
    ] {
        if let Some(input) = value.get(key) {
            usage[target] = serde_json::json!(args(input));
        }
    }
    if let Some(input) = value.get("example") {
        usage["get_args"] = serde_json::json!(args(input));
    }
    if let Some(input) = value["endpoint"].get("example").cloned() {
        value["endpoint"]["cli_args"] = serde_json::json!(args(&input));
    }
    value["cli"] = usage;
}
