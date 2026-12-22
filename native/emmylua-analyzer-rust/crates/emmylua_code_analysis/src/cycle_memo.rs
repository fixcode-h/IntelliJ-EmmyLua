//! IntelliJ-EmmyLua: memo for recursive queries that cut cycles.
//!
//! Inferring an expression or a function's return type asks the same question
//! about other expressions and functions. A question that is already being
//! answered gets no answer (`cut`). Without a memo every *path* through the
//! call graph is walked again: ten methods returning each other's results took
//! minutes (exponential), a `M.f1 = function() return M.f0() end` chain was
//! cubic.
//!
//! A result that met a cut above its own frame depends on who asked first, so
//! it cannot be kept as is. It is shared until the frame it was cut at has
//! finished, which bounds one outer question by the size of the graph instead
//! of its number of paths. Results that depend on no outer frame are kept.

use hashbrown::HashMap;
use std::hash::Hash;

/// No enclosing frame was cut.
const NO_CUT: usize = usize::MAX;

struct Entry<V> {
    value: V,
    /// Outermost active frame the result was cut at (`NO_CUT`: independent).
    cut: usize,
}

pub(crate) struct CycleMemo<K, V> {
    entries: HashMap<K, Entry<V>>,
    /// Questions being answered, with their frame number (outermost is 0).
    active: HashMap<K, usize>,
    /// Outermost frame the innermost active frame was cut at so far.
    cut: usize,
    /// Entries with a cut, in the order they were stored.
    dependent: Vec<K>,
}

/// State of the enclosing frame while an inner question is answered.
#[must_use = "pass it to `leave`"]
pub(crate) struct Frame {
    outer_cut: usize,
    first_dependent: usize,
}

impl<K, V> Default for CycleMemo<K, V> {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            active: HashMap::new(),
            cut: NO_CUT,
            dependent: Vec::new(),
        }
    }
}

impl<K: Clone + Eq + Hash, V: Clone> CycleMemo<K, V> {
    pub(crate) fn get(&mut self, key: &K) -> Option<V> {
        let entry = self.entries.get(key)?;
        self.cut = self.cut.min(entry.cut);
        Some(entry.value.clone())
    }

    /// Whether `key` is being answered; the asker's result then depends on it.
    pub(crate) fn cut_at(&mut self, key: &K) -> bool {
        let Some(frame) = self.active.get(key) else {
            return false;
        };
        self.cut = self.cut.min(*frame);
        true
    }

    /// The asker gave up for a reason outside the graph (stack budget): its
    /// result holds for the current outermost question only.
    pub(crate) fn cut_at_outermost(&mut self) {
        self.cut = 0;
    }

    pub(crate) fn enter(&mut self, key: K) -> Frame {
        let frame = self.active.len();
        if frame == 0 {
            self.cut = NO_CUT;
        }
        self.active.insert(key, frame);
        Frame {
            outer_cut: std::mem::replace(&mut self.cut, NO_CUT),
            first_dependent: self.dependent.len(),
        }
    }

    /// `value` is `None` when the result is not worth remembering (it belongs
    /// to one call site only).
    pub(crate) fn leave(&mut self, key: K, frame: Frame, value: Option<V>) {
        self.active.remove(&key);
        let own_frame = self.active.len();
        let cut = if self.cut < own_frame {
            self.cut
        } else {
            NO_CUT
        };
        if cut == NO_CUT {
            // Nothing outside is involved: whatever was cut at this frame was a
            // partial answer, ask again when it is needed on its own.
            for dependent in self.dependent.drain(frame.first_dependent..) {
                self.entries.remove(&dependent);
            }
        } else {
            // This frame was partial itself; the entries cut at it now depend
            // on the frame it was cut at.
            for dependent in &self.dependent[frame.first_dependent..] {
                if let Some(entry) = self.entries.get_mut(dependent) {
                    entry.cut = entry.cut.min(cut);
                }
            }
        }
        if let Some(value) = value {
            if cut != NO_CUT {
                self.dependent.push(key.clone());
            }
            self.entries.insert(key, Entry { value, cut });
        }
        self.cut = frame.outer_cut.min(cut);
    }

    /// Like `enter` for a query that may ask itself again on the way (it is not
    /// a cut point, only its result is shared). Finish with `share`.
    pub(crate) fn observe(&mut self) -> Frame {
        Frame {
            outer_cut: std::mem::replace(&mut self.cut, NO_CUT),
            first_dependent: self.dependent.len(),
        }
    }

    pub(crate) fn share(&mut self, key: K, frame: Frame, value: V) {
        // Without an active question there is nothing the result could depend on.
        let cut = if self.active.is_empty() {
            NO_CUT
        } else {
            self.cut
        };
        if cut != NO_CUT {
            self.dependent.push(key.clone());
        }
        self.entries.insert(key, Entry { value, cut });
        self.cut = frame.outer_cut.min(cut);
    }

