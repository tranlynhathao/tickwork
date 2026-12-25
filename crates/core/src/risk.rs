//! The checks an order passes before it leaves: a limit on the position in each instrument, on the
//! value held across all of them, on the money the day may lose, and a switch that stops everything.
//!
//! The gate sits where the strategy sits. It knows what the strategy has been told, and until then
//! it counts an order as if every share of it may still trade: a limit it has let an order under
//! cannot be passed by fills, partial or late. Money is in ten-thousandths of a dollar.

use crate::itch::{Price, Side};
use rustc_hash::FxHashMap;

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Shares, long or short, in one instrument.
    pub position: u32,
    /// Value held and on order, long and short together, over all instruments.
    pub gross: i64,
    /// Once the day is this far down at the last prices, nothing more is sent.
    pub loss: i64,
}

impl Limits {
    pub const NONE: Limits = Limits { position: u32::MAX, gross: i64::MAX, loss: i64::MAX };
}

/// Why an order did not leave.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Block {
    Halted,
    Position,
    Gross,
}

/// Why nothing leaves any more.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Halt {
    Loss,
    Switch,
}

#[derive(Clone, Copy, Default)]
struct Name {
    position: i64,
    open_buy: u64,
    open_sell: u64,
    cash: i64,
    /// The last price it was valued at.
    mark: Price,
    /// Its parts of the totals.
    held: i64,
    value: i64,
}

impl Name {
    /// The most shares the position can reach on either side, at the mark.
    fn exposure(&self) -> i64 {
        let long = self.position + self.open_buy as i64;
        let short = self.open_sell as i64 - self.position;
        long.max(short).max(self.position.abs()).saturating_mul(i64::from(self.mark))
    }
}

pub struct Gate {
    limits: Limits,
    /// By stock locate.
    names: Vec<Name>,
    /// Orders out: side and shares that may still trade.
    open: FxHashMap<(u16, u64), (Side, u32)>,
    gross: i64,
    value: i64,
    halted: Option<Halt>,
    /// Orders refused, by reason: halted, position, gross.
    pub blocked: [u64; 3],
}

impl Gate {
    pub fn new(limits: Limits) -> Self {
        Gate {
            limits,
            names: vec![Name::default(); 1 << 16],
            open: FxHashMap::default(),
            gross: 0,
            value: 0,
            halted: None,
            blocked: [0; 3],
        }
    }

    pub fn position(&self, locate: u16) -> i64 {
        self.names[usize::from(locate)].position
    }

    /// Value held and on order, as last priced.
    pub fn gross(&self) -> i64 {
        self.gross
    }

    /// Cash and positions at their last prices: what the day has made or lost.
    pub fn value(&self) -> i64 {
        self.value
    }

    pub fn halted(&self) -> Option<Halt> {
        self.halted
    }

    /// The switch: from now on nothing leaves. Orders already out are the caller's to cancel.
    pub fn halt(&mut self) {
        self.halted.get_or_insert(Halt::Switch);
    }

    /// The numbers of the orders that may still trade.
    pub fn outstanding(&self) -> impl Iterator<Item = (u16, u64)> + '_ {
        self.open.keys().copied()
    }

    /// Asked before an order is sent; if it may go, its shares are counted from here on.
    pub fn submit(
        &mut self,
        locate: u16,
        order: u64,
        side: Side,
        price: Price,
        shares: u32,
    ) -> Result<(), Block> {
        let refused = self.try_submit(locate, order, side, price, shares);
        if let Err(block) = refused {
            self.blocked[block as usize] += 1;
        }
        refused
    }

    fn try_submit(
        &mut self,
        locate: u16,
        order: u64,
        side: Side,
        price: Price,
        shares: u32,
    ) -> Result<(), Block> {
        if self.halted.is_some() {
            return Err(Block::Halted);
        }
        let mut after = self.names[usize::from(locate)];
        let reach = match side {
            Side::Buy => {
                after.open_buy += u64::from(shares);
                after.position + after.open_buy as i64
            }
            Side::Sell => {
                after.open_sell += u64::from(shares);
                after.open_sell as i64 - after.position
            }
        };
        if reach > i64::from(self.limits.position) {
            return Err(Block::Position);
        }
        if after.mark == 0 {
            after.mark = price;
        }
        // An order that adds nothing to what is held, one that only reduces, is never too much.
        let more = after.exposure() - after.held;
        if more > 0 && self.gross.saturating_add(more) > self.limits.gross {
            return Err(Block::Gross);
        }
        self.open.insert((locate, order), (side, shares));
        self.put(locate, after);
        Ok(())
    }

    /// The strategy has been told of a fill. `fee` is what it cost, negative for a rebate.
    pub fn filled(&mut self, locate: u16, order: u64, side: Side, price: Price, shares: u32, fee: i64) {
        let mut name = self.names[usize::from(locate)];
        let signed = if side == Side::Buy { i64::from(shares) } else { -i64::from(shares) };
        name.position += signed;
        name.cash -= signed * i64::from(price) + fee;
        if let Some((side, left)) = self.open.get_mut(&(locate, order)) {
            let traded = shares.min(*left);
            *left -= traded;
            match side {
                Side::Buy => name.open_buy -= u64::from(traded),
                Side::Sell => name.open_sell -= u64::from(traded),
            }
            if *left == 0 {
                self.open.remove(&(locate, order));
            }
        }
        if name.mark == 0 {
            name.mark = price;
        }
        self.put(locate, name);
    }

    /// The strategy has been told that an order is off the book.
    pub fn done(&mut self, locate: u16, order: u64) {
        let Some((side, left)) = self.open.remove(&(locate, order)) else { return };
        let mut name = self.names[usize::from(locate)];
        match side {
            Side::Buy => name.open_buy -= u64::from(left),
            Side::Sell => name.open_sell -= u64::from(left),
        }
        self.put(locate, name);
    }

    /// The price an instrument is now worth.
    pub fn mark(&mut self, locate: u16, price: Price) {
        let mut name = self.names[usize::from(locate)];
        name.mark = price;
        self.put(locate, name);
    }

    /// Stores one instrument and moves the totals by what it changed.
    fn put(&mut self, locate: u16, mut name: Name) {
        let held = name.exposure();
        let value = name.cash + name.position * i64::from(name.mark);
        self.gross += held - name.held;
        self.value += value - name.value;
        (name.held, name.value) = (held, value);
        self.names[usize::from(locate)] = name;
        if self.halted.is_none() && self.value < -self.limits.loss {
            self.halted = Some(Halt::Loss);
        }
    }
}
