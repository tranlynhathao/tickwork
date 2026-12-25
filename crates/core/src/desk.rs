//! One account and one kind of strategy over many instruments of a day at once, every order passing
//! the risk gate before it leaves.
//!
//! Each instrument is replayed as in [`crate::backtest`], with delays of its own drawn from the
//! seed, and what is due is delivered in order of time over all of them. So the same messages,
//! setup and seed give the same orders and fills.

use crate::backtest::{Client, Command, Config, Event, Gateway, Maker, Report, Sim};
use crate::itch::Message;
use crate::risk::{Gate, Halt, Limits};
use std::cmp::Reverse;
use std::collections::BinaryHeap;

#[derive(Clone, Copy, Debug)]
pub struct Setup {
    /// Delays and fees. Its instrument is not used, and each one's seed is made from its seed.
    pub config: Config,
    pub limits: Limits,
    /// Shares the maker quotes on each side.
    pub size: u32,
    /// Position the maker itself stops adding at.
    pub own_limit: i64,
    /// Ticks behind the best it quotes.
    pub back: u32,
    /// When the switch is thrown.
    pub switch_at: Option<u64>,
}

impl Default for Setup {
    fn default() -> Self {
        Setup {
            config: Config::default(),
            limits: Limits::NONE,
            size: 200,
            own_limit: 600,
            back: 0,
            switch_at: None,
        }
    }
}

#[derive(Debug)]
pub struct Outcome {
    /// Per instrument, in the order given.
    pub reports: Vec<(u16, Report)>,
    /// When everything stopped, and why.
    pub halted: Option<(u64, Halt)>,
    /// Orders refused: after the halt, for a position, for the value held.
    pub blocked: [u64; 3],
    /// What the day made or lost at the last prices the trader saw.
    pub value: i64,
    /// The most value held and on order right after an order that added to it was let through. Prices
    /// can carry what is held past the limit; an order cannot.
    pub most_gross: i64,
}

impl Outcome {
    /// Over every order and fill of every instrument.
    pub fn digest(&self) -> u64 {
        self.reports.iter().fold(0xcbf2_9ce4_8422_2325, |h, (locate, r)| {
            (h ^ u64::from(*locate) ^ r.digest().rotate_left(17)).wrapping_mul(0x100_0000_01b3)
        })
    }
}

/// The trader's side of one instrument.
struct Guard<'a> {
    gate: &'a mut Gate,
    locate: u16,
    config: Config,
    most_gross: &'a mut i64,
}

impl Client for Guard<'_> {
    fn told(&mut self, event: &Event) {
        match *event {
            Event::Quote(quote) => {
                if let Some(mid) = quote.mid() {
                    self.gate.mark(self.locate, mid);
                }
            }
            Event::Fill(fill) => {
                let per_share = if fill.passive { -self.config.maker_rebate } else { self.config.taker_fee };
                let fee = per_share * i64::from(fill.shares);
                self.gate.filled(self.locate, fill.order, fill.side, fill.price, fill.shares, fee);
            }
            Event::Done(order) => self.gate.done(self.locate, order),
            Event::Accepted(_) => {}
        }
    }

    fn may_send(&mut self, command: &Command) -> bool {
        let Command::Submit { order, side, price, shares } = *command else { return true };
        let before = self.gate.gross();
        let may = self.gate.submit(self.locate, order, side, price, shares).is_ok();
        if may && self.gate.gross() > before {
            *self.most_gross = (*self.most_gross).max(self.gate.gross());
        }
        may
    }
}

struct Instrument {
    locate: u16,
    sim: Sim,
    maker: Maker,
    gateway: Gateway,
}

struct Floor {
    setup: Setup,
    all: Vec<Instrument>,
    /// Where each stock locate is in `all`.
    index: Vec<usize>,
    gate: Gate,
    halted: Option<(u64, Halt)>,
    most_gross: i64,
    /// What is on its way, earliest first. An entry whose time has changed is skipped.
    due: BinaryHeap<Reverse<(u64, usize)>>,
}

impl Floor {
    fn expect(&mut self, i: usize) {
        let at = self.all[i].sim.next_due();
        if at != u64::MAX {
            self.due.push(Reverse((at, i)));
        }
    }

    /// Throws the switch if its time has come.
    fn switch(&mut self, now: u64) {
        if let Some(at) = self.setup.switch_at.filter(|&at| at <= now && self.halted.is_none()) {
            self.gate.halt();
            self.look(at);
        }
    }

    /// Notices a halt and takes back what is out.
    fn look(&mut self, now: u64) {
        let Some(why) = self.gate.halted().filter(|_| self.halted.is_none()) else { return };
        self.halted = Some((now, why));
        let mut open: Vec<(u16, u64)> = self.gate.outstanding().collect();
        open.sort_unstable();
        for (locate, order) in open {
            let i = self.index[usize::from(locate)];
            self.all[i].sim.cancel(now, order);
            self.expect(i);
        }
    }

    /// Delivers everything due before `until`, over all instruments in order of time.
    fn advance(&mut self, until: u64) {
        while let Some(&Reverse((time, i))) = self.due.peek() {
            if time >= until {
                break;
            }
            // Before anything at or after the switch's time: what is cancelled then takes its place.
            if self.halted.is_none() && self.setup.switch_at.is_some_and(|at| at <= time) {
                self.switch(time);
                continue;
            }
            self.due.pop();
            let one = &mut self.all[i];
            if one.sim.next_due() != time {
                continue;
            }
            let mut guard = Guard {
                gate: &mut self.gate,
                locate: one.locate,
                config: self.setup.config,
                most_gross: &mut self.most_gross,
            };
            one.sim.step(&mut one.maker, &mut one.gateway, &mut guard);
            self.expect(i);
            self.look(time);
        }
    }
}

/// Replays `messages` for the instruments in `instruments`, by stock locate.
pub fn run<'a>(
    messages: impl IntoIterator<Item = Message<'a>>,
    instruments: &[u16],
    setup: &Setup,
) -> Outcome {
    let mut index = vec![usize::MAX; 1 << 16];
    let all: Vec<Instrument> = instruments
        .iter()
        .enumerate()
        .map(|(i, &locate)| {
            index[usize::from(locate)] = i;
            let seed = setup.config.seed.wrapping_mul(0x1_0000).wrapping_add(u64::from(locate));
            Instrument {
                locate,
                sim: Sim::new(Config { locate, seed, ..setup.config }),
                maker: Maker::new(setup.size, setup.own_limit, setup.back),
                gateway: Gateway::default(),
            }
        })
        .collect();
    let mut floor = Floor {
        setup: *setup,
        all,
        index,
        gate: Gate::new(setup.limits),
        halted: None,
        most_gross: 0,
        due: BinaryHeap::new(),
    };
    let mut clock = 0;
    for message in messages {
        let i = floor.index[usize::from(message.header.locate)];
        if i == usize::MAX {
            continue;
        }
        clock = message.header.timestamp.max(clock);
        floor.advance(clock);
        floor.switch(clock);
        floor.all[i].sim.market(clock, &message);
        floor.expect(i);
    }
    floor.advance(u64::MAX);
    Outcome {
        reports: floor.all.into_iter().map(|one| (one.locate, one.sim.report)).collect(),
        halted: floor.halted,
        blocked: floor.gate.blocked,
        value: floor.gate.value(),
        most_gross: floor.most_gross,
    }
}
