#![cfg(unix)]
//! Production stdio tests with a deterministic installed-CLI substitute and
//! conditional real-Blender workflow verification.

use serde_json::{Value, json};
use std::{
    ffi::OsStr,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    time::Duration,
};
use tempfile::TempDir;
use test_support::{mcp, process};
use tokio::process::Command;

const TIMEOUT: Duration = Duration::from_secs(30);

async fn start_blender(path: &OsStr, cwd: &Path, args: &[&str]) -> mcp::Client {
    let mut command = Command::new(env!("CARGO_BIN_EXE_blender-mcp"));
    command.args(args).env("PATH", path).current_dir(cwd);
    mcp::spawn_stdio(command).await.unwrap()
}

async fn call_blender(client: &mcp::Client, arguments: Value) -> String {
    let result = mcp::call_tool(client, "blender_command", arguments, TIMEOUT).await;
    assert_ne!(result.is_error, Some(true), "{result:?}");
    result.content[0].as_text().unwrap().text.clone()
}

fn installed_blender_available() -> bool {
    match std::process::Command::new("blender")
        .arg("--version")
        .output()
    {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => panic!("failed to probe installed Blender: {error}"),
        Ok(output) => {
            assert!(
                output.status.success(),
                "Blender version probe failed: {output:?}"
            );
            true
        }
    }
}

fn write_sentinel_blender(bin: &Path, sentinel: &Path) {
    process::write_executable_script(
        &bin.join("blender"),
        format!(
            "#!/bin/sh\n: > '{}'\nprintf 'should not run\\n'\n",
            sentinel.display()
        ),
    );
}

async fn assert_rejected_direct(
    client: &mcp::Client,
    arguments: Value,
    sentinel: &Path,
    expected_needle: &str,
) {
    let result = call_blender(client, arguments.clone()).await;
    assert!(
        result.starts_with("error: ") && result.contains(expected_needle),
        "expected error containing {expected_needle:?} for {arguments}, got: {result}"
    );
    assert!(
        !sentinel.exists(),
        "blender was unexpectedly spawned for {arguments}"
    );
}

// Requirement: (CMD-017) | specs/cmd/spec.md#requirement-cmd-017-dual-mode-mcp-tool-exposure
// Every workspace MCP server supports startup direct and codemode tool exposure without duplicating execution or weakening authorization.
// Scenario: (CMD-017-a) | specs/cmd/spec.md#scenario-startup-tool-mode-selection-and-validation
// Startup accepts direct or codemode, defaults to direct, documents both in help, and rejects unsupported values.
// Scenario: (CMD-017-b) | specs/cmd/spec.md#scenario-native-tool-wrappers-preserve-command-interfaces-and-emit-json-in-codemode
// External native-tool wrappers keep their existing command tool interface and emit bounded JSON results in codemode.
// Proves: Blender startup modes retain the tool interface, omit any trusted-project flag, and present results appropriately.
// Flow: launch each mode with a fixture, inspect tools and compare successful and rejected calls.
#[tokio::test]
async fn tool_mode_startup_and_result_presentation() {
    let binary = env!("CARGO_BIN_EXE_blender-mcp");
    let help = String::from_utf8(
        std::process::Command::new(binary)
            .arg("--help")
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    for text in ["--tool-mode", "direct", "codemode"] {
        assert!(help.contains(text), "{help}");
    }
    assert!(
        !help.contains("allow-reviewed-project"),
        "unexpected trusted-project flag in --help: {help}"
    );
    let invalid = std::process::Command::new(binary)
        .args(["--tool-mode", "invalid"])
        .output()
        .unwrap();
    assert!(!invalid.status.success());
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("invalid"));

    let temp = TempDir::new().unwrap();
    process::write_executable_script(
        &temp.path().join("blender"),
        "#!/bin/sh\nprintf 'fixture stdout\\n'\nprintf 'fixture stderr\\n' >&2\n",
    );
    let path = process::prepend_path(temp.path(), std::env::var_os("PATH"));
    let run_mode = |mode: &'static str, flags: &'static [&'static str]| {
        let path = path.clone();
        let dir = temp.path().to_path_buf();
        async move {
            let mut client = start_blender(&path, &dir, flags).await;
            let tools = mcp::list_tools(&client).await;
            assert_eq!(tools.len(), 1);
            assert_eq!(tools[0].name.as_ref(), "blender_command");
            let listing = serde_json::to_value(&tools).unwrap();
            let success = call_blender(&client, json!({"args": []})).await;
            let error =
                call_blender(&client, json!({"args": [], "cwd": dir.join("missing")})).await;
            if mode == "codemode" {
                let success: cmd_mcp::CmdResult = serde_json::from_str(&success).unwrap();
                assert_eq!(success.exit_code, Some(0));
                assert_eq!(success.output.concat(), "fixture stdout\n");
                assert_eq!(success.stderr.concat(), "fixture stderr\n");
                let error: cmd_mcp::CmdResult = serde_json::from_str(&error).unwrap();
                assert!(error.error.unwrap().contains("Invalid cwd"));
            } else {
                assert_eq!(
                    success,
                    "exit_code: 0\n\nstdout:\nfixture stdout\n\n\nstderr:\nfixture stderr\n"
                );
                assert!(error.starts_with("error: Invalid cwd"));
            }
            client.close().await.unwrap();
            (listing, error)
        }
    };
    let (def, dir, code) = tokio::join!(
        run_mode("default", &[]),
        run_mode("direct", &["--tool-mode", "direct"]),
        run_mode("codemode", &["--tool-mode", "codemode"]),
    );
    assert_eq!(def.0, dir.0);
    assert_eq!(def.0, code.0);
    assert_eq!(def.1, dir.1);
}

