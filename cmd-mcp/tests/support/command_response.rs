//! Test-only inspection of the human-readable command response boundary.
//! This is not a machine protocol: fixtures use known section delimiters.
use cmd_mcp::CmdResult;

pub(crate) fn decode_text(text: &str) -> Result<CmdResult, Box<dyn std::error::Error>> {
    let mut result = CmdResult::default();
    let (metadata, streams) = if let Some((metadata, streams)) = text.split_once("\n\nstdout:\n") {
        (metadata, Some((true, streams)))
    } else if let Some((metadata, streams)) = text.split_once("\n\nstderr:\n") {
        (metadata, Some((false, streams)))
    } else if let Some(stream) = text.strip_prefix("stdout:\n") {
        ("", Some((true, stream)))
    } else if let Some(stream) = text.strip_prefix("stderr:\n") {
        ("", Some((false, stream)))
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
