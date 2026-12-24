//! Generated trading days, written as ITCH. The same seed gives the same bytes.

use crate::itch::{Body, Header, Message, Price, Side, encode};
use crate::refbook::RefBook;

/// SplitMix64: small, seeded and identical everywhere.
#[derive(Clone)]
pub struct Rng(pub u64);

impl Rng {
    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    /// Uniform enough in `0..n`.
    pub fn below(&mut self, n: u64) -> u64 {
        self.next_u64() % n.max(1)
    }
}

pub const TICK: Price = 100;

#[derive(Clone, Copy, Debug)]
pub struct Day {
    pub seed: u64,
    pub instruments: u16,
    /// Book messages to write, at least.
    pub messages: usize,
    /// Mean gap between two messages, in nanoseconds.
    pub gap_ns: u64,
}

impl Default for Day {
    fn default() -> Self {
        Day { seed: 1, instruments: 8, messages: 100_000, gap_ns: 200_000 }
    }
}

pub fn symbol(locate: u16) -> [u8; 8] {
    let mut s = *b"        ";
    let n = locate as usize;
    s[0] = b'T';
    s[1] = b'W';
    s[2] = b'A' + (n / 676 % 26) as u8;
    s[3] = b'A' + (n / 26 % 26) as u8;
    s[4] = b'A' + (n % 26) as u8;
    s
}

struct State {
    mid: Price,
    live: Vec<u64>,
}

pub fn generate(day: Day) -> Vec<u8> {
    let mut rng = Rng(day.seed);
    let mut book = RefBook::default();
    let mut out = Vec::new();
    let mut ts = 34_200_000_000_000u64; // 09:30
    let (mut next_order, mut next_match) = (1u64, 1u64);
    let mut states: Vec<State> = (1..=day.instruments)
        .map(|_| State { mid: (500 + rng.below(3_000) as u32) * TICK, live: Vec::new() })
        .collect();

    let emit = |out: &mut Vec<u8>, book: &mut RefBook, locate: u16, ts: u64, body: Body<'_>| {
        let msg = Message { header: Header { locate, tracking: 0, timestamp: ts }, body };
        book.apply(&msg);
        encode(out, &msg);
    };
    emit(&mut out, &mut book, 0, ts, Body::SystemEvent { code: b'O' });
    for locate in 1..=day.instruments {
        emit(&mut out, &mut book, locate, ts, Body::Directory { stock: &symbol(locate), rest: &[b' '; 20] });
    }

    let mut written = 0;
    while written < day.messages {
        let locate = 1 + rng.below(u64::from(day.instruments)) as u16;
        let state = &mut states[locate as usize - 1];
        ts += 1 + rng.below(2 * day.gap_ns);
        if rng.below(50) == 0 {
            state.mid = if rng.below(2) == 0 { state.mid + TICK } else { (state.mid - TICK).max(200 * TICK) };
        }
        // Forget orders that are gone, then steer the book towards a few hundred live orders.
        let pick = |state: &mut State, rng: &mut Rng, book: &RefBook| loop {
            if state.live.is_empty() {
                return None;
            }
            let at = rng.below(state.live.len() as u64) as usize;
            let id = state.live[at];
            match book.place(id) {
                Some(place) => return Some((at, id, place)),
                None => {
                    state.live.swap_remove(at);
                }
            }
        };
        let side = if rng.below(2) == 0 { Side::Buy } else { Side::Sell };
        // A new price on `side` that does not cross the other side.
        let price = |rng: &mut Rng, book: &RefBook, mid: Price, side: Side| {
            let away = 1 + (rng.below(64).leading_zeros() - 58) + rng.below(3) as u32;
            let other = book.prices(locate, side.opposite()).first().copied();
            match side {
                Side::Buy => (mid - away * TICK).min(other.map_or(Price::MAX, |a| a - TICK)),
                Side::Sell => (mid + away * TICK).max(other.map_or(0, |b| b + TICK)),
            }
        };
        let shares = 100 * (1 + rng.below(8) as u32);
        let crowded = state.live.len() > 400;
        let roll = rng.below(100);
        if roll < 45 && !crowded {
            let price = price(&mut rng, &book, state.mid, side);
            let mpid = (rng.below(20) == 0).then_some(b"TWRK");
            let stock = &symbol(locate);
            emit(
                &mut out,
                &mut book,
                locate,
                ts,
                Body::Add { order: next_order, side, shares, stock, price, mpid },
            );
            state.live.push(next_order);
            next_order += 1;
            written += 1;
        } else if roll < 56 {
            // An incoming order takes the front of the best queue on `side`.
            let Some(&best) = book.prices(locate, side).first() else { continue };
            let mut want = shares;
            while want > 0 {
                let Some(&(order, have)) = book.queue(locate, side, best).first() else { break };
                let fill = want.min(have);
                let matched = next_match;
                next_match += 1;
                let body = if rng.below(40) == 0 {
                    Body::ExecutedWithPrice { order, shares: fill, matched, printable: true, price: best }
                } else {
                    Body::Executed { order, shares: fill, matched }
                };
                emit(&mut out, &mut book, locate, ts, body);
                want -= fill;
                written += 1;
            }
        } else if let Some((at, order, (_, side, _))) = pick(state, &mut rng, &book) {
            if roll < 62 {
                emit(&mut out, &mut book, locate, ts, Body::Cancel { order, shares: 100 });
            } else if roll < 70 {
                // Removing first keeps the new price from crossing against the order itself.
                let price = price(&mut rng, &book, state.mid, side);
                let body = Body::Replace { old: order, new: next_order, shares, price };
                emit(&mut out, &mut book, locate, ts, body);
                state.live[at] = next_order;
                next_order += 1;
            } else {
                emit(&mut out, &mut book, locate, ts, Body::Delete { order });
                state.live.swap_remove(at);
            }
            written += 1;
        }
    }
    emit(&mut out, &mut book, 0, ts, Body::SystemEvent { code: b'C' });
    out
}
