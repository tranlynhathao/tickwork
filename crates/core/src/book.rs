//! The order book of every instrument at once.
//!
//! Orders live in one slab and form a first-in, first-out list at each price. The levels of a side
//! are a sorted vector with the best price at the end, where almost all the changes happen.

use crate::itch::{Body, Message, Price, Side};
use rustc_hash::FxHashMap;

const NONE: u32 = u32::MAX;

#[derive(Clone, Copy)]
struct Order {
    id: u64,
    shares: u32,
    price: Price,
    locate: u16,
    side: Side,
    prev: u32,
    next: u32,
}

#[derive(Clone, Copy, Debug)]
struct Level {
    price: Price,
    shares: u64,
    count: u32,
    head: u32,
    tail: u32,
}

#[derive(Default)]
struct Instrument {
    bids: Vec<Level>,
    asks: Vec<Level>,
}

impl Instrument {
    fn side(&self, side: Side) -> &Vec<Level> {
        match side {
            Side::Buy => &self.bids,
            Side::Sell => &self.asks,
        }
    }
    fn side_mut(&mut self, side: Side) -> &mut Vec<Level> {
        match side {
            Side::Buy => &mut self.bids,
            Side::Sell => &mut self.asks,
        }
    }
}

/// Bids are sorted upwards and asks downwards, so that the best is last on both sides.
fn find(levels: &[Level], side: Side, price: Price) -> Result<usize, usize> {
    match side {
        Side::Buy => levels.binary_search_by(|l| l.price.cmp(&price)),
        Side::Sell => levels.binary_search_by(|l| price.cmp(&l.price)),
    }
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
    index: FxHashMap<u64, u32>,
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
            index: FxHashMap::default(),
            instruments: std::iter::repeat_with(Instrument::default).take(1 << 16).collect(),
            anomalies: Anomalies::default(),
        }
    }

    /// Room for this many live orders, so that the steady state does not allocate.
    pub fn with_capacity(orders: usize) -> Self {
        let mut book = Self::new();
        book.orders.reserve(orders);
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

    fn add(&mut self, id: u64, locate: u16, side: Side, price: Price, shares: u32) -> Option<Added> {
        if shares == 0 {
            self.anomalies.empty_order += 1;
            return None;
        }
        if self.index.contains_key(&id) {
            self.anomalies.duplicate_order += 1;
            return None;
        }
        let slot = self.free.pop().unwrap_or(self.orders.len() as u32);
        let levels = self.instruments[locate as usize].side_mut(side);
        let at = find(levels, side, price).unwrap_or_else(|at| {
            levels.insert(at, Level { price, shares: 0, count: 0, head: NONE, tail: NONE });
            at
        });
        let level = &mut levels[at];
        let order = Order { id, shares, price, locate, side, prev: level.tail, next: NONE };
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
        let Some(&slot) = self.index.get(&id) else {
            self.anomalies.unknown_order += 1;
            return None;
        };
        let order = self.orders[slot as usize];
        if shares != u32::MAX && shares > order.shares {
            self.anomalies.overfill += 1;
        }
        let taken = shares.min(order.shares);
        let gone = taken == order.shares;
        let levels = self.instruments[order.locate as usize].side_mut(order.side);
        let at = find(levels, order.side, order.price).expect("a live order has its level");
        let level = &mut levels[at];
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
                levels.remove(at);
            }
            self.index.remove(&id);
            self.free.push(slot);
        } else {
            self.orders[slot as usize].shares -= taken;
        }
        Some(Removed {
            order: id,
            locate: order.locate,
            side: order.side,
            price: order.price,
            shares: taken,
            traded_at: traded.map(|p| p.unwrap_or(order.price)),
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

    /// How many levels one side has, how many of them are better than `price`, and whether that price
    /// has one.
    pub fn standing(&self, locate: u16, side: Side, price: Price) -> (usize, usize, bool) {
        let levels = self.instruments[locate as usize].side(side);
        match find(levels, side, price) {
            Ok(at) => (levels.len(), levels.len() - at - 1, true),
            Err(at) => (levels.len(), levels.len() - at, false),
        }
    }

    /// Levels of one side, the best first.
    pub fn levels(&self, locate: u16, side: Side) -> impl Iterator<Item = LevelView> + '_ {
        self.instruments[locate as usize].side(side).iter().rev().map(view)
    }

    pub fn best(&self, locate: u16, side: Side) -> Option<LevelView> {
        self.instruments[locate as usize].side(side).last().map(view)
    }

    pub fn level(&self, locate: u16, side: Side, price: Price) -> Option<LevelView> {
        let levels = self.instruments[locate as usize].side(side);
        find(levels, side, price).ok().map(|at| view(&levels[at]))
    }

    /// `(order, shares)` waiting at a price, first in line first.
    pub fn queue(&self, locate: u16, side: Side, price: Price) -> impl Iterator<Item = (u64, u32)> + '_ {
        let levels = self.instruments[locate as usize].side(side);
        let head = find(levels, side, price).map_or(NONE, |at| levels[at].head);
        let mut next = head;
        std::iter::from_fn(move || {
            let order = self.orders.get(next as usize)?;
            next = order.next;
            Some((order.id, order.shares))
        })
    }

    /// The side, price and remaining shares of a live order.
    pub fn order(&self, id: u64) -> Option<(u16, Side, Price, u32)> {
        let o = &self.orders[*self.index.get(&id)? as usize];
        Some((o.locate, o.side, o.price, o.shares))
    }
}

fn view(l: &Level) -> LevelView {
    LevelView { price: l.price, shares: l.shares, orders: l.count }
}
