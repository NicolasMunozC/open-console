//! Plain-text cleanup for untrusted store text: strips HTML/scripts, decodes
//! character entities once, normalizes control whitespace and bounds length.

/// Invisible direction/format characters that must never reach display text.
/// Zero-width non-joiner/joiner (U+200C/U+200D) are kept for joining scripts.
pub(crate) fn is_invisible_format(ch: char) -> bool {
    matches!(
        ch,
        '\u{061C}'
            | '\u{200B}'
            | '\u{200E}'
            | '\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Short plain rendering of untrusted input for error messages.
pub(crate) fn bounded_echo(value: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for ch in value.chars().take(max_chars) {
        if ch.is_control() || is_invisible_format(ch) {
            out.push(' ');
        } else {
            out.push(ch);
        }
    }
    out
}

/// Quote one shell word so both bash and fish produce the exact original
/// bytes. Inside single quotes fish treats backslash as an escape, so both
/// `'` and `\` close the quotes, emit an escaped character outside them and
/// reopen the single quotes.
pub(crate) fn shell_quote(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('\'');
    for ch in value.chars() {
        match ch {
            '\'' => out.push_str("'\\''"),
            '\\' => out.push_str("'\\\\'"),
            other => out.push(other),
        }
    }
    out.push('\'');
    out
}

/// Quote only when the value is not safe to paste unquoted in bash and fish.
pub(crate) fn shell_quote_if_needed(value: &str) -> String {
    let safe = !value.is_empty()
        && value
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || "_@%+=:,./-".contains(ch));
    if safe {
        value.to_string()
    } else {
        shell_quote(value)
    }
}

/// Escape control characters for one terminal line; returns whether anything
/// was escaped (so callers can say a copied value is not exact).
pub(crate) fn escape_terminal_controls(value: &str) -> (String, bool) {
    use std::fmt::Write;
    let mut out = String::with_capacity(value.len());
    let mut changed = false;
    for ch in value.chars() {
        if !ch.is_control() {
            out.push(ch);
            continue;
        }
        changed = true;
        match ch {
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other => {
                let _ = write!(out, "\\u{{{:x}}}", other as u32);
            }
        }
    }
    (out, changed)
}

fn find_ci_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .position(|window| window.eq_ignore_ascii_case(needle))
}

fn starts_with_ci(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.len() >= needle.len() && haystack[..needle.len()].eq_ignore_ascii_case(needle)
}

fn strip_tags(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0usize;
    while cursor < bytes.len() {
        if bytes[cursor] == b'<' {
            let rest = &bytes[cursor..];
            let close_needle = if starts_with_ci(rest, b"<script") {
                Some(b"</script".as_slice())
            } else if starts_with_ci(rest, b"<style") {
                Some(b"</style".as_slice())
            } else {
                None
            };
            if let Some(close_needle) = close_needle {
                let Some(open_end_rel) = rest.iter().position(|&byte| byte == b'>') else {
                    break;
                };
                let open_end = cursor + open_end_rel + 1;
                let Some(close_rel) = find_ci_bytes(&bytes[open_end..], close_needle) else {
                    break;
                };
                let close_abs = open_end + close_rel;
                let Some(close_end_rel) = bytes[close_abs..].iter().position(|&byte| byte == b'>')
                else {
                    break;
                };
                cursor = close_abs + close_end_rel + 1;
                out.push(' ');
                continue;
            }
            let starts_tag = input[cursor + 1..]
                .chars()
                .next()
                .is_some_and(|next| next.is_ascii_alphabetic() || matches!(next, '/' | '!' | '?'));
            if starts_tag {
                let Some(end_rel) = bytes[cursor + 1..].iter().position(|&byte| byte == b'>')
                else {
                    break;
                };
                cursor = cursor + 1 + end_rel + 1;
                out.push(' ');
                continue;
            }
            out.push('<');
            cursor += 1;
            continue;
        }
        let ch = input[cursor..].chars().next().expect("char at boundary");
        out.push(ch);
        cursor += ch.len_utf8();
    }
    out
}

fn decode_entity(entity: &str) -> Option<char> {
    match entity {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" | "#39" => Some('\''),
        "nbsp" => Some(' '),
        "ndash" => Some('–'),
        "mdash" => Some('—'),
        "hellip" => Some('…'),
        "copy" => Some('©'),
        "reg" => Some('®'),
        "trade" => Some('™'),
        "lsquo" => Some('‘'),
        "rsquo" => Some('’'),
        "ldquo" => Some('“'),
        "rdquo" => Some('”'),
        "laquo" => Some('«'),
        "raquo" => Some('»'),
        "bull" => Some('•'),
        value if value.starts_with("#x") || value.starts_with("#X") => {
            u32::from_str_radix(&value[2..], 16)
                .ok()
                .and_then(char::from_u32)
        }
        value if value.starts_with('#') => value[1..].parse::<u32>().ok().and_then(char::from_u32),
        _ => None,
    }
}

