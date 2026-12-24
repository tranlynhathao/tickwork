#![no_main]
use libfuzzer_sys::fuzz_target;
use tickwork_core::{book::Book, itch, refbook::RefBook};

fuzz_target!(|data: &[u8]| {
    let (mut fast, mut slow) = (Book::new(), RefBook::default());
    for msg in itch::messages(data).filter_map(Result::ok) {
        slow.apply(&msg);
        let effect = fast.apply(&msg);
        if let Some(r) = effect.removed {
            slow.compare_level(&fast, r.locate, r.side, r.price).unwrap();
        }
        if let Some(a) = effect.added {
            slow.compare_level(&fast, a.locate, a.side, a.price).unwrap();
        }
    }
    slow.compare(&fast).unwrap();
});
