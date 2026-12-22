//! Which tags a stream looks at: patterns over tag paths `Channel/Device/Tag` (RFC 0006 §3).

use serde::{Deserialize, Serialize};

/// Events a stream may trigger on or select (`event:<name>`).
pub const STREAM_EVENTS: &[&str] = &["device_status_changed"];
const MAX_PATTERNS: usize = 1000;
const MAX_PATTERN_LEN: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QualityFilter {
    /// Bad samples are delivered with their quality; the shape decides.
    #[default]
    Any,
    Good,
    NotBad,
}

/// What a stream looks at: patterns over tag paths `Channel/Device/Tag` (RFC 0006 §3).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SelectSpec {
    #[serde(default)]
    pub include: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclude: Vec<String>,
    /// Add the `_System` / `_Statistics` tags of the selected devices.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub system: bool,
    #[serde(default)]
    pub quality: QualityFilter,
}

impl SelectSpec {
    /// `at` ends in `.select`.
    pub(super) fn check(&self, at: &str) -> Result<(), String> {
        if self.include.len() > MAX_PATTERNS || self.exclude.len() > MAX_PATTERNS {
            return Err(format!("{at}: at most {MAX_PATTERNS} patterns per list"));
        }
        for (i, p) in self.include.iter().enumerate() {
            check_pattern(p).map_err(|e| format!("{at}.include[{i}]: {e}"))?;
        }
        for (i, p) in self.exclude.iter().enumerate() {
            check_pattern(p).map_err(|e| format!("{at}.exclude[{i}]: {e}"))?;
            if p.starts_with("event:") {
                return Err(format!("{at}.exclude[{i}]: events are selected, not excluded"));
            }
        }
        Ok(())
    }
}

/// One select pattern: a path pattern with an optional `group:` / `device:` / `event:` prefix.
pub(crate) fn check_pattern(p: &str) -> Result<(), String> {
    if p.trim().is_empty() {
        return Err("is empty".into());
    }
    if p.len() > MAX_PATTERN_LEN {
        return Err(format!("is longer than {MAX_PATTERN_LEN} characters"));
    }
    if p.chars().any(|c| c.is_control()) {
        return Err("contains a control character".into());
    }
    if let Some(name) = p.strip_prefix("event:") {
        return if STREAM_EVENTS.contains(&name) {
            Ok(())
        } else {
            Err(format!("names an unknown event {name:?} (known: {})", STREAM_EVENTS.join(", ")))
        };
    }
    let path = p.strip_prefix("group:").or_else(|| p.strip_prefix("device:")).unwrap_or(p);
    if path.is_empty() {
        return Err("has a prefix but no path".into());
    }
    for level in path.split('/') {
        if level.is_empty() {
            return Err("has an empty level (a leading, trailing or doubled '/')".into());
        }
        if level.contains("**") && level != "**" {
            return Err("uses '**' inside a level: '**' must be a whole level".into());
        }
    }
    Ok(())
}

/// One level of a pattern against one level of a path: `*` is any run of characters, `?` one character, the rest literal
/// (case-sensitive, as names are; RFC 0006, section 3).
fn level_matches(pattern: &str, level: &str) -> bool {
    let (p, l): (Vec<char>, Vec<char>) = (pattern.chars().collect(), level.chars().collect());
    // classic two-cursor wildcard match with one backtrack point
    let (mut pi, mut li, mut star, mut mark) = (0, 0, None, 0);
    while li < l.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == l[li]) && p[pi] != '*' {
            pi += 1;
            li += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = li;
            pi += 1;
        } else if let Some(sp) = star {
            pi = sp + 1;
            mark += 1;
            li = mark;
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|c| *c == '*')
}

