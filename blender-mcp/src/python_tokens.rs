const MAX_FSTRING_DEPTH: usize = 16;

#[derive(Clone, Debug)]
pub(crate) struct Token {
    pub(crate) kind: TokenKind,
    pub(crate) line: usize,
}

#[derive(Clone, Debug)]
pub(crate) enum TokenKind {
    Ident(String),
    StringLit { value: String, is_start: bool },
    Dot,
    LParen,
    RParen,
    Comma,
    Star,
    Plus,
    Eq,
    Newline,
    Semi,
    Other,
}

pub(crate) fn is_attr(tokens: &[Token], i: usize) -> bool {
    i > 0 && matches!(tokens[i - 1].kind, TokenKind::Dot)
}

pub(crate) fn is_yield_from(tokens: &[Token], i: usize) -> bool {
    i > 0 && matches!(&tokens[i - 1].kind, TokenKind::Ident(w) if w == "yield")
}

pub(crate) fn read_dotted(tokens: &[Token], mut i: usize) -> (Vec<String>, usize) {
    let mut parts = Vec::new();
    while let Some(TokenKind::Ident(name)) = tokens.get(i).map(|t| &t.kind) {
        parts.push(name.clone());
        i += 1;
        if matches!(tokens.get(i).map(|t| &t.kind), Some(TokenKind::Dot))
            && matches!(
                tokens.get(i + 1).map(|t| &t.kind),
                Some(TokenKind::Ident(_))
            )
        {
            i += 1;
        } else {
            break;
        }
    }
    (parts, i)
}

pub(crate) fn read_as(tokens: &[Token], i: usize) -> (Option<String>, usize) {
    if matches!(tokens.get(i).map(|t| &t.kind), Some(TokenKind::Ident(w)) if w == "as")
        && let Some(TokenKind::Ident(alias)) = tokens.get(i + 1).map(|t| &t.kind)
    {
        return (Some(alias.clone()), i + 2);
    }
    (None, i)
}

pub(crate) fn tokenize(source: &str) -> Result<Vec<Token>, String> {
    let chars: Vec<char> = source.chars().collect();
    let raw = tokenize_chars(&chars, 0, 1)?;
    Ok(coalesce_strings(raw))
}

fn tokenize_chars(chars: &[char], depth: usize, mut line: usize) -> Result<Vec<Token>, String> {
    let mut out = Vec::new();
    let mut pos = 0;
    while pos < chars.len() {
        let ch = chars[pos];
        if ch == '\\' && matches!(chars.get(pos + 1), Some('\n' | '\r')) {
            pos += 2;
            if chars.get(pos - 1) == Some(&'\r') && chars.get(pos) == Some(&'\n') {
                pos += 1;
            }
            line += 1;
            continue;
        }
        if ch == '\n' {
            out.push(Token {
                kind: TokenKind::Newline,
                line,
            });
            line += 1;
            pos += 1;
            continue;
        }
        if ch.is_whitespace() {
            pos += 1;
            continue;
        }
        if ch == '#' {
            while chars.get(pos).is_some_and(|c| *c != '\n') {
                pos += 1;
            }
            continue;
        }
        if let Some((raw, fstr, plen)) = string_prefix(chars, pos) {
            pos = lex_string(chars, pos + plen, raw, fstr, depth, &mut line, &mut out)?;
            continue;
        }
        if ch == '_' || ch.is_alphabetic() {
            let start = pos;
            pos += 1;
            while chars
                .get(pos)
                .is_some_and(|c| *c == '_' || c.is_alphanumeric())
            {
                pos += 1;
            }
            out.push(Token {
                kind: TokenKind::Ident(chars[start..pos].iter().collect()),
                line,
            });
            continue;
        }
        let kind = match ch {
            '.' => TokenKind::Dot,
            '(' => TokenKind::LParen,
            ')' => TokenKind::RParen,
            ',' => TokenKind::Comma,
            '*' => TokenKind::Star,
            '+' => TokenKind::Plus,
            ';' => TokenKind::Semi,
            '=' if chars.get(pos + 1) != Some(&'=') => TokenKind::Eq,
            '=' => {
                pos += 1;
                TokenKind::Other
            }
            _ => TokenKind::Other,
        };
        out.push(Token { kind, line });
        pos += 1;
    }
    Ok(out)
}