// Requirement: (BLENDER-001) | specs/blender/spec.md#requirement-blender-001-blender-cli-execution
// Blender requests run the installed CLI with literal arguments and preserve results within the launch-root boundary.
// Scenario: (BLENDER-001-a) | specs/blender/spec.md#scenario-literal-cli-arguments
// All supplied arguments are passed unchanged without added flags or shell interpretation.
// Scenario: (BLENDER-001-b) | specs/blender/spec.md#scenario-request-working-directory
// Omitted cwd runs in the canonical launch directory, subdirectory cwd narrows it, and invalid or outside cwd fails.
// Scenario: (BLENDER-001-c) | specs/blender/spec.md#scenario-process-output-and-exit-status
// Successful and failing child output and exit status reach the caller.
// Scenario: (BLENDER-001-e) | specs/blender/spec.md#scenario-tool-discovery
// Tool discovery exposes blender_command with its argument schema.
// Requirement: (TRANS-001) | specs/transport/spec.md#requirement-trans-001-stdio-default-transport
// The server communicates using stdio by default.
// Scenario: (TRANS-001-a) | specs/transport/spec.md#scenario-a-server-started-without-bind-serves-over-stdio
// The production binary accepts MCP requests without a bind flag.
// Proves: the child receives the exact argument vector and launch-confined cwd and returns both streams and status.
// Flow: install a fake blender on PATH, start the server in project_root, verify discovery, narrowing, outside-cwd refusal, and output forwarding.
#[tokio::test]
async fn literal_arguments_cwd_and_results_over_stdio() {
    let temp = TempDir::new().unwrap();
    let bin = temp.path().join("bin");
    let project = temp.path().join("project");
    let work = project.join("work");
    let outside = temp.path().join("outside");
    std::fs::create_dir_all(&work).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    symlink(&outside, project.join("escape_cwd")).unwrap();
    let executable = bin.join("blender");
    process::write_executable_script(
        &executable,
        "#!/bin/sh\nprintf 'cwd=%s\\n' \"$PWD\"\nprintf 'argc=%s\\n' \"$#\"\nfor arg in \"$@\"; do printf 'arg=<%s>\\n' \"$arg\"; done\nprintf 'fixture stderr\\n' >&2\ncase \"$1\" in fail) exit 23;; esac\n",
    );
    let path = process::prepend_path(&bin, std::env::var_os("PATH"));
    let mut client = start_blender(&path, &project, &[]).await;
    let listed = mcp::list_tools(&client).await;
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].name.as_ref(), "blender_command");
    let schema = &listed[0].input_schema;
    assert_eq!(schema["properties"]["args"]["type"], "array");
    assert_eq!(schema["properties"]["args"]["items"]["type"], "string");
    assert!(
        schema["required"]
            .as_array()
            .unwrap()
            .contains(&json!("args"))
    );
    assert!(schema["properties"].get("cwd").is_some());

    let sentinel = project.join("injected");
    let injection = format!("$(touch {})", sentinel.display());
    let result = call_blender(
        &client,
        json!({"args":["--background", "", "space here", injection, "--python-expr", "print('hello')"]}),
    )
    .await;
    for needle in [
        "exit_code: 0".to_owned(),
        format!("cwd={}", project.canonicalize().unwrap().display()),
        "argc=6\narg=<--background>\narg=<>\narg=<space here>".to_owned(),
        format!("arg=<{injection}>"),
        "arg=<--python-expr>\narg=<print('hello')>".to_owned(),
        "stderr:\nfixture stderr".to_owned(),
    ] {
        assert!(result.contains(&needle), "missing {needle:?} in {result}");
    }
    assert!(!sentinel.exists());

    let result = call_blender(&client, json!({"args":["fail"],"cwd":work})).await;
    assert!(
        result.contains("exit_code: 23")
            && result.contains("argc=1\narg=<fail>")
            && result.contains("stderr:\nfixture stderr")
            && result.contains(&format!("cwd={}", work.canonicalize().unwrap().display())),
        "{result}"
    );
    let rel_result = call_blender(&client, json!({"args":["ok"],"cwd":"work"})).await;
    assert!(
        rel_result.contains("exit_code: 0")
            && rel_result.contains(&format!("cwd={}", work.canonicalize().unwrap().display())),
        "{rel_result}"
    );

    for invalid in [
        project.join("missing"),
        executable,
        outside,
        temp.path().to_path_buf(),
        project.join("escape_cwd"),
    ] {
        let result = call_blender(&client, json!({"args":[],"cwd":invalid})).await;
        assert!(result.contains("Invalid cwd"), "{result}");
    }
    client.close().await.unwrap();
}

