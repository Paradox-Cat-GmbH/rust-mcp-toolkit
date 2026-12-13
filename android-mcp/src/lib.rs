use clap::Parser;
use cmd_mcp::{COMMAND_TIMEOUT, CliWrapper, parse_timeout_seconds, serve_http};
use rmcp::{ServiceExt, handler::server::wrapper::Parameters, tool, transport::stdio};
use std::{
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

const TOOLS: [&str; 6] = [
    "adb",
    "record_android_trace",
    "java_heap_dump",
    "heap_profile",
    "cpu_profile",
    "trace_processor",
];

const HELP: &str = "Usage: android-cli <entrypoint> [args...]\n\nEntry points:\n  adb\n  record_android_trace\n  java_heap_dump\n  heap_profile\n  cpu_profile\n  trace_processor\n  performance-setup\n";
const TIMEOUT_ENV: &str = "RUST_MCP_ANDROID_TIMEOUT_SECONDS";

#[derive(Parser)]
#[command(about = "MCP adapter for android-cli")]
struct Daemon {
    /// Tool presentation: direct human-readable text or codemode JSON.
    #[arg(long = "tool-mode", value_enum, default_value_t = cmd_mcp::ToolMode::Direct)]
    tool_mode: cmd_mcp::ToolMode,
    #[arg(long, value_name = "HOST:PORT", default_missing_value = "127.0.0.1:8080", num_args = 0..=1)]
    bind: Option<String>,
    #[arg(long, default_value_t = COMMAND_TIMEOUT.as_secs(), value_parser = parse_timeout_seconds)]
    timeout_seconds: u64,
}

#[derive(Clone)]
struct Server {
    cli: CliWrapper,
    tool_mode: cmd_mcp::ToolMode,
}

#[rmcp::tool_router(server_handler)]
impl Server {
    #[tool(
        description = "Run android-cli with literal args. Start with args=['--help']; entrypoint --help is native. ADB is unrestricted, including device shell and device changes; profiling helpers run with host privileges. Trust both the caller and installed tools."
    )]
    async fn android_command(
        &self,
        Parameters(request): Parameters<cmd_mcp::CliCommandRequest>,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> String {
        self.cli
            .run_cancellable_for_mode(
                self.tool_mode,
                &request.args,
                cmd_mcp::progress_reporter(ctx.peer.clone(), ctx.meta.get_progress_token()),
                ctx.ct.clone(),
            )
            .await
    }
}

pub async fn serve() -> anyhow::Result<()> {
    let daemon = Daemon::parse();
    if let Some(bind) = &daemon.bind {
        let address: std::net::SocketAddr = bind.parse()?;
        anyhow::ensure!(
            address.ip().is_loopback(),
            "android-mcp HTTP is loopback-only"
        );
    }
    let cli = CliWrapper::new(
        "android-cli",
        vec![],
        vec!["--tool-mode"],
        Duration::from_secs(daemon.timeout_seconds),
        "android-mcp",
    )?
    .with_environment(TIMEOUT_ENV, &daemon.timeout_seconds.to_string());
    let server = Server {
        cli,
        tool_mode: daemon.tool_mode,
    };
    if let Some(bind) = daemon.bind {
        serve_http(&bind, "android-mcp", move || Ok(server.clone())).await?;
    } else {
        server.serve(stdio()).await?.waiting().await?;
    }
    Ok(())
}

fn executable(path: &Path) -> bool {
    let Ok(metadata) = path.metadata() else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn find_names_on_path(names: &[&str], eligible: fn(&Path) -> bool) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| {
            if dir.as_os_str().is_empty() {
                PathBuf::from(".")
            } else {
                dir
            }
        })
        .flat_map(|dir| names.iter().map(move |name| dir.join(name)))
        .filter_map(|path| path.canonicalize().ok())
        .find(|path| eligible(path))
}

#[cfg(not(windows))]
fn find_on_path(name: &str) -> Option<PathBuf> {
    let filename = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    find_names_on_path(&[&filename], executable)
}

#[cfg(windows)]
fn find_on_path(name: &str) -> Option<PathBuf> {
    match name {
        "adb" => find_names_on_path(&["adb.exe"], executable),
        "python3" => find_names_on_path(&["python3.exe"], executable)
            .or_else(|| find_names_on_path(&["python.exe"], executable)),
        _ => {
            let python_file = format!("{name}.py");
            find_names_on_path(&[name, &python_file], |path| {
                path.is_file() && std::fs::File::open(path).is_ok()
            })
        }
    }
}

