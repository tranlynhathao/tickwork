//! Speed of the feed and the book, and of the path from a message to an order.
//!
//! `bench [--file FILE] [--out DIR] [--rates 500000,2000000]`
//!
//! Without a file it uses a generated day, the same on every machine. Latency through the queue is
//! counted from the moment a message was due to arrive, so that a stall shows in every message it
//! delays and not only in the one that caused it.
//!
//! "Tick to order" is timed only for messages that lead to an order: with one thread, from the
//! frame in hand to the last of its orders encoded; through the queues, from the moment the message
//! was due to the last of its orders put on the outgoing queue.
//!
//! "Packet to order" goes through the kernel on this machine (`--udp-rates 50000,100000`): each
//! message is sent in a MoldUDP64 packet of its own on two lines of UDP loopback, and each order is
//! sent on by UDP. It is timed to the return of the last order's send, from the moment the packet was
//! due to be sent, and from the moment it was read from its socket. No network card or wire is
//! involved.

use std::fmt::Write as _;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tickwork_core::book::Book;
use tickwork_core::hist::Histogram;
use tickwork_core::itch::{self, Frames};
use tickwork_core::live::{Trader, Wire};
use tickwork_core::mold::{END_OF_SESSION, HEADER, Header, Store};
use tickwork_core::risk::Limits;
use tickwork_core::udp::{self, Line, Receiver, SESSION};
use tickwork_core::{spsc, synth};

/// macOS does not let a thread be tied to a core on Apple silicon; the highest quality-of-service
/// class only asks for a performance core. Linux ties the thread to the core.
fn pin(core: usize) -> &'static str {
    #[cfg(target_os = "macos")]
    {
        let _ = core;
        // SAFETY: changes only the calling thread.
        unsafe { libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE, 0) };
        "not pinned: macOS, user-interactive QoS only"
    }
    #[cfg(target_os = "linux")]
    {
        // SAFETY: an all-zero set is empty, and the call changes only the calling thread.
        let ok = unsafe {
            let mut set: libc::cpu_set_t = std::mem::zeroed();
            libc::CPU_SET(core, &mut set);
            libc::sched_setaffinity(0, size_of::<libc::cpu_set_t>(), &set) == 0
        };
        if ok { "threads pinned with sched_setaffinity" } else { "pinning refused" }
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = core;
        "not pinned"
    }
}

fn best_and_median(mut run: impl FnMut() -> u64) -> (f64, f64) {
    let mut secs: Vec<f64> = (0..7)
        .map(|_| {
            let start = Instant::now();
            std::hint::black_box(run());
            start.elapsed().as_secs_f64()
        })
        .collect();
    secs.sort_by(f64::total_cmp);
    (secs[0], secs[3])
}

fn row(name: &str, h: &Histogram) -> String {
    let q = |q| h.quantile(q);
    format!("{},{},{},{},{},{}", name.replace(',', ""), h.total, q(0.5), q(0.99), q(0.999), h.max)
}

/// Replays at `rate` messages a second: one thread splits frames, the other keeps the book.
fn through_queue(data: &[u8], rate: u64) -> Histogram {
    let (mut tx, mut rx) = spsc::channel::<(&[u8], u64)>(1 << 14);
    let start = Instant::now();
    let now = move || start.elapsed().as_nanos() as u64;
    std::thread::scope(|s| {
        s.spawn(move || {
            pin(0);
            for (i, frame) in Frames::new(data).filter_map(Result::ok).enumerate() {
                let due = 1_000_000 + i as u64 * 1_000_000_000 / rate;
                while now() < due {
                    std::hint::spin_loop();
                }
                let mut item = (frame, due);
                while let Err(back) = tx.push(item) {
                    item = back;
                    std::hint::spin_loop();
                }
            }
        });
        pin(1);
        let mut book = Book::with_capacity(1 << 20);
        let mut h = Histogram::default();
        loop {
            let closed = rx.is_closed();
            match rx.pop() {
                Some((frame, due)) => {
                    if let Ok(msg) = itch::parse(frame) {
                        std::hint::black_box(book.apply(&msg));
                    }
                    h.record(now().saturating_sub(due));
                }
                None if closed => break h,
                None => std::hint::spin_loop(),
            }
        }
    })
}

