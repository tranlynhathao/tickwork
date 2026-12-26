//! Grades the backtest's fill rule against orders that really rested on the exchange.
//!
//! The method, fixed before any real day was graded:
//!
//! - **Which orders.** Every new resting order (an add, or the new half of a replace) placed from
//!   09:35 to 15:30 whose number, hashed with a seed, falls in one of `one_in` classes. So the
//!   choice does not depend on what happens to the order.
//! - **The question.** The order's own messages are taken out of the feed, and an identical order of
//!   ours is put in at the same moment: same side, price and size, the same place in the queue, no
//!   delay. Where the real one was cut down by a partial cancel, ours is cut down too.
//! - **The truth** is what the real order traded up to the time it left the book (cancelled,
//!   replaced or filled), or 16:00 if it was still there. Ours is asked for what it had traded by
//!   the same time, and, for real orders that filled completely, also 1 second and 60 seconds later.
//! - **Two markets without the real order**, because the feed cannot say what would have happened
//!   without it. *Taken out*: its messages vanish and nothing else changes. By price and time
//!   priority nothing behind it, and nothing at a worse price, trades while it is there, so this
//!   market holds almost no evidence of its fills until after it has left. *Passed on*: what it
//!   traded is traded by whoever waited behind it at its price, if anyone did, which is what the
//!   exchange would have done with the same incoming order. There the backtest's rule is right by
//!   construction wherever someone waited, so that market tests the other rules, and how often
//!   someone waited.
//! - **Queue known only roughly.** Besides the backtest's own rule, which knows every order ahead,
//!   three rules that know only the number of shares ahead, as from a feed of price levels. An
//!   execution at the price takes from the front; a cancel is assumed to come from behind, from
//!   anywhere in proportion, or from ahead.
//!
//! Only one day is used to find mistakes in the grading or the rule; the numbers reported come from
//! other days.
//!
//! One change was made on that day, 30 January 2019. An order can rank at a better price than the
//! feed shows for it, and then trades at that price ahead of its turn. The rule took such a trade as
//! having met our order at the shown price first. It now goes by the price the trade was made at.

use crate::backtest::Resting;
use crate::book::{Added, Book, Removed};
use crate::itch::{Body, Message, Price, Side};
use crate::synth::Rng;
use rustc_hash::{FxHashMap, FxHashSet};
use std::collections::VecDeque;

/// The rules compared: the backtest's own, then three that see only shares per price.
pub const MODELS: [&str; 4] = ["queue known", "cancels behind", "cancels in proportion", "cancels ahead"];

/// How much longer a real order that filled completely is followed, in nanoseconds.
pub const LATE: [u64; 2] = [1_000_000_000, 60_000_000_000];

/// The two markets without the real order, in the order they are kept.
pub const MARKETS: [&str; 2] = ["taken out", "passed on"];

#[derive(Clone, Copy, Debug)]
pub struct Grading {
    pub one_in: u64,
    pub seed: u64,
    /// Orders are taken from `from` up to `until`, and followed no further than `end`.
    pub from: u64,
    pub until: u64,
    pub end: u64,
}

impl Default for Grading {
    fn default() -> Self {
        let at = |hour: u64, minute: u64| (hour * 3600 + minute * 60) * 1_000_000_000;
        Grading { one_in: 1000, seed: 1, from: at(9, 35), until: at(15, 30), end: at(16, 0) }
    }
}

/// What happened to the order, or what a rule said happened.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Told {
    /// Shares traded by the time the real order left the book.
    pub filled: u32,
    /// Shares traded [`LATE`] after that.
    pub late: [u32; 2],
    /// When the first share traded, and what showed it; nothing is said of why for the real order.
    pub first: Option<u64>,
    pub why: Option<Why>,
}

#[derive(Clone, Copy, Debug)]
pub struct Graded {
    pub order: u64,
    pub locate: u16,
    pub side: Side,
    pub price: Price,
    pub shares: u32,
    pub placed: u64,
    /// Price levels better than this one when it was placed.
    pub better: usize,
    /// Shares ahead of it in its queue when it was placed.
    pub ahead: u64,
    /// When the real order left the book.
    pub ended: u64,
    /// It was still there at the end of the watch.
    pub open: bool,
    pub real: Told,
    /// Shares it traded while another order waited behind it.
    pub behind: u32,
    /// What each rule said in each market: `said[market][rule]`.
    pub said: [[Told; 4]; 2],
}

