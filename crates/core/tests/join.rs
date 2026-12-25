use std::time::Duration;
use tickwork_core::book::Book;
use tickwork_core::itch;
use tickwork_core::join::{self, Broken, Listing};
use tickwork_core::mold::{END_OF_SESSION, HEADER, Header, Session, Store, Stream};
use tickwork_core::refbook::RefBook;
use tickwork_core::synth::{self, Rng};
use tickwork_core::udp::{Faults, Got, Line, Mirror, SESSION, follow};

const NEXT_DAY: Session = *b"TICKWORK02";

fn day(seed: u64, messages: usize) -> Vec<u8> {
    synth::generate(synth::Day { seed, instruments: 20, messages, ..Default::default() })
}

/// The server's side: the book of the messages sent so far.
#[derive(Default)]
struct Server {
    book: Book,
    listing: Listing,
}

impl Server {
    fn take(&mut self, message: &[u8]) {
        self.listing.see(message);
        self.book.apply(&itch::parse(message).unwrap());
    }
}

#[test]
fn a_picture_shows_the_book_with_every_queue_in_order() {
    for seed in 0..10 {
        let data = day(seed, 6_000);
        let store = Store::new(&data);
        let mut server = Server::default();
        let mut file = RefBook::default();
        let mut rng = Rng(seed);
        for n in 1..=store.len() {
            let message = store.message(n).unwrap();
            server.take(message);
            file.apply(&itch::parse(message).unwrap());
            if n == 1 || n == store.len() || rng.below(500) == 0 {
                let picture = join::picture(&server.book, &server.listing, n + 1);
                let (book, next) = join::load(&picture).unwrap();
                assert_eq!(next, n + 1);
                file.compare(&book).unwrap();
                assert!(book.anomalies == Default::default());
            }
        }
    }
}

#[test]
fn a_cut_or_altered_picture_is_refused() {
    let data = day(3, 500);
    let mut server = Server::default();
    let store = Store::new(&data);
    (1..=store.len()).for_each(|n| server.take(store.message(n).unwrap()));
    let picture = join::picture(&server.book, &server.listing, 77);
    assert_eq!(join::load(&picture).map(|p| p.1), Ok(77));
    for cut in [0, 1, picture.len() / 2, picture.len() - 23] {
        assert!(join::load(&picture[..cut]).is_err(), "cut at {cut}");
    }
    assert_eq!(join::load(&picture[..picture.len() - 23]).map(|p| p.1), Err(Broken::End));
    let mut longer = picture.clone();
    longer.extend_from_slice(&picture[..2]);
    assert!(join::load(&longer).is_err());
    let mut wrong = picture.clone();
    *wrong.last_mut().unwrap() = b'x';
    assert_eq!(join::load(&wrong).map(|p| p.1), Err(Broken::Number));
}

/// Two spoilt lines, and a receiver that starts listening at a random moment. The picture is taken
/// at a later moment still and takes a while to arrive. On our own clock, so every seed gives the
/// same run; after joining, the book is compared with the file's after every message.
#[test]
fn coming_in_at_any_moment_ends_in_the_same_book() {
    for seed in 0..100 {
        let data = day(seed % 7, 4_000);
        let store = Store::new(&data);
        let faults = Faults { drop: 0.15, duplicate: 0.05, reorder: 0.15, seed };
        let mut lines = [Line::new(faults, 0), Line::new(faults, 1)];
        let mut replies = Line::new(Faults { drop: 0.3, seed, ..Faults::default() }, 2);
        let mut rng = Rng(seed + 1);
        let mut server = Server::default();
        let mut stream = Stream::joining();
        let mut mirror = Mirror::new(&data);
        // Packets sent: when the receiver starts to listen, when the picture is taken and arrives.
        let listen = rng.below(200);
        let take = listen + rng.below(100);
        let arrive = take + rng.below(100);
        let mut picture = None;
        let mut joined = false;
        let (mut next, mut now, mut sent) = (1, 0u64, 0u64);
        let (mut packet, mut reply, mut wire) = (Vec::new(), Vec::new(), Vec::<Vec<u8>>::new());
        while !stream.finished() || !joined {
            now += 100_000;
            assert!(now < 60_000_000_000, "seed {seed} stopped at message {}", stream.next());
            if next <= store.len() {
                let first = next;
                next += u64::from(store.packet(SESSION, next, 1 + rng.below(30) as u16, &mut packet));
                (first..next).for_each(|n| server.take(store.message(n).unwrap()));
            } else {
                let end = Header { session: SESSION, sequence: next, count: END_OF_SESSION };
                packet = end.to_bytes().to_vec();
            }
            sent += 1;
            for line in &mut lines {
                line.carry(&packet, |p| {
                    if sent > listen {
                        wire.push(p.to_vec());
                    }
                });
            }
            if let Some(request) = stream.request(now) {
                let request = Header::from_bytes(&request);
                if store.packet(SESSION, request.sequence, request.count, &mut reply) > 0 {
                    replies.carry(&reply, |p| wire.push(p.to_vec()));
                }
            }
            for bytes in wire.drain(..) {
                stream.on_packet(now, &bytes, |n, m| mirror.apply(n, m).unwrap()).unwrap();
            }
            if sent == take + 1 {
                picture = Some(join::picture(&server.book, &server.listing, next));
            }
            if sent > arrive && !joined {
                let (book, from) = join::load(picture.as_ref().unwrap()).unwrap();
                mirror.join(book, from).unwrap();
                stream.start_at(now, from, |n, m| mirror.apply(n, m).unwrap());
                joined = true;
            }
        }
        mirror.finish().unwrap();
    }
}