fn string_prefix(chars: &[char], pos: usize) -> Option<(bool, bool, usize)> {
    let c0 = *chars.get(pos)?;
    if matches!(c0, '\'' | '"') {
        return Some((false, false, 0));
    }
    let c1 = *chars.get(pos + 1)?;
    if matches!(c1, '\'' | '"') {
        return match c0.to_ascii_lowercase() {
            'r' => Some((true, false, 1)),
            'f' => Some((false, true, 1)),
            'b' | 'u' => Some((false, false, 1)),
            _ => None,
        };
    }
    let c2 = *chars.get(pos + 2)?;
    if matches!(c2, '\'' | '"') {
        return match (c0.to_ascii_lowercase(), c1.to_ascii_lowercase()) {
            ('r', 'b') | ('b', 'r') => Some((true, false, 2)),
            ('r', 'f') | ('f', 'r') => Some((true, true, 2)),
            _ => None,
        };
    }
    None
}

fn lex_string(
    chars: &[char],
    quote_pos: usize,
    raw: bool,
    fstr: bool,
    depth: usize,
    line: &mut usize,
    out: &mut Vec<Token>,
) -> Result<usize, String> {
    let quote = chars[quote_pos];
    let triple =
        chars.get(quote_pos + 1) == Some(&quote) && chars.get(quote_pos + 2) == Some(&quote);
    let mut pos = quote_pos + if triple { 3 } else { 1 };
    let mut buf = String::new();
    let mut is_start = true;
    let mut chunk_line = *line;

    while pos < chars.len() {
        let closing = if triple {
            chars.get(pos) == Some(&quote)
                && chars.get(pos + 1) == Some(&quote)
                && chars.get(pos + 2) == Some(&quote)
        } else {
            chars[pos] == quote
        };
        if closing {
            pos += if triple { 3 } else { 1 };
            break;
        }
        let ch = chars[pos];
        if ch == '\\' {
            pos = decode_escape(chars, pos, raw, line, &mut buf);
            continue;
        }
        if fstr && ch == '{' {
            if chars.get(pos + 1) == Some(&'{') {
                buf.push('{');
                pos += 2;
                continue;
            }
            if depth >= MAX_FSTRING_DEPTH {
                return Err(format!("line {line}: nested f-string depth limit exceeded"));
            }
            out.push(Token {
                kind: TokenKind::StringLit {
                    value: std::mem::take(&mut buf),
                    is_start,
                },
                line: chunk_line,
            });
            is_start = false;
            let expr_line = *line;
            let (end, inner_chars) = extract_fexpr(chars, pos + 1, line);
            out.extend(tokenize_chars(&inner_chars, depth + 1, expr_line)?);
            chunk_line = *line;
            pos = end;
            continue;
        }
        if fstr && ch == '}' && chars.get(pos + 1) == Some(&'}') {
            buf.push('}');
            pos += 2;
            continue;
        }
        if ch == '\n' {
            *line += 1;
        }
        buf.push(ch);
        pos += 1;
    }
    out.push(Token {
        kind: TokenKind::StringLit {
            value: buf,
            is_start,
        },
        line: chunk_line,
    });
    Ok(pos)
}

