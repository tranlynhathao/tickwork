//! The order book of every instrument at once.
//!
//! Orders live in one slab and form a first-in, first-out list at each price; price levels live in
//! another, and an order holds the slot of its level, so taking shares off an order searches for
//! nothing. A side is a sorted array of `(price, level slot)` with the best price at the end, where
//! almost all the changes happen. Both slabs hand out the slot freed last, the one most likely
//! still in cache. Order numbers lead to order slots through [`Index`].

use crate::index::{Index, prefetch};
use crate::itch::{Body, Message, Price, Side};
use std::cmp::Ordering::{Equal, Greater, Less};

const NONE: u32 = u32::MAX;

/// Aligned so that no order lies across two cache lines.
#[derive(Clone, Copy)]
#[repr(align(32))]
struct Order {
    id: u64,
    shares: u32,
    level: u32,
    prev: u32,
    next: u32,
}

#[derive(Clone, Copy, Debug)]
struct Level {
    shares: u64,
    price: Price,
    count: u32,
    head: u32,
    tail: u32,
    locate: u16,
    side: Side,
}

/// The levels of one side: bids sorted upwards and asks downwards, so that the best is last on both.
type Ladder = Vec<(Price, u32)>;

#[derive(Default)]
struct Instrument {
    bids: Ladder,
    asks: Ladder,
}

impl Instrument {
    fn side(&self, side: Side) -> &Ladder {
        match side {
            Side::Buy => &self.bids,
            Side::Sell => &self.asks,
        }
    }
    fn side_mut(&mut self, side: Side) -> &mut Ladder {
        match side {
            Side::Buy => &mut self.bids,
            Side::Sell => &mut self.asks,
        }
    }
}

/// How many of the best levels are walked one by one before the rest is searched by halves.
const NEAR: usize = 16;

/// Where a price is in a ladder, or where it would go.
fn find(ladder: &[(Price, u32)], side: Side, price: Price) -> Result<usize, usize> {
    let order = |other: Price| match side {
        Side::Buy => other.cmp(&price),
        Side::Sell => price.cmp(&other),
    };
    for (at, &(other, _)) in ladder.iter().enumerate().rev().take(NEAR) {
        match order(other) {
            Equal => return Ok(at),
            Less => return Err(at + 1),
            Greater => {}
        }
    }
    ladder[..ladder.len().saturating_sub(NEAR)].binary_search_by(|&(other, _)| order(other))
}

/// Messages that contradict the book. A clean feed read from its start has none.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Anomalies {
    /// Refers to an order that is not in the book.
    pub unknown_order: u64,
    /// Adds an order number that is already there.
    pub duplicate_order: u64,
    /// Takes more shares than the order holds.
    pub overfill: u64,
    pub empty_order: u64,
}

/// Shares that left the book.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Removed {
    pub order: u64,
    pub locate: u16,
    pub side: Side,
    pub price: Price,
    pub shares: u32,
    /// The trade price, if the shares were executed rather than cancelled.
    pub traded_at: Option<Price>,
    /// The order is gone.
    pub gone: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Added {
    pub order: u64,
    pub locate: u16,
    pub side: Side,
    pub price: Price,
    pub shares: u32,
}

/// What one message did to the book. A replace both removes and adds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Effect {
    pub removed: Option<Removed>,
    pub added: Option<Added>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LevelView {
    pub price: Price,
    pub shares: u64,
    pub orders: u32,
}

pub struct Book {
    orders: Vec<Order>,
    free: Vec<u32>,
    levels: Vec<Level>,
    free_levels: Vec<u32>,
    index: Index,
    instruments: Vec<Instrument>,
    pub anomalies: Anomalies,
}

impl Default for Book {
    fn default() -> Self {
        Self::new()
    }
}

impl Book {
    pub fn new() -> Self {
        Book {
            orders: Vec::new(),
            free: Vec::new(),
            levels: Vec::new(),
            free_levels: Vec::new(),
            index: Index::default(),
            instruments: std::iter::repeat_with(Instrument::default).take(1 << 16).collect(),
            anomalies: Anomalies::default(),
        }
    }

    /// Room for this many live orders, so that the steady state does not allocate.
    pub fn with_capacity(orders: usize) -> Self {
        let mut book = Self::new();
        book.orders.reserve(orders);
        book.levels.reserve(orders);
        book.index.reserve(orders);
        book
    }

