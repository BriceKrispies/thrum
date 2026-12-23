//! Channel patterns (docs/motion-ir.md sections 5 and 6.1).
//!
//! A pattern is a channel id with `*` wildcards (`tail:*`, `leg.*.left/foot:pos.*`, `*:sway`)
//! and optionally a leading `@group` selector (`@ears:lift`, `@supports`). This crate has no
//! articulation, so group selectors are checked for syntax here and expanded by the caller;
//! [`matches`] handles wildcard patterns against names the caller supplies.

/// Why a pattern is malformed, or `Ok`.
pub fn check_pattern(pattern: &str) -> Result<(), String> {
    if pattern.is_empty() {
        return Err("the pattern is empty".into());
    }
    let body = pattern.strip_prefix('@').unwrap_or(pattern);
    if body.is_empty() {
        return Err(format!("`{pattern}` names no group"));
    }
    if body.contains('@') {
        return Err(format!("`{pattern}`: `@` may only start a pattern"));
    }
    if body.matches(':').count() > 1 {
        return Err(format!("`{pattern}` has more than one `:`"));
    }
    if let Some(c) = body.chars().find(|c| !(c.is_ascii_lowercase() || c.is_ascii_digit() || "_.-/*:".contains(*c))) {
        return Err(format!("`{pattern}` holds `{c}`"));
    }
    if body.starts_with(':') || body.ends_with(':') {
        return Err(format!("`{pattern}` has an empty control or component"));
    }
    Ok(())
}

/// True when the pattern uses a group selector, which needs an articulation to expand.
pub fn is_group_pattern(pattern: &str) -> bool {
    pattern.starts_with('@')
}

fn glob(p: &[u8], s: &[u8]) -> bool {
    match p.split_first() {
        None => s.is_empty(),
        Some((b'*', rest)) => {
            // `*` matches any run of characters within one side of the `:`.
            let mut i = 0;
            loop {
                if glob(rest, &s[i..]) {
                    return true;
                }
                if i >= s.len() || s[i] == b':' {
                    return false;
                }
                i += 1;
            }
        }
        Some((&c, rest)) => s.first() == Some(&c) && glob(rest, &s[1..]),
    }
}

/// True when the wildcard pattern matches the channel id. `*` matches any run of characters
/// other than `:`. Group patterns never match here.
pub fn matches(pattern: &str, channel: &str) -> bool {
    !is_group_pattern(pattern) && glob(pattern.as_bytes(), channel.as_bytes())
}

/// The number of non-wildcard characters, which ranks patterns that match one channel.
pub fn precedence(pattern: &str) -> usize {
    pattern.chars().filter(|&c| c != '*').count()
}

/// Of `patterns`, the one that applies to `channel`: the most non-wildcard characters, ties to
/// the lexicographically smaller pattern.
pub fn best_match<'a, I: IntoIterator<Item = &'a String>>(patterns: I, channel: &str) -> Option<&'a String> {
    patterns.into_iter().filter(|p| matches(p, channel)).min_by(|a, b| precedence(b).cmp(&precedence(a)).then_with(|| a.cmp(b)))
}