/// Messages in on one queue, orders out on another, and the trader on the thread between them.
fn tick_to_order(data: &[u8], instruments: u16, rate: u64) -> (Histogram, u64) {
    let (mut tx, mut rx) = spsc::channel::<(&[u8], u64)>(1 << 14);
    let (mut out, mut wire) = spsc::channel::<Wire>(1 << 14);
    let start = Instant::now();
    let now = move || start.elapsed().as_nanos() as u64;
    std::thread::scope(|s| {
        s.spawn(move || {
            pin(0);
            for (i, frame) in Frames::new(data).filter_map(Result::ok).enumerate() {
                let due = 1_000_000 + i as u64 * 1_000_000_000 / rate;
                while now() < due {
                    std::hint::spin_loop();
                }
                let mut item = (frame, due);
                while let Err(back) = tx.push(item) {
                    item = back;
                    std::hint::spin_loop();
                }
            }
        });
        // Stands in for the network card: takes the orders off the queue.
        s.spawn(move || {
            pin(2);
            loop {
                let closed = wire.is_closed();
                match wire.pop() {
                    Some(order) => {
                        std::hint::black_box(order);
                    }
                    None if closed => break,
                    None => std::hint::spin_loop(),
                }
            }
        });
        pin(1);
        let mut trader = Trader::new(instruments, 100);
        let (mut h, mut orders) = (Histogram::default(), 0);
        loop {
            let closed = rx.is_closed();
            match rx.pop() {
                Some((frame, due)) => {
                    let sent = trader.on_frame(frame, |mut order| {
                        while let Err(back) = out.push(order) {
                            order = back;
                            std::hint::spin_loop();
                        }
                    });
                    if sent > 0 {
                        h.record(now().saturating_sub(due));
                        orders += sent as u64;
                    }
                }
                None if closed => break,
                None => std::hint::spin_loop(),
            }
        }
        drop(out);
        (h, orders)
    })
}

struct Loopback {
    from_due: Histogram,
    from_read: Histogram,
    orders: u64,
    requests: u64,
    held: u64,
}

