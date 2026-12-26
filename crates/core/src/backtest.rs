//! Replays one instrument of a day against a strategy.
//!
//! The strategy sees the market `feed_ns` after the exchange does, and its orders reach the exchange
//! `order_ns` after it sends them. Its orders are not put into the replayed book: the market does
//! not react to them. What the full feed does give is the exact place in the queue, because every
//! order ahead is known by number:
//!
//! - a resting order waits behind the orders that stood at its price when it arrived; their
//!   executions and cancels move it forward;
//! - an execution of an order that came later, or at a worse price, would have met it first, and
//!   fills it;
//! - a new order on the other side that reaches its price fills it;
//! - an order that crosses the spread takes displayed shares, and each share only once.
//!
//! Money is counted in integers of a ten-thousandth of a dollar.

use crate::book::{Added, Book, Effect, Removed};
use crate::itch::{Message, Price, Side};
use crate::synth::{Rng, TICK};
use rustc_hash::FxHashMap;
use std::collections::VecDeque;

#[derive(Clone, Copy, Debug)]
pub struct Config {
    pub locate: u16,
    pub seed: u64,
    pub feed_ns: u64,
    pub order_ns: u64,
    /// Each delay is longer by up to this much, drawn from `seed`.
    pub jitter_ns: u64,
    /// Fee for taking and rebate for resting, per share.
    pub taker_fee: i64,
    pub maker_rebate: i64,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            locate: 1,
            seed: 1,
            feed_ns: 20_000,
            order_ns: 30_000,
            jitter_ns: 10_000,
            taker_fee: 30,
            maker_rebate: 20,
        }
    }
}

/// The top of the book: `(price, shares)` of each side.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Quote {
    pub bid: Option<(Price, u64)>,
    pub ask: Option<(Price, u64)>,
}

impl Quote {
    pub fn mid(&self) -> Option<Price> {
        Some(self.bid?.0.midpoint(self.ask?.0))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fill {
    /// Exchange time.
    pub time: u64,
    pub order: u64,
    pub side: Side,
    pub price: Price,
    pub shares: u32,
    /// It was resting, rather than taking.
    pub passive: bool,
}

#[derive(Clone, Copy, Debug)]
pub enum Event {
    Quote(Quote),
    Accepted(u64),
    Fill(Fill),
    /// The order is off the book unfilled: cancelled, or refused.
    Done(u64),
}

#[derive(Clone, Copy, Debug)]
pub enum Command {
    Submit { order: u64, side: Side, price: Price, shares: u32 },
    Cancel(u64),
}

/// What a strategy can do.
#[derive(Default)]
pub struct Gateway {
    out: Vec<Command>,
    last_order: u64,
}

impl Gateway {
    /// A limit order. Returns its number.
    pub fn submit(&mut self, side: Side, price: Price, shares: u32) -> u64 {
        self.last_order += 1;
        self.out.push(Command::Submit { order: self.last_order, side, price, shares });
        self.last_order
    }

    pub fn cancel(&mut self, order: u64) {
        self.out.push(Command::Cancel(order));
    }

    /// Takes what has been asked for, in order, for a caller that sends it itself.
    pub fn drain(&mut self) -> std::vec::Drain<'_, Command> {
        self.out.drain(..)
    }
}

pub trait Strategy {
    fn on_event(&mut self, now: u64, event: &Event, gateway: &mut Gateway);
}

/// What stands between a strategy and the wire on the trader's side, such as [`crate::risk::Gate`].
/// `()` lets everything through.
pub trait Client {
    /// The strategy is about to be told this.
    fn told(&mut self, _event: &Event) {}

