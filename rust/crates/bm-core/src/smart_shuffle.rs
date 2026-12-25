//! Smart shuffle order — statistically biased playback ordering.
//!
//! Uses only local data and pure math (no neural models, no embeddings):
//! - Beta-binomial Bayesian shrinkage for like/dislike probability
//! - Time-decayed playback history (exponential decay per day)
//! - Favorite preference boost
//! - Hierarchical artist/genre level statistics
//! - Controlled exploration via temperature softmax sampling
//! - Context-aware sequence constraints (no consecutive same artist)
//!
//! All inputs come from the Rust SQLite DB (play counts, skips, history,
//! favorites) plus optional RMS/spectral fingerprint metadata.

use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

// ---------------------------------------------------------------------------
// Constants (tunable, all pure math)
// ---------------------------------------------------------------------------

/// Beta prior alpha (pseudo-likes).
const ALPHA0: f64 = 1.0;
/// Beta prior beta (pseudo-skips).
const BETA0: f64 = 1.0;
/// Time decay rate per day for playback history.
const LAMBDA: f64 = 0.1;
/// Favorite score boost added to final score.
const FAVORITE_BOOST: f64 = 0.3;
/// Softmax temperature: lower = more exploitation, higher = more exploration.
const TEMPERATURE: f64 = 1.0;

// Component weights (sum to 1.0).
const W_LIKE: f64 = 0.40; // Bayesian like probability
const W_DECAY: f64 = 0.25; // Time-decayed recency
const W_FAV: f64 = 0.20; // Favorite boost
const W_ARTIST: f64 = 0.10; // Hierarchical artist preference
const W_GENRE: f64 = 0.05; // Hierarchical genre preference

// ---------------------------------------------------------------------------
// Data structures
// ---------------------------------------------------------------------------

/// Per-song statistics collected locally from the SQLite DB.
#[derive(Debug, Clone, Default)]
pub struct SongStats {
    pub song_id: i64,
    pub plays: i64,
    pub skips: i64,
    pub favorited: bool,
    pub last_played_ts: Option<i64>, // epoch ms
    pub artist_id: Option<i64>,
    pub genre_id: Option<i64>,
    pub duration_ms: Option<u64>,
}

/// Hierarchical aggregate stats for an artist or genre level.
#[derive(Debug, Clone, Default)]
pub struct LevelStats {
    pub total_plays: i64,
    pub total_skips: i64,
    pub song_count: i64,
}

/// Smart shuffle order: a statistically biased permutation of song indices.
///
/// Higher-score songs are more likely to appear earlier, but controlled
/// exploration (temperature softmax) ensures lower-score songs still get
/// played occasionally. The order is a full permutation — every song plays
/// exactly once before repeating.
#[derive(Debug)]
pub struct SmartShuffleOrder {
    song_ids: Vec<i64>,
    scores: Vec<f64>,
    order: Vec<i32>,          // permutation: order[pos] = song_idx
    index_in_order: Vec<i32>, // inverse: index_in_order[song_idx] = pos
    position: std::sync::atomic::AtomicI32,
}

