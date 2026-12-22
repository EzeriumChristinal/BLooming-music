//! Shuffle order engine — a Rust port of the app's `ImprovedShuffleOrder`.
//!
//! Supports the full ExoPlayer `ShuffleOrder` contract: next/previous
//! navigation, insertion, removal, movement and clearing, plus JSON
//! serialization compatible with the app's saved-queue format
//! (`{"data":[...],"seed":...}`).
//!
//! Notes:
//! - The PRNG is a self-contained SplitMix64 (deterministic per seed). It is
//!   not bit-compatible with `kotlin.random.Random`, but serialized orders
//!   store the full permutation in `data`, so restores are exact regardless.
//! - The RNG lives in a `Cell` so clone operations advance the original's
//!   state exactly like the Kotlin original's shared `Random` instance.
//! - Unlike the Kotlin original (which throws on out-of-range indices), index
//!   lookups return `INDEX_UNSET` instead of panicking — a deliberate
//!   robustness improvement for the FFI boundary.

use serde::{Deserialize, Serialize};
use std::cell::Cell;
use std::sync::atomic::{AtomicI32, Ordering};

/// Media3 `C.INDEX_UNSET` / `C.LENGTH_UNSET`.
pub const INDEX_UNSET: i32 = -1;

/// Self-contained deterministic PRNG (SplitMix64).
#[derive(Debug, Clone, Copy)]
pub struct ShuffleRandom {
    state: u64,
}

impl ShuffleRandom {
    pub fn new(seed: i64) -> Self {
        Self { state: seed as u64 }
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_5E59);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    pub fn next_long(&mut self) -> i64 {
        self.next_u64() as i64
    }

    /// Uniform int in `0..bound` (bound must be positive).
    pub fn next_int(&mut self, bound: i32) -> i32 {
        assert!(bound > 0, "bound must be positive");
        (self.next_u64() % bound as u64) as i32
    }
}

#[derive(Debug)]
pub struct ImprovedShuffleOrder {
    shuffled: Vec<i32>,
    index_in_shuffled: Vec<i32>,
    random: Cell<ShuffleRandom>,
    player_index: AtomicI32,
}

impl Clone for ImprovedShuffleOrder {
    fn clone(&self) -> Self {
        Self {
            shuffled: self.shuffled.clone(),
            index_in_shuffled: self.index_in_shuffled.clone(),
            random: Cell::new(self.random.get()),
            player_index: AtomicI32::new(self.player_index()),
        }
    }
}

impl ImprovedShuffleOrder {
    fn build(shuffled: Vec<i32>, random: ShuffleRandom) -> Self {
        let mut index_in_shuffled = vec![0; shuffled.len()];
        for (i, &value) in shuffled.iter().enumerate() {
            if let Some(slot) = index_in_shuffled.get_mut(value as usize) {
                *slot = i as i32;
            }
        }
        Self {
            shuffled,
            index_in_shuffled,
            random: Cell::new(random),
            player_index: AtomicI32::new(INDEX_UNSET),
        }
    }

    /// Restore from an explicit permutation + seed.
    pub fn from_shuffled(shuffled: Vec<i32>, seed: i64) -> Self {
        Self::build(shuffled, ShuffleRandom::new(seed))
    }

    /// Create a shuffled order of `length` items, rotated so `first_index`
    /// comes first (an out-of-range first index leaves the order unrotated).
    pub fn shuffled_with_first(first_index: i32, length: usize, seed: i64) -> Self {
        let mut random = ShuffleRandom::new(seed);
        let shuffled = calculate_shuffled_list(0, length, &mut random);
        let shuffled = rotate_to_first(shuffled, first_index);
        Self::build(shuffled, random)
    }

    pub fn shuffled_with_player(
        player_index: i32,
        first_index: i32,
        length: usize,
        seed: i64,
    ) -> Self {
        let order = Self::shuffled_with_first(first_index, length, seed);
        order.player_index.store(player_index, Ordering::SeqCst);
        order
    }

    /// Draw the next seed, advancing this order's RNG state (like Kotlin's
    /// shared `random.nextLong()`).
    fn next_seed(&self) -> i64 {
        let mut random = self.random.get();
        let seed = random.next_long();
        self.random.set(random);
        seed
    }

    fn next_int(&self, bound: i32) -> i32 {
        let mut random = self.random.get();
        let value = random.next_int(bound);
        self.random.set(random);
        value
    }