    /// Whether this may be sent. A new order that may not is reported back to the strategy as done.
    fn may_send(&mut self, _command: &Command) -> bool {
        true
    }
}

impl Client for () {}

/// An order of the strategy resting at the exchange.
#[derive(Clone, Debug)]
pub struct Resting {
    pub order: u64,
    pub side: Side,
    pub price: Price,
    pub shares: u32,
    /// Orders of the market that are ahead, with their shares.
    ahead: FxHashMap<u64, u32>,
}

impl Resting {
    pub(crate) fn new(
        order: u64,
        side: Side,
        price: Price,
        shares: u32,
        ahead: impl IntoIterator<Item = (u64, u32)>,
    ) -> Resting {
        Resting { order, side, price, shares, ahead: ahead.into_iter().collect() }
    }

    /// Whether the execution that took `removed` out of the book, on this order's side, would have
    /// met this order first: it traded beyond this order's price, or at it with an order that came
    /// later. What counts is the price traded at, not the price shown: an order can rank at a better
    /// price than the feed shows for it, and trading there says nothing about a price further on.
    pub(crate) fn passed_over(&self, removed: &Removed) -> bool {
        let Some(at) = removed.traded_at else { return false };
        if self.beyond(at) {
            return true;
        }
        at == self.price && removed.price == self.price && !self.ahead.contains_key(&removed.order)
    }

    /// Whether `price` is past this order's: a trade there would have gone through it.
    pub(crate) fn beyond(&self, price: Price) -> bool {
        match self.side {
            Side::Buy => price < self.price,
            Side::Sell => price > self.price,
        }
    }

    /// Whether a new order on the other side reaches this order's price.
    pub(crate) fn reached_by(&self, added: &Added) -> bool {
        match self.side {
            Side::Buy => added.price <= self.price,
            Side::Sell => added.price >= self.price,
        }
    }

    /// Takes what left the book off the orders ahead.
    pub(crate) fn move_up(&mut self, removed: &Removed) {
        if let Some(ahead) = self.ahead.get_mut(&removed.order) {
            *ahead = ahead.saturating_sub(removed.shares);
            if removed.gone || *ahead == 0 {
                self.ahead.remove(&removed.order);
            }
        }
    }

    pub(crate) fn orders_ahead(&self) -> usize {
        self.ahead.len()
    }

    pub fn shares_ahead(&self) -> u64 {
        self.ahead.values().map(|&s| u64::from(s)).sum()
    }
}

/// An order as the strategy sent it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sent {
    pub sent: u64,
    pub arrives: u64,
    pub order: u64,
    pub side: Side,
    pub price: Price,
    pub shares: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Account {
    pub cash: i64,
    pub position: i64,
    /// Fees paid less rebates earned.
    pub fees: i64,
    pub shares_traded: u64,
}

#[derive(Clone, Debug, Default)]
pub struct Report {
    pub fills: Vec<Fill>,
    pub orders: Vec<Sent>,
    pub account: Account,
    /// The last midpoint, to value the position with.
    pub mid: Price,
}

impl Report {
    /// Cash plus the position at the last midpoint.
    pub fn value(&self) -> i64 {
        self.account.cash + self.account.position * i64::from(self.mid)
    }