fn decode_escape(
    chars: &[char],
    pos: usize,
    raw: bool,
    line: &mut usize,
    buf: &mut String,
) -> usize {
    let Some(&next) = chars.get(pos + 1) else {
        buf.push('\\');
        return pos + 1;
    };
    if raw {
        if next == '\n' {
            *line += 1;
        }
        buf.push('\\');
        buf.push(next);
        return pos + 2;
    }
    match next {
        '\n' => {
            *line += 1;
            pos + 2
        }
        'n' => {
            buf.push('\n');
            pos + 2
        }
        'r' => {
            buf.push('\r');
            pos + 2
        }
        't' => {
            buf.push('\t');
            pos + 2
        }
        '\\' | '\'' | '"' => {
            buf.push(next);
            pos + 2
        }
        'x' => decode_hex(chars, pos + 2, 2, buf),
        'u' => decode_hex(chars, pos + 2, 4, buf),
        'U' => decode_hex(chars, pos + 2, 8, buf),
        '0'..='7' => {
            let mut end = pos + 1;
            let mut val = 0u32;
            while end < pos + 4 && chars.get(end).is_some_and(|c| matches!(c, '0'..='7')) {
                val = val * 8 + (chars[end] as u32 - '0' as u32);
                end += 1;
            }
            if let Some(c) = char::from_u32(val) {
                buf.push(c);
            }
            end
        }
        other => {
            buf.push('\\');
            buf.push(other);
            pos + 2
        }
    }
}

fn decode_hex(chars: &[char], start: usize, digits: usize, buf: &mut String) -> usize {
    if let Some(slice) = chars.get(start..start + digits) {
        let s: String = slice.iter().collect();
        if let Ok(code) = u32::from_str_radix(&s, 16)
            && let Some(c) = char::from_u32(code)
        {
            buf.push(c);
            return start + digits;
        }
    }
    buf.push('\\');
    start
}

fn extract_fexpr(chars: &[char], mut pos: usize, line: &mut usize) -> (usize, Vec<char>) {
    let mut depth = 1usize;
    let mut expr = Vec::new();
    let mut in_quote: Option<char> = None;
    while pos < chars.len() {
        let ch = chars[pos];
        if ch == '\n' {
            *line += 1;
        }
        if let Some(q) = in_quote {
            expr.push(ch);
            pos += 1;
            if ch == '\\' && pos < chars.len() {
                if chars[pos] == '\n' {
                    *line += 1;
                }
                expr.push(chars[pos]);
                pos += 1;
            } else if ch == q {
                in_quote = None;
            }
            continue;
        }
        if matches!(ch, '\'' | '"') {
            in_quote = Some(ch);
            expr.push(ch);
            pos += 1;
            continue;
        }
        if ch == '{' {
            depth += 1;
            expr.push(ch);
            pos += 1;
            continue;
        }
        if ch == '}' {
            depth -= 1;
            pos += 1;
            if depth == 0 {
                break;
            }
            expr.push(ch);
            continue;
        }
        expr.push(ch);
        pos += 1;
    }
    (pos, expr)
}

fn coalesce_strings(raw: Vec<Token>) -> Vec<Token> {
    let mut out: Vec<Token> = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        if let TokenKind::StringLit { value, is_start } = &raw[i].kind {
            let mut merged = value.clone();
            let start_flag = *is_start;
            let line = raw[i].line;
            i += 1;
            loop {
                if let Some(TokenKind::StringLit {
                    value: next,
                    is_start: true,
                }) = raw.get(i).map(|t| &t.kind)
                {
                    merged.push_str(next);
                    i += 1;
                    continue;
                }
                if matches!(raw.get(i).map(|t| &t.kind), Some(TokenKind::Plus))
                    && let Some(TokenKind::StringLit {
                        value: next,
                        is_start: true,
                    }) = raw.get(i + 1).map(|t| &t.kind)
                {
                    merged.push_str(next);
                    i += 2;
                    continue;
                }
                break;
            }
            out.push(Token {
                kind: TokenKind::StringLit {
                    value: merged,
                    is_start: start_flag,
                },
                line,
            });
            continue;
        }
        out.push(raw[i].clone());
        i += 1;
    }
    out
}