/// Where a graded order stands at this moment, for showing one order's life: what the real one has
/// traded, and, where the real one is passed on, what each rule believes is ahead and has traded.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Peek {
    pub real: u32,
    pub ahead: [u64; 4],
    pub filled: [u32; 4],
}

/// Our order in one of the markets.
#[derive(Clone)]
struct World {
    /// Under the backtest's rule.
    exact: Resting,
    /// Shares ahead and shares left, for each rule that sees only shares.
    rough: [(f64, u32); 3],
}

struct Shadow {
    graded: Graded,
    worlds: [World; 2],
    /// Shares of the real order still in the book; `None` once it has left.
    real_left: Option<u32>,
}

fn give(told: &mut Told, left: &mut u32, now: u64, shares: u32, why: Why) {
    let shares = shares.min(*left);
    if shares > 0 {
        *left -= shares;
        told.filled += shares;
        if told.first.is_none() {
            (told.first, told.why) = (Some(now), Some(why));
        }
    }
}

/// What in an execution showed that an order at `price` would have traded.
fn why(price: Price, removed: &Removed) -> Why {
    if removed.price == price { Why::Turn } else { Why::Through }
}

/// What made a rule fill an order for the first time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// An order at its price that waited behind it traded.
    Turn,
    /// A trade went past its price.
    Through,
    /// A new order on the other side reached its price, as happens while trading is halted.
    Crossing,
}

impl World {
    /// A message of the market: `level` is what rests at our price after it, without the real order.
    fn removed(&mut self, now: u64, removed: &Removed, level: u64, said: &mut [Told; 4]) {
        let traded = removed.traded_at.is_some();
        let [exact, rough @ ..] = said;
        if self.exact.passed_over(removed) {
            let why = why(self.exact.price, removed);
            give(exact, &mut self.exact.shares, now, removed.shares, why);
        }
        self.exact.move_up(removed);
        let price = self.exact.price;
        let beyond = removed.traded_at.is_some_and(|at| self.exact.beyond(at));
        let gone = f64::from(removed.shares);
        for (rule, (told, (ahead, left))) in rough.iter_mut().zip(&mut self.rough).enumerate() {
            if beyond {
                give(told, left, now, removed.shares, why(price, removed));
            }
            if removed.price == price {
                if traded {
                    // Shares that traded here at a better price than shown were ahead of us.
                    let reached = (gone - *ahead).max(0.0) as u32;
                    *ahead = (*ahead - gone).max(0.0);
                    if removed.traded_at == Some(price) {
                        give(told, left, now, reached, why(price, removed));
                    }
                } else {
                    let before = level as f64 + gone;
                    match rule {
                        0 => {}
                        1 => *ahead -= gone * *ahead / before,
                        _ => *ahead = (*ahead - gone).max(0.0),
                    }
                }
                // No more can be ahead than is there.
                *ahead = ahead.min(level as f64);
            }
        }
    }

    /// A new order on the other side.
    fn added(&mut self, now: u64, added: &Added, said: &mut [Told; 4]) {
        if !self.exact.reached_by(added) {
            return;
        }
        let [exact, rough @ ..] = said;
        give(exact, &mut self.exact.shares, now, added.shares, Why::Crossing);
        for (told, (_, left)) in rough.iter_mut().zip(&mut self.rough) {
            give(told, left, now, added.shares, Why::Crossing);
        }
    }

    /// The real order was cut down without trading; so is ours.
    fn cut(&mut self, shares: u32) {
        self.exact.shares = self.exact.shares.saturating_sub(shares);
        self.rough.iter_mut().for_each(|(_, left)| *left = left.saturating_sub(shares));
    }
}

impl Shadow {
    fn removed(&mut self, now: u64, removed: &Removed, level: u64) {
        for (world, said) in self.worlds.iter_mut().zip(&mut self.graded.said) {
            world.removed(now, removed, level, said);
        }
    }

    fn added(&mut self, now: u64, added: &Added) {
        for (world, said) in self.worlds.iter_mut().zip(&mut self.graded.said) {
            world.added(now, added, said);
        }
    }

