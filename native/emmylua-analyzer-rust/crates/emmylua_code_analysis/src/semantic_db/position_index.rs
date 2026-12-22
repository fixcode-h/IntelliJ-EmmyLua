//! IntelliJ-EmmyLua: compact lookup tables for `FileFacts`.
//!
//! A `HashMap<SemanticId, usize>` costs about 70 bytes per entry once the key,
//! the value, the control byte and the spare slots are counted, and a large
//! workspace keeps millions of them. The key is always a field of the element
//! it points at, so the table only needs the element's position: a sorted
//! array of `(key hash, position)` pairs, 8 bytes per entry. A lookup finds
//! the run with the key's hash and compares the elements themselves, which
//! also weeds out hash collisions.

use std::hash::{Hash, Hasher};

use rowan::TextSize;

pub(crate) fn key_hash<K: Hash + ?Sized>(key: &K) -> u32 {
    let mut hasher = rustc_hash::FxHasher::default();
    key.hash(&mut hasher);
    let hash = hasher.finish();
    (hash ^ (hash >> 32)) as u32
}

/// Open addressing with linear probing: each slot holds the key's hash and
/// the element's position (`EMPTY` when free), at most 60% full: about 13
/// bytes per entry, and a miss, which runs to the next free slot, takes about
/// four probes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct PositionIndex {
    slots: Box<[(u32, u32)]>,
}

const EMPTY: u32 = u32::MAX;

impl PositionIndex {
    /// Positions are inserted in the given order, and `candidates` yields the
    /// ones of one key in that order: a later entry probes past the earlier.
    pub(crate) fn build(keys: impl IntoIterator<Item = (u32, usize)>) -> Self {
        Self::insert_all(keys.into_iter().collect(), |_, _| false, false)
    }

    /// One position per key, for `find`: `same(a, b)` tells whether the
    /// elements at two positions have the same key, and of those the first
    /// (`keep_last` false) or the last one stays, as `HashMap::entry(..).or_insert`
    /// or `collect` would keep it.
    pub(crate) fn build_unique(
        keys: impl IntoIterator<Item = (u32, usize)>,
        same: impl Fn(usize, usize) -> bool,
        keep_last: bool,
    ) -> Self {
        Self::insert_all(keys.into_iter().collect(), same, keep_last)
    }

    fn insert_all(
        keys: Vec<(u32, usize)>,
        same: impl Fn(usize, usize) -> bool,
        keep_last: bool,
    ) -> Self {
        if keys.is_empty() {
            return Self::default();
        }
        let capacity = keys.len() + keys.len() * 2 / 3 + 1;
        let mut slots = vec![(0, EMPTY); capacity].into_boxed_slice();
        'keys: for (hash, position) in keys {
            let mut slot = home_slot(hash, capacity);
            while slots[slot].1 != EMPTY {
                let (h, existing) = slots[slot];
                if h == hash && same(existing as usize, position) {
                    if keep_last {
                        slots[slot].1 = position as u32;
                    }
                    continue 'keys;
                }
                slot = next_slot(slot, capacity);
            }
            slots[slot] = (hash, position as u32);
        }
        Self { slots }
    }

    /// The position kept for a key (`build_unique`): `matches` compares the
    /// element there, since different keys can share a hash.
    pub(crate) fn find(&self, hash: u32, matches: impl Fn(usize) -> bool) -> Option<usize> {
        self.candidates(hash).find(|&position| matches(position))
    }

    /// Positions whose key hashes to `hash`, in insertion order. Callers
    /// compare the elements: different keys can share a hash.
    pub(crate) fn candidates(&self, hash: u32) -> impl Iterator<Item = usize> + '_ {
        let capacity = self.slots.len();
        let mut slot = home_slot(hash, capacity);
        let mut done = capacity == 0;
        std::iter::from_fn(move || {
            while !done {
                let (h, position) = self.slots[slot];
                if position == EMPTY {
                    done = true;
                    break;
                }
                slot = next_slot(slot, capacity);
                if h == hash {
                    return Some(position as usize);
                }
            }
            None
        })
    }
}

