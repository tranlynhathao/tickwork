//! From an order number to the slot its order is in.
//!
//! One array of `(hash, slot)` pairs, probed one after the other, so that a lookup usually reads a
//! single cache line before the order itself. The number is not kept here: the order has it, and
//! whoever looks up says whether a slot's order is the one. Removing moves later entries back
//! instead of leaving a mark, so the table does not wear out over a day.

/// No slot is ever `u32::MAX`, so an entry of all ones is free.
const FREE: u64 = u64::MAX;

/// Multiplying by a fixed odd factor puts numbers handed out one after another far apart.
fn hash(id: u64) -> u32 {
    (id.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 32) as u32
}

pub(crate) struct Index {
    entries: Vec<u64>,
    /// The entry an order starts at is the top bits of its hash.
    shift: u32,
    len: usize,
}

impl Default for Index {
    fn default() -> Self {
        Index::sized(10)
    }
}

impl Index {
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
        let bits = (2 * (self.len + orders)).next_power_of_two().trailing_zeros();
        if bits > 32 - self.shift {
            self.grow(bits);
        }
    }

    /// Where in the table the order numbered `id` is, and its slot.
    #[inline]
    pub fn find(&self, id: u64, is_it: impl Fn(u32) -> bool) -> Option<(usize, u32)> {
        let (hash, mask) = (hash(id), self.entries.len() - 1);
        let mut at = (hash >> self.shift) as usize;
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

    /// Asks for the line a search for `id` starts at, without waiting for it.
    #[inline]
    pub fn expect(&self, id: u64) {
        prefetch(&self.entries[(hash(id) >> self.shift) as usize]);
    }

    /// The slot `id` most likely has: the first entry with its hash, not checked against the order.
    #[inline]
    pub fn likely(&self, id: u64) -> Option<u32> {
        self.find(id, |_| true).map(|(_, slot)| slot)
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
        let mut at = ((entry >> 32) as u32 >> self.shift) as usize;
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
            let home = ((entry >> 32) as u32 >> self.shift) as usize;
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

/// A hint that `what` will be read soon. It reads nothing and cannot fault.
#[inline]
pub(crate) fn prefetch<T>(what: &T) {
    let at = std::ptr::from_ref(what).cast::<u8>();
    #[cfg(target_arch = "x86_64")]
    // SAFETY: a prefetch does not access memory, and SSE is part of x86-64.
    unsafe {
        std::arch::x86_64::_mm_prefetch(at.cast(), std::arch::x86_64::_MM_HINT_T0);
    }
    #[cfg(target_arch = "aarch64")]
    // SAFETY: `prfm` does not access memory and changes no register or flag.
    unsafe {
        std::arch::asm!("prfm pldl1keep, [{at}]", at = in(reg) at, options(nostack, readonly, preserves_flags));
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    let _ = at;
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
            let (mut index, mut map) = (Index::sized(2), HashMap::new());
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
