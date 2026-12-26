//! One-minute bars of every common stock, with what trading cost, both read off the books.
//!
//! The regular session only, 09:30 to 16:00, a bar a minute. Prices are midpoints of the best bid
//! and offer, so that a bar does not jump from one side of the spread to the other; volume and the
//! average price are of the trades printed in the minute (executions of displayed orders, and trade
//! messages for hidden ones; the crosses at the open and the close are left out).
//!
//! What trading cost is measured on the book as it stood at the end of the minute: half the spread,
//! and what taking [`SIZES`] dollars at once would have paid above the midpoint, buying and selling
//! averaged. Only displayed shares are walked; where they do not reach the size, the rest is priced
//! at the last level there is, so a thin book is made to look cheaper than it was, not dearer. What
//! the trade would do to prices afterwards is not in it.

use crate::book::Book;
use crate::itch::{Body, Message, Price, Side};

/// Dollars taken at once, for the measured cost.
pub const SIZES: [f64; 3] = [1e3, 1e4, 1e5];

const MINUTE: u64 = 60_000_000_000;
const OPEN: u64 = 570 * MINUTE;
const CLOSE: u64 = 960 * MINUTE;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bar {
    /// Minutes since midnight at which the bar begins.
    pub minute: u32,
    pub locate: u16,
    /// Midpoints in dollars.
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub volume: u64,
    /// The average price of what traded, the midpoint at the end if nothing did.
    pub vwap: f64,
    /// At the end of the minute, in ten-thousandths of the midpoint.
    pub half_spread: f64,
    pub walk: [f64; 3],
    /// Averaged over the time within the minute that both sides were there: half the spread, and
    /// the dollars shown at the best price, one side and the other averaged.
    pub mean_half_spread: f64,
    pub depth: f64,
}

#[derive(Clone, Copy, Default)]
struct Quote {
    /// Midpoint, half spread in ten-thousandths of it, and dollars at the best.
    mid: f64,
    half: f64,
    depth: f64,
}

#[derive(Clone, Copy, Default)]
struct Name {
    wanted: bool,
    symbol: [u8; 8],
    quote: Option<Quote>,
    /// Since when the quote has stood.
    since: u64,
    open: f64,
    high: f64,
    low: f64,
    volume: u64,
    traded: f64,
    /// Nanoseconds with a quote, and the sums over them.
    time: u64,
    half: f64,
    depth: f64,
}

fn dollars(price: Price) -> f64 {
    f64::from(price) / 1e4
}

impl Name {
    fn quote(book: &Book, locate: u16) -> Option<Quote> {
        let (bid, ask) = (book.best(locate, Side::Buy)?, book.best(locate, Side::Sell)?);
        if ask.price <= bid.price {
            return None;
        }
        let (bid_price, ask_price) = (dollars(bid.price), dollars(ask.price));
        let mid = (bid_price + ask_price) / 2.0;
        Some(Quote {
            mid,
            half: (ask_price - bid_price) / 2.0 / mid * 1e4,
            depth: (bid_price * bid.shares as f64 + ask_price * ask.shares as f64) / 2.0,
        })
    }

    /// Counts the quote that stood until `now`, and takes the one that stands from here.
    fn change(&mut self, now: u64, quote: Option<Quote>) {
        if let Some(old) = self.quote {
            let stood = now - self.since;
            self.time += stood;
            self.half += old.half * stood as f64;
            self.depth += old.depth * stood as f64;
        }
        self.quote = quote;
        self.since = now;
        if let Some(q) = quote {
            if self.open == 0.0 {
                (self.open, self.high, self.low) = (q.mid, q.mid, q.mid);
            }
            self.high = self.high.max(q.mid);
            self.low = self.low.min(q.mid);
        }
    }

    /// Starts the next minute with what stands.
    fn restart(&mut self, now: u64) {
        let mid = self.quote.map_or(0.0, |q| q.mid);
        (self.open, self.high, self.low) = (mid, mid, mid);
        (self.volume, self.traded) = (0, 0.0);
        (self.time, self.half, self.depth) = (0, 0.0, 0.0);
        self.since = now;
    }
}

