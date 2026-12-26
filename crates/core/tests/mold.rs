use std::time::Duration;
use tickwork_core::mold::{END_OF_SESSION, HEADER, Header, MAX_PACKET, Packet, Store, Stream};
use tickwork_core::synth::{self, Rng};
use tickwork_core::udp::{Faults, Line, Mirror, SESSION, replay, replay_packets};

fn day(seed: u64, messages: usize) -> Vec<u8> {
    synth::generate(synth::Day { seed, instruments: 20, messages, ..Default::default() })
}

#[test]
fn packets_hold_every_message_once() {
    let data = day(3, 5_000);
    let store = Store::new(&data);
    let (mut next, mut packet, mut bytes) = (1, Vec::new(), Vec::new());
    while next <= store.len() {
        let count = store.packet(SESSION, next, END_OF_SESSION, &mut packet);
        assert!(count > 0 && packet.len() <= MAX_PACKET);
        let read = Packet::parse(&packet).unwrap();
        assert_eq!((read.header.sequence, read.header.count), (next, count));
        for (i, message) in read.messages().enumerate() {
            assert_eq!(Some(message), store.message(next + i as u64));
        }
        bytes.extend_from_slice(&packet[HEADER..]);
        next += u64::from(count);
    }
    assert_eq!(bytes, data, "the blocks of the packets are the file");
    assert_eq!(store.packet(SESSION, next, 1, &mut packet), 0);
    assert_eq!(store.packet(SESSION, 0, 1, &mut packet), 0);
    assert_eq!(store.message(next), None);
}

#[test]
fn damaged_packets_are_refused() {
    let data = day(3, 100);
    let mut packet = Vec::new();
    Store::new(&data).packet(SESSION, 1, 5, &mut packet);
    assert!(Packet::parse(&packet).is_ok());
    assert!(Packet::parse(&packet[..HEADER - 1]).is_err());
    assert!(Packet::parse(&packet[..packet.len() - 1]).is_err(), "cut inside a block");
    let mut longer = packet.clone();
    longer.extend_from_slice(&[0, 0]);
    assert!(Packet::parse(&longer).is_err(), "one block more than counted");
    let mut fewer = packet.clone();
    fewer[19] = 6;
    assert!(Packet::parse(&fewer).is_err(), "one block fewer than counted");
    let last = Header { session: SESSION, sequence: u64::MAX, count: 1 }.to_bytes();
    assert!(Packet::parse(&[&last[..], &[0, 0]].concat()).is_err(), "numbers past the end");
}

/// Two lines with a fifth of the packets lost, many late and doubled, and lost replies too, in
/// memory and on a clock of our own: every message comes out once and in order, and the book from
/// the packets equals the book from the file after each one.
#[test]
fn a_spoilt_day_is_put_back_together() {
    for seed in 0..20 {
        let data = day(seed, 4_000);
        let store = Store::new(&data);
        let faults = Faults { drop: 0.2, duplicate: 0.1, reorder: 0.2, seed };
        let mut lines = [Line::new(faults, 0), Line::new(faults, 1)];
        let mut replies = Line::new(Faults { drop: 0.3, seed, ..Faults::default() }, 2);
        let mut stream = Stream::new(None);
        let mut mirror = Mirror::new(&data);
        let mut rng = Rng(seed);
        let (mut next, mut now, mut packet, mut reply) = (1, 0u64, Vec::new(), Vec::new());
        let mut wire: Vec<Vec<u8>> = Vec::new();
        while !stream.finished() {
            now += 100_000;
            assert!(now < 60_000_000_000, "seed {seed} stopped at message {}", stream.next());
            if next <= store.len() {
                let most = 1 + rng.below(30) as u16;
                next += u64::from(store.packet(SESSION, next, most, &mut packet));
            } else {
                let end = Header { session: SESSION, sequence: next, count: END_OF_SESSION };
                packet = end.to_bytes().to_vec();
            }
            for line in &mut lines {
                line.carry(&packet, |p| wire.push(p.to_vec()));
            }
            if let Some(request) = stream.request(now) {
                let request = Header::from_bytes(&request);
                if store.packet(SESSION, request.sequence, request.count, &mut reply) > 0 {
                    replies.carry(&reply, |p| wire.push(p.to_vec()));
                }
            }
            for bytes in wire.drain(..) {
                stream
                    .on_packet(now, &bytes, |number, message| mirror.apply(number, message).unwrap())
                    .unwrap();
            }
        }
        mirror.finish().unwrap();
        assert!(stream.stats.requests > 0 && stream.stats.duplicates > 0 && stream.stats.held > 0);
    }
}

#[test]
fn a_packet_of_another_session_is_left_alone() {
    let data = day(3, 100);
    let mut packet = Vec::new();
    Store::new(&data).packet(SESSION, 1, 3, &mut packet);
    let mut stream = Stream::new(Some(*b"SOMEOTHER1"));
    stream.on_packet(0, &packet, |_, _| panic!("not ours")).unwrap();
    assert_eq!((stream.stats.other_session, stream.next()), (1, 1));
    assert_eq!(stream.request(1 << 40), None);
}

/// The same over real sockets.
#[test]
fn a_spoilt_day_over_udp() {
    let data = day(9, 100_000);
    let faults = Faults { drop: 0.1, duplicate: 0.05, reorder: 0.1, seed: 9 };
    let mut mirror = Mirror::new(&data);
    let (sent, got) = replay(&data, faults, Duration::from_micros(50), Duration::from_secs(120), |n, m| {
        mirror.apply(n, m).unwrap();
    })
    .unwrap();
    mirror.finish().unwrap();
    assert_eq!(mirror.messages, sent.messages);
    assert!(sent.dropped > 0 && sent.reordered > 0 && sent.duplicated > 0);
    assert!(got.requests > 0, "a tenth lost on each line leaves gaps to ask for");
}

/// And a packet at a time, the book reading ahead within it.
#[test]
fn a_spoilt_day_over_udp_applied_by_the_packet() {
    let data = day(11, 100_000);
    let faults = Faults { drop: 0.1, duplicate: 0.05, reorder: 0.1, seed: 11 };
    let mut mirror = Mirror::new(&data);
    let mut together = 0;
    let (sent, got) = replay_packets(
        &data,
        faults,
        Duration::from_micros(50),
        Duration::from_secs(120),
        |first, frames| {
            let before = mirror.messages;
            mirror.apply_packet(first, frames).unwrap();
            together = together.max(mirror.messages - before);
        },
    )
    .unwrap();
    mirror.finish().unwrap();
    assert_eq!(mirror.messages, sent.messages);
    assert!(got.requests > 0 && together > 12, "{together} messages at once at the most");
}

/// Found by fuzzing: a packet whose last message has the number just under the largest.
#[test]
fn messages_numbered_up_to_the_largest_number_do_not_overflow() {
    let header = Header { session: *b"FUZZ000001", sequence: u64::MAX - 3, count: 3 };
    let mut packet = header.to_bytes().to_vec();
    packet.extend_from_slice(&[0; 6]);
    let mut stream = Stream::new(None);
    stream.on_packet(0, &packet, |_, _| panic!("nothing before it has arrived")).unwrap();
    assert_eq!(stream.next(), 1);
}
