//! Acceptance through real subprocess pipes, not production-module unit tests.

use cmd_mcp::{
    CliWrapper, CmdResult, MCP_TEXT_LIMIT, OUTPUT_LIMIT, ToolMode, run_cmd, serialize_execution,
    serialize_execution_for_mode, serialize_json_value,
};
use std::path::Path;
use std::time::Duration;
use tokio::process::Command;

fn decode_text(text: &str) -> Result<CmdResult, Box<dyn std::error::Error>> {
    let mut result = CmdResult::default();
    let (metadata, streams) = if let Some((m, s)) = text.split_once("\n\nstdout:\n") {
        (m, Some((true, s)))
    } else if let Some((m, s)) = text.split_once("\n\nstderr:\n") {
        (m, Some((false, s)))
    } else if let Some(s) = text.strip_prefix("stdout:\n") {
        ("", Some((true, s)))
    } else if let Some(s) = text.strip_prefix("stderr:\n") {
        ("", Some((false, s)))
    } else {
        (text, None)
    };
    for line in metadata.split('\n') {
        if let Some(code) = line.strip_prefix("exit_code: ") {
            result.exit_code = Some(code.parse()?);
        } else if let Some(error) = line.strip_prefix("error: ") {
            result.error = Some(error.into());
        } else if let Some(status) = line.strip_prefix("status: ") {
            result.status = Some(status.into());
        } else if let Some(error) = result.error.as_mut() {
            error.push('\n');
            error.push_str(line);
        } else if !line.is_empty() {
            return Err(format!("Unexpected command metadata: {line}").into());
        }
    }
    if let Some((stdout, stream)) = streams {
        if stdout {
            if let Some((out, err)) = stream.split_once("\n\nstderr:\n") {
                result.output.push(out.into());
                result.stderr.push(err.into());
            } else {
                result.output.push(stream.into());
            }
        } else {
            result.stderr.push(stream.into());
        }
    }
    Ok(result)
}

async fn execute(script: &str, timeout: Duration) -> CmdResult {
    let result = run_cmd(
        Command::new("sh").arg("-c").arg(script),
        "test",
        "fixture",
        timeout,
        None,
    )
    .await;
    let wire = serialize_execution(result);
    assert!(wire.len() <= OUTPUT_LIMIT);
    assert!(wire.starts_with("exit_code: ") || wire.starts_with("error: "));
    assert!(!wire.contains("run_id") && !wire.contains("omitted"));
    decode_text(&wire).unwrap()
}

// Requirement: (CMD-003) | specs/cmd/spec.md#requirement-cmd-003-cmdresult-envelope-and-concurrent-capture
// The process result contains complete, separate stdout and stderr.
// Scenario: (CMD-003-a) | specs/cmd/spec.md#scenario-successful-command-returns-full-envelope
// Both pipes are drained without dropping content or normalizing line endings.
// Scenario: (CMD-003-b) | specs/cmd/spec.md#scenario-concurrent-streams-do-not-deadlock
// Output larger than pipe capacity is captured from both streams.
// Requirement: (CMD-006) | specs/cmd/spec.md#requirement-cmd-006-unmodified-text-output
// Long text is not split or reformatted for presentation.
// Scenario: (CMD-006-a) | specs/cmd/spec.md#scenario-long-unicode-and-escaped-lines-remain-complete
// Unicode, control characters and final unterminated lines survive plain MCP text presentation.
// Proves: the real subprocess boundary returns every character on both pipes below the safety ceiling.
// Flow: run one child with repeated Unicode/control text on both pipes and a second with a long Unicode stream; compare the first child's exact streams/status and the second child's exact output.
#[tokio::test]
async fn complete_concurrent_text() {
    let (result, long) = tokio::join!(
        execute(
            r#"i=0; while [ $i -lt 10000 ]; do printf 'λ🙂\t"\\\r\n'; printf 'err-λ🙂\t"\\\n' >&2; i=$((i+1)); done; printf final; printf final-err >&2"#,
            Duration::from_secs(15)
        ),
        execute(
            "i=0; while [ $i -lt 20000 ]; do printf 'λ🙂'; i=$((i+1)); done",
            Duration::from_secs(15)
        ),
    );
    assert!(result.is_success(), "{result:?}");
    assert_eq!(
        result.output.concat(),
        format!("{}final", "λ🙂\t\"\\\r\n".repeat(10000))
    );
    assert_eq!(
        result.stderr.concat(),
        format!("{}final-err", "err-λ🙂\t\"\\\n".repeat(10000))
    );
    assert_eq!(long.output.concat(), "λ🙂".repeat(20000));
}