fn write_real_blender_workflow_fixtures(project: &Path) {
    for sub in ["study_pkg", "renders", "published"] {
        std::fs::create_dir_all(project.join(sub)).unwrap();
    }
    std::fs::write(project.join("study_pkg/__init__.py"), "").unwrap();
    std::fs::write(project.join("study_pkg/preset.py"), "ENERGY = 180.0\n").unwrap();
    std::fs::write(
        project.join("workflow.py"),
        r#"import bpy
import fcntl
import importlib
import numpy as np
import os
import pickle
import sys
import tempfile
from pathlib import Path

root = Path(__file__).resolve().parent
if str(root) not in sys.path:
    sys.path.insert(0, str(root))

argv = sys.argv[sys.argv.index('--') + 1:] if '--' in sys.argv else []
out_rel = argv[0] if argv else 'renders/study.blend'

# Dynamic project-local import + reload + globals dispatch + compile validation
mod_name = 'study_pkg.preset'
mod = importlib.import_module(mod_name)
mod = importlib.reload(mod)
compile('x = 1 + 2\n', '<check>', 'exec')

def build_energy():
    return mod.ENERGY

energy = globals()['build_energy']()

# NumPy array metadata access (including .ctypes.data)
arr = np.array([1.0, 2.0, 3.0], dtype=np.float32)
ptr = arr.ctypes.data
assert ptr > 0

# Local fork + private pipe + pickle worker
r_fd, w_fd = os.pipe()
pid = os.fork()
if pid == 0:
    os.close(r_fd)
    with os.fdopen(w_fd, 'wb') as out_pipe:
        pickle.dump(float(arr.sum()) + energy, out_pipe)
    os._exit(0)
os.close(w_fd)
with os.fdopen(r_fd, 'rb') as in_pipe:
    worker_val = pickle.load(in_pipe)
os.waitpid(pid, 0)

# Bare TemporaryDirectory() uses isolated per-invocation TMPDIR; flock + atomic os.link publish
bpy.ops.wm.read_factory_settings(use_empty=True)
light_data = bpy.data.lights.new('KeyLamp', type='AREA')
light_data.energy = worker_val
bpy.context.collection.objects.link(bpy.data.objects.new('KeyLamp', light_data))

with tempfile.TemporaryDirectory() as scratch:
    staged = Path(scratch) / 'staged.blend'
    bpy.ops.wm.save_as_mainfile(filepath=str(staged))
    local_stage = root / 'renders' / 'stage.tmp'
    local_stage.write_bytes(staged.read_bytes())
    final_path = root / out_rel
    with open(root / 'build.lock', 'a+', encoding='utf-8') as lock_f:
        fcntl.flock(lock_f, fcntl.LOCK_EX)
        try:
            os.link(str(local_stage), str(final_path))
        finally:
            if local_stage.exists():
                local_stage.unlink()
            fcntl.flock(lock_f, fcntl.LOCK_UN)

bpy.ops.wm.open_mainfile(filepath=str(root / out_rel))
reloaded = bpy.data.lights['KeyLamp'].energy
print(f'WORKFLOW_OK energy={reloaded:.1f}')
"#,
    )
    .unwrap();
}