    /// Whether no question is being answered.
    pub(crate) fn is_idle(&self) -> bool {
        self.active.is_empty()
    }

    pub(crate) fn retain(&mut self, keep: impl Fn(&V) -> bool) {
        self.entries.retain(|_, entry| keep(&entry.value));
    }
}

#[cfg(test)]
mod test {
    use super::*;

    #[test]
    fn independent_results_are_kept() {
        let mut memo = CycleMemo::default();
        let a = memo.enter(1);
        let b = memo.enter(2);
        memo.leave(2, b, Some("b"));
        memo.leave(1, a, Some("a"));
        assert_eq!(memo.get(&1), Some("a"));
        assert_eq!(memo.get(&2), Some("b"));
        assert!(memo.is_idle());
    }

    #[test]
    fn results_cut_at_an_outer_frame_live_until_it_finishes() {
        let mut memo = CycleMemo::default();
        // 1 -> 2 -> 3 -> {2, 1}: both 2 and 3 depend on 1.
        let a = memo.enter(1);
        let b = memo.enter(2);
        let c = memo.enter(3);
        assert!(memo.cut_at(&2));
        assert!(memo.cut_at(&1));
        memo.leave(3, c, Some("c"));
        memo.leave(2, b, Some("b"));
        assert!(memo.get(&2).is_some());
        assert!(memo.get(&3).is_some());
        memo.leave(1, a, Some("a"));
        assert!(memo.get(&1).is_some());
        assert!(memo.get(&2).is_none());
        assert!(memo.get(&3).is_none());
        assert!(memo.dependent.is_empty());
    }

    #[test]
    fn an_inner_cycle_does_not_depend_on_the_outer_frame() {
        let mut memo = CycleMemo::default();
        // 1 -> 2 <-> 3: the cycle does not involve 1.
        let a = memo.enter(1);
        let b = memo.enter(2);
        let c = memo.enter(3);
        assert!(memo.cut_at(&2));
        memo.leave(3, c, Some("c"));
        memo.leave(2, b, Some("b"));
        assert!(memo.get(&2).is_some(), "head of its own cycle");
        assert!(memo.get(&3).is_none());
        memo.leave(1, a, Some("a"));
        assert!(memo.get(&1).is_some());
    }

    #[test]
    fn an_entry_cut_at_an_inner_frame_moves_out_with_it() {
        let mut memo = CycleMemo::default();
        // 1 -> 2 -> 3 -> 2, then 2 -> 1: 3 only met 2, but 2 depends on 1.
        let a = memo.enter(1);
        let b = memo.enter(2);
        let c = memo.enter(3);
        assert!(memo.cut_at(&2));
        memo.leave(3, c, Some("c"));
        assert!(memo.cut_at(&1));
        memo.leave(2, b, Some("b"));
        assert_eq!(memo.entries[&3].cut, 0);
        memo.leave(1, a, Some("a"));
        assert!(memo.get(&3).is_none());
    }

    #[test]
    fn reading_a_dependent_entry_passes_the_dependency_on() {
        let mut memo = CycleMemo::default();
        // 1 -> 2 -> 1, then 1 -> 3 -> 2 (from the memo): 3 depends on 1 too.
        let a = memo.enter(1);
        let b = memo.enter(2);
        assert!(memo.cut_at(&1));
        memo.leave(2, b, Some("b"));
        let c = memo.enter(3);
        assert_eq!(memo.get(&2), Some("b"));
        memo.leave(3, c, Some("c"));
        memo.leave(1, a, Some("a"));
        assert!(memo.get(&3).is_none());
    }

    #[test]
    fn a_shared_result_lives_as_long_as_what_it_depends_on() {
        let mut memo = CycleMemo::default();
        let a = memo.enter(1);
        let free = memo.observe();
        memo.share(10, free, "free");
        let bound = memo.observe();
        assert!(memo.cut_at(&1));
        memo.share(11, bound, "bound");
        assert_eq!(memo.get(&11), Some("bound"));
        memo.leave(1, a, Some("a"));
        assert_eq!(memo.get(&10), Some("free"));
        assert!(memo.get(&11).is_none());
        assert!(memo.get(&1).is_some());
    }

    #[test]
    fn giving_up_only_holds_for_the_outermost_question() {
        let mut memo = CycleMemo::default();
        let a = memo.enter(1);
        let b = memo.enter(2);
        memo.cut_at_outermost();
        memo.leave(2, b, Some("b"));
        memo.leave(1, a, Some("a"));
        assert!(memo.get(&2).is_none());
        assert!(memo.get(&1).is_some());
    }
}
