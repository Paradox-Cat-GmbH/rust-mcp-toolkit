//! Complete results with bounded active capture. Completed output is not stored.
use super::{CmdResult, ToolMode};
use std::collections::VecDeque;

/// Maximum combined captured bytes and standalone serialized result ceiling.
/// Matches OpenCode's 16 MiB MCP stdio message-boundary limit.
pub const OUTPUT_LIMIT: usize = 16 * 1024 * 1024;
/// Maximum outer JSON-escaped bytes for an MCP text content field, reserving
/// 16 KiB beneath [`OUTPUT_LIMIT`] for the JSON-RPC and `CallToolResult` envelope.
pub const MCP_TEXT_LIMIT: usize = OUTPUT_LIMIT - 16 * 1024;
pub(crate) const OUTPUT_FORMAT_ENV: &str = "RUST_MCP_OUTPUT_FORMAT";

/// Bounded raw response tail for HTTP adapters. No completed response storage.
#[derive(Default)]
pub struct ResponseTail(Capture);

impl ResponseTail {
    pub fn push(&mut self, bytes: &[u8]) {
        self.0.push(false, bytes);
    }
    pub fn overflowed(&self) -> bool {
        self.0.overflow
    }
    pub fn into_bytes(self) -> Vec<u8> {
        Vec::from(self.0.stdout)
    }

    /// The request owner keeps capture outside its deadline future, so timeout
    /// cancellation and read failures can return the same redacted overflow tail
    /// as a clean EOF. This is active per-call state, never retained output.
    pub fn into_error(self, message: impl Into<String>, token: &str) -> String {
        let message = message.into();
        if self.overflowed() {
            format!(
                "{message}; body exceeds 16 MiB; incomplete response tail (untrusted text):\n{}",
                self.redacted_fragment(token)
            )
        } else {
            message
        }
    }

    /// Overflow fragments cannot be parsed as complete JSON. Decode JSON's
    /// ASCII escape forms before redacting the startup ASCII bearer token, so
    /// escaped secrets cannot bypass redaction. Fragments are diagnostic text,
    /// never advertised as valid remote JSON.
    pub fn redacted_fragment(self, token: &str) -> String {
        let bytes = self.into_bytes();
        let text = String::from_utf8_lossy(&bytes);
        let mut decoded = String::with_capacity(text.len());
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '\\' {
                match chars.peek() {
                    Some('u') => {
                        chars.next();
                        let digits: String = chars.by_ref().take(4).collect();
                        if let Ok(n) = u32::from_str_radix(&digits, 16)
                            && let Some(c) = char::from_u32(n)
                        {
                            decoded.push(c);
                        } else {
                            decoded.push_str("[escape]");
                        }
                        continue;
                    }
                    Some('/') => {
                        chars.next();
                        decoded.push('/');
                        continue;
                    }
                    _ => {}
                }
            }
            decoded.push(c);
        }
        let mut redacted = if decoded.contains(token) {
            decoded.replace(token, "[REDACTED]")
        } else {
            decoded
        };
        // The raw tail may start inside a token. Remove its leading partial
        // spelling too, after full-token replacement.
        for index in 1..token.len() {
            if redacted.starts_with(&token[index..]) {
                redacted.replace_range(..token.len() - index, "[REDACTED]");
                break;
            }
        }
        redacted
    }
}

/// Byte rings avoid per-line/per-read record amplification. Busy streams share
/// the budget equally; either can use the other's spare capacity. Eviction is
/// at UTF-8 boundaries, not through a valid scalar's continuation bytes.
#[derive(Default)]
pub(super) struct Capture {
    stdout: VecDeque<u8>,
    stderr: VecDeque<u8>,
    overflow: bool,
}

fn trim_front(bytes: &mut VecDeque<u8>, keep: usize) -> bool {
    if bytes.len() <= keep {
        return false;
    }
    bytes.drain(..bytes.len() - keep);
    strip_continuations(bytes);
    true
}

fn strip_continuations(bytes: &mut VecDeque<u8>) {
    while bytes.front().is_some_and(|byte| byte & 0xc0 == 0x80) {
        bytes.pop_front();
    }
}