    pub fn apply(&mut self, msg: &Message<'_>) -> Effect {
        let locate = msg.header.locate;
        let mut effect = Effect::default();
        match msg.body {
            Body::Add { order, side, shares, price, .. } => {
                effect.added = self.add(order, locate, side, price, shares);
            }
            Body::Executed { order, shares, .. } => {
                effect.removed = self.reduce(order, shares, Some(None));
            }
            Body::ExecutedWithPrice { order, shares, price, .. } => {
                effect.removed = self.reduce(order, shares, Some(Some(price)));
            }
            Body::Cancel { order, shares } => effect.removed = self.reduce(order, shares, None),
            Body::Delete { order } => effect.removed = self.reduce(order, u32::MAX, None),
            Body::Replace { old, new, shares, price } => {
                // The new order keeps the side and instrument of the old one and loses its place.
                effect.removed = self.reduce(old, u32::MAX, None);
                if let Some(r) = effect.removed {
                    effect.added = self.add(new, r.locate, r.side, price, shares);
                }
            }
            _ => {}
        }
        effect
    }

    /// The order a message is about, if it names one that should be in the book already.
    fn named(msg: &Message<'_>) -> Option<u64> {
        match msg.body {
            Body::Executed { order, .. }
            | Body::ExecutedWithPrice { order, .. }
            | Body::Cancel { order, .. }
            | Body::Delete { order } => Some(order),
            Body::Replace { old, .. } => Some(old),
            _ => None,
        }
    }

    /// Applies every message and after each hands the book and the effect to `then`: the same as [`Book::apply`] one
    /// by one, but sooner when the book is large. A message waits on memory three times in a row,
    /// for the index, the order and its level; here each is asked for some messages ahead, so the
    /// waits of different messages overlap.
    pub fn apply_all<'a>(
        &mut self,
        messages: impl IntoIterator<Item = Message<'a>>,
        mut then: impl FnMut(&Book, &Message<'a>, Effect),
    ) {
        /// Messages between one hint and the next, and between the last and the message itself.
        const STEP: usize = 4;
        let mut ring: [Option<Message<'a>>; 3 * STEP] = [None; 3 * STEP];
        let mut messages = messages.into_iter().fuse();
        let (mut at, mut waiting) = (0, 0);
        loop {
            let next = messages.next();
            if let Some(msg) = &next {
                waiting += 1;
                // The index, for the order named and for the one about to be added.
                if let Some(id) = Self::named(msg) {
                    self.index.expect(id);
                }
                match msg.body {
                    Body::Add { order, .. } => self.index.expect(order),
                    Body::Replace { new, .. } => self.index.expect(new),
                    _ => {}
                }
            }
            // The order, now that the index line is here.
            if let Some(msg) = &ring[(at + 2 * STEP) % ring.len()]
                && let Some(slot) = Self::named(msg).and_then(|id| self.index.likely(id))
                && let Some(order) = self.orders.get(slot as usize)
            {
                prefetch(order);
            }
            // Its level and its neighbours in the queue, now that the order is here.
            if let Some(msg) = &ring[(at + STEP) % ring.len()]
                && let Some(slot) = Self::named(msg).and_then(|id| self.index.likely(id))
                && let Some(order) = self.orders.get(slot as usize)
            {
                if let Some(level) = self.levels.get(order.level as usize) {
                    prefetch(level);
                }
                for neighbour in [order.prev, order.next] {
                    if let Some(neighbour) = self.orders.get(neighbour as usize) {
                        prefetch(neighbour);
                    }
                }
            }
            let due = std::mem::replace(&mut ring[at], next);
            at = (at + 1) % ring.len();
            if let Some(msg) = due {
                waiting -= 1;
                let effect = self.apply(&msg);
                then(self, &msg, effect);
            } else if waiting == 0 && next.is_none() {
                break;
            }
        }
    }

    fn add(&mut self, id: u64, locate: u16, side: Side, price: Price, shares: u32) -> Option<Added> {
        if shares == 0 {
            self.anomalies.empty_order += 1;
            return None;
        }
        let orders = &self.orders;
        if self.index.find(id, |slot| orders[slot as usize].id == id).is_some() {
            self.anomalies.duplicate_order += 1;
            return None;
        }
        let slot = self.free.pop().unwrap_or(self.orders.len() as u32);
        let ladder = self.instruments[locate as usize].side_mut(side);
        let at = match find(ladder, side, price) {
            Ok(at) => ladder[at].1,
            Err(at) => {
                let empty = Level { shares: 0, price, count: 0, head: NONE, tail: NONE, locate, side };
                let level = match self.free_levels.pop() {
                    Some(level) => {
                        self.levels[level as usize] = empty;
                        level
                    }
                    None => {
                        self.levels.push(empty);
                        (self.levels.len() - 1) as u32
                    }
                };
                ladder.insert(at, (price, level));
                level
            }
        };
        let level = &mut self.levels[at as usize];
        let order = Order { id, shares, level: at, prev: level.tail, next: NONE };
        level.shares += u64::from(shares);
        level.count += 1;
        match level.tail {
            NONE => level.head = slot,
            tail => self.orders[tail as usize].next = slot,
        }
        level.tail = slot;
        match self.orders.get_mut(slot as usize) {
            Some(free) => *free = order,
            None => self.orders.push(order),
        }
        self.index.insert(id, slot);
        Some(Added { order: id, locate, side, price, shares })
    }

    /// `traded` is `None` for a cancel and `Some` for an execution, with its price if it differs.
    fn reduce(&mut self, id: u64, shares: u32, traded: Option<Option<Price>>) -> Option<Removed> {
        let orders = &self.orders;
        let Some((found, slot)) = self.index.find(id, |slot| orders[slot as usize].id == id) else {
            self.anomalies.unknown_order += 1;
            return None;
        };
        let order = self.orders[slot as usize];
        if shares != u32::MAX && shares > order.shares {
            self.anomalies.overfill += 1;
        }
        let taken = shares.min(order.shares);
        let gone = taken == order.shares;
        let level = &mut self.levels[order.level as usize];
        let (locate, side, price) = (level.locate, level.side, level.price);
        level.shares -= u64::from(taken);
        if gone {
            level.count -= 1;
            match order.prev {
                NONE => level.head = order.next,
                prev => self.orders[prev as usize].next = order.next,
            }
            match order.next {
                NONE => level.tail = order.prev,
                next => self.orders[next as usize].prev = order.prev,
            }
            if level.count == 0 {
                let ladder = self.instruments[locate as usize].side_mut(side);
                let at = find(ladder, side, price).expect("a live order has its level");
                ladder.remove(at);
                self.free_levels.push(order.level);
            }
            self.index.remove(found);
            self.free.push(slot);
        } else {
            self.orders[slot as usize].shares -= taken;
        }
        Some(Removed {
            order: id,
            locate,
            side,
            price,
            shares: taken,
            traded_at: traded.map(|p| p.unwrap_or(price)),
            gone,
        })
    }

    /// Orders in the whole book.
    pub fn len(&self) -> usize {
        self.index.len()
    }

    pub fn is_empty(&self) -> bool {
        self.index.is_empty()
    }

    /// Instruments that have a price level.
    pub fn locates(&self) -> impl Iterator<Item = u16> + '_ {
        let listed = |(_, i): &(usize, &Instrument)| !i.bids.is_empty() || !i.asks.is_empty();
        self.instruments.iter().enumerate().filter(listed).map(|(locate, _)| locate as u16)
    }

