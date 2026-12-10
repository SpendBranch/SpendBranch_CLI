//! One fact per turn (its model, its folder, its speed), remembered with a bound.
use std::collections::{HashMap, VecDeque};

/// Turn to value, oldest forgotten first. Bounded so a resume state stays small.
#[derive(Default)]
pub(super) struct ByTurn<V = String> {
    pub(super) map: HashMap<String, V>,
    order: VecDeque<String>,
}

impl<V: Default> ByTurn<V> {
    const KEEP: usize = 4096;

    pub(super) fn from_pairs(pairs: Vec<(String, V)>) -> Self {
        let mut t = Self::default();
        for (turn, value) in pairs {
            t.insert(turn, value);
        }
        t
    }

    /// Like `insert`, but a turn that already has a value keeps it.
    pub(super) fn insert_first(&mut self, turn: &str, value: V) {
        if !self.map.contains_key(turn) {
            self.insert(turn.to_owned(), value);
        }
    }

    pub(super) fn insert(&mut self, turn: String, value: V) {
        if self.map.insert(turn.clone(), value).is_none() {
            self.order.push_back(turn);
            if self.order.len() > Self::KEEP
                && let Some(old) = self.order.pop_front()
            {
                self.map.remove(&old);
            }
        }
    }

    /// The most recent `RESUME_KEEP` turns, oldest first: what a saved state needs. A response
    /// of an older turn falls back to what was in force when it was written.
    pub(super) fn into_pairs(self) -> Vec<(String, V)> {
        const RESUME_KEEP: usize = 64;
        let skip = self.order.len().saturating_sub(RESUME_KEEP);
        let mut map = self.map;
        self.order
            .into_iter()
            .skip(skip)
            .filter_map(|t| map.remove(&t).map(|m| (t, m)))
            .collect()
    }
}
