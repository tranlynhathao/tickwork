use tickwork_core::backtest::{Config, Maker, Sim};
use tickwork_core::desk::{Outcome, Setup, run};
use tickwork_core::itch::{self, Frames, Message, Side};
use tickwork_core::live::Trader;
use tickwork_core::risk::{Block, Gate, Halt, Limits};
use tickwork_core::synth::{Day, generate};

const NAMES: u16 = 12;
/// Ten thousandths of a dollar.
const DOLLAR: i64 = 10_000;

fn day(seed: u64) -> Vec<u8> {
    generate(Day { seed, instruments: NAMES, messages: 150_000, gap_ns: 100_000 })
}

fn replay(data: &[u8], setup: &Setup) -> Outcome {
    let instruments: Vec<u16> = (1..=NAMES).collect();
    run(itch::messages(data).map(Result::unwrap), &instruments, setup)
}

fn setup(limits: Limits) -> Setup {
    // The maker's own limit is out of the way, so that the gate's is what binds.
    Setup { limits, size: 300, own_limit: 1_000_000, ..Setup::default() }
}

/// The largest position any instrument ever had, by its fills.
fn most_held(outcome: &Outcome) -> i64 {
    let mut most = 0;
    for (_, report) in &outcome.reports {
        let mut position = 0i64;
        for fill in &report.fills {
            let shares = i64::from(fill.shares);
            position += if fill.side == Side::Buy { shares } else { -shares };
            most = most.max(position.abs());
        }
    }
    most
}

fn partial_fills(outcome: &Outcome) -> usize {
    outcome
        .reports
        .iter()
        .flat_map(|(_, r)| r.fills.iter().map(move |f| (r, f)))
        .filter(|(r, f)| r.orders.iter().any(|o| o.order == f.order && f.shares < o.shares))
        .count()
}

#[test]
fn the_gate_counts_an_order_until_it_is_off_the_book() {
    let limits = Limits { position: 500, gross: 10_000 * DOLLAR, loss: 100 * DOLLAR };
    let mut gate = Gate::new(limits);
    let price = 20 * DOLLAR as u32;
    assert_eq!(gate.submit(1, 1, Side::Buy, price, 300), Ok(()));
    // 300 on order and 300 more would pass 500, whatever has filled.
    assert_eq!(gate.submit(1, 2, Side::Buy, price, 300), Err(Block::Position));
    gate.filled(1, 1, Side::Buy, price, 100, 0);
    assert_eq!((gate.position(1), gate.gross()), (100, 300 * 20 * DOLLAR));
    assert_eq!(gate.submit(1, 3, Side::Buy, price, 201), Err(Block::Position));
    // Selling what is held, and as far the other way, is within the limit.
    assert_eq!(gate.submit(1, 4, Side::Sell, price, 600), Ok(()));
    assert_eq!(gate.submit(1, 5, Side::Sell, price, 1), Err(Block::Position));
    // 100 held and 200 still to buy are 6,000 dollars; the 600 offered could leave 500 short: 10,000.
    assert_eq!(gate.gross(), 500 * 20 * DOLLAR);
    assert_eq!(gate.submit(2, 1, Side::Buy, price, 1), Err(Block::Gross));
    // Cancelled: only what was not filled is given back.
    gate.done(1, 4);
    gate.done(1, 1);
    assert_eq!((gate.position(1), gate.gross()), (100, 100 * 20 * DOLLAR));
    assert_eq!(gate.submit(2, 2, Side::Buy, price, 400), Ok(()));
    assert_eq!(gate.halted(), None);
    // 100 shares bought at 20 and now worth 18.99: down 101 dollars.
    gate.mark(1, price - DOLLAR as u32 - 100);
    assert_eq!((gate.halted(), gate.value()), (Some(Halt::Loss), -101 * DOLLAR));
    assert_eq!(gate.submit(3, 1, Side::Sell, price, 1), Err(Block::Halted));
    assert_eq!(gate.blocked, [1, 3, 1]);
}

#[test]
fn a_reducing_order_passes_when_prices_have_carried_the_value_past_the_limit() {
    let limits = Limits { position: 1_000, gross: 2_000 * DOLLAR, loss: i64::MAX };
    let mut gate = Gate::new(limits);
    let price = 20 * DOLLAR as u32;
    assert_eq!(gate.submit(1, 1, Side::Buy, price, 100), Ok(()));
    gate.filled(1, 1, Side::Buy, price, 100, 0);
    gate.mark(1, 2 * price);
    assert!(gate.gross() > limits.gross);
    assert_eq!(gate.submit(1, 2, Side::Buy, 2 * price, 1), Err(Block::Gross));
    assert_eq!(gate.submit(1, 3, Side::Sell, 2 * price, 100), Ok(()));
}