// Requirement: (BLENDER-001) | specs/blender/spec.md#requirement-blender-001-blender-cli-execution
// Blender's headless Python interface supports real asset workflows without disruption.
// Scenario: (BLENDER-001-d) | specs/blender/spec.md#scenario-headless-python
// Real Blender runs dynamic local imports/reload, NumPy .ctypes, fork/pipe/pickle, bare TemporaryDirectory(), flock, atomic os.link, save/reload, and rejects outside outputs.
// Proves: real Blender executes rich asset workflows under one default policy with zero workflow disruption.
// Flow: when Blender is installed, run smoke, full workflow, outside-path rejection, and local recovery in one stdio session.
#[tokio::test]
async fn real_blender_headless_python_when_installed() {
    if !installed_blender_available() {
        return;
    }
    let temp = TempDir::new().unwrap();
    let project = temp.path().join("project");
    let outside_out = temp.path().join("outside.blend");
    write_real_blender_workflow_fixtures(&project);

    let mut client =
        start_blender(&std::env::var_os("PATH").unwrap_or_default(), &project, &[]).await;

    let smoke = call_blender(
        &client,
        json!({"args":["--background","--factory-startup","--python-expr","print('BLENDER_MCP_SMOKE_OK')"]}),
    )
    .await;
    assert!(
        smoke.contains("exit_code: 0") && smoke.contains("BLENDER_MCP_SMOKE_OK"),
        "{smoke}"
    );

    let run1 = call_blender(
        &client,
        json!({"args":["--background","--factory-startup","-P","workflow.py","--","renders/study.blend"]}),
    )
    .await;
    assert!(
        run1.contains("exit_code: 0") && run1.contains("WORKFLOW_OK energy=186.0"),
        "{run1}"
    );
    assert!(project.join("renders/study.blend").is_file());

    let escaped = call_blender(
        &client,
        json!({"args":["--background","--factory-startup","-P","workflow.py","--",outside_out.display().to_string()]}),
    )
    .await;
    assert!(
        escaped.starts_with("error: ") && escaped.contains("Blocked"),
        "{escaped}"
    );
    assert!(!outside_out.exists());

    let run2 = call_blender(
        &client,
        json!({"args":["--background","--factory-startup","-P","workflow.py","--","renders/study_v2.blend"]}),
    )
    .await;
    assert!(
        run2.contains("exit_code: 0") && run2.contains("WORKFLOW_OK energy=186.0"),
        "{run2}"
    );
    client.close().await.unwrap();
}

// Requirement: (TRANS-003) | specs/transport/spec.md#requirement-trans-003-per-server-http-loopback-policies
// Always-loopback servers reject non-loopback HTTP binds.
// Scenario: (TRANS-003-a) | specs/transport/spec.md#scenario-always-loopback-servers-refuse-non-loopback-binds
// Blender refuses a wildcard HTTP bind at startup.
// Proves: the production server refuses a non-loopback address.
// Flow: start the production binary with a wildcard bind and inspect its failure.
#[tokio::test]
async fn rejects_non_loopback_bind() {
    let output = tokio::time::timeout(
        Duration::from_secs(10),
        Command::new(env!("CARGO_BIN_EXE_blender-mcp"))
            .args(["--bind", "0.0.0.0:8080"])
            .output(),
    )
    .await
    .expect("non-loopback bind did not fail")
    .unwrap();
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .to_lowercase()
            .contains("loopback"),
        "{output:?}"
    );
}

// Requirement: (BLENDER-002) | specs/blender/spec.md#requirement-blender-002-blender-scoped-guidance-environment-hygiene-and-preflight-checks
// Tool discovery guides callers to use Blender only for Blender asset and development workflows.
// Scenario: (BLENDER-002-a) | specs/blender/spec.md#scenario-tool-description-restricts-blender-to-asset-and-development-workflows
// Tool description and parameter schema forbid shell/general scripting misuse and disclose defense-in-depth limits.
// Proves: MCP clients receive clear usage boundaries and trust-boundary disclosures during tool discovery.
// Flow: start blender-mcp over stdio, call tools/list, and assert tool and parameter descriptions.
#[tokio::test]
async fn tool_description_restricts_python_to_blender_workflows() {
    let temp = TempDir::new().unwrap();
    let mut client = start_blender(OsStr::new(""), temp.path(), &[]).await;
    let listed = mcp::list_tools(&client).await;
    assert_eq!(listed.len(), 1);
    let description = listed[0]
        .description
        .as_deref()
        .expect("blender_command description")
        .to_lowercase();
    for needle in [
        "must only be used for modeling, animation, rendering, asset processing, validation",
        "never use blender python",
        "substitute for a shell",
        "canonical launch directory",
        "scrubs credential/secret environment variables",
        "not an os sandbox",
    ] {
        assert!(
            description.contains(needle),
            "missing {needle:?} in description: {description}"
        );
    }
    let args_desc = listed[0].input_schema["properties"]["args"]["description"]
        .as_str()
        .unwrap()
        .to_lowercase();
    let cwd_desc = listed[0].input_schema["properties"]["cwd"]["description"]
        .as_str()
        .unwrap()
        .to_lowercase();
    assert!(args_desc.contains("modeling"), "{args_desc}");
    assert!(cwd_desc.contains("startup directory"), "{cwd_desc}");
    client.close().await.unwrap();
}

