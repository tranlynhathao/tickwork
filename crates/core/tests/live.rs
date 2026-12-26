use std::collections::HashMap;
use tickwork_core::itch::{Frames, Side};
use tickwork_core::live::Trader;
use tickwork_core::synth::{self, Rng};

/// After every message our orders, as sent, stand at the best price of each side that has one.
#[test]
fn orders_follow_the_best_price() {
    let day = synth::Day { seed: 4, instruments: 5, messages: 40_000, ..Default::default() };
    let data = synth::generate(day);
    let mut trader = Trader::new(day.instruments, 100);
    let mut open: HashMap<u64, (u16, u8, u32)> = HashMap::new();
    let mut orders = 0;
    for frame in Frames::new(&data).map(Result::unwrap) {
        orders += trader.on_frame(frame, |wire| {
            let order = u64::from_le_bytes(wire[8..16].try_into().unwrap());
            let locate = u16::from_le_bytes([wire[2], wire[3]]);
            let price = u32::from_le_bytes(wire[16..20].try_into().unwrap());
            match wire[0] {
                b'S' => assert!(open.insert(order, (locate, wire[1], price)).is_none()),
                _ => assert!(open.remove(&order).is_some(), "cancel of an order we do not have"),
            }
        });
        for locate in 1..=day.instruments {
            for (side, letter) in [(Side::Buy, b'B'), (Side::Sell, b'S')] {
                let best = trader.book.best(locate, side).map(|l| l.price);
                let ours: Vec<u32> =
                    open.values().filter(|o| (o.0, o.1) == (locate, letter)).map(|o| o.2).collect();
                // A side that empties keeps the order it had: there is no price to move it to.
                if let Some(best) = best {
                    assert_eq!(ours, [best], "instrument {locate}");
                }
            }
        }
    }
    assert!(orders > 1_000, "{orders}");
}

/// However the day is cut into packets, a packet at a time sends the orders that a message at a
/// time does, after the same messages.
#[test]
fn packets_lead_to_the_same_orders() {
    let day = synth::Crowded { seed: 4, instruments: 40, messages: 60_000, resting: 5_000 };
    let data = synth::crowded(day);
    let frames: Vec<&[u8]> = Frames::new(&data).map(Result::unwrap).collect();
    let mut one = Trader::new(day.instruments, 100);
    let mut expected = Vec::new();
    let counts: Vec<usize> =
        frames.iter().map(|frame| one.on_frame(frame, |wire| expected.push(wire))).collect();
    let mut packed = Trader::new(day.instruments, 100);
    let (mut rng, mut at, mut got, mut after) = (Rng(7), 0, Vec::new(), Vec::new());
    while at < frames.len() {
        let n = (1 + rng.below(40) as usize).min(frames.len() - at);
        let packet: Vec<u8> = frames[at..at + n]
            .iter()
            .flat_map(|f| (f.len() as u16).to_be_bytes().into_iter().chain(f.iter().copied()))
            .collect();
        packed.on_packet(&packet, |wire| got.push(wire), |orders| after.push(orders));
        at += n;
    }
    assert!(expected.len() > 200, "{}", expected.len());
    assert_eq!(got, expected);
    assert_eq!(after, counts);
}