    /// The real order's own message. `orders` and `level` are what rests at its price after it,
    /// without the real order.
    fn own(&mut self, now: u64, removed: &Removed, orders: usize, level: u64) {
        let left = self.real_left.expect("a message of an order that is there");
        if removed.traded_at.is_some() {
            self.graded.real.filled += removed.shares;
            self.graded.real.first.get_or_insert(now);
            // Somebody waits behind if not everyone at the price is ahead.
            if orders > self.worlds[1].exact.orders_ahead() {
                self.graded.behind += removed.shares;
                let passed = Removed { order: u64::MAX, gone: false, ..*removed };
                self.worlds[1].removed(now, &passed, level, &mut self.graded.said[1]);
            }
        } else if !removed.gone {
            self.worlds.iter_mut().for_each(|w| w.cut(removed.shares));
        }
        self.real_left = (!removed.gone).then(|| left - removed.shares);
    }

    fn filled(&self) -> [[u32; 4]; 2] {
        self.graded.said.map(|market| market.map(|told| told.filled))
    }

    fn note(&mut self, stage: usize) {
        for told in self.graded.said.as_flattened_mut() {
            match stage {
                0 => told.late = [told.filled; 2],
                _ => told.late[stage - 1..].fill(told.filled),
            }
        }
    }

    /// Puts back into `filled` what each had traded when the real order left.
    fn graded(mut self, at_end: &[[u32; 4]; 2]) -> Graded {
        for (told, &filled) in self.graded.said.as_flattened_mut().iter_mut().zip(at_end.as_flattened()) {
            told.filled = filled;
        }
        self.graded.real.late = [self.graded.real.filled; 2];
        self.graded
    }
}

/// Follows a day message by message.
pub struct Grader {
    config: Grading,
    pub book: Book,
    shadows: Vec<Option<Shadow>>,
    free: Vec<usize>,
    /// Shadows of each instrument.
    live: Vec<Vec<usize>>,
    /// The shadow of each real order that is still in the book.
    own: FxHashMap<u64, usize>,
    /// Shadows waiting for the moment at which they are asked: when the real order left, and
    /// [`LATE`] after that. Each queue is in time order.
    due: [VecDeque<(u64, usize)>; 3],
    /// What each shadow had traded when the real order left.
    at_end: Vec<[[u32; 4]; 2]>,
    clock: u64,
    closed: bool,
    pub graded: Vec<Graded>,
    /// Executions of displayed orders from `from` to `end`, and those of them that did not take
    /// the first order in line.
    pub executions: u64,
    pub not_first: u64,
    /// Of those, the ones reported at another price than the order shows.
    pub other_price: u64,
    /// Grade only these orders, to watch a few chosen from an earlier pass over the same messages.
    pub only: Option<FxHashSet<u64>>,
}

impl Grader {
    pub fn new(config: Grading) -> Self {
        Grader {
            config,
            book: Book::new(),
            shadows: Vec::new(),
            free: Vec::new(),
            live: vec![Vec::new(); 1 << 16],
            own: FxHashMap::default(),
            due: Default::default(),
            at_end: Vec::new(),
            clock: 0,
            closed: false,
            graded: Vec::new(),
            executions: 0,
            not_first: 0,
            other_price: 0,
            only: None,
        }
    }

    pub fn message(&mut self, msg: &Message<'_>) {
        let now = msg.header.timestamp.max(self.clock);
        self.clock = now;
        if now >= self.config.end {
            self.finish();
        }
        self.ask(now);
        let at = match msg.body {
            Body::ExecutedWithPrice { price, .. } => Some(price),
            _ => None,
        };
        if let Body::Executed { order, .. } | Body::ExecutedWithPrice { order, .. } = msg.body
            && !self.closed
            && now >= self.config.from
            && let Some((locate, side, price, _)) = self.book.order(order)
        {
            self.executions += 1;
            let first = self.book.queue(locate, side, price).next();
            if first.is_some_and(|(id, _)| id != order) {
                self.not_first += 1;
                self.other_price += u64::from(at.is_some_and(|at| at != price));
            }
        }
        let effect = self.book.apply(msg);
        if self.closed {
            return;
        }
        if let Some(removed) = effect.removed {
            self.removed(now, removed);
        }
        if let Some(added) = effect.added {
            for &at in &self.live[usize::from(added.locate)] {
                let shadow = self.shadows[at].as_mut().expect("a live shadow");
                if shadow.graded.side != added.side {
                    shadow.added(now, &added);
                }
            }
            self.consider(now, added);
        }
    }