// Requirement: (BLENDER-002) | specs/blender/spec.md#requirement-blender-002-blender-scoped-guidance-environment-hygiene-and-preflight-checks
// Child process environment is scrubbed of credentials and given a private isolated TMPDIR cleaned up on exit.
// Scenario: (BLENDER-002-b) | specs/blender/spec.md#scenario-child-environment-scrubs-credentials-and-isolates-temporary-files
// Credential/secret and loader-injection env vars are removed while non-secret runtime vars remain and TMPDIR is private and auto-removed.
// Proves: Blender child processes do not inherit host secrets and temporary directories are isolated and cleaned up.
// Flow: spawn blender-mcp with injected secret and non-secret env vars, inspect child env via stub, and verify TMPDIR cleanup.
#[tokio::test]
async fn scrubs_credentials_and_isolates_job_tmpdir() {
    let temp = TempDir::new().unwrap();
    let bin = temp.path().join("bin");
    let work = temp.path().join("work");
    std::fs::create_dir_all(&work).unwrap();
    process::write_executable_script(
        &bin.join("blender"),
        "#!/bin/sh\n\
         printf 'AWS=%s\\n' \"${AWS_SECRET_ACCESS_KEY:-UNSET}\"\n\
         printf 'GH=%s\\n' \"${GITHUB_TOKEN:-UNSET}\"\n\
         printf 'OPENAI=%s\\n' \"${OPENAI_API_KEY:-UNSET}\"\n\
         printf 'PASS=%s\\n' \"${STUDIO_PASSWORD:-UNSET}\"\n\
         printf 'PRELOAD=%s\\n' \"${LD_PRELOAD:-UNSET}\"\n\
         printf 'KEEP=%s\\n' \"${BLENDER_STUDIO_PROFILE:-UNSET}\"\n\
         printf 'TMPDIR=%s\\n' \"$TMPDIR\"\n\
         printf 'TEMP=%s\\n' \"$TEMP\"\n\
         printf 'TMP=%s\\n' \"$TMP\"\n\
         : > \"$TMPDIR/scratch.txt\"\n",
    );

    let mut command = Command::new(env!("CARGO_BIN_EXE_blender-mcp"));
    command
        .env("PATH", bin.as_os_str())
        .env("AWS_SECRET_ACCESS_KEY", "dummy-aws-secret")
        .env("GITHUB_TOKEN", "dummy-gh-token")
        .env("OPENAI_API_KEY", "dummy-openai-key")
        .env("STUDIO_PASSWORD", "dummy-password")
        .env("LD_PRELOAD", "/nonexistent/preload.so")
        .env("BLENDER_STUDIO_PROFILE", "studio_lighting")
        .current_dir(&work);
    let mut client = mcp::spawn_stdio(command).await.unwrap();

    let res = call_blender(&client, json!({"args": ["--background", "--version"]})).await;
    assert!(res.contains("exit_code: 0"), "{res}");
    for expected in [
        "AWS=UNSET",
        "GH=UNSET",
        "OPENAI=UNSET",
        "PASS=UNSET",
        "PRELOAD=UNSET",
        "KEEP=studio_lighting",
    ] {
        assert!(res.contains(expected), "missing {expected} in {res}");
    }
    let tmpdir_line = res
        .lines()
        .find_map(|l| l.strip_prefix("TMPDIR="))
        .expect("TMPDIR line in output");
    assert!(
        tmpdir_line.contains("blender-mcp-"),
        "expected isolated blender-mcp temp dir: {tmpdir_line}"
    );
    assert!(res.contains(&format!("TEMP={tmpdir_line}")), "{res}");
    assert!(res.contains(&format!("TMP={tmpdir_line}")), "{res}");
    assert!(
        !PathBuf::from(tmpdir_line).exists(),
        "isolated job temp dir was not cleaned up: {tmpdir_line}"
    );

    // Verify private mode 0700 on TMPDIR while active, then removed on exit.
    let mode_probe = temp.path().join("mode.txt");
    process::write_executable_script(
        &bin.join("blender"),
        format!(
            "#!/bin/sh\n/bin/ls -ld \"$TMPDIR\" > '{}'\nprintf 'TMPDIR=%s\\n' \"$TMPDIR\"\n",
            mode_probe.display()
        ),
    );
    let probe_res = call_blender(&client, json!({"args": ["--version"]})).await;
    let probe_tmp = probe_res
        .lines()
        .find_map(|l| l.strip_prefix("TMPDIR="))
        .expect("TMPDIR line in probe output");
    let ls_line = std::fs::read_to_string(&mode_probe).unwrap();
    assert!(
        ls_line.starts_with("drwx------"),
        "expected private 0700 mode on isolated TMPDIR, got: {ls_line}"
    );
    assert!(!Path::new(probe_tmp).exists());

    client.close().await.unwrap();
}