    /// How many levels a side has, how many are better than `price` and whether one is at it.
    pub fn standing(&self, locate: u16, side: Side, price: Price) -> (usize, usize, bool) {
        let ladder = self.instruments[locate as usize].side(side);
        match find(ladder, side, price) {
            Ok(at) => (ladder.len(), ladder.len() - at - 1, true),
            Err(at) => (ladder.len(), ladder.len() - at, false),
        }
    }

    /// Levels of one side, the best first.
    pub fn levels(&self, locate: u16, side: Side) -> impl Iterator<Item = LevelView> + '_ {
        let ladder = self.instruments[locate as usize].side(side);
        ladder.iter().rev().map(|&(_, level)| view(&self.levels[level as usize]))
    }

    pub fn best(&self, locate: u16, side: Side) -> Option<LevelView> {
        let ladder = self.instruments[locate as usize].side(side);
        ladder.last().map(|&(_, level)| view(&self.levels[level as usize]))
    }

    fn level_at(&self, locate: u16, side: Side, price: Price) -> Option<&Level> {
        let ladder = self.instruments[locate as usize].side(side);
        find(ladder, side, price).ok().map(|at| &self.levels[ladder[at].1 as usize])
    }

    pub fn level(&self, locate: u16, side: Side, price: Price) -> Option<LevelView> {
        self.level_at(locate, side, price).map(view)
    }

    /// `(order, shares)` waiting at a price, first in line first.
    pub fn queue(&self, locate: u16, side: Side, price: Price) -> impl Iterator<Item = (u64, u32)> + '_ {
        let mut next = self.level_at(locate, side, price).map_or(NONE, |level| level.head);
        std::iter::from_fn(move || {
            let order = self.orders.get(next as usize)?;
            next = order.next;
            Some((order.id, order.shares))
        })
    }

    /// The side, price and remaining shares of a live order.
    pub fn order(&self, id: u64) -> Option<(u16, Side, Price, u32)> {
        let (_, slot) = self.index.find(id, |slot| self.orders[slot as usize].id == id)?;
        let o = &self.orders[slot as usize];
        let level = &self.levels[o.level as usize];
        Some((level.locate, level.side, level.price, o.shares))
    }
}

fn view(l: &Level) -> LevelView {
    LevelView { price: l.price, shares: l.shares, orders: l.count }
}