    fn removed(&mut self, now: u64, removed: Removed) {
        let mine = self.own.get(&removed.order).copied();
        for &at in &self.live[usize::from(removed.locate)] {
            let shadow = self.shadows[at].as_mut().expect("a live shadow");
            if Some(at) == mine || shadow.graded.side != removed.side {
                continue;
            }
            let (price, side) = (shadow.graded.price, removed.side);
            // A cancel at another price changes nothing for this order, under any rule.
            if removed.price != price && removed.traded_at.is_none() {
                continue;
            }
            // Only a change at our price needs to know what is left there.
            let level = if removed.price == price {
                let there = self.book.level(removed.locate, side, price).map_or(0, |l| l.shares);
                there - u64::from(shadow.real_left.unwrap_or(0))
            } else {
                0
            };
            shadow.removed(now, &removed, level);
        }
        let Some(at) = mine else { return };
        let shadow = self.shadows[at].as_mut().expect("a live shadow");
        let (mut orders, mut level) = self
            .book
            .level(removed.locate, removed.side, removed.price)
            .map_or((0, 0), |l| (l.orders as usize, l.shares));
        if !removed.gone {
            let left = shadow.real_left.expect("a message of an order that is there") - removed.shares;
            orders -= 1;
            level -= u64::from(left);
        }
        shadow.own(now, &removed, orders, level);
        if removed.gone {
            shadow.graded.ended = now;
            self.own.remove(&removed.order);
            self.due[0].push_back((now, at));
        }
    }

    /// The graded order `order`, while it is still followed.
    pub fn peek(&self, order: u64) -> Option<Peek> {
        let shadow = self.shadows.iter().flatten().find(|s| s.graded.order == order)?;
        let world = &shadow.worlds[1];
        let mut ahead = [world.exact.shares_ahead(); 4];
        for (out, (rough, _)) in ahead[1..].iter_mut().zip(world.rough) {
            *out = rough.round() as u64;
        }
        Some(Peek { real: shadow.graded.real.filled, ahead, filled: shadow.graded.said[1].map(|t| t.filled) })
    }

    /// Takes the order just added for grading, if the draw picks it.
    fn consider(&mut self, now: u64, added: Added) {
        let Grading { one_in, seed, from, until, .. } = self.config;
        if now < from || now >= until || !Rng(added.order ^ seed).next_u64().is_multiple_of(one_in.max(1)) {
            return;
        }
        if self.only.as_ref().is_some_and(|only| !only.contains(&added.order)) {
            return;
        }
        let Added { order, locate, side, price, shares } = added;
        // An order that rests across the other side (in an auction) is not what is asked about.
        let crossed = self.book.best(locate, side.opposite()).is_some_and(|other| match side {
            Side::Buy => other.price <= price,
            Side::Sell => other.price >= price,
        });
        if crossed {
            return;
        }
        let mut queue: Vec<(u64, u32)> = self.book.queue(locate, side, price).collect();
        if queue.pop().is_none_or(|(last, _)| last != order) {
            return;
        }
        let ahead: u64 = queue.iter().map(|&(_, s)| u64::from(s)).sum();
        let graded = Graded {
            order,
            locate,
            side,
            price,
            shares,
            placed: now,
            better: self.book.standing(locate, side, price).1,
            ahead,
            ended: now,
            open: false,
            real: Told::default(),
            behind: 0,
            said: Default::default(),
        };
        let world = World {
            exact: Resting::new(order, side, price, shares, queue),
            rough: [(ahead as f64, shares); 3],
        };
        let shadow = Shadow { graded, worlds: [world.clone(), world], real_left: Some(shares) };
        let at = match self.free.pop() {
            Some(at) => {
                self.shadows[at] = Some(shadow);
                at
            }
            None => {
                self.shadows.push(Some(shadow));
                self.at_end.push(Default::default());
                self.shadows.len() - 1
            }
        };
        self.live[usize::from(locate)].push(at);
        self.own.insert(order, at);
    }