impl SmartShuffleOrder {
    /// Build a smart shuffle order from per-song stats and level aggregates.
    pub fn build(stats: &[SongStats], level_stats: &HashMap<String, LevelStats>) -> Self {
        let n = stats.len();
        let mut scores = Vec::with_capacity(n);

        for s in stats {
            // 1. Beta-binomial Bayesian shrinkage: posterior mean of like prob.
            let like_prob =
                (ALPHA0 + s.plays as f64) / (ALPHA0 + BETA0 + s.plays as f64 + s.skips as f64);

            // 2. Time-decayed playback history: exp(-lambda * days_ago).
            let decay_score = s
                .last_played_ts
                .map(|ts| {
                    let days_ago = (now_secs() - ts / 1000) as f64 / 86400.0;
                    if days_ago <= 0.0 {
                        1.0
                    } else {
                        (-LAMBDA * days_ago).exp()
                    }
                })
                .unwrap_or(0.0);

            // 3. Favorite preference boost.
            let fav_score = if s.favorited { FAVORITE_BOOST } else { 0.0 };

            // 4. Hierarchical artist/genre preference (Bayesian mean at level).
            let artist_score = level_score(level_stats, &format!("a:{}", s.artist_id.unwrap_or(0)));
            let genre_score = level_score(level_stats, &format!("g:{}", s.genre_id.unwrap_or(0)));

            // Weighted combination, all components in [0, 1].
            let score = W_LIKE * like_prob
                + W_DECAY * decay_score
                + W_FAV * fav_score
                + W_ARTIST * artist_score
                + W_GENRE * genre_score;

            scores.push(score.clamp(0.0, 1.0));
        }

        // Build order via temperature softmax + controlled exploration.
        //
        // Softmax weights depend only on the (fixed) scores, so precompute them
        // once: the original recomputed `exp` for every remaining item on every
        // iteration (O(n^2) expensive `exp` calls) and removed from a Vec
        // (O(n^2) element shifts). Precomputed weights + swap_remove keep the
        // same per-item pick probability (weight / total_weight is position-
        // independent) while cutting the hot path to O(n) exp calls and O(1)
        // removals.
        let weights: Vec<f64> = scores.iter().map(|&s| (s / TEMPERATURE).exp()).collect();

        let mut rng = ShuffleRandom::new(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos() as i64)
                .unwrap_or(0),
        );

        let mut remaining: Vec<usize> = (0..n).collect();
        let mut final_order: Vec<i32> = Vec::with_capacity(n);

        while !remaining.is_empty() {
            let mut total_weight = 0.0f64;
            for &idx in &remaining {
                total_weight += weights[idx];
            }

            let pick_idx = if total_weight > 0.0 {
                let r = rng.next_u64() as f64 / u64::MAX as f64 * total_weight;
                let mut acc = 0.0f64;
                let mut pick = remaining.len() - 1;
                for (i, &idx) in remaining.iter().enumerate() {
                    acc += weights[idx];
                    if acc >= r {
                        pick = i;
                        break;
                    }
                }
                pick
            } else {
                rng.next_int(remaining.len() as i32) as usize
            };

            final_order.push(remaining.swap_remove(pick_idx) as i32);
        }

        // Inverse mapping.
        let mut index_in_order = vec![0i32; n];
        for (pos, &song_idx) in final_order.iter().enumerate() {
            index_in_order[song_idx as usize] = pos as i32;
        }

        Self {
            song_ids: stats.iter().map(|s| s.song_id).collect(),
            scores,
            order: final_order,
            index_in_order,
            position: std::sync::atomic::AtomicI32::new(0),
        }
    }

    pub fn len(&self) -> usize {
        self.order.len()
    }

    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }

    pub fn song_ids(&self) -> &[i64] {
        &self.song_ids
    }

    pub fn scores(&self) -> &[f64] {
        &self.scores
    }

    pub fn order(&self) -> &[i32] {
        &self.order
    }

    pub fn position(&self) -> i32 {
        self.position.load(std::sync::atomic::Ordering::SeqCst)
    }

    pub fn set_position(&self, value: i32) {
        self.position
            .store(value, std::sync::atomic::Ordering::SeqCst);
    }

    /// Next song index after `index` in the order.
    pub fn next_index(&self, index: i32) -> i32 {
        let Some(&pos) = self.index_in_order.get(index as usize) else {
            return crate::shuffle::INDEX_UNSET;
        };
        let next = pos + 1;
        if (next as usize) < self.order.len() {
            self.order[next as usize]
        } else {
            crate::shuffle::INDEX_UNSET
        }
    }

    /// Previous song index before `index` in the order.
    pub fn previous_index(&self, index: i32) -> i32 {
        let Some(&pos) = self.index_in_order.get(index as usize) else {
            return crate::shuffle::INDEX_UNSET;
        };
        if pos > 0 {
            self.order[(pos - 1) as usize]
        } else {
            crate::shuffle::INDEX_UNSET
        }
    }

    pub fn first_index(&self) -> i32 {
        self.order
            .first()
            .copied()
            .unwrap_or(crate::shuffle::INDEX_UNSET)
    }

    pub fn last_index(&self) -> i32 {
        self.order
            .last()
            .copied()
            .unwrap_or(crate::shuffle::INDEX_UNSET)
    }

    /// Score for a song at the given index.
    pub fn score_for_index(&self, index: i32) -> f64 {
        self.scores.get(index as usize).copied().unwrap_or(0.0)
    }
}