#[expect(
    clippy::print_stdout,
    reason = "Native CLI writes setup guidance to stdout"
)]
fn performance_setup() -> i32 {
    let mut missing = false;
    for name in TOOLS.into_iter().chain(["python3"]) {
        if let Some(path) = find_on_path(name) {
            println!("{name}: {}", path.display());
        } else {
            println!("{name}: missing from PATH");
            missing = true;
        }
    }
    println!(
        "\nInstall Android SDK Platform Tools (adb), Python 3 and the four upstream capture scripts on PATH. Set SKILL_ROOT to the absolute directory containing the Android profiler SKILL.md, and put $SKILL_ROOT/references/perfetto/bin on PATH for its trace_processor wrapper."
    );
    #[cfg(windows)]
    println!(
        "On Windows, install Python 3 as python3.exe or python.exe on PATH. Helpers are Python scripts found by their extensionless names or .py names and run with that interpreter; adb.exe runs directly."
    );
    println!(
        "This check is offline and does not run the tools or inspect a device. Upstream helpers may download prebuilt artifacts on first use; this setup command does not download anything."
    );
    println!(
        "Enable USB debugging and authorize the host on the device before use; device connectivity and authorization have not been checked."
    );
    println!(
        "Android profiler skill and setup: https://github.com/android/skills/blob/main/profilers/android-profiler/SKILL.md"
    );
    println!(
        "Environment setup: https://github.com/android/skills/blob/main/profilers/android-profiler/references/env_setup.md\nRecording workflow: https://github.com/android/skills/blob/main/profilers/android-profiler/workflows/perfetto-trace-recording/perfetto-trace-recording.md\nPerfetto setup: https://github.com/android/skills/blob/main/profilers/android-profiler/references/perfetto/setup.md"
    );
    println!(
        "Android skills: https://github.com/android/skills\nAndroid SDK Platform Tools: https://developer.android.com/tools/releases/platform-tools"
    );
    i32::from(missing)
}

fn exit_code(status: std::process::ExitStatus) -> i32 {
    if let Some(code) = status.code() {
        return code;
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        128 + status.signal().unwrap_or(1)
    }
    #[cfg(not(unix))]
    {
        1
    }
}

async fn execute(name: &str, args: &[OsString]) -> i32 {
    let timeout = match std::env::var(TIMEOUT_ENV) {
        Ok(value) => match parse_timeout_seconds(&value) {
            Ok(seconds) => Duration::from_secs(seconds),
            Err(error) => {
                eprintln!(
                    "Invalid {TIMEOUT_ENV}: {error}; unset it or set a valid timeout in seconds."
                );
                return 1;
            }
        },
        Err(std::env::VarError::NotPresent) => COMMAND_TIMEOUT,
        Err(std::env::VarError::NotUnicode(_)) => {
            eprintln!(
                "Invalid {TIMEOUT_ENV}: expected a numeric timeout in seconds; unset it or set a valid value."
            );
            return 1;
        }
    };
    let Some(path) = find_on_path(name) else {
        eprintln!(
            "{name} is missing or not executable on PATH; run android-cli performance-setup for installation guidance."
        );
        return 1;
    };
    #[cfg(not(windows))]
    let mut command = tokio::process::Command::new(path);
    #[cfg(windows)]
    let mut command = if name == "adb" {
        tokio::process::Command::new(path)
    } else {
        let Some(python) = find_on_path("python3") else {
            eprintln!(
                "Python 3 (python3.exe or python.exe) is missing on PATH; run android-cli performance-setup for installation guidance."
            );
            return 1;
        };
        let mut command = tokio::process::Command::new(python);
        command.arg(path);
        command
    };
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .kill_on_drop(true);
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            eprintln!(
                "Could not run {name}: {error}; check dependencies with android-cli performance-setup."
            );
            return 1;
        }
    };
    // Keep ownership outside the cancellable wait so interruption can kill and
    // reap the direct child instead of only dropping its wait future.
    let result = tokio::time::timeout(timeout, cmd_mcp::cancellable_cli(child.wait())).await;
    match result {
        Ok(Ok(Ok(status))) => {
            if !status.success() {
                eprintln!(
                    "\n{name} failed; if dependencies need attention, run android-cli performance-setup."
                );
            }
            exit_code(status)
        }
        Ok(Ok(Err(error))) => {
            eprintln!(
                "Could not wait for {name}: {error}; check dependencies with android-cli performance-setup."
            );
            stop_child(&mut child).await;
            1
        }
        Ok(Err(error)) => {
            eprintln!(
                "{error}; stopping {name}. Output may be incomplete. Device activity and descendant processes may continue."
            );
            stop_child(&mut child).await;
            1
        }
        Err(_) => {
            eprintln!(
                "{name} timed out after {} seconds; stopping the direct helper. Output may be incomplete. Device activity and descendant processes may continue. If dependencies need attention, run android-cli performance-setup.",
                timeout.as_secs()
            );
            stop_child(&mut child).await;
            124
        }
    }
}

async fn stop_child(child: &mut tokio::process::Child) {
    match tokio::time::timeout(Duration::from_secs(3), child.kill()).await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => eprintln!("Direct helper cleanup failed: {error}"),
        Err(_) => eprintln!("Direct helper cleanup did not complete within 3 seconds"),
    }
}

#[expect(clippy::print_stdout, reason = "Native CLI writes help to stdout")]
pub async fn native() -> i32 {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let Some(entry) = args.first() else {
        eprint!("{HELP}");
        return 2;
    };
    if entry == OsStr::new("--help") || entry == OsStr::new("-h") {
        print!("{HELP}");
        return 0;
    }
    if entry == OsStr::new("performance-setup") {
        if args.len() == 1 {
            return performance_setup();
        }
        if args.len() == 2 && (args[1] == "--help" || args[1] == "-h") {
            println!(
                "Usage: android-cli performance-setup\n\nCheck local dependencies and show offline setup guidance."
            );
            return 0;
        }
        eprintln!("performance-setup takes no arguments; use performance-setup --help");
        return 2;
    }
    if let Some(name) = TOOLS.iter().find(|name| entry == OsStr::new(name)) {
        return execute(name, &args[1..]).await;
    }
    eprintln!("Unknown entry point {:?}; use --help", entry);
    2
}
