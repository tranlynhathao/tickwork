//! The same book written the obvious way, to check [`crate::book::Book`] against.

use crate::book::{Anomalies, Book};
use crate::itch::{Body, Message, Price, Side};
use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};

/// `(locate, is_sell, price)`.
type Place = (u16, bool, Price);

#[derive(Default)]
pub struct RefBook {
    orders: BTreeMap<u64, Place>,
    queues: BTreeMap<Place, Vec<(u64, u32)>>,
    pub anomalies: Anomalies,
}

impl RefBook {
    pub fn apply(&mut self, msg: &Message<'_>) {
        let locate = msg.header.locate;
        match msg.body {
            Body::Add { order, side, shares, price, .. } => {
                self.add(order, (locate, side == Side::Sell, price), shares)
            }
            Body::Executed { order, shares, .. }
            | Body::ExecutedWithPrice { order, shares, .. }
            | Body::Cancel { order, shares } => {
                self.reduce(order, shares);
            }
            Body::Delete { order } => {
                self.reduce(order, u32::MAX);
            }
            Body::Replace { old, new, shares, price } => {
                if let Some((locate, sell, _)) = self.reduce(old, u32::MAX) {
                    self.add(new, (locate, sell, price), shares);
                }
            }
            _ => {}
        }
    }

    fn add(&mut self, id: u64, place: Place, shares: u32) {
        if shares == 0 {
            self.anomalies.empty_order += 1;
        } else if let Entry::Vacant(slot) = self.orders.entry(id) {
            slot.insert(place);
            self.queues.entry(place).or_default().push((id, shares));
        } else {
            self.anomalies.duplicate_order += 1;
        }
    }

    fn reduce(&mut self, id: u64, shares: u32) -> Option<Place> {
        let Some(&place) = self.orders.get(&id) else {
            self.anomalies.unknown_order += 1;
            return None;
        };
        let queue = self.queues.get_mut(&place).expect("a live order has its queue");
        let at = queue.iter().position(|&(o, _)| o == id).expect("and stands in it");
        if shares != u32::MAX && shares > queue[at].1 {
            self.anomalies.overfill += 1;
        }
        queue[at].1 -= shares.min(queue[at].1);
        if queue[at].1 == 0 {
            queue.remove(at);
            self.orders.remove(&id);
            if queue.is_empty() {
                self.queues.remove(&place);
            }
        }
        Some(place)
    }

    pub fn len(&self) -> usize {
        self.orders.len()
    }

    pub fn is_empty(&self) -> bool {
        self.orders.is_empty()
    }

    pub fn place(&self, id: u64) -> Option<(u16, Side, Price)> {
        self.orders.get(&id).map(|&(l, sell, p)| (l, if sell { Side::Sell } else { Side::Buy }, p))
    }

    /// The best price of one side.
    pub fn best(&self, locate: u16, side: Side) -> Option<Price> {
        let sell = side == Side::Sell;
        let mut range = self.queues.range((locate, sell, 0)..=(locate, sell, Price::MAX));
        if sell { range.next() } else { range.next_back() }.map(|(place, _)| place.2)
    }

    /// Prices of one side, the best first.
    pub fn prices(&self, locate: u16, side: Side) -> Vec<Price> {
        let sell = side == Side::Sell;
        let range = (locate, sell, 0)..=(locate, sell, Price::MAX);
        let mut prices: Vec<Price> = self.queues.range(range).map(|(p, _)| p.2).collect();
        if side == Side::Buy {
            prices.reverse();
        }
        prices
    }

    pub fn queue(&self, locate: u16, side: Side, price: Price) -> &[(u64, u32)] {
        self.queues.get(&(locate, side == Side::Sell, price)).map_or(&[], Vec::as_slice)
    }

    /// Instruments that have an order.
    pub fn locates(&self) -> BTreeSet<u16> {
        self.queues.keys().map(|p| p.0).collect()
    }

    /// The first difference at one price between this book and the fast one.
    pub fn compare_level(&self, fast: &Book, locate: u16, side: Side, price: Price) -> Result<(), String> {
        let want = self.queue(locate, side, price);
        let got: Vec<(u64, u32)> = fast.queue(locate, side, price).collect();
        let shares: u64 = want.iter().map(|&(_, s)| u64::from(s)).sum();
        let view = fast.level(locate, side, price).map_or((0, 0), |l| (l.shares, l.orders as usize));
        if got != want || view != (shares, want.len()) {
            return Err(format!(
                "locate {locate} {side:?} {price}: {want:?} expected, {got:?} {view:?} found"
            ));
        }
        Ok(())
    }

    /// The first difference in one instrument: its prices in order and every queue.
    pub fn compare_instrument(&self, fast: &Book, locate: u16) -> Result<(), String> {
        for side in [Side::Buy, Side::Sell] {
            let want = self.prices(locate, side);
            let got: Vec<Price> = fast.levels(locate, side).map(|l| l.price).collect();
            if want != got {
                return Err(format!("locate {locate} {side:?} prices: {want:?} expected, {got:?} found"));
            }
            for price in want {
                self.compare_level(fast, locate, side, price)?;
            }
        }
        Ok(())
    }

    /// Everything.
    pub fn compare(&self, fast: &Book) -> Result<(), String> {
        if self.len() != fast.len() || self.anomalies != fast.anomalies {
            return Err(format!(
                "orders {} and {}, anomalies {:?} and {:?}",
                self.len(),
                fast.len(),
                self.anomalies,
                fast.anomalies
            ));
        }
        let mut listed = self.locates();
        listed.extend(fast.locates());
        listed.into_iter().try_for_each(|locate| self.compare_instrument(fast, locate))
    }
}
