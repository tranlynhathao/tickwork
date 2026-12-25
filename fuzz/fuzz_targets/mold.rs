#![no_main]
//! Packets as they could arrive: any bytes, or parts of a real session in any order.
use libfuzzer_sys::fuzz_target;
use tickwork_core::mold::{HEADER, Header, MAX_PACKET, Packet, Store, Stream};

/// Frames of 1 to 40 bytes, the first of them empty.
fn session() -> Vec<u8> {
    let mut data = vec![0, 0];
    for i in 1..400u16 {
        let len = usize::from(1 + i % 40);
        data.extend_from_slice(&(len as u16).to_be_bytes());
        data.extend(std::iter::repeat_n(i as u8, len));
    }
    data
}

fuzz_target!(|data: &[u8]| {
    let Some((&mode, mut rest)) = data.split_first() else { return };
    let file = session();
    let store = Store::new(&file);
    let mut stream = Stream::new(None);
    let mut handed = 0;
    let mut reply = Vec::new();
    let mut now = 0u64;
    let real = mode % 2 == 0;
    let mut take = |stream: &mut Stream, now: u64, bytes: &[u8]| {
        let _ = stream.on_packet(now, bytes, |number, message| {
            handed += 1;
            assert_eq!(number, handed, "once each, in order");
            if real {
                assert_eq!(Some(message), store.message(number));
            }
        });
    };
    while let Some((&[a, b, c], after)) = rest.split_first_chunk::<3>() {
        rest = after;
        now += u64::from(a) * 100_000;
        if real {
            // A stretch of the session, maybe one that was asked for.
            let sequence = 1 + u64::from(u16::from_le_bytes([b, c])) % store.len();
            if store.packet(*b"FUZZ000001", sequence, u16::from(a % 64), &mut reply) > 0 {
                assert!(Packet::parse(&reply).is_ok() && reply.len() <= MAX_PACKET);
                take(&mut stream, now, &reply);
            }
        } else {
            let (packet, after) = rest.split_at(rest.len().min(usize::from(u16::from_le_bytes([b, c]))));
            rest = after;
            take(&mut stream, now, packet);
        }
        if let Some(request) = stream.request(now) {
            let header: [u8; HEADER] = request;
            let asked = Header::from_bytes(&header);
            assert!(asked.sequence == stream.next() && asked.count > 0);
            if real && store.packet(asked.session, asked.sequence, asked.count, &mut reply) > 0 {
                take(&mut stream, now, &reply);
            }
        }
    }
});