/// What taking `size` dollars from one side pays above the midpoint, in ten-thousandths of it, for
/// each of [`SIZES`].
fn walk(book: &Book, locate: u16, side: Side, mid: f64) -> [f64; 3] {
    let mut out = [0.0; 3];
    let (mut spent, mut shares, mut next, mut last) = (0.0, 0.0, 0, mid);
    for level in book.levels(locate, side) {
        last = dollars(level.price);
        let here = last * level.shares as f64;
        while next < SIZES.len() && spent + here >= SIZES[next] {
            let average = SIZES[next] / (shares + (SIZES[next] - spent) / last);
            out[next] = (average - mid).abs() / mid * 1e4;
            next += 1;
        }
        if next == SIZES.len() {
            break;
        }
        spent += here;
        shares += level.shares as f64;
    }
    for (cost, &size) in out.iter_mut().zip(&SIZES).skip(next) {
        let average = size / (shares + (size - spent) / last);
        *cost = (average - mid).abs() / mid * 1e4;
    }
    out
}

/// Follows a day and hands over the bars of each minute once it is past.
pub struct Bars {
    pub book: Book,
    names: Vec<Name>,
    /// Instruments the directory has named as wanted.
    listed: Vec<u16>,
    /// The end of the minute being gathered.
    edge: u64,
}

impl Default for Bars {
    fn default() -> Self {
        Bars { book: Book::new(), names: vec![Name::default(); 1 << 16], listed: Vec::new(), edge: OPEN }
    }
}

impl Bars {
    pub fn symbol(&self, locate: u16) -> &[u8; 8] {
        &self.names[usize::from(locate)].symbol
    }

    pub fn message(&mut self, msg: &Message<'_>, out: &mut impl FnMut(&Bars, Bar)) {
        let now = msg.header.timestamp;
        while now >= self.edge && self.edge <= CLOSE {
            self.end_minute(out);
        }
        let locate = msg.header.locate;
        let name = &mut self.names[usize::from(locate)];
        if let Body::Directory { stock, rest } = msg.body {
            // Common stock, not a fund traded like one, and not a test symbol.
            let is = |at: usize, value: u8| rest.get(at) == Some(&value);
            if is(7, b'C') && is(10, b'P') && !is(14, b'Y') {
                name.wanted = true;
                name.symbol = *stock;
                self.listed.push(locate);
            }
        }
        let effect = self.book.apply(msg);
        if !name.wanted {
            return;
        }
        if (OPEN..CLOSE).contains(&now) {
            let printed = match msg.body {
                Body::Executed { .. } => effect.removed.and_then(|r| Some((r.traded_at?, r.shares))),
                Body::ExecutedWithPrice { printable, .. } if printable => {
                    effect.removed.and_then(|r| Some((r.traded_at?, r.shares)))
                }
                Body::Trade { price, shares, .. } => Some((price, shares)),
                _ => None,
            };
            if let Some((price, shares)) = printed {
                name.volume += u64::from(shares);
                name.traded += dollars(price) * f64::from(shares);
            }
        }
        if effect.removed.is_some() || effect.added.is_some() {
            let quote = Name::quote(&self.book, locate);
            // Before the open the quote is kept current, and counted from the open.
            if now < OPEN {
                (name.quote, name.since) = (quote, OPEN);
                let mid = quote.map_or(0.0, |q| q.mid);
                (name.open, name.high, name.low) = (mid, mid, mid);
            } else if now < CLOSE {
                name.change(now, quote);
            }
        }
    }

