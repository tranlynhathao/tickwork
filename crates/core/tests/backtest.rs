use tickwork_core::backtest::{Config, Event, Gateway, Imbalance, Maker, Report, Sim, Strategy};
use tickwork_core::itch::{self, Body, Header, Message, Side};
use tickwork_core::synth::{Day, generate};

fn messages(data: &[u8]) -> Vec<Message<'_>> {
    itch::messages(data).map(Result::unwrap).collect()
}

fn run(messages: &[Message], config: Config, strategy: &mut impl Strategy) -> Report {
    let mut sim = Sim::new(config);
    sim.run(messages.iter().copied(), strategy, |_, _| {});
    sim.report
}

fn day(seed: u64) -> Vec<u8> {
    generate(Day { seed, instruments: 2, messages: 40_000, gap_ns: 100_000 })
}

/// Position and cash follow from the fills alone.
fn accounts_add_up(report: &Report, config: Config) {
    let (mut cash, mut position, mut fees) = (0i64, 0i64, 0i64);
    for f in &report.fills {
        let signed = if f.side == Side::Buy { i64::from(f.shares) } else { -i64::from(f.shares) };
        let fee = i64::from(f.shares) * if f.passive { -config.maker_rebate } else { config.taker_fee };
        cash -= signed * i64::from(f.price) + fee;
        position += signed;
        fees += fee;
        let sent = report.orders.iter().find(|o| o.order == f.order).expect("a fill has its order");
        assert!(f.time >= sent.arrives, "filled before it arrived: {f:?} {sent:?}");
        assert!(if f.side == Side::Buy { f.price <= sent.price } else { f.price >= sent.price });
    }
    assert_eq!((cash, position, fees), (report.account.cash, report.account.position, report.account.fees));
    for o in &report.orders {
        let filled: u32 = report.fills.iter().filter(|f| f.order == o.order).map(|f| f.shares).sum();
        assert!(filled <= o.shares, "overfilled {o:?}");
    }
}

#[test]
fn accounts_add_up_and_limits_hold() {
    for seed in 1..=3 {
        let data = day(seed);
        let config = Config { seed, ..Config::default() };
        let maker = run(&messages(&data), config, &mut Maker::new(100, 500, 0));
        let taker = run(&messages(&data), config, &mut Imbalance::new(100, 500, 3));
        for report in [&maker, &taker] {
            assert!(report.fills.len() > 20, "{} fills", report.fills.len());
            assert!(report.account.position.abs() <= 500);
            accounts_add_up(report, config);
        }
        assert!(maker.fills.iter().any(|f| f.passive));
        assert!(taker.fills.iter().all(|f| !f.passive || f.shares > 0));
    }
}

#[test]
fn a_run_repeats_to_the_bit_from_its_seed() {
    let data = day(5);
    let digest = |seed| {
        let config = Config { seed, ..Config::default() };
        run(&messages(&data), config, &mut Maker::new(100, 500, 0)).digest()
    };
    assert_eq!(digest(1), digest(1));
    assert_ne!(digest(1), digest(2), "the seed draws the delays");
}

/// Cutting the day off must not change anything that happened before the cut.
#[test]
fn nothing_looks_into_the_future() {
    let data = day(7);
    let all = messages(&data);
    for strategy in 0..2 {
        let go = |part: &[Message]| match strategy {
            0 => run(part, Config::default(), &mut Maker::new(100, 500, 0)),
            _ => run(part, Config::default(), &mut Imbalance::new(100, 500, 3)),
        };
        let full = go(&all);
        for cut in [all.len() / 7, all.len() / 3, all.len() / 2] {
            let time = all[cut].header.timestamp;
            let short = go(&all[..cut]);
            let before = |r: &Report| {
                let orders: Vec<_> = r.orders.iter().filter(|o| o.sent < time).copied().collect();
                let fills: Vec<_> = r.fills.iter().filter(|f| f.time < time).copied().collect();
                (orders, fills)
            };
            assert_eq!(before(&short), before(&full), "cut at {cut}");
            assert!(!before(&full).0.is_empty());
        }
    }
}

/// Sends the given orders at the first quote it sees.
struct Once(Vec<(Side, u32, u32)>);

impl Strategy for Once {
    fn on_event(&mut self, _: u64, event: &Event, gateway: &mut Gateway) {
        if matches!(event, Event::Quote(_)) {
            for (side, price, shares) in self.0.drain(..) {
                gateway.submit(side, price, shares);
            }
        }
    }
}

const STOCK: &[u8; 8] = b"ABC     ";

fn at(time: u64, body: Body<'_>) -> Message<'_> {
    Message { header: Header { locate: 1, tracking: 0, timestamp: time }, body }
}

fn add(time: u64, order: u64, side: Side, shares: u32, price: u32) -> Message<'static> {
    at(time, Body::Add { order, side, shares, stock: STOCK, price, mpid: None })
}

fn filled(messages: &[Message], orders: Vec<(Side, u32, u32)>) -> Vec<(u64, u32, u32)> {
    let config = Config { feed_ns: 1, order_ns: 1, jitter_ns: 0, ..Config::default() };
    run(messages, config, &mut Once(orders)).fills.iter().map(|f| (f.time, f.price, f.shares)).collect()
}

#[test]
fn an_order_waits_behind_those_that_were_there() {
    let day = [
        add(10, 1, Side::Buy, 100, 5000),
        add(100, 2, Side::Buy, 200, 5000),
        at(200, Body::Executed { order: 1, shares: 60, matched: 1 }),
        at(300, Body::Cancel { order: 1, shares: 40 }),
        at(400, Body::Executed { order: 2, shares: 50, matched: 2 }),
    ];
    // 100 shares stood ahead. Order 2 came later, so its execution reaches ours first.
    assert_eq!(filled(&day, vec![(Side::Buy, 5000, 80)]), [(400, 5000, 50)]);
}

#[test]
fn trading_through_a_price_or_reaching_it_fills() {
    let through =
        [add(10, 1, Side::Buy, 100, 4900), at(100, Body::Executed { order: 1, shares: 30, matched: 1 })];
    assert_eq!(filled(&through, vec![(Side::Buy, 5000, 80)]), [(100, 5000, 30)]);
    let reached = [add(10, 1, Side::Buy, 100, 4900), add(100, 2, Side::Sell, 500, 5000)];
    assert_eq!(filled(&reached, vec![(Side::Buy, 5000, 80)]), [(100, 5000, 80)]);
}

#[test]
fn a_crossing_order_takes_each_share_once() {
    let day = [add(10, 1, Side::Sell, 100, 5000), add(20, 2, Side::Buy, 10, 4000)];
    let fills = filled(&day, vec![(Side::Buy, 5000, 70), (Side::Buy, 5000, 70)]);
    assert_eq!(fills.iter().map(|f| f.2).sum::<u32>(), 100);
}