fn home_slot(hash: u32, capacity: usize) -> usize {
    ((hash as u64 * capacity as u64) >> 32) as usize
}

fn next_slot(slot: usize, capacity: usize) -> usize {
    if slot + 1 == capacity { 0 } else { slot + 1 }
}

/// Positions by where the element starts, for elements that are mostly but not
/// always collected in source order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct StartIndex {
    starts: Box<[(TextSize, u32)]>,
}

impl StartIndex {
    pub(crate) fn build(starts: impl Iterator<Item = TextSize>) -> Self {
        let mut starts: Box<[_]> = starts.zip(0..).collect();
        starts.sort_by_key(|(start, _)| *start);
        Self { starts }
    }

    /// The positions of the elements that start at or before `offset`, the
    /// nearest first, and of those that start together the last one first.
    pub(crate) fn starting_until(&self, offset: TextSize) -> impl Iterator<Item = usize> + '_ {
        self.entries_until(offset)
            .map(|&(_, position)| position as usize)
    }

    /// The positions of the elements that start at `start`, the last one first.
    pub(crate) fn starting_at(&self, start: TextSize) -> impl Iterator<Item = usize> + '_ {
        self.entries_until(start)
            .take_while(move |(found, _)| *found == start)
            .map(|&(_, position)| position as usize)
    }

    fn entries_until(&self, offset: TextSize) -> impl Iterator<Item = &(TextSize, u32)> {
        let end = self.starts.partition_point(|(start, _)| *start <= offset);
        self.starts[..end].iter().rev()
    }
}

/// A declaration's visible range, for `FileFacts::find_visible_decl_before_offset`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct VisibleEntry {
    pub(crate) name_hash: u32,
    pub(crate) visible_from: u32,
    pub(crate) index: u32,
    pub(crate) visibility_end: u32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_index_lists_the_last_of_equal_starts_first() {
        let index = StartIndex::build([5, 1, 9, 5].into_iter().map(TextSize::new));
        let at = |start| index.starting_at(TextSize::new(start)).collect::<Vec<_>>();
        assert_eq!(at(5), vec![3, 0]);
        assert_eq!(at(1), vec![1]);
        assert_eq!(at(6), Vec::<usize>::new());
        let until = index.starting_until(TextSize::new(8)).collect::<Vec<_>>();
        assert_eq!(until, vec![3, 0, 1]);
    }

    #[test]
    fn candidates_are_the_positions_with_that_hash_in_insertion_order() {
        let index = PositionIndex::build([(7, 3), (2, 0), (7, 1), (9, 2), (15, 4)]);
        assert_eq!(index.candidates(7).collect::<Vec<_>>(), vec![3, 1]);
        assert_eq!(index.candidates(15).collect::<Vec<_>>(), vec![4]);
        assert_eq!(index.candidates(5).count(), 0);
        assert_eq!(index.candidates(9).collect::<Vec<_>>(), vec![2]);
        assert_eq!(PositionIndex::default().candidates(9).count(), 0);

        let keys = ["a", "b", "a", "c", "b"];
        let entries = keys.iter().enumerate().map(|(i, k)| (key_hash(*k), i));
        let same = |a: usize, b: usize| keys[a] == keys[b];
        let last = PositionIndex::build_unique(entries.clone(), same, true);
        let first = PositionIndex::build_unique(entries, same, false);
        let find = |index: &PositionIndex, key: &str| index.find(key_hash(key), |i| keys[i] == key);
        assert_eq!(find(&last, "a"), Some(2));
        assert_eq!(find(&last, "b"), Some(4));
        assert_eq!(find(&first, "a"), Some(0));
        assert_eq!(find(&first, "b"), Some(1));
        assert_eq!(find(&first, "c"), Some(3));
        assert_eq!(find(&first, "d"), None);
        assert_eq!(key_hash("abc"), key_hash(&smol_str::SmolStr::new("abc")));
    }
}