    fn end_minute(&mut self, out: &mut impl FnMut(&Bars, Bar)) {
        let end = self.edge;
        self.edge += MINUTE;
        for at in 0..self.listed.len() {
            let locate = self.listed[at];
            let name = &mut self.names[usize::from(locate)];
            if end == OPEN {
                name.since = OPEN;
                continue;
            }
            name.change(end, name.quote);
            let bar = name.quote.map(|q| {
                let asks = walk(&self.book, locate, Side::Sell, q.mid);
                let bids = walk(&self.book, locate, Side::Buy, q.mid);
                Bar {
                    minute: ((end - MINUTE) / MINUTE) as u32,
                    locate,
                    open: name.open,
                    high: name.high,
                    low: name.low,
                    close: q.mid,
                    volume: name.volume,
                    vwap: if name.volume > 0 { name.traded / name.volume as f64 } else { q.mid },
                    half_spread: q.half,
                    walk: std::array::from_fn(|i| (asks[i] + bids[i]) / 2.0),
                    mean_half_spread: if name.time > 0 { name.half / name.time as f64 } else { q.half },
                    depth: if name.time > 0 { name.depth / name.time as f64 } else { q.depth },
                }
            });
            self.names[usize::from(locate)].restart(end);
            if let Some(bar) = bar {
                out(self, bar);
            }
        }
    }

    /// Closes the minutes the day has not closed itself, for a file that stops early.
    pub fn finish(&mut self, last: u64, out: &mut impl FnMut(&Bars, Bar)) {
        while self.edge <= CLOSE && self.edge <= last.saturating_add(MINUTE) {
            self.end_minute(out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::itch::Header;

    fn at(time: u64, body: Body<'static>) -> Message<'static> {
        Message { header: Header { locate: 7, tracking: 0, timestamp: time }, body }
    }

    fn add(time: u64, order: u64, side: Side, shares: u32, price: Price) -> Message<'static> {
        at(time, Body::Add { order, side, shares, stock: b"ABC     ", price, mpid: None })
    }

    #[test]
    fn a_minute_of_quotes_and_trades() {
        // Common stock, live, not a fund: offsets 7, 10 and 14 of what follows the symbol.
        let rest: &'static [u8] = b"Q \0\0\0dNCZ PNN1N\0\0\0\0N";
        assert_eq!((rest[7], rest[10], rest[14]), (b'C', b'P', b'N'));
        let second = 1_000_000_000;
        let day = [
            at(0, Body::Directory { stock: b"ABC     ", rest }),
            add(OPEN - second, 1, Side::Buy, 100, 99_000),
            add(OPEN - second, 2, Side::Sell, 100, 101_000),
            add(OPEN - second, 3, Side::Sell, 1_000, 102_000),
            // Half way through the first minute the best offer comes down.
            add(OPEN + 30 * second, 4, Side::Sell, 200, 100_000),
            at(OPEN + 40 * second, Body::Executed { order: 4, shares: 50, matched: 1 }),
            at(OPEN + 70 * second, Body::Delete { order: 4 }),
        ];
        let mut bars = Bars::default();
        let mut got = Vec::new();
        let mut keep = |_: &Bars, bar: Bar| got.push(bar);
        day.iter().for_each(|m| bars.message(m, &mut keep));
        bars.finish(OPEN + 70 * second, &mut keep);
        assert_eq!(got.len(), 2);
        let first = got[0];
        assert_eq!((first.minute, first.locate, first.volume), (570, 7, 50));
        assert_eq!((first.open, first.high, first.low, first.close), (10.0, 10.0, 9.95, 9.95));
        assert_eq!(first.vwap, 10.0);
        // 9.90 bid, 10.00 offered: half a spread of 5 cents on 9.95.
        assert!((first.half_spread - 0.05 / 9.95 * 1e4).abs() < 1e-9);
        // Half the minute at 10 cents on 10.00, half at 5 cents on 9.95.
        assert!((first.mean_half_spread - (100.0 / 10.0 * 10.0 + 0.05 / 9.95 * 1e4) / 2.0).abs() < 1e-9);
        // $1,000 is met by the best price on both sides; $10,000 walks up the offers and runs out
        // of bids, which are then priced at the only level there is.
        assert!((first.walk[0] - first.half_spread).abs() < 1e-9);
        let bought = 1e4 / (150.0 + 100.0 + (1e4 - 150.0 * 10.0 - 100.0 * 10.1) / 10.2);
        let asks = (bought - 9.95) / 9.95 * 1e4;
        assert!((first.walk[1] - (asks + first.half_spread) / 2.0).abs() < 1e-9, "{}", first.walk[1]);
        assert_eq!(got[1].close, 10.0);
        assert_eq!(got[1].volume, 0);
    }
}
