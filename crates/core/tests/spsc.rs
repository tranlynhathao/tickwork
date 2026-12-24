#![cfg(not(loom))]

use tickwork_core::spsc::channel;

#[test]
fn a_million_values_cross_two_threads_in_order() {
    let (mut tx, mut rx) = channel::<u64>(64);
    let n = 1_000_000;
    std::thread::scope(|s| {
        s.spawn(move || {
            for i in 0..n {
                while tx.push(i).is_err() {
                    std::thread::yield_now();
                }
            }
        });
        let mut next = 0;
        while next < n {
            match rx.pop() {
                Some(v) => {
                    assert_eq!(v, next);
                    next += 1;
                }
                None => std::thread::yield_now(),
            }
        }
    });
}