/// Does the path pattern select `path`? Levels are separated by `/`: `*` and `?` match inside one level, a level that is
/// `**` matches any number of levels (also none). The `group:`, `device:` and `event:` prefixes are not handled here.
pub fn path_pattern_matches(pattern: &str, path: &str) -> bool {
    fn go(p: &[&str], s: &[&str]) -> bool {
        match (p.first(), s.first()) {
            (None, None) => true,
            (None, Some(_)) => false,
            (Some(&"**"), _) => go(&p[1..], s) || (!s.is_empty() && go(p, &s[1..])),
            (Some(_), None) => false,
            (Some(l), Some(x)) => level_matches(l, x) && go(&p[1..], &s[1..]),
        }
    }
    let (p, s): (Vec<&str>, Vec<&str>) = (pattern.split('/').collect(), path.split('/').collect());
    go(&p, &s)
}

/// Could some path below `prefix` (a channel or a device) be selected by the pattern? For a device that has no tag yet.
pub fn path_pattern_reaches(pattern: &str, prefix: &str) -> bool {
    fn go(p: &[&str], s: &[&str]) -> bool {
        match (p.first(), s.first()) {
            (_, None) => !p.is_empty(),
            (None, Some(_)) => false,
            (Some(&"**"), Some(_)) => go(&p[1..], s) || go(p, &s[1..]),
            (Some(l), Some(x)) => level_matches(l, x) && go(&p[1..], &s[1..]),
        }
    }
    let (p, s): (Vec<&str>, Vec<&str>) = (pattern.split('/').collect(), prefix.split('/').collect());
    go(&p, &s)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::samples::{problem, with};
    use super::*;

    #[test]
    fn path_patterns_follow_the_rfc() {
        let m = path_pattern_matches;
        assert!(m("Plant A/**", "Plant A/PLC1/T1") && m("Plant A/**", "Plant A/PLC1/G.T1"));
        assert!(m("Plant B/PLC1/FLOW_*", "Plant B/PLC1/FLOW_IN") && !m("Plant B/PLC1/FLOW_*", "Plant B/PLC1/OTHER"));
        assert!(!m("Plant A/*", "Plant A/PLC1/T1"), "* stays inside one level");
        assert!(m("Plant A/*/T?", "Plant A/PLC1/T1") && !m("Plant A/*/T?", "Plant A/PLC1/T12"));
        assert!(
            m("**/_Debug*", "Plant A/PLC1/_Debug7")
                && m("**/T1", "A/B/T1")
                && m("a/**/z", "a/z")
                && m("a/**/z", "a/b/c/z")
        );
        assert!(!m("plant a/**", "Plant A/PLC1/T1"), "case-sensitive");
        assert!(m("A/B/*x*y", "A/B/zzxqqy") && !m("A/B/*x*y", "A/B/zzyqqx") && m("A/B/a*", "A/B/a"));
        assert!(m("A/B/c.*", "A/B/c.t") && !m("A/B/c.*", "A/B/ct"), "a dot is a dot");
    }

    #[test]
    fn a_pattern_reaches_a_device_with_no_tag_yet() {
        let r = path_pattern_reaches;
        assert!(
            r("Plant A/**", "Plant A/PLC1") && r("Plant A/PLC1/*", "Plant A/PLC1") && r("*/PLC1/T", "Plant A/PLC1")
        );
        assert!(!r("Plant B/**", "Plant A/PLC1") && !r("Plant A/PLC2/*", "Plant A/PLC1"));
        assert!(!r("Plant A/PLC1", "Plant A/PLC1"), "a pattern that ends at the device names no tag below it");
    }

    #[test]
    fn patterns() {
        for ok in [
            "Plant A/**",
            "Plant A/PLC1/FLOW_*",
            "group:Plant A/PLC1/Pumps",
            "device:Plant A/PLC1",
            "a/?b/c",
            "event:device_status_changed",
        ] {
            check_pattern(ok).unwrap_or_else(|e| panic!("{ok}: {e}"));
        }
        for (bad, why) in [
            ("", "empty"),
            ("a//b", "empty level"),
            ("/a", "empty level"),
            ("a/", "empty level"),
            ("a/b**", "whole level"),
            ("group:", "no path"),
            ("event:nope", "unknown event"),
            ("a\nb", "control"),
        ] {
            let e = check_pattern(bad).expect_err(bad);
            assert!(e.contains(why), "{bad}: {e}");
        }
        assert!(problem(with(&["select", "exclude"], json!(["event:device_status_changed"]))).contains("not excluded"));
    }
}