#[test]
fn the_next_session_is_taken_up_once_the_one_before_has_ended() {
    let (first, second) = (day(3, 100), day(4, 100));
    let packet = |session, data: &[u8], from| {
        let mut out = Vec::new();
        Store::new(data).packet(session, from, END_OF_SESSION, &mut out);
        out
    };
    let end = |session, data: &[u8]| {
        let sequence = Store::new(data).len() + 1;
        Header { session, sequence, count: END_OF_SESSION }.to_bytes()
    };
    let mut stream = Stream::new(None);
    let mut seen = Vec::new();
    let mut feed = |stream: &mut Stream, bytes: &[u8]| {
        stream.on_packet(0, bytes, |n, _| seen.push(n)).unwrap();
    };
    let opening = packet(SESSION, &first, 1);
    feed(&mut stream, &opening);
    // Too early: the first day has not ended.
    feed(&mut stream, &packet(NEXT_DAY, &second, 1));
    assert_eq!((stream.stats.other_session, stream.session()), (1, Some(SESSION)));
    let mut from = stream.next();
    while from <= Store::new(&first).len() {
        feed(&mut stream, &packet(SESSION, &first, from));
        from = stream.next();
    }
    feed(&mut stream, &end(SESSION, &first));
    assert!(stream.finished());
    feed(&mut stream, &packet(NEXT_DAY, &second, 1));
    assert_eq!(stream.session(), Some(NEXT_DAY));
    assert!(!stream.finished());
    // A late packet of the day before changes nothing.
    let next = stream.next();
    feed(&mut stream, &opening);
    feed(&mut stream, &end(SESSION, &first));
    assert_eq!((stream.session(), stream.next()), (Some(NEXT_DAY), next));
    assert_eq!(seen.iter().filter(|&&n| n == 1).count(), 2, "each day starts at 1");
    assert!(opening.len() > HEADER);
}

/// The same over real sockets: two multicast groups and a picture over TCP, then a second day on a
/// session of its own.
#[test]
fn late_over_multicast_and_on_into_the_next_day() {
    let days = [day(11, 40_000), day(12, 10_000)];
    let feeds = [(SESSION, days[0].as_slice()), (NEXT_DAY, days[1].as_slice())];
    let mut rng = Rng(5);
    for turn in 0..3 {
        let join_after = 1 + rng.below(35_000);
        let faults = Faults { drop: 0.1, duplicate: 0.05, reorder: 0.1, seed: turn };
        let mut mirrors = [Mirror::new(&days[0]), Mirror::new(&days[1])];
        let mut joined_at = 0;
        let (sent, got) = follow(
            &feeds,
            faults,
            Duration::from_micros(100),
            join_after,
            Duration::from_secs(120),
            |day, event| match event {
                Got::Picture(book, next) => {
                    joined_at = next;
                    mirrors[day].join(*book, next).unwrap();
                }
                Got::Message(n, m) => mirrors[day].apply(n, m).unwrap(),
            },
        )
        .unwrap();
        for (mirror, sent) in mirrors.iter().zip(&sent) {
            mirror.finish().unwrap();
            assert_eq!(mirror.messages, sent.messages);
        }
        assert_eq!(sent[0].pictures, 1);
        assert!(joined_at > join_after, "the picture holds what went by before joining");
        assert!(sent[0].dropped > 0 && sent[0].reordered > 0);
        assert!(got.requests > 0);
    }
}

/// Messages as large as a packet can claim do not grow without bound while the picture is awaited.
#[test]
fn what_is_kept_while_joining_is_bounded_in_bytes() {
    let large = vec![0u8; 60_000];
    let mut stream = Stream::joining();
    for sequence in 1..=2_000u64 {
        let mut packet = Header { session: SESSION, sequence, count: 1 }.to_bytes().to_vec();
        packet.extend_from_slice(&(large.len() as u16).to_be_bytes());
        packet.extend_from_slice(&large);
        stream.on_packet(0, &packet, |_, _| panic!("nothing is handed out yet")).unwrap();
    }
    assert!(stream.stats.dropped > 0);
    let mut kept = 0;
    stream.start_at(0, 2_001 - (2_000 - stream.stats.dropped), |_, m| kept += m.len());
    assert!(kept > 0 && kept <= 64 << 20, "{kept}");
}
