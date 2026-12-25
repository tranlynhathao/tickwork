//! From an order number to the slot its order is in.
//!
//! One array of `(hash, slot)` pairs, probed one after the other, so that a lookup usually reads a
//! single cache line before the order itself. The number is not kept here: the order has it, and
//! whoever looks up says whether a slot's order is the one. Removing moves later entries back
//! instead of leaving a mark, so the table does not wear out over a day.

/// No slot is ever `u32::MAX`, so an entry of all ones is free.
const FREE: u64 = u64::MAX;

/// How many numbers in a row start next to each other, as a power of two.
const RUN: u32 = 2;

/// Numbers are handed out in order, so four in a row start side by side and new orders share a
/// cache line. The fours themselves are spread apart by a fixed odd factor. The low bits say which
/// of the four this one is.
fn hash(id: u64) -> u32 {
    let four = ((id >> RUN).wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 32) as u32;
    (four & !((1 << RUN) - 1)) | (id as u32 & ((1 << RUN) - 1))
}

pub(crate) struct Index {
    entries: Vec<u64>,
    /// The table has `1 << (32 - shift)` entries.
    shift: u32,
    len: usize,
}

impl Default for Index {
    fn default() -> Self {
        Index::sized(10)
    }
}

impl Index {
    /// `bits` must be more than [`RUN`].
    fn sized(bits: u32) -> Self {
        Index { entries: vec![FREE; 1 << bits], shift: 32 - bits, len: 0 }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Makes room for this many orders at no more than half full.
    pub fn reserve(&mut self, orders: usize) {
        let bits = (2 * (self.len + orders)).next_power_of_two().trailing_zeros().max(RUN + 1);
        if bits > 32 - self.shift {
            self.grow(bits);
        }
    }

    /// Where the search for a hash starts: its top bits pick the four, its low bits the one.
    #[inline]
    fn home(&self, hash: u32) -> usize {
        (((hash >> (self.shift + RUN)) << RUN) | (hash & ((1 << RUN) - 1))) as usize
    }

    /// Where in the table the order numbered `id` is, and its slot.
    #[inline]
    pub fn find(&self, id: u64, is_it: impl Fn(u32) -> bool) -> Option<(usize, u32)> {
        let (hash, mask) = (hash(id), self.entries.len() - 1);
        let mut at = self.home(hash);
        loop {
            let entry = self.entries[at];
            if entry == FREE {
                return None;
            }
            if (entry >> 32) as u32 == hash && is_it(entry as u32) {
                return Some((at, entry as u32));
            }
            at = (at + 1) & mask;
        }
    }

    /// `id` must not be there yet.
    #[inline]
    pub fn insert(&mut self, id: u64, slot: u32) {
        if 2 * (self.len + 1) > self.entries.len() {
            self.grow(33 - self.shift);
        }
        self.place(u64::from(hash(id)) << 32 | u64::from(slot));
        self.len += 1;
    }

    fn place(&mut self, entry: u64) {
        let mask = self.entries.len() - 1;
        let mut at = self.home((entry >> 32) as u32);
        while self.entries[at] != FREE {
            at = (at + 1) & mask;
        }
        self.entries[at] = entry;
    }

    /// Takes out the entry at `hole`, a place [`Index::find`] gave since the last change.
    #[inline]
    pub fn remove(&mut self, mut hole: usize) {
        let mask = self.entries.len() - 1;
        let mut at = hole;
        loop {
            at = (at + 1) & mask;
            let entry = self.entries[at];
            if entry == FREE {
                break;
            }
            // It may move back to the hole only if that does not put it before where it starts.
            let home = self.home((entry >> 32) as u32);
            if (at.wrapping_sub(home) & mask) >= (at.wrapping_sub(hole) & mask) {
                self.entries[hole] = entry;
                hole = at;
            }
        }
        self.entries[hole] = FREE;
        self.len -= 1;
    }

    fn grow(&mut self, bits: u32) {
        let old = std::mem::replace(self, Index::sized(bits));
        for entry in old.entries.into_iter().filter(|&e| e != FREE) {
            self.place(entry);
        }
        self.len = old.len;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synth::Rng;
    use std::collections::HashMap;

    /// Against a `HashMap`, with few enough numbers that entries run into each other and wrap round
    /// the end, through growth and removals.
    #[test]
    fn finds_what_was_put_in_and_nothing_taken_out() {
        for seed in 0..50 {
            let mut rng = Rng(seed);
            let (mut index, mut map) = (Index::sized(RUN + 1), HashMap::new());
            let mut ids = Vec::new();
            for step in 0..3_000u32 {
                let id = rng.below(400);
                let found = index.find(id, |slot| ids[slot as usize] == id);
                assert_eq!(found.map(|f| f.1), map.get(&id).copied(), "seed {seed} step {step}");
                match found {
                    Some((at, _)) => {
                        index.remove(at);
                        map.remove(&id);
                    }
                    None => {
                        index.insert(id, ids.len() as u32);
                        map.insert(id, ids.len() as u32);
                        ids.push(id);
                    }
                }
                assert_eq!(index.len(), map.len());
            }
        }
    }
}