    /// FNV-1a over every order and fill: equal runs give equal numbers.
    pub fn digest(&self) -> u64 {
        let mut h = 0xcbf2_9ce4_8422_2325u64;
        let mut mix = |v: u64| {
            v.to_le_bytes().iter().for_each(|&b| h = (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3))
        };
        for o in &self.orders {
            [o.sent, o.arrives, o.order, o.side as u64, o.price.into(), o.shares.into()]
                .into_iter()
                .for_each(&mut mix);
        }
        for f in &self.fills {
            [f.time, f.order, f.side as u64, f.price.into(), f.shares.into(), f.passive.into()]
                .into_iter()
                .for_each(&mut mix);
        }
        h
    }
}

/// A queue of things that arrive later, never overtaking one another.
struct Delayed<T> {
    queue: VecDeque<(u64, T)>,
    rng: Rng,
    delay: u64,
    jitter: u64,
    last: u64,
}

impl<T> Delayed<T> {
    fn new(delay: u64, jitter: u64, seed: u64) -> Self {
        Delayed { queue: VecDeque::new(), rng: Rng(seed), delay, jitter, last: 0 }
    }
    fn send(&mut self, now: u64, item: T) -> u64 {
        self.last = self.last.max(now + self.delay + self.rng.below(self.jitter + 1));
        self.queue.push_back((self.last, item));
        self.last
    }
    fn next_time(&self) -> u64 {
        self.queue.front().map_or(u64::MAX, |x| x.0)
    }
}

pub struct Sim {
    config: Config,
    pub book: Book,
    pub resting: Vec<Resting>,
    /// Shares of market orders that the strategy has already taken.
    taken: FxHashMap<u64, u32>,
    commands: Delayed<Command>,
    events: Delayed<Event>,
    quote: Quote,
    pub report: Report,
}

impl Sim {
    pub fn new(config: Config) -> Self {
        Sim {
            config,
            book: Book::new(),
            resting: Vec::new(),
            taken: FxHashMap::default(),
            commands: Delayed::new(config.order_ns, config.jitter_ns, config.seed),
            events: Delayed::new(config.feed_ns, config.jitter_ns, config.seed ^ 0x5EED),
            quote: Quote::default(),
            report: Report::default(),
        }
    }

    /// Runs the whole day. `watch` is called after every message of the instrument.
    pub fn run<'a>(
        &mut self,
        messages: impl IntoIterator<Item = Message<'a>>,
        strategy: &mut impl Strategy,
        mut watch: impl FnMut(u64, &Sim),
    ) {
        let locate = self.config.locate;
        let mut gateway = Gateway::default();
        let mut clock = 0;
        for message in messages.into_iter().filter(|m| m.header.locate == locate) {
            clock = message.header.timestamp.max(clock);
            self.until(clock, strategy, &mut gateway);
            self.market(clock, &message);
            watch(clock, self);
        }
        self.until(u64::MAX, strategy, &mut gateway);
    }

    /// Takes one message of the instrument at time `clock`, which does not go back.
    pub fn market(&mut self, clock: u64, message: &Message<'_>) {
        let effect = self.book.apply(message);
        self.on_market(clock, effect);
        self.publish(clock);
    }

    /// When the next order reaches the exchange or the next event the strategy; `u64::MAX` if
    /// nothing is on its way.
    pub fn next_due(&self) -> u64 {
        self.commands.next_time().min(self.events.next_time())
    }

    /// Sends a cancel at `now` that the strategy did not ask for.
    pub fn cancel(&mut self, now: u64, order: u64) {
        self.commands.send(now, Command::Cancel(order));
    }

    /// Delivers what is due before `time`: orders to the exchange, events to the strategy.
    fn until(&mut self, time: u64, strategy: &mut impl Strategy, gateway: &mut Gateway) {
        while self.next_due() < time {
            self.step(strategy, gateway, &mut ());
        }
    }

    /// Delivers the one thing due next.
    pub fn step(&mut self, strategy: &mut impl Strategy, gateway: &mut Gateway, client: &mut impl Client) {
        let (order, event) = (self.commands.next_time(), self.events.next_time());
        if order <= event {
            let Some((now, command)) = self.commands.queue.pop_front() else { return };
            self.on_command(now, command);
            self.publish(now);
        } else {
            let Some((now, event)) = self.events.queue.pop_front() else { return };
            client.told(&event);
            strategy.on_event(now, &event, gateway);
            for command in gateway.out.drain(..) {
                if !client.may_send(&command) {
                    if let Command::Submit { order, .. } = command {
                        self.events.send(now, Event::Done(order));
                    }
                    continue;
                }
                let arrives = self.commands.send(now, command);
                if let Command::Submit { order, side, price, shares } = command {
                    self.report.orders.push(Sent { sent: now, arrives, order, side, price, shares });
                }
            }
        }
    }

    fn publish(&mut self, now: u64) {
        let top = |side| self.book.best(self.config.locate, side).map(|l| (l.price, l.shares));
        let quote = Quote { bid: top(Side::Buy), ask: top(Side::Sell) };
        if quote != self.quote {
            self.quote = quote;
            self.report.mid = quote.mid().unwrap_or(self.report.mid);
            self.events.send(now, Event::Quote(quote));
        }
    }

