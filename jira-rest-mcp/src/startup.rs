//! Immutable native companion startup configuration and command lifecycle.

use super::{Action, Daemon, GetRequest, Native, client, jira_client};
use cmd_mcp::{
    COMMAND_TIMEOUT, serialize_cli_structured as serialize_structured, serve_http_with_shutdown,
};
use rmcp::{
    ServiceExt,
    transport::{IntoTransport, stdio},
};
use std::{sync::Arc, time::Duration};

pub(crate) const PROTECTED_FLAGS: &[&str] = &[
    "--bind",
    "--jira-site",
    "--write",
    "--jira-ca-cert",
    "--download-root",
    "--timeout-seconds",
    "--jql-poll-seconds",
    "--openapi-url",
    "--openapi-snapshot",
    "--tool-mode",
];

pub(crate) fn companion_args(
    timeout_seconds: u64,
    write: bool,
    jira_site: Option<&str>,
    jira_ca_cert: Option<&str>,
    download_root: Option<&str>,
) -> Vec<String> {
    let mut args = vec![
        "--timeout-seconds".into(),
        timeout_seconds.to_string(),
        "--openapi-snapshot".into(),
        "startup-snapshot-placeholder".into(),
    ];
    if write {
        args.push("--write".into());
    }
    for (flag, value) in [
        ("--jira-site", jira_site),
        ("--jira-ca-cert", jira_ca_cert),
        ("--download-root", download_root),
    ] {
        if let Some(value) = value {
            args.extend([flag.into(), value.to_owned()]);
        }
    }
    args
}

pub(super) async fn run_native(native: Native) -> anyhow::Result<()> {
    let server = client(&native.config)?;
    let has_source =
        native.config.openapi_url.is_some() || native.config.openapi_snapshot.is_some();
    match &native.command {
        Action::Catalog(_)
        | Action::Get(super::GetArgs {
            attachment_id: None,
            ..
        }) => {
            let document = super::openapi::load_for_cli(
                native.config.openapi_url.as_deref(),
                native.config.openapi_snapshot.as_deref(),
                Duration::from_secs(native.config.timeout_seconds),
            )
            .await?;
            super::catalog::initialize(&document)?;
        }
        Action::CheckConfig if has_source => {
            let document = super::openapi::load_for_cli(
                native.config.openapi_url.as_deref(),
                native.config.openapi_snapshot.as_deref(),
                Duration::from_secs(native.config.timeout_seconds),
            )
            .await?;
            super::catalog::validate_document(&document)?;
        }
        Action::Get(_) | Action::AssignSelf(_) | Action::CheckConfig => {}
    }
    let text = match native.command {
        Action::Catalog(args) => {
            cmd_mcp::cancellable_cli(async {
                Ok::<_, anyhow::Error>(server.catalog(args.request()?).await)
            })
            .await??
        }
        Action::Get(args) => {
            cmd_mcp::cancellable_cli(async {
                let query = if args.query.is_empty() {
                    None
                } else {
                    Some(cmd_mcp::query_values(args.query)?)
                };
                Ok::<_, anyhow::Error>(
                    server
                        .get(GetRequest {
                            path: args.path,
                            query,
                            attachment_id: args.attachment_id,
                            save_as: args.save_as,
                        })
                        .await,
                )
            })
            .await??
        }
        Action::AssignSelf(args) => server.assign_self(&args.issue).await,
        Action::CheckConfig => serialize_structured(&serde_json::json!({"valid":true})),
    };
    cmd_mcp::emit_cli_output(&text)
}

async fn companion_wrappers(
    daemon: &Daemon,
    root: Option<Arc<super::download::Root>>,
) -> anyhow::Result<(
    cmd_mcp::CliWrapper,
    Option<cmd_mcp::CliWrapper>,
    cmd_mcp::RestToolRegistry,
)> {
    let mut cli = cmd_mcp::CliWrapper::new(
        "jira-cli",
        companion_args(
            daemon.config.timeout_seconds,
            daemon.config.write,
            daemon.config.jira_site.as_deref(),
            daemon.config.jira_ca_cert.as_deref(),
            daemon.config.download_root.as_deref(),
        ),
        PROTECTED_FLAGS.to_vec(),
        Duration::from_secs(daemon.config.timeout_seconds) + COMMAND_TIMEOUT,
        "jira-rest-mcp",
    )?
    .with_ca("--jira-ca-cert", daemon.config.jira_ca_cert.as_deref())?;
    if let Some(root) = root {
        let (file, path) = root.inheritance()?;
        cli = cli.with_directory(file, &path)?;
    }
    let document = if daemon.config.openapi_url.is_some() {
        Some(
            super::openapi::load_for_cli(
                daemon.config.openapi_url.as_deref(),
                None,
                Duration::from_secs(daemon.config.timeout_seconds),
            )
            .await?,
        )
    } else {
        None
    };
    let rest_tools = if let Some(document) = &document {
        super::catalog::validate_document(document)?;
        cli = cli.with_startup_file("--openapi-snapshot", document)?;
        super::semantic::rest_tools(document)?
    } else {
        cmd_mcp::RestToolRegistry::default()
    };
    if daemon.tool_mode == cmd_mcp::ToolMode::Codemode {
        cli = cli.with_json_output();
    }
    let (schema_cli, cli) = if document.is_some() {
        let schema_free_cli = cli.clone().without_startup_option("--openapi-snapshot")?;
        (Some(cli), schema_free_cli)
    } else {
        (None, cli.without_startup_option("--openapi-snapshot")?)
    };
    schema_cli
        .as_ref()
        .unwrap_or(&cli)
        .check_configuration()
        .await?;
    Ok((cli, schema_cli, rest_tools))
}

pub(super) async fn run_daemon(daemon: Daemon) -> anyhow::Result<()> {
    anyhow::ensure!(
        daemon.config.openapi_snapshot.is_none(),
        "--openapi-snapshot is reserved for the jira-cli companion"
    );
    if let Some(bind) = &daemon.bind {
        let address: std::net::SocketAddr = bind.parse()?;
        anyhow::ensure!(
            address.ip().is_loopback(),
            "jira-rest-mcp HTTP is loopback-only"
        );
    }
    let jira = jira_client(&daemon.config)?;
    let root = if jira.is_some() && (cfg!(unix) || daemon.config.download_root.is_some()) {
        Some(super::download::open_root(
            daemon.config.download_root.as_deref().unwrap_or("."),
        )?)
    } else {
        None
    };
    let (cli, schema_cli, rest_tools) = companion_wrappers(&daemon, root).await?;
    let watches = super::jql_watch::JqlWatchRegistry::new(
        jira,
        daemon.jql_poll_seconds,
        Duration::from_secs(daemon.config.timeout_seconds),
    );
    let server = super::Wrapper::new(
        cli,
        schema_cli,
        rest_tools,
        watches.clone(),
        daemon.tool_mode,
        daemon.config.write,
    );
    let serve_result = if let Some(bind) = daemon.bind {
        let shutdown_watches = watches.clone();
        serve_http_with_shutdown(
            &bind,
            "jira-rest-mcp",
            move || Ok(server.clone()),
            async move {
                let _ = tokio::signal::ctrl_c().await;
                shutdown_watches.begin_shutdown();
            },
        )
        .await
    } else {
        async {
            server
                .serve(super::transport::shutdown_on_exit(
                    stdio().into_transport(),
                    watches.clone(),
                ))
                .await?
                .waiting()
                .await?;
            Ok::<(), anyhow::Error>(())
        }
        .await
    };
    watches.shutdown().await;
    serve_result?;
    Ok(())
}
