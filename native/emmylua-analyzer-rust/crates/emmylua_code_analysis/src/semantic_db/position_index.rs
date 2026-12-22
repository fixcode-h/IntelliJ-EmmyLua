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

use rowan::{TextRange, TextSize};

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
    /// For hashes that are all different.
    pub(crate) fn build(hashes: impl IntoIterator<Item = (u32, usize)>) -> Self {
        Self::insert_all(hashes.into_iter().collect(), |_, _| false, false)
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

    /// The position kept for a key: `matches` compares the element there, since
    /// different keys can share a hash.
    pub(crate) fn find(&self, hash: u32, matches: impl Fn(usize) -> bool) -> Option<usize> {
        self.candidates(hash).find(|&position| matches(position))
    }

    /// The value of a table built with `build`.
    pub(crate) fn get(&self, hash: u32) -> Option<usize> {
        self.candidates(hash).next()
    }

    fn candidates(&self, hash: u32) -> impl Iterator<Item = usize> + '_ {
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

/// Any number of positions per key. The positions of one hash are a run in
/// `positions`, or, when there is only one, stand in the table itself: a table
/// with thousands of fields is one owner, and as many slots with the same hash
/// would make every key around them probe past all of them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct MultiIndex {
    /// The start of the hash's run, or with `ONLY` its one position.
    runs: PositionIndex,
    /// The last position of a run is marked with `LAST`.
    positions: Box<[u32]>,
}

const ONLY: u32 = 1 << 31;
const LAST: u32 = 1 << 31;

impl MultiIndex {
    pub(crate) fn build(keys: impl IntoIterator<Item = (u32, usize)>) -> Self {
        let mut keys: Vec<(u32, usize)> = keys.into_iter().collect();
        keys.sort_unstable();
        let mut positions = Vec::new();
        let mut runs = Vec::new();
        for run in keys.chunk_by(|a, b| a.0 == b.0) {
            let hash = run[0].0;
            if let [(_, position)] = run {
                runs.push((hash, *position | ONLY as usize));
                continue;
            }
            runs.push((hash, positions.len()));
            positions.extend(run.iter().map(|(_, position)| *position as u32));
            if let Some(last) = positions.last_mut() {
                *last |= LAST;
            }
        }
        Self {
            runs: PositionIndex::build(runs),
            positions: positions.into_boxed_slice(),
        }
    }

    /// Positions whose key hashes to `hash`, in ascending order. Callers
    /// compare the elements: different keys can share a hash.
    pub(crate) fn candidates(&self, hash: u32) -> impl Iterator<Item = usize> + '_ {
        let mut next = self.runs.get(hash).map(|value| value as u32);
        std::iter::from_fn(move || {
            let value = next.take()?;
            if value & ONLY != 0 {
                return Some((value & !ONLY) as usize);
            }
            let position = self.positions[value as usize];
            if position & LAST == 0 {
                next = Some(value + 1);
            }
            Some((position & !LAST) as usize)
        })
    }
}

fn home_slot(hash: u32, capacity: usize) -> usize {
    ((hash as u64 * capacity as u64) >> 32) as usize
}

fn next_slot(slot: usize, capacity: usize) -> usize {
    if slot + 1 == capacity { 0 } else { slot + 1 }
}

/// Positions by the text range of the elements, which are mostly but not
/// always collected in source order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct StartIndex {
    starts: Box<[(TextSize, u32)]>,
    /// Whether a range starts inside another one (`[{ x = 1 }]` as a table key).
    nested: bool,
}

impl StartIndex {
    pub(crate) fn build(ranges: impl Iterator<Item = TextRange> + Clone) -> Self {
        let mut starts: Box<[_]> = ranges.clone().map(|range| range.start()).zip(0..).collect();
        starts.sort_by_key(|(start, _)| *start);
        let mut ranges: Vec<_> = ranges.collect();
        ranges.sort_by_key(|range| range.start());
        let mut end = TextSize::new(0);
        let nested = ranges.iter().any(|range| {
            let inside = range.start() < end;
            end = end.max(range.end());
            inside
        });
        Self { starts, nested }
    }

    /// The positions of the elements whose range may contain `offset`: the
    /// nearest first, and of those that start together the last one first.
    pub(crate) fn around(&self, offset: TextSize) -> impl Iterator<Item = usize> + '_ {
        let nearest = self.entries_until(offset).next().map(|(start, _)| *start);
        self.entries_until(offset)
            .take_while(move |(start, _)| self.nested || Some(*start) == nearest)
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
    fn start_index_finds_the_ranges_around_an_offset() {
        let range = |(start, end)| TextRange::new(start, end);
        let build = |ranges: &[(u32, u32)]| {
            let ranges = ranges.iter().map(|&(a, b)| (a.into(), b.into()));
            StartIndex::build(ranges.map(range))
        };
        let around =
            |index: &StartIndex, offset: u32| index.around(offset.into()).collect::<Vec<_>>();
        let apart = build(&[(5, 7), (1, 3), (9, 10)]);
        assert_eq!(around(&apart, 8), vec![0]);
        assert_eq!(around(&apart, 9), vec![2]);
        assert_eq!(around(&apart, 0), Vec::<usize>::new());
        let nested = build(&[(5, 20), (1, 3), (6, 8), (5, 20)]);
        assert_eq!(around(&nested, 10), vec![2, 3, 0, 1]);
        let at = nested.starting_at(5.into()).collect::<Vec<_>>();
        assert_eq!(at, vec![3, 0]);
        assert_eq!(nested.starting_at(7.into()).count(), 0);
    }

    #[test]
    fn candidates_are_the_positions_with_that_hash_in_order() {
        let index = MultiIndex::build([(7, 1), (2, 0), (7, 3), (9, 2), (15, 4), (7, 5)]);
        assert_eq!(index.candidates(7).collect::<Vec<_>>(), vec![1, 3, 5]);
        assert_eq!(index.candidates(15).collect::<Vec<_>>(), vec![4]);
        assert_eq!(index.candidates(5).count(), 0);
        assert_eq!(index.candidates(9).collect::<Vec<_>>(), vec![2]);
        assert_eq!(MultiIndex::default().candidates(9).count(), 0);
    }

    #[test]
    fn the_first_or_the_last_position_of_a_key_is_kept() {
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