    /// Asks every shadow whose moment is before `now`. Messages that carry the same time as the
    /// moment still count: what one incoming order does is spread over several of them.
    fn ask(&mut self, now: u64) {
        for stage in 0..3 {
            while let Some(&(time, at)) = self.due[stage].front() {
                if time >= now {
                    break;
                }
                self.due[stage].pop_front();
                let shadow = self.shadows[at].as_mut().expect("a live shadow");
                if stage == 0 {
                    self.at_end[at] = shadow.filled();
                    shadow.note(0);
                    // Only one that really filled completely would still be resting in a backtest.
                    if shadow.graded.real.filled == shadow.graded.shares {
                        self.due[1].push_back((time + LATE[0], at));
                        continue;
                    }
                } else {
                    shadow.note(stage);
                    if stage == 1 {
                        self.due[2].push_back((time - LATE[0] + LATE[1], at));
                        continue;
                    }
                }
                self.done(at);
            }
        }
    }

    fn done(&mut self, at: usize) {
        let shadow = self.shadows[at].take().expect("a live shadow");
        let live = &mut self.live[usize::from(shadow.graded.locate)];
        let place = live.iter().position(|&other| other == at).expect("listed under its instrument");
        live.swap_remove(place);
        self.free.push(at);
        self.graded.push(shadow.graded(&self.at_end[at]));
    }