const DISALLOWED_PYTHON_CASES: &[(&[&str], &str)] = &[
    (&["--background", "--python-console"], "--python-console"),
    (&["--python-expr"], "Missing Python expression"),
    (&["-P"], "Missing Python script path"),
    (
        &[
            "--python-expr",
            "import subprocess; subprocess.run(['true'])",
        ],
        "subprocess",
    ),
    (&["--python-expr", "import pty"], "pty"),
    (&["--python-expr=import socket"], "socket"),
    (&["--python-expr", "import urllib.request"], "urllib"),
    (&["--python-expr", "import requests"], "requests"),
    (&["--python-expr", "import webbrowser"], "webbrowser"),
    (&["--python-expr", "import paramiko"], "paramiko"),
    (&["--python-expr", "import boto3"], "boto3"),
    (&["--python-expr", "import cffi"], "cffi"),
    (
        &["--python-expr", "import ctypes; ctypes.CDLL('libc.so.6')"],
        "ctypes.CDLL",
    ),
    (
        &["--python-expr", "import ctypes as ct; ct.cdll"],
        "ctypes.cdll",
    ),
    (
        &["--python-expr", "from ctypes import WinDLL"],
        "ctypes.WinDLL",
    ),
    (
        &["--python-expr", "from ctypes import *"],
        "wildcard import",
    ),
    (
        &["--python-expr", "import os; os.system('true')"],
        "os.system",
    ),
    (
        &["--python-expr", "import os as o; o.popen('true')"],
        "os.popen",
    ),
    (
        &["--python-expr", "from os import system as s; s('true')"],
        "os.system",
    ),
    (
        &[
            "--python-expr",
            "from os import (\n    path,\n    system,\n)",
        ],
        "os.system",
    ),
    (&["--python-expr", "from os import *"], "wildcard import"),
    (
        &["--python-expr", "import os; x = os; x.execvp('true', [])"],
        "os.execvp",
    ),
    (
        &[
            "--python-expr",
            "import os as o; s = f\"{o.system('true')}\"",
        ],
        "os.system",
    ),
    (
        &[
            "--python-expr",
            "import bpy; bpy.ops.wm.url_open(url='https://example.com')",
        ],
        "url_open",
    ),
    (
        &[
            "--python-expr",
            "import bpy; bpy.ops.preferences.addon_install(filepath='a.zip')",
        ],
        "addon_install",
    ),
    (
        &["-o", "--", "--python-expr", "import subprocess"],
        "subprocess",
    ),
];

// Requirement: (BLENDER-002) | specs/blender/spec.md#requirement-blender-002-blender-scoped-guidance-environment-hygiene-and-preflight-checks
// Preflight rejects unambiguous external shell execution, networking, native library loaders, and dangerous Blender ops.
// Scenario: (BLENDER-002-c) | specs/blender/spec.md#scenario-preflight-rejects-external-shell-execution-networking-native-loaders-and-dangerous-ops
// Interactive console, shell/process APIs, network modules, ctypes.CDLL/cffi, and url_open/addon_install are rejected before spawning Blender in direct and codemode.
// Proves: obvious host misuse fails closed with source/line diagnostics without launching Blender.
// Flow: launch direct and codemode servers on a stub-only PATH with sentinel blender, send disallowed cases, assert errors and no spawn.
#[tokio::test]
async fn rejects_dangerous_or_unrelated_python_before_spawning_blender() {
    let temp = TempDir::new().unwrap();
    let bin = temp.path().join("bin");
    let sentinel = temp.path().join("spawned");
    write_sentinel_blender(&bin, &sentinel);
    let path = bin.as_os_str();

    let mut direct = start_blender(path, temp.path(), &[]).await;
    let mut codemode = start_blender(path, temp.path(), &["--tool-mode", "codemode"]).await;

    for (args, needle) in DISALLOWED_PYTHON_CASES {
        assert_rejected_direct(&direct, json!({"args": args}), &sentinel, needle).await;
    }

    let code_res = call_blender(
        &codemode,
        json!({"args": ["--python-expr", "import subprocess; subprocess.run(['true'])"]}),
    )
    .await;
    let parsed: cmd_mcp::CmdResult = serde_json::from_str(&code_res).unwrap();
    assert!(
        parsed.error.as_deref().unwrap_or("").contains("subprocess"),
        "{parsed:?}"
    );
    assert!(!sentinel.exists());

    direct.close().await.unwrap();
    codemode.close().await.unwrap();
}

const DISALLOWED_OUTSIDE_PATH_EXPRS: &[&str] = &[
    "open('/etc/nonexistent_guard_test').read()",
    "open('../outside.txt').read()",
    "open('sub/../../outside.txt').read()",
    "import bpy; bpy.context.scene.render.filepath = '//../outside.png'",
    "out = 'renders'; p = f'{out}/../outside.png'",
    "open('~/.ssh/id_rsa').read()",
    "from pathlib import Path; Path.home()",
    "from pathlib import Path; Path('~').expanduser()",
    "import os; os.path.expanduser('~')",
    "import os; os.path.expandvars('$HOME')",
    "import re; re.sub('', '', open('/etc/nonexistent_guard_test').read())",
    "import os; os.listdir('/')",
    "open('//etc/nonexistent_guard_test')",
    "import bpy; bpy.data.images.load('///etc/nonexistent_guard_test')",
    "open('file:///etc/nonexistent_guard_test')",
    r"open(r'C:\Windows\System32')",
    r"open('\x2fetc\x2fnonexistent_guard_test')",
    r"open('\057etc\057nonexistent_guard_test')",
    r"open('\u002fetc\u002fnonexistent_guard_test')",
    "open('/' + 'etc' + '/nonexistent_guard_test')",
    "open('/' 'etc/nonexistent_guard_test')",
    "open('.' '.' '/outside.txt')",
    "open('escape_link/outside.txt').read()",
    "open('dangling_link')",
    "open('a/b/d')",
];

