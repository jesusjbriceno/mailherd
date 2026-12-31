//! Minimal From header normalization.
//!
//! These rules intentionally mirror the Gmail connector (`crates/gmail/src/lib.rs`)
//! so both providers report the same sender address. The function is duplicated
//! here because the Gmail implementation is private to its crate and this task
//! must not edit `crates/gmail`.

/// Extracts and normalizes the single From header from a raw header block.
/// Invalid bytes and malformed headers yield `None`.
pub(crate) fn parse_from_header_block(header: &[u8]) -> Option<String> {
    let value = extract_from_header(header)?;
    let raw = std::str::from_utf8(&value).ok()?;
    parse_sender(raw)
}

fn extract_from_header(header: &[u8]) -> Option<Vec<u8>> {
    let mut fields: Vec<(&[u8], Vec<u8>)> = Vec::new();
    let mut index = 0usize;
    while index < header.len() {
        let end = header[index..]
            .windows(2)
            .position(|window| window == b"\r\n")
            .map(|offset| index + offset);
        let (line, next) = match end {
            Some(end) => (&header[index..end], end + 2),
            None => (&header[index..], header.len()),
        };
        index = next;
        if line.is_empty() {
            break;
        }
        if line[0] == b' ' || line[0] == b'\t' {
            let (_, value) = fields.last_mut()?;
            value.extend_from_slice(b"\r\n");
            value.extend_from_slice(line);
            continue;
        }
        let colon = line.iter().position(|byte| *byte == b':')?;
        let name = &line[..colon];
        if name.is_empty() || name.iter().any(|byte| *byte == b' ' || *byte == b'\t') {
            return None;
        }
        let value = line[colon + 1..].to_vec();
        fields.push((name, value));
    }
    let mut from = None;
    let mut count = 0usize;
    for (name, value) in fields {
        if name.eq_ignore_ascii_case(b"From") {
            count += 1;
            if count == 1 {
                from = Some(value);
            }
        }
    }
    if count != 1 {
        return None;
    }
    from
}

fn parse_sender(raw: &str) -> Option<String> {
    let unfolded = unfold(raw)?;
    let cleaned = strip_comments(&unfolded)?;
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut in_quote = false;
    let mut escaped = false;
    let mut angle_start = None;
    let mut angle_end = None;
    let mut comma = false;
    for (index, ch) in trimmed.char_indices() {
        if in_quote {
            if escaped {
                escaped = false;
                continue;
            }
            match ch {
                '\\' => escaped = true,
                '"' => in_quote = false,
                _ => {}
            }
            continue;
        }
        match ch {
            '"' => in_quote = true,
            ',' => comma = true,
            '<' => {
                if angle_start.is_some() || angle_end.is_some() {
                    return None;
                }
                angle_start = Some(index);
            }
            '>' => {
                if angle_start.is_none() || angle_end.is_some() {
                    return None;
                }
                angle_end = Some(index);
            }
            _ => {}
        }
    }
    if in_quote || escaped {
        return None;
    }
    let addr = match (angle_start, angle_end) {
        (Some(start), Some(end)) if start < end => {
            let after = &trimmed[end + 1..];
            if !after.trim().is_empty() {
                return None;
            }
            // "Doe, Jane <a>" is one sender; "a@x, Jane <b>" is two.
            if comma && display_has_unquoted_at(&trimmed[..start]) {
                return None;
            }
            trimmed[start + 1..end].trim()
        }
        (None, None) if !comma => trimmed,
        _ => return None,
    };
    parse_addr_spec(addr)
}

fn display_has_unquoted_at(display: &str) -> bool {
    let mut in_quote = false;
    let mut escaped = false;
    for ch in display.chars() {
        if in_quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_quote = false;
            }
        } else if ch == '"' {
            in_quote = true;
        } else if ch == '@' {
            return true;
        }
    }
    false
}

fn unfold(raw: &str) -> Option<String> {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\r' || ch == '\n' {
            if ch == '\r' && chars.peek() == Some(&'\n') {
                chars.next();
            }
            match chars.peek() {
                Some(' ') | Some('\t') => {}
                _ => return None,
            }
        } else if ch.is_control() && ch != '\t' {
            return None;
        } else {
            out.push(ch);
        }
    }
    Some(out)
}

fn strip_comments(input: &str) -> Option<String> {
    let mut out = String::with_capacity(input.len());
    let mut in_quote = false;
    let mut escaped = false;
    let mut depth = 0usize;
    for ch in input.chars() {
        if in_quote {
            out.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_quote = false;
            }
            continue;
        }
        if depth > 0 {
            if escaped {
                escaped = false;
                continue;
            }
            match ch {
                '\\' => escaped = true,
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        out.push(' ');
                    }
                }
                _ => {}
            }
            continue;
        }
        match ch {
            '"' => {
                in_quote = true;
                out.push(ch);
            }
            '(' => depth = 1,
            ')' => return None,
            _ => out.push(ch),
        }
    }
    if depth != 0 || in_quote {
        return None;
    }
    Some(out)
}

fn parse_addr_spec(addr: &str) -> Option<String> {
    if addr.is_empty() || addr != addr.trim() {
        return None;
    }
    if !addr.is_ascii() || addr.chars().any(|ch| ch.is_ascii_control()) {
        return None;
    }
    let mut in_quote = false;
    let mut escaped = false;
    let mut at = None;
    for (index, ch) in addr.char_indices() {
        if in_quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_quote = false;
            }
            continue;
        }
        match ch {
            '"' => in_quote = true,
            '@' => {
                if at.is_some() {
                    return None;
                }
                at = Some(index);
            }
            _ => {}
        }
    }
    if in_quote || escaped || addr.len() > 254 {
        return None;
    }
    let at = at?;
    validate_local(&addr[..at])?;
    validate_domain(&addr[at + 1..])?;
    Some(addr.to_ascii_lowercase())
}

fn validate_local(local: &str) -> Option<()> {
    if local.is_empty() || local.len() > 64 {
        return None;
    }
    if local.starts_with('"') {
        if local.len() < 2 || !local.ends_with('"') {
            return None;
        }
        let mut escaped = false;
        for ch in local[1..local.len() - 1].chars() {
            if escaped {
                if ch.is_ascii_control() {
                    return None;
                }
                escaped = false;
                continue;
            }
            match ch {
                '\\' => escaped = true,
                '"' => return None,
                ch if ch.is_ascii_control() => return None,
                _ => {}
            }
        }
        if escaped {
            return None;
        }
        Some(())
    } else {
        if local.starts_with('.') || local.ends_with('.') || local.contains("..") {
            return None;
        }
        const ATEXT: &str = "!#$%&'*+-/=?^_`{|}~.";
        if local
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ATEXT.contains(ch))
        {
            Some(())
        } else {
            None
        }
    }
}

fn validate_domain(domain: &str) -> Option<()> {
    if domain.is_empty() || domain.len() > 255 {
        return None;
    }
    if domain.starts_with('[') && domain.ends_with(']') {
        let inner = &domain[1..domain.len() - 1];
        if inner.is_empty()
            || !inner
                .bytes()
                .all(|byte| byte.is_ascii_graphic() && byte != b'[' && byte != b']')
        {
            return None;
        }
        return Some(());
    }
    for label in domain.split('.') {
        if label.is_empty() || label.len() > 63 {
            return None;
        }
        if label.starts_with('-') || label.ends_with('-') {
            return None;
        }
        if !label
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        {
            return None;
        }
    }
    Some(())
}
