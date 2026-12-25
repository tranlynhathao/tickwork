//! From a message coming in to an order going out: the book, one strategy per instrument and the
//! orders they ask for. No exchange is simulated (see [`crate::backtest`] for that): an order is
//! only encoded, and a cancel is taken as acknowledged at once, so that its replacement leaves in
//! the same step. This is the path that `bench` times.

use crate::backtest::{Command, Event, Gateway, Maker, Quote, Strategy};
use crate::book::Book;
use crate::itch::{self, Side};

/// An order on the wire: kind (`S` submit, `C` cancel), side, stock locate, shares, order number
/// and price, little-endian.
pub type Wire = [u8; 24];

pub fn encode(locate: u16, command: Command) -> Wire {
    let mut out = [0u8; 24];
    let (kind, side, shares, order, price) = match command {
        Command::Submit { order, side, price, shares } => {
            (b'S', if side == Side::Buy { b'B' } else { b'S' }, shares, order, price)
        }
        Command::Cancel(order) => (b'C', 0, 0, order, 0),
    };
    out[0] = kind;
    out[1] = side;
    out[2..4].copy_from_slice(&locate.to_le_bytes());
    out[4..8].copy_from_slice(&shares.to_le_bytes());
    out[8..16].copy_from_slice(&order.to_le_bytes());
    out[16..20].copy_from_slice(&price.to_le_bytes());
    out
}

pub struct Trader {
    pub book: Book,
    /// Indexed by stock locate.
    traders: Vec<(Quote, Maker)>,
    gateway: Gateway,
    pending: Vec<Command>,
}

impl Trader {
    /// Quotes `size` shares on both sides of every instrument up to `instruments`.
    pub fn new(instruments: u16, size: u32) -> Self {
        Trader {
            book: Book::with_capacity(1 << 20),
            traders: (0..=instruments)
                .map(|_| (Quote::default(), Maker::new(size, i64::MAX / 2, 0)))
                .collect(),
            gateway: Gateway::default(),
            pending: Vec::with_capacity(8),
        }
    }

    /// Takes one ITCH message and hands every order it leads to to `send`. Returns how many.
    pub fn on_frame(&mut self, frame: &[u8], mut send: impl FnMut(Wire)) -> usize {
        let Ok(message) = itch::parse(frame) else { return 0 };
        let locate = message.header.locate;
        self.book.apply(&message);
        let Some((seen, maker)) = self.traders.get_mut(usize::from(locate)) else { return 0 };
        let top = |side| self.book.best(locate, side).map(|l| (l.price, l.shares));
        let quote = Quote { bid: top(Side::Buy), ask: top(Side::Sell) };
        if quote == *seen {
            return 0;
        }
        *seen = quote;
        let now = message.header.timestamp;
        maker.on_event(now, &Event::Quote(quote), &mut self.gateway);
        self.pending.extend(self.gateway.drain());
        let mut sent = 0;
        while let Some(&command) = self.pending.get(sent) {
            send(encode(locate, command));
            sent += 1;
            if let Command::Cancel(order) = command {
                maker.on_event(now, &Event::Done(order), &mut self.gateway);
                maker.on_event(now, &Event::Quote(quote), &mut self.gateway);
                self.pending.extend(self.gateway.drain());
            }
        }
        self.pending.clear();
        sent
    }
}