    pub fn len(&self) -> usize {
        self.shuffled.len()
    }

    pub fn is_empty(&self) -> bool {
        self.shuffled.is_empty()
    }

    pub fn player_index(&self) -> i32 {
        self.player_index.load(Ordering::SeqCst)
    }

    pub fn set_player_index(&self, value: i32) {
        self.player_index.store(value, Ordering::SeqCst);
    }

    pub fn next_index(&self, index: i32) -> i32 {
        let Some(&pos) = self.index_in_shuffled.get(index as usize) else {
            return INDEX_UNSET;
        };
        let next = pos + 1;
        if (next as usize) < self.shuffled.len() {
            self.shuffled[next as usize]
        } else {
            INDEX_UNSET
        }
    }

    pub fn previous_index(&self, index: i32) -> i32 {
        let Some(&pos) = self.index_in_shuffled.get(index as usize) else {
            return INDEX_UNSET;
        };
        if pos > 0 {
            self.shuffled[(pos - 1) as usize]
        } else {
            INDEX_UNSET
        }
    }

    pub fn last_index(&self) -> i32 {
        self.shuffled.last().copied().unwrap_or(INDEX_UNSET)
    }

    pub fn first_index(&self) -> i32 {
        self.shuffled.first().copied().unwrap_or(INDEX_UNSET)
    }

    pub fn shuffled(&self) -> &[i32] {
        &self.shuffled
    }

    pub fn clone_and_insert(&self, insertion_index: i32, insertion_count: usize) -> Self {
        if self.is_empty() && insertion_count > 0 {
            let mut start_index = self.player_index.swap(INDEX_UNSET, Ordering::SeqCst);
            if start_index == INDEX_UNSET {
                start_index = self.next_int(insertion_count as i32);
            }
            return Self::shuffled_with_first(start_index, insertion_count, self.next_seed());
        }

        let mut new_shuffled = vec![0i32; self.shuffled.len() + insertion_count];
        let pivot = if insertion_index < self.shuffled.len() as i32 {
            self.index_in_shuffled[insertion_index as usize]
        } else {
            self.index_in_shuffled.len() as i32
        };

        for (i, &value) in self.shuffled.iter().enumerate() {
            let mut current = value;
            if current > insertion_index {
                current += insertion_count as i32;
            }
            if i as i32 <= pivot {
                new_shuffled[i] = current;
            } else {
                new_shuffled[i + insertion_count] = current;
            }
        }
        if insertion_index < self.shuffled.len() as i32 {
            for i in 0..insertion_count {
                new_shuffled[(pivot as usize) + i + 1] = insertion_index + i as i32 + 1;
            }
        } else {
            for i in 0..insertion_count {
                new_shuffled[(pivot as usize) + i] = insertion_index + i as i32;
            }
        }
        Self::from_shuffled(new_shuffled, self.next_seed())
    }

    pub fn clone_and_remove(&self, index_from: i32, index_to_exclusive: i32) -> Self {
        let count = (index_to_exclusive - index_from) as usize;
        if count == self.shuffled.len() {
            return Self::shuffled_with_player(self.player_index(), 0, 0, self.next_seed());
        }
        let mut new_shuffled = vec![0i32; self.shuffled.len() - count];
        let mut found = 0usize;
        for (i, &value) in self.shuffled.iter().enumerate() {
            if value >= index_from && value < index_to_exclusive {
                found += 1;
            } else {
                new_shuffled[i - found] = if value >= index_from {
                    value - count as i32
                } else {
                    value
                };
            }
        }
        Self::from_shuffled(new_shuffled, self.next_seed())
    }

    pub fn clone_and_move(
        &self,
        index_from: i32,
        index_to_exclusive: i32,
        new_index_from: i32,
    ) -> Self {
        if self.is_empty() || (index_to_exclusive - index_from) <= 0 {
            return self.clone();
        }
        let mut new_shuffled = self.shuffled.clone();
        // Kotlin `remove(indexFrom)` on a MutableList<Int> removes the first
        // occurrence of the VALUE (remove(element)), not the element at that
        // position — removeAt would be a different call.
        if let Some(pos) = new_shuffled.iter().position(|&v| v == index_from) {
            new_shuffled.remove(pos);
        }
        for v in new_shuffled.iter_mut() {
            if *v > index_from {
                *v -= 1;
            }
        }
        for v in new_shuffled.iter_mut() {
            if *v >= new_index_from {
                *v += 1;
            }
        }
        let pos = match self.index_in_shuffled.get(new_index_from as usize) {
            Some(&pos) => pos as usize,
            // Out-of-range index: leave the order unchanged (defensive; the
            // Kotlin original would throw, but here we prefer not to panic at
            // the FFI boundary).
            None => return self.clone(),
        };
        new_shuffled.insert(pos, new_index_from);
        // Kotlin passes the same Random instance here (state shared, not reseeded).
        Self::build(new_shuffled, self.random.get())
    }