fn decode_entities(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0usize;
    while cursor < bytes.len() {
        if bytes[cursor] == b'&' {
            let after = &bytes[cursor + 1..];
            if let Some(semi_rel) = after.iter().take(13).position(|&byte| byte == b';') {
                let semi = cursor + 1 + semi_rel;
                let candidate = &input[cursor + 1..semi];
                if candidate.is_ascii() {
                    if let Some(ch) = decode_entity(candidate) {
                        out.push(ch);
                        cursor = semi + 1;
                        continue;
                    }
                }
            }
            out.push('&');
            cursor += 1;
            continue;
        }
        let ch = input[cursor..].chars().next().expect("char at boundary");
        out.push(ch);
        cursor += ch.len_utf8();
    }
    out
}

/// Convert untrusted HTML-ish store text to bounded plain text.
pub fn plain_text(input: &str, max_chars: usize) -> String {
    let stripped = strip_tags(input);
    let decoded = decode_entities(&stripped);
    let sanitized = strip_tags(&decoded);
    let mut out = String::new();
    let mut last_space = true;
    let mut count = 0usize;
    for ch in sanitized.chars() {
        if is_invisible_format(ch) {
            continue;
        }
        let normalized = if ch.is_control() || ch.is_whitespace() {
            ' '
        } else {
            ch
        };
        if normalized == ' ' {
            if !last_space {
                out.push(' ');
                last_space = true;
                count += 1;
            }
        } else {
            out.push(normalized);
            last_space = false;
            count += 1;
        }
        if count >= max_chars {
            break;
        }
    }
    out.trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::{escape_terminal_controls, plain_text, shell_quote, shell_quote_if_needed};
    use std::process::Command;
    use std::time::{Duration, Instant};

    fn shell_printf(shell: &str, quoted: &str) -> Option<Vec<u8>> {
        match Command::new(shell)
            .args(["-c", &format!("printf %s {quoted}")])
            .output()
        {
            Ok(output) => {
                assert!(
                    output.status.success(),
                    "{shell} failed: {}",
                    String::from_utf8_lossy(&output.stderr)
                );
                Some(output.stdout)
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
            Err(err) => panic!("cannot run {shell}: {err}"),
        }
    }

    #[test]
    fn shell_quote_gives_the_exact_bytes_in_bash_and_fish() {
        let tricky = [
            "",
            "plain",
            "a b",
            "a'b",
            "a\\b",
            "a\\\\b",
            "C:\\games\\",
            "\\\\server\\share",
            "foo'\\bar\\",
            "line\nbreak",
            "tab\tx",
            "$HOME `echo x` \"quoted\" !",
        ];
        for value in tricky {
            let quoted = shell_quote(value);
            let compatible = shell_quote_if_needed(value);
            for shell in ["bash", "fish"] {
                if let Some(out) = shell_printf(shell, &quoted) {
                    assert_eq!(
                        out,
                        value.as_bytes(),
                        "{shell} quote mismatch for {value:?}: {quoted}"
                    );
                } else {
                    assert_eq!(shell, "fish", "bash must be installed");
                }
                if let Some(out) = shell_printf(shell, &compatible) {
                    assert_eq!(
                        out,
                        value.as_bytes(),
                        "{shell} compatible quote mismatch for {value:?}: {compatible}"
                    );
                }
            }
            let (escaped, changed) = escape_terminal_controls(value);
            assert_eq!(changed, value.chars().any(char::is_control));
            assert!(!escaped.chars().any(char::is_control), "{escaped:?}");
        }
    }

    #[test]
    fn plain_text_handles_worst_case_256kb_linearly() {
        let block = "<script>x</script>";
        let mut input = String::with_capacity(256 * 1024);
        while input.len() + block.len() <= 256 * 1024 {
            input.push_str(block);
        }
        let started = Instant::now();
        let output = plain_text(&input, 2000);
        let elapsed = started.elapsed();
        assert!(output.is_empty(), "unexpected content: {output:?}");
        assert!(
            elapsed < Duration::from_millis(150),
            "plain_text took {elapsed:?} on 256 KB"
        );
    }
}