impl Capture {
    pub(super) fn push(&mut self, stderr: bool, bytes: &[u8]) {
        let (current, other) = if stderr {
            (&mut self.stderr, &mut self.stdout)
        } else {
            (&mut self.stdout, &mut self.stderr)
        };
        let allowance = (OUTPUT_LIMIT / 2).max(OUTPUT_LIMIT - other.len());
        let target = current.len().saturating_add(bytes.len()).min(allowance);
        self.overflow |= trim_front(other, OUTPUT_LIMIT - target);
        let cut = trim_front(current, target.saturating_sub(bytes.len()));
        let skipped = bytes.len().saturating_sub(target);
        current.extend(&bytes[skipped..]);
        if cut || skipped > 0 {
            self.overflow = true;
            strip_continuations(current);
        }
    }

    pub(super) fn finish(self, mut result: CmdResult) -> CmdResult {
        let stdout = Vec::from(self.stdout);
        let stderr = Vec::from(self.stderr);
        if !stdout.is_empty() {
            result.output = vec![String::from_utf8_lossy(&stdout).into_owned()];
        }
        if !stderr.is_empty() {
            result.stderr = vec![String::from_utf8_lossy(&stderr).into_owned()];
        }
        if self.overflow {
            mark_overflow(&mut result);
        }
        result
    }
}

fn mark_overflow(result: &mut CmdResult) {
    let message = "Output exceeds 16 MiB; incomplete result contains the available tail";
    if !result
        .error
        .as_deref()
        .is_some_and(|error| error.contains(message))
    {
        result.error = Some(match result.error.take() {
            Some(error) => format!("{error}; {message}"),
            None => message.into(),
        });
    }
    if result.status.is_none() {
        result.status = Some("output_limit_exceeded".into());
    }
}

fn json_escaped_byte_len(byte: u8) -> usize {
    match byte {
        b'"' | b'\\' | b'\n' | b'\r' | b'\t' | 0x08 | 0x0c => 2,
        0x00..=0x1f => 6,
        _ => 1,
    }
}

fn escaped_bytes_size(bytes: &[u8]) -> usize {
    bytes.iter().map(|&b| json_escaped_byte_len(b)).sum()
}

pub(crate) fn json_string_len(text: &str) -> usize {
    escaped_bytes_size(text.as_bytes()).saturating_add(2)
}

#[derive(Clone, Copy)]
enum ResultFormat {
    Structured,
    Json,
    McpText,
    McpStructured,
    McpJson,
}

impl ResultFormat {
    fn is_mcp(self) -> bool {
        matches!(self, Self::McpText | Self::McpStructured | Self::McpJson)
    }

    fn measured_rendered_bytes(self, bytes: &[u8]) -> usize {
        if self.is_mcp() {
            escaped_bytes_size(bytes).saturating_add(2)
        } else {
            bytes.len()
        }
    }

    fn text_size(self, text: &str) -> usize {
        match self {
            Self::Json | Self::McpText => escaped_bytes_size(text.as_bytes()),
            Self::McpJson => text
                .bytes()
                .map(|b| match b {
                    b'"' | b'\\' => 4,
                    b'\n' | b'\r' | b'\t' | 0x08 | 0x0c => 3,
                    0x00..=0x1f => 7,
                    _ => 1,
                })
                .sum(),
            // Initial estimate only: actual YAML emission is authoritative below.
            Self::Structured | Self::McpStructured => text
                .bytes()
                .map(|b| json_escaped_byte_len(b) + usize::from(b == b'\n') * 2)
                .sum(),
        }
    }

    fn entry_overhead(self) -> usize {
        match self {
            Self::McpText => 0,
            Self::Structured | Self::McpStructured | Self::Json | Self::McpJson => 16,
        }
    }

    fn write(self, writer: &mut impl std::io::Write, result: &CmdResult) -> std::io::Result<()> {
        if matches!(self, Self::Structured | Self::McpStructured) {
            return serde_yaml_ng::to_writer(writer, result).map_err(std::io::Error::other);
        }
        if matches!(self, Self::Json | Self::McpJson) {
            return serde_json::to_writer(writer, result).map_err(std::io::Error::other);
        }
        let exit_code = result.exit_code.map(|code| code.to_string());
        let mut separator = "";
        for (key, value) in [
            ("exit_code", exit_code.as_deref()),
            ("error", result.error.as_deref()),
            ("status", result.status.as_deref()),
        ] {
            if let Some(value) = value {
                write!(writer, "{separator}{key}: {value}")?;
                separator = "\n";
            }
        }
        for (label, stream) in [("stdout", &result.output), ("stderr", &result.stderr)] {
            if !stream.is_empty() {
                if !separator.is_empty() {
                    writer.write_all(b"\n\n")?;
                }
                writeln!(writer, "{label}:")?;
                for text in stream {
                    writer.write_all(text.as_bytes())?;
                }
                separator = "\n";
            }
        }
        Ok(())
    }

