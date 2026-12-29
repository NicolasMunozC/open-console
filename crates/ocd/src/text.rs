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
    use super::plain_text;
    use std::time::{Duration, Instant};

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