    fn fill(&mut self, now: u64, order: u64, side: Side, price: Price, shares: u32, passive: bool) {
        let per_share = if passive { -self.config.maker_rebate } else { self.config.taker_fee };
        let fee = per_share * i64::from(shares);
        let signed = if side == Side::Buy { i64::from(shares) } else { -i64::from(shares) };
        let account = &mut self.report.account;
        account.cash -= signed * i64::from(price) + fee;
        account.position += signed;
        account.fees += fee;
        account.shares_traded += u64::from(shares);
        let fill = Fill { time: now, order, side, price, shares, passive };
        self.report.fills.push(fill);
        self.events.send(now, Event::Fill(fill));
    }

    /// Gives up to `shares` to the resting orders that `meets` accepts, best price first.
    fn hit(&mut self, now: u64, side: Side, mut shares: u32, meets: impl Fn(&Resting) -> bool) {
        let mut order: Vec<usize> = (0..self.resting.len())
            .filter(|&i| self.resting[i].side == side && meets(&self.resting[i]))
            .collect();
        order.sort_by_key(|&i| {
            let r = &self.resting[i];
            (if side == Side::Buy { Price::MAX - r.price } else { r.price }, r.order)
        });
        for i in order {
            let fill = shares.min(self.resting[i].shares);
            if fill > 0 {
                shares -= fill;
                self.resting[i].shares -= fill;
                let r = &self.resting[i];
                self.fill(now, r.order, side, r.price, fill, true);
            }
        }
        self.resting.retain(|r| r.shares > 0);
    }

    pub(crate) fn on_market(&mut self, now: u64, effect: Effect) {
        if let Some(removed) = effect.removed {
            if removed.traded_at.is_some() {
                self.hit(now, removed.side, removed.shares, |r| r.passed_over(&removed));
            }
            self.resting.iter_mut().for_each(|r| r.move_up(&removed));
            if removed.gone {
                self.taken.remove(&removed.order);
            }
        }
        if let Some(added) = effect.added {
            self.hit(now, added.side.opposite(), added.shares, |r| r.reached_by(&added));
        }
    }

    pub(crate) fn on_command(&mut self, now: u64, command: Command) {
        match command {
            Command::Cancel(order) => {
                if let Some(at) = self.resting.iter().position(|r| r.order == order) {
                    self.resting.remove(at);
                    self.events.send(now, Event::Done(order));
                }
            }
            Command::Submit { order, side, price, mut shares } => {
                let locate = self.config.locate;
                let crosses = |other: Price| match side {
                    Side::Buy => other <= price,
                    Side::Sell => other >= price,
                };
                // An order that would trade with our own is refused.
                if shares == 0 || self.resting.iter().any(|r| r.side != side && crosses(r.price)) {
                    self.events.send(now, Event::Done(order));
                    return;
                }
                self.events.send(now, Event::Accepted(order));
                let mut takes = Vec::new();
                'levels: for level in self.book.levels(locate, side.opposite()) {
                    if !crosses(level.price) {
                        break;
                    }
                    for (other, displayed) in self.book.queue(locate, side.opposite(), level.price) {
                        if shares == 0 {
                            break 'levels;
                        }
                        let used = self.taken.entry(other).or_insert(0);
                        let take = shares.min(displayed.saturating_sub(*used));
                        if take > 0 {
                            *used += take;
                            shares -= take;
                            takes.push((level.price, take));
                        }
                    }
                }
                for (at, take) in takes {
                    self.fill(now, order, side, at, take, false);
                }
                if shares > 0 {
                    let ahead = self.book.queue(locate, side, price);
                    self.resting.push(Resting::new(order, side, price, shares, ahead));
                }
            }
        }
    }
}

