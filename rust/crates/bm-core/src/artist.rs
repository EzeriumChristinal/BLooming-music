//! Multi-artist splitting.
//!
//! Splits multi-artist tag strings ("A & B", "A, B", "A feat. B", ...) into
//! individual names so each artist gets indexed separately.
//!
//! Rules:
//! - Split on common separators only when they appear as standalone tokens
//!   (surrounded by whitespace or string edges). This keeps "AC/DC" intact.
//!   "&" and "and" split (collaboration); "/" splits only with spaces.
//! - "feat.", "ft.", "featuring", "with", "x" split as standalone tokens.
//!   Primary artist is everything before "feat."; featured artists are still
//!   indexed separately.
//! - "Various Artists" and similar compilation markers are preserved as-is.

use regex::Regex;
use std::collections::HashSet;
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
        // s+ boundaries keep "AC/DC" and "24/7" intact.
        Regex::new(r"(?i)\s+(?:feat.?|ft.?|featuring|with|vs.?|and|&|x|/)\s+|\s*[,;\n\t\r]\s*").unwrap()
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
    let mut seen: HashSet<String> = HashSet::new();
    for raw in raw_values {
        for name in split_artists(raw) {
            let key = name.to_lowercase();
            if seen.insert(key.clone()) {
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
    let re = FEAT_RE.get_or_init(|| Regex::new(r"(?i)\s+(?:feat.?|ft.?|featuring)\s+").unwrap());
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

    #[test]
    fn splits_semicolon() {
        assert_eq!(split_artists("DJ Snake; Lil Jon"), vec!["DJ Snake", "Lil Jon"]);
        assert_eq!(split_artists("DJ Snake;Lil Jon"), vec!["DJ Snake", "Lil Jon"]);
        assert_eq!(split_artists("A; B; C"), vec!["A", "B", "C"]);
    }

    #[test]
    fn splits_semicolon_multi() {
        let raw = vec!["DJ Snake; Lil Jon".to_string(), "A, B".to_string()];
        assert_eq!(split_artists_multi(&raw), vec!["DJ Snake", "Lil Jon", "A", "B"]);
    }

    #[test]
    fn splits_newline() {
        assert_eq!(split_artists("DJ Snake\nLil Jon"), vec!["DJ Snake", "Lil Jon"]);
        assert_eq!(split_artists("A\nB\nC"), vec!["A", "B", "C"]);
    }

    #[test]
    fn splits_tab() {
        assert_eq!(split_artists("DJ Snake\tLil Jon"), vec!["DJ Snake", "Lil Jon"]);
        assert_eq!(split_artists("A\tB\tC"), vec!["A", "B", "C"]);
    }

    #[test]
    fn splits_crlf() {
        assert_eq!(split_artists("DJ Snake\r\nLil Jon"), vec!["DJ Snake", "Lil Jon"]);
    }

    #[test]
    fn splits_mixed_newline_and_semicolon() {
        assert_eq!(
            split_artists("DJ Snake; Lil Jon\nKanye West\tJay-Z"),
            vec!["DJ Snake", "Lil Jon", "Kanye West", "Jay-Z"],
        );
    }

    #[test]
    fn newline_does_not_split_ac_dc() {
        assert_eq!(split_artists("AC/DC"), vec!["AC/DC"]);
    }
}