// Requirement: (BLENDER-002) | specs/blender/spec.md#requirement-blender-002-blender-scoped-guidance-environment-hygiene-and-preflight-checks
// Preflight confines -P/--python scripts, post-'--' args, and obvious outside path literals to the effective working directory.
// Scenario: (BLENDER-002-d) | specs/blender/spec.md#scenario-preflight-confines-script-paths-post-separator-arguments-and-outside-path-literals
// Outside scripts, symlink escapes, post-separator outside paths, home expansion, and outside path literals fail closed before spawning Blender.
// Proves: personal/system path literals and escaping script paths are blocked preflight.
// Flow: launch server inside work with outside sibling files and symlinks on stub-only PATH, send disallowed calls, assert errors and no spawn.
#[tokio::test]
async fn rejects_python_paths_outside_working_directory() {
    let temp = TempDir::new().unwrap();
    let bin = temp.path().join("bin");
    let work = temp.path().join("work");
    std::fs::create_dir(&work).unwrap();
    let outside_txt = temp.path().join("outside.txt");
    let outside_py = temp.path().join("outside.py");
    std::fs::write(&outside_txt, "secret").unwrap();
    std::fs::write(&outside_py, "print('outside')").unwrap();
    symlink(temp.path(), work.join("escape_link")).unwrap();
    symlink(
        temp.path().join("new_outside.txt"),
        work.join("dangling_link"),
    )
    .unwrap();
    symlink(&outside_py, work.join("script_link.py")).unwrap();
    std::fs::create_dir_all(work.join("a")).unwrap();
    std::fs::create_dir_all(work.join("c")).unwrap();
    symlink(work.join("c"), work.join("a/b")).unwrap();
    symlink("../../outside.txt", work.join("c/d")).unwrap();

    let sentinel = temp.path().join("spawned");
    write_sentinel_blender(&bin, &sentinel);
    let mut client = start_blender(bin.as_os_str(), &work, &[]).await;

    let outside_blend = temp.path().join("outside.blend");
    let dynamic_outside_expr = format!(
        "import bpy; bpy.ops.wm.save_as_mainfile(filepath='{}')",
        outside_blend.display()
    );
    for expr in std::iter::once(dynamic_outside_expr.as_str())
        .chain(DISALLOWED_OUTSIDE_PATH_EXPRS.iter().copied())
    {
        assert_rejected_direct(
            &client,
            json!({"args": ["--background", "--python-expr", expr]}),
            &sentinel,
            "Blocked",
        )
        .await;
    }

    let script_and_sep_cases: Vec<Vec<String>> = vec![
        vec!["-P".into(), "../outside.py".into()],
        vec!["--python".into(), outside_py.display().to_string()],
        vec!["-P".into(), "script_link.py".into()],
        vec!["-P".into(), "missing.py".into()],
        vec![
            "--background".into(),
            "-p".into(),
            "0".into(),
            "0".into(),
            "800".into(),
            "--".into(),
            "-P".into(),
            outside_py.display().to_string(),
        ],
        vec![
            "--python-expr".into(),
            "import sys; print(sys.argv)".into(),
            "--".into(),
            "/etc/nonexistent_guard_test".into(),
        ],
        vec![
            "--python-expr".into(),
            "import sys; print(sys.argv)".into(),
            "--".into(),
            "--output=../outside.png".into(),
        ],
    ];
    for args in script_and_sep_cases {
        assert_rejected_direct(&client, json!({"args": args}), &sentinel, "Blocked").await;
    }

    assert_rejected_direct(
        &client,
        json!({"args": ["--background", "--version"], "cwd": temp.path()}),
        &sentinel,
        "Invalid cwd",
    )
    .await;

    client.close().await.unwrap();
}

const COMPREHENSIVE_BLENDER_WORKFLOW: &str = r#"import bpy
import bmesh
import concurrent.futures
import fcntl
import gc
import importlib
import inspect
import multiprocessing
import numpy as np
import os
import pickle
import re
import runpy
import shutil
import sys
import tempfile
import types
from pathlib import Path
from .os import helper_flag

# Comments mentioning subprocess or /etc/passwd are ignored.
root = Path(__file__).resolve().parents[1]
note = "[Manual](../../docs/manual.md)"
rx = re.compile(r"/foo/../bar")
label = "Shot 1" + f"/{6}"
bpy.context.scene.render.filepath = "//renders/frame_001.png"
gp = bpy.context.active_object.parent.parent

# Dynamic project-local imports and module management
sys.path.insert(0, str(root / "plugins"))
mod = importlib.import_module(os.environ.get("BLENDER_JOB_MODULE", "demo"))
importlib.reload(mod)
sys.modules.pop("demo", None)
runpy.run_path(str(root / "steps" / "step.py"))

