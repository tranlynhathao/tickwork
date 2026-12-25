use tickwork_core::book::Book;
use tickwork_core::itch::{self, Body, Header, Message, Side};
use tickwork_core::refbook::RefBook;
use tickwork_core::synth::{Day, Rng, generate};

/// Feeds both books and compares the touched instrument after every message.
fn agree(data: &[u8], whole_every: usize) -> (Book, usize) {
    let (mut fast, mut slow) = (Book::new(), RefBook::default());
    let mut count = 0;
    for msg in itch::messages(data).filter_map(Result::ok) {
        count += 1;
        slow.apply(&msg);
        let effect = fast.apply(&msg);
        let touched = effect.removed.map(|r| r.locate).into_iter().chain(effect.added.map(|a| a.locate));
        for locate in touched.chain([msg.header.locate]) {
            slow.compare_instrument(&fast, locate).unwrap_or_else(|e| panic!("message {count}: {e}"));
        }
        assert_eq!((slow.len(), slow.anomalies), (fast.len(), fast.anomalies), "message {count}");
        if count % whole_every == 0 {
            slow.compare(&fast).unwrap_or_else(|e| panic!("message {count}: {e}"));
        }
    }
    slow.compare(&fast).unwrap();
    (fast, count)
}

#[test]
fn generated_days_are_equal_after_every_message() {
    for seed in 1..=4 {
        let day = Day { seed, instruments: 6, messages: 30_000, ..Day::default() };
        let (book, count) = agree(&generate(day), 5_000);
        assert!(count > 30_000 && book.len() > 100);
        assert_eq!(book.anomalies, Default::default(), "a generated day is a clean feed");
        for locate in 1..=6 {
            let (bid, ask) = (book.best(locate, Side::Buy), book.best(locate, Side::Sell));
            assert!(bid.zip(ask).is_none_or(|(b, a)| b.price < a.price), "crossed: {bid:?} {ask:?}");
        }
    }
}

#[test]
fn a_seed_gives_the_same_bytes() {
    let day = Day { messages: 5_000, ..Day::default() };
    assert_eq!(generate(day), generate(day));
    assert_ne!(generate(day), generate(Day { seed: 2, ..day }));
}

#[test]
fn damaged_input_never_panics_and_the_books_still_agree() {
    let clean = generate(Day { messages: 3_000, instruments: 3, ..Day::default() });
    for seed in 0..300 {
        let mut rng = Rng(seed);
        let mut data = clean.clone();
        for _ in 0..1 + rng.below(40) {
            let at = rng.below(data.len() as u64) as usize;
            match rng.below(4) {
                0 => data[at] ^= 1 << rng.below(8),
                1 => data[at] = rng.below(256) as u8,
                2 => data.truncate(at.max(1)),
                // Repeats a stretch, which reuses order numbers and takes shares twice.
                _ => {
                    let end = (at + 1 + rng.below(400) as usize).min(data.len());
                    let copy = data[at..end].to_vec();
                    data.splice(at..at, copy);
                }
            }
        }
        // Repeating whole frames keeps them readable, so the anomaly paths are reached.
        let frames: Vec<&[u8]> = itch::Frames::new(&data).filter_map(Result::ok).collect();
        let mut again = Vec::new();
        for frame in &frames {
            for _ in 0..1 + usize::from(rng.below(30) == 0) {
                again.extend_from_slice(&(frame.len() as u16).to_be_bytes());
                again.extend_from_slice(frame);
            }
        }
        agree(&data, usize::MAX);
        agree(&again, usize::MAX);
    }
}

#[test]
fn every_kind_of_message_survives_a_round_trip() {
    let header = Header { locate: 7, tracking: 9, timestamp: 0x0000_1234_5678_9abc };
    let stock = b"ABC     ";
    let bodies = [
        Body::SystemEvent { code: b'O' },
        Body::Directory { stock, rest: &[1; 20] },
        Body::TradingAction { stock, state: b'T', rest: &[2; 5] },
        Body::Add { order: 1, side: Side::Buy, shares: 2, stock, price: 3, mpid: None },
        Body::Add { order: 1, side: Side::Sell, shares: 2, stock, price: 3, mpid: Some(b"MMID") },
        Body::Executed { order: u64::MAX, shares: 5, matched: 6 },
        Body::ExecutedWithPrice { order: 1, shares: 5, matched: 6, printable: false, price: u32::MAX },
        Body::Cancel { order: 1, shares: 5 },
        Body::Delete { order: 1 },
        Body::Replace { old: 1, new: 2, shares: 3, price: 4 },
        Body::Trade { order: 1, side: Side::Sell, shares: 2, stock, price: 3, matched: 4 },
        Body::Cross { shares: 1 << 40, stock, price: 3, matched: 4, kind: b'O' },
        Body::Broken { matched: 8 },
        Body::Other { kind: b'I', payload: &[3; 39] },
    ];
    let mut data = Vec::new();
    for body in bodies {
        itch::encode(&mut data, &Message { header, body });
    }
    let read: Vec<Message> = itch::messages(&data).map(Result::unwrap).collect();
    assert_eq!(read, bodies.map(|body| Message { header, body }));
    assert_eq!(itch::messages(&data[..data.len() - 1]).last(), Some(Err(itch::Error::Truncated)));
}

#[test]
fn reading_ahead_changes_nothing() {
    let data = generate(Day { seed: 9, instruments: 30, messages: 100_000, ..Day::default() });
    // A short run too: fewer messages than are read ahead.
    for count in [0, 1, 5, 13, usize::MAX] {
        let messages = || itch::messages(&data).map(Result::unwrap).take(count);
        let (mut one, mut all) = (Book::new(), Book::new());
        let want: Vec<_> = messages().map(|m| one.apply(&m)).collect();
        let mut got = Vec::new();
        all.apply_all(messages(), |_, _, effect| got.push(effect));
        assert_eq!(got, want, "{count} messages");
        assert_eq!((one.len(), one.anomalies), (all.len(), all.anomalies));
    }
}