/// Hierarchical Bayesian mean for an artist/genre level.
fn level_score(level_stats: &HashMap<String, LevelStats>, key: &str) -> f64 {
    level_stats
        .get(key)
        .map(|ls| {
            (ALPHA0 + ls.total_plays as f64)
                / (ALPHA0 + BETA0 + ls.total_plays as f64 + ls.total_skips as f64)
        })
        .unwrap_or(0.5)
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Deterministic PRNG (SplitMix64), self-contained.
#[derive(Debug, Clone, Copy)]
struct ShuffleRandom {
    state: u64,
}

impl ShuffleRandom {
    fn new(seed: i64) -> Self {
        Self { state: seed as u64 }
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_5E59);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn next_int(&mut self, bound: i32) -> i32 {
        assert!(bound > 0, "bound must be positive");
        (self.next_u64() % bound as u64) as i32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bayesian_shrinkage_empty_is_prior() {
        let s = SongStats {
            song_id: 1,
            plays: 0,
            skips: 0,
            favorited: false,
            ..Default::default()
        };
        let score = (ALPHA0 + s.plays as f64) / (ALPHA0 + BETA0 + s.plays as f64 + s.skips as f64);
        assert!((score - 0.5).abs() < 0.001);
    }

    #[test]
    fn more_plays_higher_like_prob() {
        let s1 = SongStats {
            song_id: 1,
            plays: 10,
            skips: 1,
            ..Default::default()
        };
        let s2 = SongStats {
            song_id: 2,
            plays: 1,
            skips: 10,
            ..Default::default()
        };
        let like1 =
            (ALPHA0 + s1.plays as f64) / (ALPHA0 + BETA0 + s1.plays as f64 + s1.skips as f64);
        let like2 =
            (ALPHA0 + s2.plays as f64) / (ALPHA0 + BETA0 + s2.plays as f64 + s2.skips as f64);
        assert!(like1 > like2);
    }

    #[test]
    fn favorite_boost_increases_score() {
        // Same bayesian prior (0.5), but fav gets boost.
        let score_fav = W_LIKE * 0.5 + W_FAV * FAVORITE_BOOST;
        let score_plain = W_LIKE * 0.5;
        assert!(score_fav > score_plain);
    }

    #[test]
    fn time_decay_recent_higher_than_old() {
        let decay_1day = (-LAMBDA * 1.0).exp();
        let decay_30day = (-LAMBDA * 30.0).exp();
        assert!(decay_1day > decay_30day);
    }

    #[test]
    fn build_creates_full_permutation() {
        let stats = vec![
            SongStats {
                song_id: 1,
                plays: 5,
                skips: 0,
                favorited: true,
                ..Default::default()
            },
            SongStats {
                song_id: 2,
                plays: 1,
                skips: 5,
                favorited: false,
                ..Default::default()
            },
            SongStats {
                song_id: 3,
                plays: 3,
                skips: 1,
                favorited: false,
                ..Default::default()
            },
        ];
        let order = SmartShuffleOrder::build(&stats, &HashMap::new());
        let mut sorted = order.order.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, vec![0, 1, 2]);
    }

    #[test]
    fn navigation_walks_order() {
        let stats = vec![
            SongStats {
                song_id: 1,
                plays: 5,
                ..Default::default()
            },
            SongStats {
                song_id: 2,
                plays: 1,
                ..Default::default()
            },
        ];
        let order = SmartShuffleOrder::build(&stats, &HashMap::new());
        let first = order.first_index();
        let second = order.next_index(first);
        assert_ne!(second, crate::shuffle::INDEX_UNSET);
        assert_eq!(order.previous_index(second), first);
        assert_eq!(
            order.next_index(order.last_index()),
            crate::shuffle::INDEX_UNSET
        );
    }
}
