//! Queue state models — Rust port of the app's `QueuePosition` and the
//! occurrence-key logic of `QueueSnapshot`/`QueueSong`.
//!
//! Media3 keeps a fixed structural order of timeline **indices**; shuffle
//! mode changes the visual **positions**. `QueuePosition` translates between
//! the two coordinate systems. Occurrence keys let the UI distinguish
//! duplicate occurrences of the same song in a queue.

use crate::shuffle::INDEX_UNSET;

/// Translation between visual queue positions and structural timeline indices.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueuePosition {
    /// Current visual position in the queue.
    pub current: i32,
    /// `indices_in_timeline[position]` = structural index at that position.
    indices_in_timeline: Vec<i32>,
}

impl QueuePosition {
    pub fn new(current: i32, indices_in_timeline: Vec<i32>) -> Self {
        Self {
            current,
            indices_in_timeline,
        }
    }

    /// A position in an empty or uninitialized queue.
    pub fn undefined() -> Self {
        Self::new(INDEX_UNSET, Vec::new())
    }

    /// Visual position of the item immediately preceding `current`.
    pub fn previous(&self) -> i32 {
        self.current - 1
    }

    /// Visual position of the item immediately following `current`.
    pub fn next(&self) -> i32 {
        self.current + 1
    }

    /// Copy with `current` set to the visual position of `index`.
    pub fn set_current_index(&self, index: i32) -> Self {
        Self::new(
            self.position_for_index(index),
            self.indices_in_timeline.clone(),
        )
    }

    /// Map a structural timeline index to its visual position, or -1 when the
    /// index is not in the queue.
    pub fn position_for_index(&self, index: i32) -> i32 {
        self.indices_in_timeline
            .iter()
            .position(|&i| i == index)
            .map(|p| p as i32)
            .unwrap_or(-1)
    }

    /// Map a visual position to its structural index, or `INDEX_UNSET` when
    /// the position is out of bounds.
    pub fn index_for_position(&self, position: i32) -> i32 {
        if position < 0 {
            return INDEX_UNSET;
        }
        self.indices_in_timeline
            .get(position as usize)
            .copied()
            .unwrap_or(INDEX_UNSET)
    }

    pub fn indices_in_timeline(&self) -> &[i32] {
        &self.indices_in_timeline
    }
}

/// A queue entry key: song id plus its occurrence number, so duplicate songs
/// in a queue remain distinguishable (Kotlin `QueueSong.key = id to count`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct QueueKey {
    pub song_id: i64,
    pub occurrence: usize,
}

/// Assign occurrence keys to a list of song ids, preserving order.
/// `["A", "A", "B", "A"]` -> `[(A,0), (A,1), (B,0), (A,2)]`.
pub fn occurrence_keys(song_ids: &[i64]) -> Vec<QueueKey> {
    let mut occurrences: std::collections::HashMap<i64, usize> = Default::default();
    song_ids
        .iter()
        .map(|&id| {
            let count = occurrences.get(&id).copied().unwrap_or(0);
            occurrences.insert(id, count + 1);
            QueueKey {
                song_id: id,
                occurrence: count,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_between_positions_and_indices() {
        // Timeline [A(0), B(1), C(2)], shuffled visual order [B, C, A].
        let pos = QueuePosition::new(0, vec![1, 2, 0]);
        assert_eq!(pos.position_for_index(1), 0);
        assert_eq!(pos.position_for_index(0), 2);
        assert_eq!(pos.position_for_index(99), -1);
        assert_eq!(pos.index_for_position(0), 1);
        assert_eq!(pos.index_for_position(2), 0);
        assert_eq!(pos.index_for_position(3), INDEX_UNSET);
        assert_eq!(pos.index_for_position(-1), INDEX_UNSET);
    }

    #[test]
    fn current_previous_next() {
        let pos = QueuePosition::new(2, vec![1, 2, 0]);
        assert_eq!(pos.previous(), 1);
        assert_eq!(pos.next(), 3);
    }

    #[test]
    fn set_current_index_follows_shuffle() {
        let pos = QueuePosition::new(0, vec![1, 2, 0]);
        let updated = pos.set_current_index(0);
        assert_eq!(updated.current, 2);
        assert_eq!(updated.indices_in_timeline(), &[1, 2, 0]);
    }

    #[test]
    fn undefined_position() {
        let pos = QueuePosition::undefined();
        assert_eq!(pos.current, INDEX_UNSET);
        assert_eq!(pos.index_for_position(0), INDEX_UNSET);
        assert_eq!(pos.position_for_index(0), -1);
    }

    #[test]
    fn occurrence_keys_distinguish_duplicates() {
        let keys = occurrence_keys(&[10, 10, 20, 10]);
        assert_eq!(
            keys,
            vec![
                QueueKey {
                    song_id: 10,
                    occurrence: 0
                },
                QueueKey {
                    song_id: 10,
                    occurrence: 1
                },
                QueueKey {
                    song_id: 20,
                    occurrence: 0
                },
                QueueKey {
                    song_id: 10,
                    occurrence: 2
                },
            ]
        );
        assert!(occurrence_keys(&[]).is_empty());
    }
}