    /// The watch is over: asks what is still waiting, and takes no more.
    pub fn finish(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        let end = self.clock.min(self.config.end);
        self.ask(end);
        let mut waiting = Vec::new();
        for (stage, queue) in self.due.iter_mut().enumerate() {
            waiting.extend(queue.drain(..).map(|(_, at)| (stage, at)));
        }
        for (stage, at) in waiting {
            let shadow = self.shadows[at].as_mut().expect("a live shadow");
            if stage == 0 {
                self.at_end[at] = shadow.filled();
                shadow.note(0);
            } else {
                shadow.note(stage);
            }
            self.done(at);
        }
        let mut open: Vec<usize> = self.own.drain().map(|(_, at)| at).collect();
        open.sort_unstable();
        for at in open {
            let shadow = self.shadows[at].as_mut().expect("a live shadow");
            shadow.graded.ended = end;
            shadow.graded.open = true;
            self.at_end[at] = shadow.filled();
            shadow.note(0);
            self.done(at);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backtest::{Command, Config, Sim};
    use crate::book::Effect;
    use crate::itch::{self, Header};
    use crate::synth::{Crowded, crowded};

    const EVERY: Grading = Grading { one_in: 1, seed: 1, from: 0, until: u64::MAX, end: u64::MAX };

    fn at(time: u64, body: Body<'static>) -> Message<'static> {
        Message { header: Header { locate: 1, tracking: 0, timestamp: time }, body }
    }

    fn add(time: u64, order: u64, shares: u32) -> Message<'static> {
        let body = Body::Add { order, side: Side::Buy, shares, stock: b"ABC     ", price: 5000, mpid: None };
        at(time, body)
    }

    /// The order graded second: 100 shares ahead of it and 50 behind.
    fn second(first_leaves: Body<'static>) -> Graded {
        let day = [
            add(10, 1, 100),
            add(20, 2, 80),
            add(30, 3, 50),
            at(40, first_leaves),
            at(50, Body::Executed { order: 2, shares: 80, matched: 2 }),
        ];
        let mut grader = Grader::new(EVERY);
        day.iter().for_each(|m| grader.message(m));
        grader.finish();
        *grader.graded.iter().find(|g| g.order == 2).expect("graded")
    }

    #[test]
    fn what_each_rule_says_in_each_market() {
        let traded = second(Body::Executed { order: 1, shares: 100, matched: 1 });
        assert_eq!((traded.real.filled, traded.behind, traded.ahead), (80, 80, 100));
        assert_eq!(traded.said[0].map(|t| t.filled), [0; 4], "taken out, nothing shows");
        assert_eq!(traded.said[1].map(|t| t.filled), [80; 4], "passed on, everybody sees it");
        // The order ahead is cancelled. A rule that sees only shares and puts cancels behind still
        // believes in 50 shares ahead: as many as are left at the price.
        let cancelled = second(Body::Delete { order: 1 });
        assert_eq!(cancelled.said[1].map(|t| t.filled), [80, 30, 46, 80]);
    }

    /// The exact rule is the backtest's: the engine, given each market and sent the same order at
    /// the same moment, has to fill what the grader says.
    #[test]
    fn a_trade_at_a_better_price_than_shown_is_no_evidence() {
        let bid = Resting::new(1, Side::Buy, 10_000, 100, [(7, 50)]);
        let execution = |order, price, at| Removed {
            order,
            locate: 1,
            side: Side::Buy,
            price,
            shares: 100,
            traded_at: Some(at),
            gone: true,
        };
        // An order behind, at the price shown; then the same order, ranked and traded higher.
        assert!(bid.passed_over(&execution(9, 10_000, 10_000)));
        assert!(!bid.passed_over(&execution(9, 10_000, 10_100)));
        // A trade below the bid went through it, whatever was shown; one above never reached it.
        assert!(bid.passed_over(&execution(9, 10_000, 9_900)));
        assert!(!bid.passed_over(&execution(9, 10_100, 10_100)));
        assert!(!bid.passed_over(&execution(7, 10_000, 10_000)));
    }

    #[test]
    fn the_grader_says_what_the_backtest_does() {
        let data = crowded(Crowded { seed: 3, instruments: 4, messages: 30_000, resting: 1_000 });
        let messages: Vec<Message> = itch::messages(&data).map(Result::unwrap).collect();
        let mut grader = Grader::new(Grading { one_in: 7, seed: 5, ..EVERY });
        messages.iter().for_each(|m| grader.message(m));
        grader.finish();
        // The made-up day lasts milliseconds, so "60 seconds later" is its end.
        let mut filled = [0u32; 2];
        for graded in &grader.graded {
            let whole = !graded.open && graded.real.filled == graded.shares;
            let until = if whole { u64::MAX } else { graded.ended };
            for (market, filled) in filled.iter_mut().enumerate() {
                let got = backtest(&messages, graded, market == 1, until);
                let said = graded.said[market][0];
                let asked = if whole { said.late[1] } else { said.filled };
                assert_eq!(got, asked, "{} {graded:?}", MARKETS[market]);
                *filled += u32::from(got > 0);
            }
        }
        assert!(grader.graded.len() > 1_000, "{} orders checked", grader.graded.len());
        assert!(filled[0] > 0 && filled[1] > 20, "{filled:?} of them filled");
    }

    /// Shares the backtest fills for an order like `graded` up to the time `until`.
    fn backtest(messages: &[Message], graded: &Graded, passed_on: bool, until: u64) -> u32 {
        let config =
            Config { locate: graded.locate, feed_ns: 0, order_ns: 0, jitter_ns: 0, ..Config::default() };
        let mut sim = Sim::new(config);
        // The book with the real order in it, to know who waits behind.
        let mut real = Book::new();
        let mut placed = false;
        for msg in messages.iter().filter(|m| m.header.locate == graded.locate) {
            let time = msg.header.timestamp;
            if placed && time > until {
                break;
            }
            let effect = real.apply(msg);
            let market = |body| Message { header: msg.header, body };
            let stock = &crate::synth::symbol(graded.locate);
            match msg.body {
                Body::Add { order, .. } if order == graded.order => {}
                Body::Executed { order, .. } | Body::ExecutedWithPrice { order, .. }
                    if order == graded.order =>
                {
                    let removed = effect.removed.expect("an execution");
                    let last = real.queue(graded.locate, graded.side, graded.price).last();
                    if passed_on && last.is_some_and(|(id, _)| id != graded.order) {
                        let removed = Some(Removed { order: u64::MAX, gone: false, ..removed });
                        sim.on_market(time, Effect { removed, added: None });
                    }
                    continue;
                }
                Body::Delete { order } if order == graded.order => continue,
                Body::Cancel { order, shares } if order == graded.order => {
                    sim.resting.iter_mut().for_each(|r| r.shares = r.shares.saturating_sub(shares));
                    continue;
                }
                // The real order is replaced: what replaces it is part of the market.
                Body::Replace { old, new, shares, price } if old == graded.order => {
                    let body = Body::Add { order: new, side: graded.side, shares, stock, price, mpid: None };
                    sim.market(time, &market(body));
                    continue;
                }
                // Placed by a replace: the old order still leaves.
                Body::Replace { old, new, .. } if new == graded.order => {
                    sim.market(time, &market(Body::Delete { order: old }));
                }
                _ => {
                    sim.market(time, msg);
                    continue;
                }
            }
            placed = true;
            let Graded { side, price, shares, .. } = *graded;
            sim.on_command(time, Command::Submit { order: 1, side, price, shares });
        }
        assert!(placed, "{graded:?}");
        sim.report.fills.iter().map(|f| f.shares).sum()
    }
}