// Requirement: (CMD-003) | specs/cmd/spec.md#requirement-cmd-003-cmdresult-envelope-and-concurrent-capture
// Failures preserve captured content without duplicating it in error metadata.
// Scenario: (CMD-003-c) | specs/cmd/spec.md#scenario-non-zero-exit-keeps-stderr-out-of-the-error-string
// A failing process returns its status and both streams.
// Scenario: (CMD-003-d) | specs/cmd/spec.md#scenario-spawn-failure-is-reported
// Spawn failure has no fabricated exit code.
// Proves: nonzero exits and missing executables remain explicit failures with honest output.
// Flow: execute a child exiting 42 and a missing executable, inspect status, output and errors.
#[tokio::test]
async fn process_errors() {
    let result = execute(
        "printf out; printf private-diagnostic >&2; exit 42",
        Duration::from_secs(2),
    )
    .await;
    assert_eq!(result.exit_code, Some(42));
    assert_eq!(result.output.concat(), "out");
    assert_eq!(result.stderr.concat(), "private-diagnostic");
    assert!(!result.error.unwrap().contains("private-diagnostic"));

    let missing = run_cmd(
        &mut Command::new("/nonexistent/complete-output-test"),
        "test",
        "fixture",
        Duration::from_secs(2),
        None,
    )
    .await;
    assert!(
        missing
            .error
            .unwrap()
            .starts_with("Failed to execute fixture:")
    );
    assert_eq!(missing.exit_code, None);
}

// Requirement: (CMD-013) | specs/cmd/spec.md#requirement-cmd-013-readable-command-responses
// Command logs have physical newlines without JSON wrappers or line arrays.
// Scenario: (CMD-013-a) | specs/cmd/spec.md#scenario-plain-command-metadata-with-unchanged-streams
// Metadata and labeled streams preserve exact control characters and final unterminated text.
// Proves: readable command text preserves raw stream contents even when they resemble JSON or response headers.
// Flow: emit controlled JSON-like multiline text, blank lines, CRLF and header-like strings through a real child, compare the complete literal tool text, then inspect an error-only rendering.
#[tokio::test]
async fn raw_multiline_response() {
    let result = run_cmd(
        Command::new("sh").arg("-c").arg(
            r#"printf 'first\n\n{"value":1}\r\n\n\nstderr:\nlast'; printf 'warning\nfinal' >&2"#,
        ),
        "test",
        "fixture",
        Duration::from_secs(5),
        None,
    )
    .await;
    assert_eq!(
        serialize_execution(result),
        "exit_code: 0\n\nstdout:\nfirst\n\n{\"value\":1}\r\n\n\nstderr:\nlast\n\nstderr:\nwarning\nfinal"
    );
    assert_eq!(
        serialize_execution(CmdResult::err("invalid request")),
        "error: invalid request"
    );
}

// Requirement: (CMD-008) | specs/cmd/spec.md#requirement-cmd-008-timeout-kill-and-reap
// Deadline failures include available partial diagnostics directly.
// Scenario: (CMD-008-a) | specs/cmd/spec.md#scenario-deadline-expiry-reports-the-configured-timeout
// Unterminated content remains in the timeout response.
// Proves: a real child cannot run beyond its deadline while partial stdout and stderr stay accessible in the response.
// Flow: emit both streams then block, apply a short deadline, assert timeout and exact available text.
#[tokio::test]
async fn timeout_includes_partial_text() {
    let result = execute(
        "printf partial; printf diagnostic >&2; exec sleep 10",
        Duration::from_millis(100),
    )
    .await;
    assert_eq!(result.status.as_deref(), Some("timed_out"));
    assert!(result.error.unwrap().contains("incomplete"));
    assert_eq!(result.output.concat(), "partial");
    assert_eq!(result.stderr.concat(), "diagnostic");
}

// Requirement: (CMD-017) | specs/cmd/spec.md#requirement-cmd-017-dual-mode-mcp-tool-exposure
// Every workspace MCP server supports startup direct and codemode tool exposure without duplicating execution or weakening authorization.
// Scenario: (CMD-017-b) | specs/cmd/spec.md#scenario-native-tool-wrappers-preserve-command-interfaces-and-emit-json-in-codemode
// External native-tool wrappers keep their existing command tool interface and emit bounded JSON results in codemode.
// Scenario: (CMD-017-c) | specs/cmd/spec.md#scenario-repository-owned-domain-servers-expose-typed-json-operations-and-enforce-identical-authorization-in-codemode
// Repository-owned domain servers expose typed operations and preserve authorization in codemode.
// Proves: wrapper and domain output use JSON appropriately while direct output remains unchanged.
// Flow: run a real child with both presentations and assert JSON pass-through and failure envelopes.
#[tokio::test]
async fn wrapper_mode_and_domain_json_responses() {
    let wrapper = CliWrapper::from_executable(
        Path::new("/bin/sh"),
        Vec::new(),
        Vec::new(),
        Duration::from_secs(5),
        "test",
    )
    .unwrap();
    let json_wrapper = wrapper.clone().with_json_output();
    let token = || tokio_util::sync::CancellationToken::new();
    let args = vec![
        "-c".into(),
        "printf '%s' \"$RUST_MCP_OUTPUT_FORMAT\"".into(),
    ];
    assert_eq!(
        wrapper
            .run_cancellable_for_mode(ToolMode::Direct, &args, None, token())
            .await,
        "exit_code: 0"
    );
    let value: serde_json::Value = serde_json::from_str(
        &json_wrapper
            .run_cancellable_for_mode(ToolMode::Codemode, &args, None, token())
            .await,
    )
    .unwrap();
    assert_eq!(value["exit_code"], 0);
    assert_eq!(value["output"][0], "json");

    for (script, direct) in [
        ("printf '{\"value\":1}'", true),
        ("printf 'not json'", false),
        ("printf '{\"value\":1}'; printf warning >&2", false),
        ("printf '{\"value\":1}'; exit 2", false),
    ] {
        let args = vec!["-c".into(), script.into()];
        let result = json_wrapper
            .run_domain_json_cancellable(&args, None, token())
            .await;
        let value: serde_json::Value = serde_json::from_str(&result).unwrap();
        if direct {
            assert_eq!(result, "{\"value\":1}");
        } else {
            assert!(value.get("exit_code").is_some() && value.get("output").is_some());
        }
    }
}

