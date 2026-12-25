//! Sorting support — a Rust port of the app's `SortCollator` and
//! `normalizeForSorting`.
//!
//! - `normalize_for_sorting` strips a leading article for the given language
//!   when the "ignore articles when sorting" preference is enabled (same
//!   article lists and anchored, case-insensitive regex as the original).
//! - `natural_compare` implements the original's numeric collation: runs of
//!   digits compare by numeric value ("Song 2" < "Song 10"), other text
//!   compares case-insensitively, with an original-string tie-break for
//!   determinism. Locale-specific collation (e.g. German umlauts) is
//!   approximated by Unicode-simple case folding rather than full ICU
//!   collation — a documented simplification.

use regex::Regex;
use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::OnceLock;

/// Articles removed from the start of names per language (same lists as the
/// Kotlin `ARTICLES_BY_LANGUAGE`).
fn articles_by_language() -> &'static HashMap<&'static str, Vec<&'static str>> {
    static MAP: OnceLock<HashMap<&'static str, Vec<&'static str>>> = OnceLock::new();
    MAP.get_or_init(|| {
        HashMap::from([
            ("en", vec!["the", "a", "an"]),
            ("es", vec!["el", "la", "los", "las", "un", "una"]),
            ("fr", vec!["le", "la", "les", "un", "une"]),
            ("de", vec!["der", "die", "das", "ein", "eine"]),
            ("it", vec!["il", "lo", "la", "l’", "i", "gli", "un", "una"]),
            ("pt", vec!["o", "a", "os", "as", "um", "uma"]),
            ("nl", vec!["de", "het", "een"]),
        ])
    })
}

fn articles_regex(language: &str) -> Option<&'static Regex> {
    static REGEXES: OnceLock<HashMap<&'static str, Regex>> = OnceLock::new();
    let map = REGEXES.get_or_init(|| {
        articles_by_language()
            .iter()
            .map(|(&lang, articles)| {
                let pattern = format!("(?i)^({})\\s+", articles.join("|"));
                (lang, Regex::new(&pattern).unwrap())
            })
            .collect()
    });
    map.get(language)
}

/// Port of `String.normalizeForSorting`: when `ignore_articles` is set and the
/// language has a known article list, trim the name and remove one leading
/// article plus following whitespace. Otherwise the name is returned unchanged.
pub fn normalize_for_sorting(name: &str, ignore_articles: bool, language: &str) -> String {
    if !ignore_articles {
        return name.to_string();
    }
    let Some(regex) = articles_regex(language) else {
        return name.to_string();
    };
    regex.replace(name.trim(), "").into_owned()
}

/// Compare two digit runs numerically without overflowing: fewer digits means
/// smaller number; equal length compares lexicographically. Leading zeros are
/// ignored for the length comparison.
fn compare_digit_runs(a: &str, b: &str) -> Ordering {
    let a_trim = a.trim_start_matches('0');
    let b_trim = b.trim_start_matches('0');
    if a_trim.len() != b_trim.len() {
        return a_trim.len().cmp(&b_trim.len());
    }
    a_trim.cmp(b_trim)
}

/// Natural comparison over already-lowercased strings, allocation-free:
/// iterates char indices directly and compares digit runs as string slices.
/// No tie-break on the original casing; callers add it when needed.
fn natural_compare_folded(a: &str, b: &str) -> Ordering {
    let mut ai = a.char_indices().peekable();
    let mut bi = b.char_indices().peekable();
    loop {
        match (ai.peek(), bi.peek()) {
            (Some(&(_, ca)), Some(&(_, cb))) => {
                if ca.is_ascii_digit() && cb.is_ascii_digit() {
                    let a_start = ai.peek().map(|&(idx, _)| idx).unwrap();
                    let b_start = bi.peek().map(|&(idx, _)| idx).unwrap();
                    while matches!(ai.peek(), Some(&(_, c)) if c.is_ascii_digit()) {
                        ai.next();
                    }
                    while matches!(bi.peek(), Some(&(_, c)) if c.is_ascii_digit()) {
                        bi.next();
                    }
                    let a_end = ai.peek().map(|&(idx, _)| idx).unwrap_or(a.len());
                    let b_end = bi.peek().map(|&(idx, _)| idx).unwrap_or(b.len());
                    let ord = compare_digit_runs(&a[a_start..a_end], &b[b_start..b_end]);
                    if ord != Ordering::Equal {
                        return ord;
                    }
                } else {
                    let ord = ca.cmp(&cb);
                    if ord != Ordering::Equal {
                        return ord;
                    }
                    ai.next();
                    bi.next();
                }
            }
            (Some(_), None) => return Ordering::Greater,
            (None, Some(_)) => return Ordering::Less,
            (None, None) => return Ordering::Equal,
        }
    }
}

/// Natural (numeric-aware), case-insensitive string comparison.
pub fn natural_compare(a: &str, b: &str) -> Ordering {
    natural_compare_folded(&a.to_lowercase(), &b.to_lowercase()).then_with(|| a.cmp(b))
}

