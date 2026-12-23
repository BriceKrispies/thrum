//! Channel names, channel patterns and control selectors (`docs/articulation.md` section 7).

use crate::articulate::{Articulation, Component};

/// Every channel id of the articulation (`<control id>:<component>`), in control order.
pub fn channel_names(art: &Articulation) -> Vec<String> {
    art.controls.iter().flat_map(|c| c.components.iter().map(move |k| format!("{}:{}", c.id, k.name))).collect()
}

/// The component a channel id names.
pub fn describe_channel<'a>(art: &'a Articulation, name: &str) -> Option<&'a Component> {
    art.channel(name).map(|(_, k)| k)
}

/// True when a selection contains the pattern `!drivers` (evaluate without drivers).
pub fn excludes_drivers(patterns: &[&str]) -> bool {
    patterns.iter().any(|p| p.trim() == "!drivers")
}

/// `*` matches any run of characters; everything else matches itself.
fn glob(pattern: &[u8], text: &[u8]) -> bool {
    let (mut p, mut t) = (0usize, 0usize);
    let mut star: Option<(usize, usize)> = None;
    while t < text.len() {
        if p < pattern.len() && pattern[p] == b'*' {
            star = Some((p, t));
            p += 1;
        } else if p < pattern.len() && pattern[p] == text[t] {
            p += 1;
            t += 1;
        } else if let Some((sp, st)) = star {
            p = sp + 1;
            t = st + 1;
            star = Some((sp, st + 1));
        } else {
            return false;
        }
    }
    while p < pattern.len() && pattern[p] == b'*' {
        p += 1;
    }
    p == pattern.len()
}

/// Channels matching a pattern: `*` wildcards (`ear.*:lift`), or `@group` followed by an optional
/// component pattern (`@supports`, `@ears:lift`). `!drivers` is a flag, not a channel, and
/// matches nothing; so does a pattern that names nothing (a binding issue for the caller).
pub fn match_channels(art: &Articulation, pattern: &str) -> Vec<String> {
    let pattern = pattern.trim();
    if pattern == "!drivers" {
        return Vec::new();
    }
    if let Some(rest) = pattern.strip_prefix('@') {
        let (group, tail) = match rest.find(':') {
            Some(i) => (&rest[..i], &rest[i..]),
            None => (rest, ""),
        };
        let mut out = Vec::new();
        for id in art.group(group) {
            let Some(c) = art.control(id) else {
                continue;
            };
            for k in &c.components {
                let suffix = format!(":{}", k.name);
                if tail.is_empty() || glob(tail.as_bytes(), suffix.as_bytes()) {
                    out.push(format!("{id}{suffix}"));
                }
            }
        }
        return out;
    }
    channel_names(art).into_iter().filter(|c| glob(pattern.as_bytes(), c.as_bytes())).collect()
}

/// Control ids matching a selector: `@group`, or an id pattern with `*` wildcards.
pub fn match_controls(art: &Articulation, selector: &str) -> Vec<String> {
    let selector = selector.trim();
    if let Some(group) = selector.strip_prefix('@') {
        return art.group(group).iter().filter(|id| art.control(id).is_some()).cloned().collect();
    }
    art.controls.iter().filter(|c| glob(selector.as_bytes(), c.id.as_bytes())).map(|c| c.id.clone()).collect()
}
