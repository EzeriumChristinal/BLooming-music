//! Multi-artist splitting.
//!
//! Music tags frequently credit several artists in a single string:
//! "A & B", "A, B", "A feat. B", "A x B", "A / B", "A and B".
//! This module splits those into individual, trimmed artist names so each
//! artist gets proper indexing and their own library page.
//!
//! Rules:
//! - Split on the common separators below, but only when they appear as
//!   standalone tokens (surrounded by whitespace or string edges) so that
//!   names like "AC/DC" or "Simon & Garfunkel"... are handled deliberately:
//!   "&" and "and" DO split (they denote collaboration); "/" only splits
//!   when surrounded by spaces so "AC/DC" stays intact.
//! - "feat.", "ft.", "featuring", "with", "x" (as standalone token) split.
//! - The primary artist is everything before a "feat." segment: featured
//!   artists are still indexed (multi-artist support) but the track's
//!   `album_artist`/sort logic can treat them separately if needed.
//! - "Various Artists" and similar compilation markers are preserved as-is.

use regex::Regex;
use std::sync::OnceLock;

/// Compilation / placeholder artist names that must never be split.
const PRESERVE_EXACT: &[&str] = &[
    "various artists",
    "various",
    "unknown artist",
    "unknown",
    "no artist",
    "none",
    "instrumental",
    "multiple artists",
    "various - various artists",
];

fn separator_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // Order matters: longest/most specific first.
        // \s+ boundaries keep "AC/DC" and "24/7" intact.
        Regex::new(
            r"(?i)\s+(?:feat\.?|ft\.?|featuring|with|vs\.?|and|&|x|/)\s+|\s*[,;]\s*",
        )
        .unwrap()
    })
}

fn is_preserved(name: &str) -> bool {
    let lower = name.trim().to_lowercase();
    PRESERVE_EXACT.iter().any(|p| *p == lower)
}

/// Split a raw artist tag into individual artist names.
///
/// Returns at least one entry (the trimmed input, or "Unknown") so callers
/// never have to handle an empty vec.
pub fn split_artists(raw: &str) -> Vec<String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return vec!["Unknown".to_string()];
    }
    if is_preserved(raw) {
        return vec![canonical_artist_name(raw)];
    }

    let parts: Vec<String> = separator_regex()
        .split(raw)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(canonical_artist_name)
        .collect();

    if parts.is_empty() {
        vec![canonical_artist_name(raw)]
    } else {
        parts
    }
}

/// Split all artist fields of a track (primary + contributors) into one
/// deduplicated, order-preserving list.
pub fn split_artists_multi(raw_values: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for raw in raw_values {
        for name in split_artists(raw) {
            if !out.iter().any(|existing| existing.eq_ignore_ascii_case(&name)) {
                out.push(name);
            }
        }
    }
    if out.is_empty() {
        out.push("Unknown".to_string());
    }
    out
}

/// Normalize whitespace and title-case-ish cleanup without destroying
/// intentional capitalization (e.g. "MC", "DJ").
fn canonical_artist_name(name: &str) -> String {
    name.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The primary artist of a raw tag: the segment before any feature credit.
/// "A feat. B" -> "A"; "A & B" -> "A" is NOT applied here (both are main).
pub fn primary_artist(raw: &str) -> String {
    static FEAT_RE: OnceLock<Regex> = OnceLock::new();
    let re = FEAT_RE.get_or_init(|| {
        Regex::new(r"(?i)\s+(?:feat\.?|ft\.?|featuring)\s+").unwrap()
    });
    let head = re.split(raw.trim()).next().unwrap_or(raw).trim();
    if head.is_empty() {
        "Unknown".to_string()
    } else {
        canonical_artist_name(head)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_ampersand() {
        assert_eq!(split_artists("A & B"), vec!["A", "B"]);
    }

    #[test]
    fn splits_comma() {
        assert_eq!(split_artists("A, B, C"), vec!["A", "B", "C"]);
    }

    #[test]
    fn splits_featuring() {
        assert_eq!(split_artists("A feat. B"), vec!["A", "B"]);
        assert_eq!(split_artists("A featuring B"), vec!["A", "B"]);
        assert_eq!(split_artists("A ft B"), vec!["A", "B"]);
    }

    #[test]
    fn keeps_ac_dc_intact() {
        assert_eq!(split_artists("AC/DC"), vec!["AC/DC"]);
    }

    #[test]
    fn splits_spaced_slash() {
        assert_eq!(split_artists("A / B"), vec!["A", "B"]);
    }

    #[test]
    fn preserves_various_artists() {
        assert_eq!(split_artists("Various Artists"), vec!["Various Artists"]);
    }

    #[test]
    fn empty_is_unknown() {
        assert_eq!(split_artists(""), vec!["Unknown"]);
        assert_eq!(split_artists("   "), vec!["Unknown"]);
    }

    #[test]
    fn multi_dedupes_case_insensitively() {
        let raw = vec!["A & B".to_string(), "a, C".to_string()];
        assert_eq!(split_artists_multi(&raw), vec!["A", "B", "C"]);
    }

    #[test]
    fn primary_artist_before_feature() {
        assert_eq!(primary_artist("A feat. B"), "A");
        assert_eq!(primary_artist("A & B"), "A & B");
    }

    #[test]
    fn splits_and() {
        assert_eq!(split_artists("Tom and Jerry"), vec!["Tom", "Jerry"]);
    }
}