    pub fn clone_and_clear(&self) -> Self {
        self.clone_and_remove(0, self.shuffled.len() as i32)
    }

    // ------------------------------------------------------------------
    // Serialization
    // ------------------------------------------------------------------

    pub fn to_serialized(&self) -> SerializedOrder {
        SerializedOrder {
            data: Some(self.shuffled.clone()),
            seed: self.next_seed(),
        }
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(&self.to_serialized()).unwrap_or_default()
    }

    pub fn from_json(content: &str) -> anyhow::Result<SerializedOrder> {
        Ok(serde_json::from_str(content)?)
    }
}

/// Serialized form, JSON-compatible with the Kotlin `SerializedOrder`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SerializedOrder {
    #[serde(rename = "data")]
    pub data: Option<Vec<i32>>,
    #[serde(rename = "seed")]
    pub seed: i64,
}

impl SerializedOrder {
    pub fn to_shuffle_order(
        &self,
        first_index: i32,
        length: i64,
    ) -> anyhow::Result<ImprovedShuffleOrder> {
        match &self.data {
            None => {
                if first_index == INDEX_UNSET || length == INDEX_UNSET as i64 {
                    anyhow::bail!("Missing required firstIndex and/or length param");
                }
                Ok(ImprovedShuffleOrder::shuffled_with_first(
                    first_index,
                    length as usize,
                    self.seed,
                ))
            }
            Some(data) => Ok(ImprovedShuffleOrder::from_shuffled(data.clone(), self.seed)),
        }
    }
}

/// Inside-out Fisher-Yates producing a permutation of `offset..offset+length`.
fn calculate_shuffled_list(offset: i32, length: usize, random: &mut ShuffleRandom) -> Vec<i32> {
    let mut shuffled = vec![0i32; length];
    for i in 0..length {
        let swap_index = random.next_int(i as i32 + 1) as usize;
        shuffled[i] = shuffled[swap_index];
        shuffled[swap_index] = offset + i as i32;
    }
    shuffled
}