    fn measure(self, result: &CmdResult) -> usize {
        struct Counter {
            size: usize,
            escape: bool,
        }
        impl std::io::Write for Counter {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                let size = if self.escape {
                    escaped_bytes_size(bytes)
                } else {
                    bytes.len()
                };
                self.size = self.size.saturating_add(size);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let escape = self.is_mcp();
        let mut counter = Counter {
            size: if escape { 2 } else { 0 },
            escape,
        };
        self.write(&mut counter, result)
            .expect("result size measurement");
        counter.size
    }
}

fn keep_tail(lines: &mut Vec<String>, mut budget: usize, format: ResultFormat) {
    let mut start = lines.len();
    for (index, line) in lines.iter_mut().enumerate().rev() {
        let cost = format.text_size(line) + format.entry_overhead();
        if cost <= budget {
            budget -= cost;
            start = index;
            continue;
        }
        let mut used = format.entry_overhead();
        let mut boundary = line.len();
        for (offset, c) in line.char_indices().rev() {
            let cost = format.text_size(c.encode_utf8(&mut [0; 4]));
            if used + cost > budget {
                break;
            }
            used += cost;
            boundary = offset;
        }
        line.drain(..boundary);
        start = index;
        break;
    }
    lines.drain(..start);
}

/// Render command metadata and unescaped streams as readable MCP text.
pub fn serialize_execution(result: CmdResult) -> String {
    serialize_response_with_limit(result, ResultFormat::McpText, MCP_TEXT_LIMIT)
}

/// Render command results as bounded JSON.
pub fn serialize_json_execution(result: CmdResult) -> String {
    serialize_response_with_limit(result, ResultFormat::McpJson, MCP_TEXT_LIMIT)
}

/// Render a command result using the selected tool mode.
pub fn serialize_execution_for_mode(result: CmdResult, mode: ToolMode) -> String {
    match mode {
        ToolMode::Direct => serialize_execution(result),
        ToolMode::Codemode => serialize_json_execution(result),
    }
}

/// Bound the JSON-encoded MCP text content before determining call success.
/// The caller supplies a budget large enough for result metadata and reserves
/// additional space for the surrounding protocol envelope.
pub fn bound_mcp_execution_for_mode(
    mut result: CmdResult,
    mode: ToolMode,
    max_json_string_bytes: usize,
) -> CmdResult {
    let format = match mode {
        ToolMode::Direct => ResultFormat::McpText,
        ToolMode::Codemode => ResultFormat::McpJson,
    };
    bound_result(&mut result, format, max_json_string_bytes);
    result
}

/// Preserve structured adapter failure causes when large diagnostics need tails.
pub fn serialize_structured_error(error: impl Into<String>) -> String {
    serialize_response_with_limit(
        CmdResult::err(error),
        ResultFormat::McpStructured,
        MCP_TEXT_LIMIT,
    )
}

fn serialize_response_with_limit(
    mut result: CmdResult,
    format: ResultFormat,
    limit: usize,
) -> String {
    // Fast path: render once when the unescaped raw byte length cannot explode
    // memory, avoiding double serialization on normal non-overflow responses.
    let raw_bytes: usize = result
        .output
        .iter()
        .chain(&result.stderr)
        .map(String::len)
        .sum::<usize>()
        + result.error.as_ref().map_or(0, String::len);
    if raw_bytes <= limit {
        let mut bytes = Vec::with_capacity(raw_bytes.saturating_add(128));
        format
            .write(&mut bytes, &result)
            .expect("result serialization");
        if format.measured_rendered_bytes(&bytes) <= limit {
            return String::from_utf8(bytes).expect("result text is UTF-8");
        }
    }
    bound_result(&mut result, format, limit);
    let mut bytes = Vec::new();
    format
        .write(&mut bytes, &result)
        .expect("result serialization");
    String::from_utf8(bytes).expect("result text is UTF-8")
}

fn bound_result(result: &mut CmdResult, format: ResultFormat, limit: usize) {
    if format.measure(result) <= limit {
        return;
    }
    mark_overflow(result);
    if result.error.as_ref().is_some_and(|error| {
        error.len() > 64 * 1024 || format.text_size(error).saturating_add(1024) > limit
    }) {
        let diagnostic = result.error.take().unwrap();
        result.error = Some(
            diagnostic
                .lines()
                .next()
                .unwrap_or("Output failure")
                .chars()
                .take(512)
                .collect(),
        );
        result.stderr.push(diagnostic);
        mark_overflow(result);
    }
    let stream_size = |stream: &[String]| {
        stream
            .iter()
            .map(|s| format.text_size(s) + format.entry_overhead())
            .sum::<usize>()
    };
    let metadata = CmdResult {
        error: result.error.take(),
        exit_code: result.exit_code,
        status: result.status.take(),
        ..CmdResult::default()
    };
    let overhead = format.measure(&metadata) + 64;
    result.error = metadata.error;
    result.status = metadata.status;
    let mut available = limit.saturating_sub(overhead);
    loop {
        let stdout = stream_size(&result.output);
        let stderr = stream_size(&result.stderr);
        let err_budget = stderr
            .min(available / 2)
            .max(available.saturating_sub(stdout));
        keep_tail(&mut result.stderr, err_budget, format);
        keep_tail(&mut result.output, available - err_budget, format);
        let actual = format.measure(result);
        if actual <= limit {
            break;
        }
        available = ((available as u128 * limit.saturating_sub(overhead) as u128) / actual as u128)
            as usize;
        available = available.saturating_sub(64);
    }
}

/// Render already-redacted structured values as readable YAML text.
pub fn serialize_structured(value: &impl serde::Serialize) -> String {
    serialize_value_with_limit(
        serde_yaml_ng::to_string(value).expect("structured value serialization"),
        ResultFormat::McpStructured,
        MCP_TEXT_LIMIT,
    )
}

/// Render a structured value as JSON, returning a bounded error envelope on overflow.
pub fn serialize_json_value(value: &impl serde::Serialize) -> String {
    serialize_value_with_limit(
        serde_json::to_string(value).expect("JSON value serialization"),
        ResultFormat::McpJson,
        MCP_TEXT_LIMIT,
    )
}

fn serialize_value_with_limit(text: String, format: ResultFormat, limit: usize) -> String {
    if format.measured_rendered_bytes(text.as_bytes()) <= limit {
        return text;
    }
    let mut result = CmdResult {
        output: vec![text],
        ..CmdResult::default()
    };
    mark_overflow(&mut result);
    serialize_response_with_limit(result, format, limit)
}

pub(crate) fn cli_json_output() -> bool {
    std::env::var_os(OUTPUT_FORMAT_ENV).as_deref() == Some(std::ffi::OsStr::new("json"))
}

fn cli_format() -> ResultFormat {
    match (
        cli_json_output(),
        std::env::var_os("RUST_MCP_CLI").is_some(),
    ) {
        (true, true) => ResultFormat::McpJson,
        (true, false) => ResultFormat::Json,
        (false, true) => ResultFormat::McpStructured,
        (false, false) => ResultFormat::Structured,
    }
}

fn cli_output_limit() -> usize {
    if std::env::var_os("RUST_MCP_CLI").is_some() {
        MCP_TEXT_LIMIT - 1024
    } else {
        OUTPUT_LIMIT
    }
}

/// Reserve space for the real process result envelope when called through MCP.
/// Standalone CLI output retains the full shared safety ceiling.
pub fn serialize_cli_structured(value: &impl serde::Serialize) -> String {
    let format = cli_format();
    let text = if matches!(format, ResultFormat::Json | ResultFormat::McpJson) {
        serde_json::to_string(value).expect("JSON value serialization")
    } else {
        serde_yaml_ng::to_string(value).expect("structured value serialization")
    };
    serialize_value_with_limit(text, format, cli_output_limit())
}

pub fn serialize_cli_error(error: impl Into<String>) -> String {
    serialize_response_with_limit(CmdResult::err(error), cli_format(), cli_output_limit())
}