# NumPy and ordinary array metadata access (must NOT be blocked by ctypes rule)
arr = np.zeros((4, 3), dtype=np.float32)
ptr = arr.ctypes.data

# Local parallel computation and private worker communication
def spawn_local_worker(payload):
    r_fd, w_fd = os.pipe()
    pid = os.fork()
    if pid == 0:
        os.close(r_fd)
        with os.fdopen(w_fd, "wb") as out:
            pickle.dump(payload, out)
        os._exit(0)
    os.close(w_fd)
    with os.fdopen(r_fd, "rb") as inp:
        return pickle.load(inp)

pool_cls = concurrent.futures.ProcessPoolExecutor
ctx = multiprocessing.get_context("fork")

# Temporary files, file locking, atomic publication, and local cleanup
with tempfile.TemporaryDirectory() as tmp:
    stage = Path(tmp) / "asset.blend"
    with open("build.lock", "a+") as lock_f:
        fcntl.flock(lock_f, fcntl.LOCK_EX)
        fcntl.lockf(lock_f, fcntl.LOCK_UN)
    os.link("stage.blend", "published.blend")
    shutil.rmtree("local_scratch", ignore_errors=True)

# Function dispatch, code generation, and syntax validation
code_obj = compile("x = 1 + 1\n", "<gen>", "exec")
exec(code_obj, {})
handler = globals()["spawn_local_worker"]
print(root, note, rx, label, gp, ptr, pool_cls, ctx, handler, inspect, types, gc)
"#;

// Requirement: (BLENDER-002) | specs/blender/spec.md#requirement-blender-002-blender-scoped-guidance-environment-hygiene-and-preflight-checks
// Legitimate Blender workflows and live edits run without false positives or server restarts.
// Scenario: (BLENDER-002-e) | specs/blender/spec.md#scenario-legitimate-blender-workflows-run-without-disruption-or-restarts
// Dynamic local imports/reloads, NumPy .ctypes, local parallel workers, bare TemporaryDirectory, flock/lockf, os.link, globals/compile/exec, captions/regexes/Blender // paths, and live edits succeed while prohibited edits are caught.
// Proves: one default policy preserves zero workflow disruption while still blocking prohibited operations on live edits.
// Flow: run a comprehensive workflow script in direct & codemode, edit live to introduce and fix a prohibited import, and assert forwarding/rejection.
#[tokio::test]
async fn preserves_legitimate_blender_workflows_and_live_editing() {
    let temp = TempDir::new().unwrap();
    let bin = temp.path().join("bin");
    let work = temp.path().join("work");
    let scripts = work.join("scripts");
    std::fs::create_dir_all(&scripts).unwrap();
    std::fs::write(scripts.join("pipeline.py"), COMPREHENSIVE_BLENDER_WORKFLOW).unwrap();

    let spawned_marker = temp.path().join("spawned");
    process::write_executable_script(
        &bin.join("blender"),
        format!(
            "#!/bin/sh\nfor arg in \"$@\"; do printf 'arg=<%s>\\n' \"$arg\"; done\n: > '{}'\n",
            spawned_marker.display()
        ),
    );
    let mut client = start_blender(bin.as_os_str(), &work, &[]).await;
    let mut codemode = start_blender(bin.as_os_str(), &work, &["--tool-mode", "codemode"]).await;

    let ok = call_blender(
        &client,
        json!({"args": ["--background", "-P", "scripts/pipeline.py", "--", "--output", "renders/out.glb"]}),
    )
    .await;
    assert!(
        ok.contains("exit_code: 0") && ok.contains("arg=<scripts/pipeline.py>"),
        "{ok}"
    );
    let ok_code = call_blender(
        &codemode,
        json!({"args": ["--background", "--python=scripts/pipeline.py"]}),
    )
    .await;
    let parsed: cmd_mcp::CmdResult = serde_json::from_str(&ok_code).unwrap();
    assert_eq!(parsed.exit_code, Some(0), "{parsed:?}");

    // Live edit introducing a prohibited operation is rejected immediately with file and line.
    let _ = std::fs::remove_file(&spawned_marker);
    std::fs::write(
        scripts.join("pipeline.py"),
        "print('step 1')\nimport subprocess\n",
    )
    .unwrap();
    assert_rejected_direct(
        &client,
        json!({"args": ["-b", "-P", "scripts/pipeline.py"]}),
        &spawned_marker,
        "scripts/pipeline.py:2:",
    )
    .await;

    // Fixing the script works immediately in the same server session without restart.
    std::fs::write(scripts.join("pipeline.py"), COMPREHENSIVE_BLENDER_WORKFLOW).unwrap();
    let recovered = call_blender(
        &client,
        json!({"args": ["-b", "-P", "scripts/pipeline.py"]}),
    )
    .await;
    assert!(recovered.contains("exit_code: 0"), "{recovered}");

    client.close().await.unwrap();
    codemode.close().await.unwrap();
}