/// Quotes both sides, `back` ticks behind the best, and keeps the position within `limit`.
#[derive(Default)]
pub struct Maker {
    pub size: u32,
    pub limit: i64,
    pub back: u32,
    position: i64,
    /// Per side: order number, price, shares left, and whether a cancel is on its way.
    live: [Option<(u64, Price, u32, bool)>; 2],
}

impl Maker {
    pub fn new(size: u32, limit: i64, back: u32) -> Self {
        Maker { size, limit, back, ..Self::default() }
    }
}

impl Strategy for Maker {
    fn on_event(&mut self, _now: u64, event: &Event, gateway: &mut Gateway) {
        match *event {
            Event::Quote(quote) => {
                for side in [Side::Buy, Side::Sell] {
                    let (top, room) = match side {
                        Side::Buy => (quote.bid, self.limit - self.position),
                        Side::Sell => (quote.ask, self.limit + self.position),
                    };
                    let want = top.map(|(best, _)| match side {
                        Side::Buy => best - self.back * TICK,
                        Side::Sell => best + self.back * TICK,
                    });
                    let size = i64::from(self.size).min(room).max(0) as u32;
                    match self.live[side as usize] {
                        None => {
                            if let Some(price) = want.filter(|_| size > 0) {
                                let order = gateway.submit(side, price, size);
                                self.live[side as usize] = Some((order, price, size, false));
                            }
                        }
                        Some((order, price, left, false)) if want != Some(price) => {
                            gateway.cancel(order);
                            self.live[side as usize] = Some((order, price, left, true));
                        }
                        Some(_) => {}
                    }
                }
            }
            Event::Fill(fill) => {
                let signed = i64::from(fill.shares);
                self.position += if fill.side == Side::Buy { signed } else { -signed };
                if let Some(live) = &mut self.live[fill.side as usize]
                    && live.0 == fill.order
                {
                    live.2 = live.2.saturating_sub(fill.shares);
                    if live.2 == 0 {
                        self.live[fill.side as usize] = None;
                    }
                }
            }
            Event::Done(order) => {
                self.live.iter_mut().filter(|l| l.is_some_and(|l| l.0 == order)).for_each(|l| *l = None);
            }
            Event::Accepted(_) => {}
        }
    }
}

/// Takes the other side when one side of the top is `ratio` times the other, and keeps no order
/// resting.
#[derive(Default)]
pub struct Imbalance {
    pub size: u32,
    pub limit: i64,
    pub ratio: u64,
    position: i64,
    /// The order in flight and the shares it may still trade.
    busy: Option<(u64, u32)>,
}

impl Imbalance {
    pub fn new(size: u32, limit: i64, ratio: u64) -> Self {
        Imbalance { size, limit, ratio, ..Self::default() }
    }
}

impl Strategy for Imbalance {
    fn on_event(&mut self, _now: u64, event: &Event, gateway: &mut Gateway) {
        match *event {
            Event::Quote(Quote { bid: Some((bid, bids)), ask: Some((ask, asks)) }) if self.busy.is_none() => {
                let (side, price, room) = if bids >= self.ratio * asks {
                    (Side::Buy, ask, self.limit - self.position)
                } else if asks >= self.ratio * bids {
                    (Side::Sell, bid, self.limit + self.position)
                } else {
                    return;
                };
                let size = i64::from(self.size).min(room).max(0) as u32;
                if size > 0 {
                    self.busy = Some((gateway.submit(side, price, size), size));
                }
            }
            // Whatever did not trade on arrival is taken back.
            Event::Accepted(order) => gateway.cancel(order),
            Event::Fill(fill) => {
                let signed = i64::from(fill.shares);
                self.position += if fill.side == Side::Buy { signed } else { -signed };
                if let Some((order, left)) = self.busy
                    && order == fill.order
                {
                    self.busy = (left > fill.shares).then(|| (order, left - fill.shares));
                }
            }
            Event::Done(order) if self.busy.is_some_and(|b| b.0 == order) => self.busy = None,
            _ => {}
        }
    }
}