/// The first `messages` of the day, one a packet at `rate` a second, through UDP on loopback to the
/// trader on this thread and on to a socket that reads the orders.
fn over_udp(data: &[u8], instruments: u16, rate: u64, messages: u64) -> io::Result<Loopback> {
    let store = Store::new(data);
    let messages = messages.min(store.len());
    let server = udp::loopback()?;
    let mut receiver = Receiver::new([udp::loopback()?, udp::loopback()?], server.local_addr()?)?;
    let lines = receiver.lines()?;
    let (out, sink) = (udp::loopback()?, udp::loopback()?);
    let to_sink = sink.local_addr()?;
    let stop = AtomicBool::new(false);
    let start = Instant::now() + Duration::from_millis(5);
    let due = move |number: u64| start + Duration::from_nanos((number - 1) * 1_000_000_000 / rate);
    std::thread::scope(|s| {
        s.spawn(|| -> io::Result<()> {
            pin(0);
            let socket = udp::loopback()?;
            let mut faultless = Line::new(udp::Faults::default(), 0);
            let mut packet = Vec::new();
            for number in 1..=messages {
                while Instant::now() < due(number) {
                    std::hint::spin_loop();
                }
                store.packet(SESSION, number, 1, &mut packet);
                for line in lines {
                    udp::send(&socket, &packet, line)?;
                }
                udp::answer(&server, SESSION, &store, &mut faultless)?;
            }
            let end = Header { session: SESSION, sequence: messages + 1, count: END_OF_SESSION };
            let end: [u8; HEADER] = end.to_bytes();
            while !stop.load(Ordering::Relaxed) {
                udp::answer(&server, SESSION, &store, &mut faultless)?;
                for line in lines {
                    udp::send(&socket, &end, line)?;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            Ok(())
        });
        // Stands in for the exchange's side of the order line.
        s.spawn(|| -> io::Result<()> {
            pin(2);
            sink.set_nonblocking(false)?;
            sink.set_read_timeout(Some(Duration::from_millis(10)))?;
            let mut order = [0; 64];
            while !stop.load(Ordering::Relaxed) {
                std::hint::black_box(udp::receive(&sink, &mut order)?);
            }
            Ok(())
        });
        pin(1);
        let mut trader = Trader::new(instruments, 100);
        let (mut from_due, mut from_read, mut orders) = (Histogram::default(), Histogram::default(), 0);
        let mut failed = Ok(());
        let began = Instant::now();
        while !receiver.stream.finished() && failed.is_ok() {
            let polled = receiver.poll(|read, number, message| {
                let sent = trader.on_frame(message, |order| {
                    if let Err(e) = udp::send(&out, &order, to_sink) {
                        failed = Err(e);
                    }
                });
                if sent > 0 {
                    let now = Instant::now();
                    from_due.record(now.saturating_duration_since(due(number)).as_nanos() as u64);
                    from_read.record(now.duration_since(read).as_nanos() as u64);
                    orders += sent as u64;
                }
            });
            if let Err(e) = polled {
                failed = Err(e);
            } else if began.elapsed() > Duration::from_secs(120) {
                failed = Err(io::Error::other(format!("stopped at message {}", receiver.stream.next())));
            }
        }
        stop.store(true, Ordering::Relaxed);
        failed?;
        let stats = receiver.stream.stats;
        Ok(Loopback { from_due, from_read, orders, requests: stats.requests, held: stats.held })
    })
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    let value = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1));
    let (data, source) = match value("--file") {
        Some(path) => (std::fs::read(path)?, path.rsplit('/').next().unwrap_or(path).to_string()),
        None => {
            let day = synth::Day { seed: 1, instruments: 500, messages: 3_000_000, ..Default::default() };
            (synth::generate(day), "generated: seed 1, 500 instruments".to_string())
        }
    };
    let rates: Vec<u64> = value("--rates")
        .map_or("500000,2000000", String::as_str)
        .split(',')
        .map(str::parse)
        .collect::<Result<_, _>>()?;
    let udp_rates: Vec<u64> = value("--udp-rates")
        .map_or("50000,100000", String::as_str)
        .split(',')
        .map(str::parse)
        .collect::<Result<_, _>>()?;
    let pinning = pin(1);
    let count = Frames::new(&data).filter(Result::is_ok).count() as u64;

    let parse = best_and_median(|| itch::messages(&data).filter_map(Result::ok).count() as u64);
    let update = best_and_median(|| {
        let mut book = Book::with_capacity(1 << 20);
        itch::messages(&data).filter_map(Result::ok).for_each(|m| {
            std::hint::black_box(book.apply(&m));
        });
        book.len() as u64
    });

    // The smallest step the clock can show, which bounds what one message can be said to take.
    let step = (0..100_000)
        .map(|_| {
            let t = Instant::now();
            loop {
                let ns = t.elapsed().as_nanos() as u64;
                if ns > 0 {
                    break ns;
                }
            }
        })
        .min()
        .unwrap_or(0);

    let mut book = Book::with_capacity(1 << 20);
    let mut one = Histogram::default();
    for frame in Frames::new(&data).filter_map(Result::ok) {
        let t = Instant::now();
        if let Ok(msg) = itch::parse(frame) {
            std::hint::black_box(book.apply(&msg));
        }
        one.record(t.elapsed().as_nanos() as u64);
    }

    // Stock locates run from 1 in a day file; the generated day has 500.
    let instruments =
        itch::messages(&data).filter_map(Result::ok).map(|m| m.header.locate).max().unwrap_or(0);
    let mut trader = Trader::new(instruments, 100);
    let (mut alone, mut orders) = (Histogram::default(), 0);
    for frame in Frames::new(&data).filter_map(Result::ok) {
        let t = Instant::now();
        let sent = trader.on_frame(frame, |order| {
            std::hint::black_box(order);
        });
        if sent > 0 {
            alone.record(t.elapsed().as_nanos() as u64);
            orders += sent as u64;
        }
    }

    // The same again with every order passing the risk gate, under limits wide enough to let all by.
    let limits = Limits { position: 1_000_000, gross: i64::MAX / 4, loss: i64::MAX / 4 };
    let mut trader = Trader::with_limits(instruments, 100, limits);
    let (mut checked, mut passed) = (Histogram::default(), 0);
    for frame in Frames::new(&data).filter_map(Result::ok) {
        let t = Instant::now();
        let sent = trader.on_frame(frame, |order| {
            std::hint::black_box(order);
        });
        if sent > 0 {
            checked.record(t.elapsed().as_nanos() as u64);
            passed += sent as u64;
        }
    }
    assert_eq!(passed, orders, "limits that never bind change no order");

    let mut queued = Vec::new();
    for &rate in &rates {
        queued.push((format!("queue at {rate} messages/s"), through_queue(&data, rate)));
    }
    queued.push(("tick to order, one thread".to_string(), alone));
    queued.push(("tick to order with the risk gate, one thread".to_string(), checked));
    for &rate in &rates {
        let (h, _) = tick_to_order(&data, instruments, rate);
        queued.push((format!("tick to order, queues at {rate} messages/s"), h));
    }

    let mut network = Vec::new();
    for &rate in &udp_rates {
        let run = over_udp(&data, instruments, rate, 500_000)?;
        network.push(format!(
            "packet to order at {rate} messages/s: {} orders, {} requests, {} messages held for an earlier one",
            run.orders, run.requests, run.held
        ));
        queued.push((format!("packet due to order sent, UDP loopback at {rate} messages/s"), run.from_due));
        queued.push((format!("packet read to order sent, UDP loopback at {rate} messages/s"), run.from_read));
    }

    let mut report = String::new();
    writeln!(report, "input: {source}; {count} messages, {} bytes", data.len())?;
    writeln!(report, "threads: {pinning}")?;
    writeln!(report, "clock step: {step} ns")?;
    writeln!(report, "tick to order: {orders} orders, one trader on each of {instruments} instruments")?;
    for line in network {
        writeln!(report, "{line}")?;
    }
    for (name, (best, median)) in [("parse", parse), ("parse and book", update)] {
        let per_s = |s: f64| count as f64 / s / 1e6;
        writeln!(report, "{name}: {:.1} M messages/s best of 7, {:.1} median", per_s(best), per_s(median))?;
    }
    writeln!(report, "\nwhat,messages,p50_ns,p99_ns,p999_ns,max_ns")?;
    writeln!(report, "{}", row("one message, one thread", &one))?;
    let mut csv = String::from("what,up_to_ns,messages\n");
    for (name, h) in std::iter::once(("one message, one thread".to_string(), one)).chain(queued) {
        if name != "one message, one thread" {
            writeln!(report, "{}", row(&name, &h))?;
        }
        for (ns, n) in h.buckets() {
            writeln!(csv, "{},{ns},{n}", name.replace(',', ""))?;
        }
    }
    print!("{report}");
    if let Some(dir) = value("--out") {
        std::fs::create_dir_all(dir)?;
        std::fs::write(format!("{dir}/summary.txt"), report)?;
        std::fs::write(format!("{dir}/histogram.csv"), csv)?;
    }
    Ok(())
}
