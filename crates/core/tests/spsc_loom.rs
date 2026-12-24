//! `RUSTFLAGS="--cfg loom" cargo test --release --test spsc_loom`
#![cfg(loom)]

use loom::thread;
use tickwork_core::spsc::channel;

#[test]
fn values_arrive_once_and_in_order() {
    loom::model(|| {
        // A heap value per item, so that loom also sees leaks and double drops.
        let (mut tx, mut rx) = channel::<Box<u32>>(2);
        let writer = thread::spawn(move || {
            for i in 0..3 {
                let mut value = Box::new(i);
                while let Err(back) = tx.push(value) {
                    value = back;
                    thread::yield_now();
                }
            }
        });
        let mut got = Vec::new();
        loop {
            let closed = rx.is_closed();
            match rx.pop() {
                Some(v) => got.push(*v),
                None if closed => break,
                None => thread::yield_now(),
            }
        }
        assert_eq!(got, [0, 1, 2]);
        writer.join().unwrap();
    });
}

#[test]
fn values_left_in_the_queue_are_dropped_once() {
    loom::model(|| {
        let (mut tx, mut rx) = channel::<Box<u32>>(4);
        let writer = thread::spawn(move || {
            tx.push(Box::new(1)).unwrap();
            tx.push(Box::new(2)).unwrap();
        });
        let first = rx.pop();
        assert!(first.is_none_or(|v| *v == 1));
        drop(rx);
        writer.join().unwrap();
    });
}