#[test]
fn without_limits_each_instrument_runs_as_on_its_own() {
    let data = day(1);
    let all: Vec<Message> = itch::messages(&data).map(Result::unwrap).collect();
    let setup = Setup::default();
    let together = replay(&data, &setup);
    for (locate, report) in &together.reports {
        let seed = setup.config.seed.wrapping_mul(0x1_0000).wrapping_add(u64::from(*locate));
        let mut alone = Sim::new(Config { locate: *locate, seed, ..setup.config });
        let mut maker = Maker::new(setup.size, setup.own_limit, setup.back);
        alone.run(all.iter().copied(), &mut maker, |_, _| {});
        assert_eq!(alone.report.digest(), report.digest(), "instrument {locate}");
        assert!(!report.fills.is_empty());
    }
    assert_eq!((together.blocked, together.halted), ([0, 0, 0], None));
}

#[test]
fn the_position_limit_holds_through_partial_fills() {
    let data = day(2);
    let free = replay(&data, &setup(Limits::NONE));
    let held = replay(&data, &setup(Limits { position: 500, ..Limits::NONE }));
    assert!(most_held(&free) > 500, "{}", most_held(&free));
    assert!(most_held(&held) <= 500, "{}", most_held(&held));
    assert!(held.blocked[Block::Position as usize] > 0);
    assert!(partial_fills(&held) > 0, "no partial fill to hold against");
}

#[test]
fn the_value_held_across_instruments_stays_within_its_limit() {
    let data = day(3);
    let limit = 60_000 * DOLLAR;
    let free = replay(&data, &setup(Limits::NONE));
    let held = replay(&data, &setup(Limits { gross: limit, ..Limits::NONE }));
    assert!(free.most_gross > limit, "{}", free.most_gross);
    assert!(held.most_gross <= limit, "{}", held.most_gross);
    assert!(held.blocked[Block::Gross as usize] > 0);
}

/// After a halt nothing new leaves, and what was out is off the book one order delay later.
fn nothing_goes_on_after(outcome: &Outcome, setup: &Setup) {
    let (at, _) = outcome.halted.expect("halted");
    let gone = at + setup.config.order_ns + setup.config.jitter_ns;
    for (locate, report) in &outcome.reports {
        assert!(report.orders.iter().all(|o| o.sent <= at), "an order sent after the halt, {locate}");
        assert!(report.fills.iter().all(|f| f.time <= gone), "a fill after the cancels, {locate}");
    }
}

#[test]
fn the_loss_limit_stops_the_day() {
    let data = day(4);
    // Resting costs ten cents a share here, so that the day surely loses.
    let dear = Config { maker_rebate: -1_000, ..Config::default() };
    let free = replay(&data, &Setup { config: dear, ..setup(Limits::NONE) });
    assert!(free.value < -200 * DOLLAR, "the day loses: {}", free.value);
    let setup = Setup { config: dear, ..setup(Limits { loss: 200 * DOLLAR, ..Limits::NONE }) };
    let stopped = replay(&data, &setup);
    assert_eq!(stopped.halted.map(|h| h.1), Some(Halt::Loss));
    nothing_goes_on_after(&stopped, &setup);
    let orders = |o: &Outcome| o.reports.iter().map(|(_, r)| r.orders.len()).sum::<usize>();
    assert!(orders(&stopped) < orders(&free));
}

#[test]
fn the_switch_stops_everything_at_its_time() {
    let data = day(5);
    let times: Vec<u64> = itch::messages(&data).map(|m| m.unwrap().header.timestamp).collect();
    let at = times[times.len() / 2];
    let setup = Setup { switch_at: Some(at), ..setup(Limits::NONE) };
    let outcome = replay(&data, &setup);
    assert_eq!(outcome.halted, Some((at, Halt::Switch)));
    nothing_goes_on_after(&outcome, &setup);
    assert!(outcome.reports.iter().any(|(_, r)| !r.fills.is_empty()));
}

#[test]
fn a_desk_repeats_to_the_bit_from_its_seed() {
    let data = day(6);
    let limits = Limits { position: 600, gross: 80_000 * DOLLAR, loss: 500 * DOLLAR };
    let digest = |seed| {
        let config = Config { seed, ..Config::default() };
        replay(&data, &Setup { config, ..setup(limits) }).digest()
    };
    assert_eq!(digest(1), digest(1));
    assert_ne!(digest(1), digest(2));
}

#[test]
fn the_live_path_sends_the_same_orders_under_limits_that_never_bind() {
    let data = day(7);
    let orders = |mut trader: Trader| {
        let mut out = Vec::new();
        for frame in Frames::new(&data).map(Result::unwrap) {
            trader.on_frame(frame, |wire| out.push(wire));
        }
        out
    };
    let plain = orders(Trader::new(NAMES, 100));
    assert!(plain.len() > 1_000);
    assert!(plain == orders(Trader::with_limits(NAMES, 100, Limits::NONE)));
    let nothing = Limits { position: 0, ..Limits::NONE };
    assert!(orders(Trader::with_limits(NAMES, 100, nothing)).is_empty());
}