/// Rotate the permutation so `first_index` is first; out-of-range values are
/// ignored (the order is returned unrotated).
fn rotate_to_first(shuffled: Vec<i32>, first_index: i32) -> Vec<i32> {
    let fi = shuffled.iter().position(|&v| v == first_index);
    match fi {
        Some(pos) if pos > 0 => shuffled[pos..]
            .iter()
            .chain(shuffled[..pos].iter())
            .copied()
            .collect(),
        _ => shuffled,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn is_permutation(order: &ImprovedShuffleOrder, length: usize) {
        let mut sorted = order.shuffled().to_vec();
        sorted.sort_unstable();
        assert_eq!(sorted, (0..length as i32).collect::<Vec<_>>());
    }

    #[test]
    fn shuffled_is_permutation() {
        for seed in 0..10 {
            let order = ImprovedShuffleOrder::shuffled_with_first(INDEX_UNSET, 50, seed);
            is_permutation(&order, 50);
        }
    }

    #[test]
    fn first_index_is_rotated_to_front() {
        let order = ImprovedShuffleOrder::shuffled_with_first(7, 20, 42);
        assert_eq!(order.first_index(), 7);
        is_permutation(&order, 20);
    }

    #[test]
    fn out_of_range_first_index_leaves_order_unrotated() {
        let order = ImprovedShuffleOrder::shuffled_with_first(999, 20, 42);
        assert_ne!(order.first_index(), 999);
        is_permutation(&order, 20);
    }

    #[test]
    fn navigation_walks_the_permutation() {
        let order = ImprovedShuffleOrder::shuffled_with_first(INDEX_UNSET, 10, 7);
        let first = order.first_index();
        let second = order.next_index(first);
        assert_ne!(second, INDEX_UNSET);
        assert_eq!(order.previous_index(second), first);
        assert_eq!(order.previous_index(first), INDEX_UNSET);
        assert_eq!(order.next_index(order.last_index()), INDEX_UNSET);
        // Out-of-range index is safe (deviation from Kotlin's exception).
        assert_eq!(order.next_index(999), INDEX_UNSET);
    }

    #[test]
    fn insert_into_empty_uses_random_start() {
        let order = ImprovedShuffleOrder::from_shuffled(vec![], 1);
        let inserted = order.clone_and_insert(0, 5);
        assert_eq!(inserted.len(), 5);
        is_permutation(&inserted, 5);
    }

    #[test]
    fn insert_into_empty_uses_player_index() {
        let order = ImprovedShuffleOrder::from_shuffled(vec![], 1);
        order.set_player_index(3);
        let inserted = order.clone_and_insert(0, 5);
        assert_eq!(inserted.first_index(), 3);
        is_permutation(&inserted, 5);
        // playerIndex was consumed (exchanged to UNSET) on the original.
        assert_eq!(order.player_index(), INDEX_UNSET);
    }

    #[test]
    fn insert_in_middle_preserves_items() {
        let order = ImprovedShuffleOrder::shuffled_with_first(INDEX_UNSET, 10, 3);
        let inserted = order.clone_and_insert(4, 3);
        assert_eq!(inserted.len(), 13);
        let mut sorted = inserted.shuffled().to_vec();
        sorted.sort_unstable();
        assert_eq!(sorted, (0..13).collect::<Vec<_>>());
    }

    #[test]
    fn remove_range_renumbers() {
        let order = ImprovedShuffleOrder::shuffled_with_first(INDEX_UNSET, 10, 3);
        let removed = order.clone_and_remove(2, 5);
        assert_eq!(removed.len(), 7);
        let mut sorted = removed.shuffled().to_vec();
        sorted.sort_unstable();
        assert_eq!(sorted, (0..7).collect::<Vec<_>>());
    }

    #[test]
    fn remove_all_gives_empty() {
        let order = ImprovedShuffleOrder::shuffled_with_first(INDEX_UNSET, 10, 3);
        let cleared = order.clone_and_clear();
        assert!(cleared.is_empty());
        // playerIndex is preserved when clearing (Kotlin behavior).
        order.set_player_index(4);
        let cleared = order.clone_and_clear();
        assert_eq!(cleared.player_index(), 4);
    }

    #[test]
    fn move_keeps_permutation() {
        let order = ImprovedShuffleOrder::shuffled_with_first(INDEX_UNSET, 10, 3);
        let moved = order.clone_and_move(2, 5, 7);
        assert_eq!(moved.len(), 10);
        is_permutation(&moved, 10);
        // No-op moves return an equal order.
        let noop = order.clone_and_move(2, 2, 7);
        assert_eq!(noop.shuffled(), order.shuffled());
    }

    #[test]
    fn serialization_json_roundtrip() {
        let order = ImprovedShuffleOrder::shuffled_with_first(2, 10, 99);
        let json = order.to_json();
        let parsed = ImprovedShuffleOrder::from_json(&json).unwrap();
        let restored = parsed.to_shuffle_order(INDEX_UNSET, -1).unwrap();
        assert_eq!(restored.shuffled(), order.shuffled());
    }

    #[test]
    fn serialization_without_data_requires_params() {
        let parsed: SerializedOrder = serde_json::from_str("{\"data\":null,\"seed\":5}").unwrap();
        assert!(parsed.to_shuffle_order(INDEX_UNSET, -1).is_err());
        let order = parsed.to_shuffle_order(1, 10).unwrap();
        assert_eq!(order.len(), 10);
        assert_eq!(order.first_index(), 1);
    }

    #[test]
    fn json_shape_matches_kotlin() {
        let order = ImprovedShuffleOrder::shuffled_with_first(INDEX_UNSET, 3, 1);
        let json = order.to_json();
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert!(value.get("data").unwrap().is_array());
        assert!(value.get("seed").unwrap().is_i64());
    }

    #[test]
    fn same_seed_reproduces_same_order() {
        let a = ImprovedShuffleOrder::shuffled_with_first(INDEX_UNSET, 30, 12345);
        let b = ImprovedShuffleOrder::shuffled_with_first(INDEX_UNSET, 30, 12345);
        assert_eq!(a.shuffled(), b.shuffled());
    }
}