/// Sort in place by name using natural comparison (port of `sortedByName`).
/// Sort key that orders with [`natural_compare`], for use with
/// `sort_by_cached_key`. Holds the lowercased form so comparisons do not
/// reallocate, plus the pre-lowercase string for the deterministic tie-break.
struct NaturalKey {
    folded: String,
    original: String,
}

impl NaturalKey {
    fn new(original: String) -> Self {
        let folded = original.to_lowercase();
        Self { folded, original }
    }
}

impl PartialEq for NaturalKey {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}
impl Eq for NaturalKey {}
impl PartialOrd for NaturalKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for NaturalKey {
    fn cmp(&self, other: &Self) -> Ordering {
        natural_compare_folded(&self.folded, &other.folded)
            .then_with(|| self.original.cmp(&other.original))
    }
}

pub fn sorted_by_name<T>(items: &mut [T], selector: impl Fn(&T) -> String) {
    items.sort_by_cached_key(|item| NaturalKey::new(selector(item)));
}

/// Sort in place by name after article normalization (port of
/// `sortedByMediaName`).
pub fn sorted_by_media_name<T>(
    items: &mut [T],
    selector: impl Fn(&T) -> String,
    ignore_articles: bool,
    language: &str,
) {
    items.sort_by_cached_key(|item| {
        NaturalKey::new(normalize_for_sorting(
            &selector(item),
            ignore_articles,
            language,
        ))
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_removes_english_article() {
        assert_eq!(normalize_for_sorting("The Beatles", true, "en"), "Beatles");
        assert_eq!(
            normalize_for_sorting("A Night at the Opera", true, "en"),
            "Night at the Opera"
        );
        assert_eq!(
            normalize_for_sorting("An American in Paris", true, "en"),
            "American in Paris"
        );
    }

    #[test]
    fn normalize_article_only_or_no_space_is_kept() {
        // The regex requires whitespace after the article.
        assert_eq!(normalize_for_sorting("The", true, "en"), "The");
        assert_eq!(
            normalize_for_sorting("The Beatles", false, "en"),
            "The Beatles"
        );
        assert_eq!(
            normalize_for_sorting("The Beatles", true, "xx"),
            "The Beatles"
        );
    }

    #[test]
    fn normalize_other_languages() {
        assert_eq!(normalize_for_sorting("El Paso", true, "es"), "Paso");
        assert_eq!(
            normalize_for_sorting("La Vie en rose", true, "fr"),
            "Vie en rose"
        );
        assert_eq!(normalize_for_sorting("Der Müller", true, "de"), "Müller");
        assert_eq!(
            normalize_for_sorting("Het Klokhuis", true, "nl"),
            "Klokhuis"
        );
        // Case-insensitive matching.
        assert_eq!(normalize_for_sorting("THE Beatles", true, "en"), "Beatles");
        // Leading and trailing whitespace is trimmed first.
        assert_eq!(
            normalize_for_sorting("  The Beatles  ", true, "en"),
            "Beatles"
        );
    }

    #[test]
    fn natural_compare_numeric_runs() {
        assert_eq!(natural_compare("Song 2", "Song 10"), Ordering::Less);
        assert_eq!(natural_compare("Song 10", "Song 2"), Ordering::Greater);
        assert_eq!(natural_compare("Track 1", "Track 1"), Ordering::Equal);
        // Case-insensitive primary comparison.
        assert_eq!(natural_compare("song 2", "Song 10"), Ordering::Less);
        // Very long digit runs do not overflow.
        assert_eq!(
            natural_compare("Track 99999999999999999999", "Track 100000000000000000000"),
            Ordering::Less
        );
    }

    #[test]
    fn natural_compare_prefix_and_tiebreak() {
        assert_eq!(natural_compare("Ab", "Abc"), Ordering::Less);
        // Numerically equal digit runs fall back to the original string.
        assert_eq!(natural_compare("Track 01", "Track 1"), Ordering::Less);
    }

    #[test]
    fn sorted_by_media_name_ignores_articles() {
        let mut names = vec![
            "The Beatles".to_string(),
            "Abbey Road".to_string(),
            "The Who".to_string(),
        ];
        sorted_by_media_name(&mut names, |n| n.clone(), true, "en");
        assert_eq!(names, vec!["Abbey Road", "The Beatles", "The Who"]);

        // Without article ignoring, "The ..." sorts under T.
        let mut names = vec!["The Beatles".to_string(), "Abbey Road".to_string()];
        sorted_by_media_name(&mut names, |n| n.clone(), false, "en");
        assert_eq!(names, vec!["Abbey Road", "The Beatles"]);
    }

    #[test]
    fn sorted_by_name_numeric_order() {
        let mut names = vec![
            "Song 10".to_string(),
            "Song 2".to_string(),
            "Song 1".to_string(),
        ];
        sorted_by_name(&mut names, |n| n.clone());
        assert_eq!(names, vec!["Song 1", "Song 2", "Song 10"]);
    }
}