// Requirement: (CMD-017) | specs/cmd/spec.md#requirement-cmd-017-dual-mode-mcp-tool-exposure
// Every workspace MCP server supports startup direct and codemode tool exposure without duplicating execution or weakening authorization.
// Scenario: (CMD-017-b) | specs/cmd/spec.md#scenario-native-tool-wrappers-preserve-command-interfaces-and-emit-json-in-codemode
// External native-tool wrappers keep their existing command tool interface and emit bounded JSON results in codemode.
// Scenario: (CMD-017-c) | specs/cmd/spec.md#scenario-repository-owned-domain-servers-expose-typed-json-operations-and-enforce-identical-authorization-in-codemode
// Repository-owned domain servers expose typed operations and preserve authorization in codemode.
// Requirement: (CMD-005) | specs/cmd/spec.md#requirement-cmd-005-finite-response-limits-with-tail
// Shared MCP serialization enforces the 16 MiB wire-safe limit including JSON escaping layers.
// Scenario: (CMD-005-g) | specs/cmd/spec.md#scenario-adapter-transport-framing-limits-count-encoding-layers
// Both direct JSON serialization and CliWrapper domain-JSON pass-through stay under the 16 MiB wire budget on escape-heavy output.
// Proves: JSON escaping overflow produces wire-bounded errors retaining the output tail across direct serializers and CliWrapper domain JSON.
// Flow: capture escape-heavy child output under 16 MiB raw and assert wire-bounded JSON errors for serialize_json_value, serialize_execution_for_mode, and CliWrapper::run_domain_json_cancellable.
#[tokio::test]
async fn json_escape_overflow_returns_bounded_error_with_tail() {
    let result = run_cmd(
        Command::new("sh")
            .arg("-c")
            .arg("head -c 9000000 /dev/zero | tr '\\000' '\"'; printf 'λ-tail'"),
        "test",
        "fixture",
        Duration::from_secs(30),
        None,
    )
    .await;
    assert!(result.is_success());
    let value = serialize_json_value(&result.output[0]);
    assert!(serde_json::to_string(&value).unwrap().len() <= MCP_TEXT_LIMIT);
    let parsed: serde_json::Value = serde_json::from_str(&value).unwrap();
    assert_eq!(parsed["status"], "output_limit_exceeded");
    assert!(parsed["output"][0].as_str().unwrap().ends_with("λ-tail\""));

    let value = serialize_execution_for_mode(result, ToolMode::Codemode);
    assert!(serde_json::to_string(&value).unwrap().len() <= MCP_TEXT_LIMIT);
    let parsed: serde_json::Value = serde_json::from_str(&value).unwrap();
    assert_eq!(parsed["status"], "output_limit_exceeded");
    assert!(parsed["output"][0].as_str().unwrap().ends_with("λ-tail"));

    let wrapper = CliWrapper::from_executable(
        Path::new("/bin/sh"),
        Vec::new(),
        Vec::new(),
        Duration::from_secs(30),
        "test",
    )
    .unwrap()
    .with_json_output();
    let args = vec![
        "-c".into(),
        "printf '{\"data\":\"'; head -c 6000000 /dev/zero | tr '\\000' '\"' | sed 's/\"/\\\\\"/g'; printf 'λ-tail\"}'".into(),
    ];
    let raw = wrapper.execute(&args, None).await;
    assert!(
        raw.is_success()
            && raw.output[0].len() < OUTPUT_LIMIT
            && serde_json::to_string(&raw.output[0]).unwrap().len() > MCP_TEXT_LIMIT
    );
    drop(raw);

    let domain = wrapper
        .run_domain_json_cancellable(&args, None, tokio_util::sync::CancellationToken::new())
        .await;
    assert!(serde_json::to_string(&domain).unwrap().len() <= MCP_TEXT_LIMIT);
    let parsed: serde_json::Value = serde_json::from_str(&domain).unwrap();
    assert_eq!(parsed["status"], "output_limit_exceeded");
    assert!(parsed["output"][0].as_str().unwrap().ends_with("λ-tail\"}"));
}
