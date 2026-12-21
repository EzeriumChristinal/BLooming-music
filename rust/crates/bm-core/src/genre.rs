//! Genre handling.
//!
//! Tags often carry several genres in one field ("Rock, Pop") or use
//! inconsistent casing ("rock" vs "Rock"). This module splits multi-genre
//! tags and normalizes them so genre indexing is consistent.
//!
//! Deliberately NOT split on "&" or "/" so "R&B" and similar stay intact.

use regex::Regex;
use std::collections::HashSet;
use std::sync::OnceLock;

fn split_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\s*[,;|]\s*").unwrap())
}

/// Normalize a single genre name: trim and collapse internal whitespace.
pub fn normalize_genre(name: &str) -> String {
    name.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Split a raw genre tag into individual normalized genres,
/// deduplicated case-insensitively (first-seen casing wins).
pub fn split_genres(raw: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for part in split_re().split(raw.trim()) {
        let name = normalize_genre(part);
        if name.is_empty() {
            continue;
        }
        if seen.insert(name.to_lowercase()) {
            out.push(name);
        }
    }
    out
}

/// Split and merge multiple raw genre fields into one deduplicated list.
pub fn split_genres_multi(raw_values: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for raw in raw_values {
        for name in split_genres(raw) {
            if seen.insert(name.to_lowercase()) {
                out.push(name);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_comma() {
        assert_eq!(split_genres("Rock, Pop"), vec!["Rock", "Pop"]);
    }

    #[test]
    fn keeps_r_and_b_intact() {
        assert_eq!(split_genres("R&B"), vec!["R&B"]);
    }

    #[test]
    fn dedupes_case_insensitively() {
        assert_eq!(split_genres("Rock, rock, ROCK"), vec!["Rock"]);
    }

    #[test]
    fn multi_merges() {
        let raw = vec!["Rock, Pop".to_string(), "pop, Jazz".to_string()];
        assert_eq!(split_genres_multi(&raw), vec!["Rock", "Pop", "Jazz"]);
    }

    #[test]
    fn empty_yields_empty() {
        assert!(split_genres("").is_empty());
        assert!(split_genres(" , ").is_empty());
    }
}
