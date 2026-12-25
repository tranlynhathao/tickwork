//! Replays a day into the books, from a file or from standard input, a piece at a time.
//!
//! `verify FILE|- [--every N]`: two books side by side; after every message the touched prices are
//! compared, and every N messages (default 1,000,000) the whole book of every instrument. Stops at the
//! first difference.
//!
//! `verify FILE|- --speed`: the book alone. Times reading the messages, and then reading them into the
//! book, without the time spent waiting for the input. With `PERF_CTL` and `PERF_ACK` naming the two
//! pipes of `perf --control fifo:`, the counters run only while messages go into the book.
//!
//! `verify FILE|- --shape`: what the day asks of a book: the kinds of message, how deep the changes
//! fall, how the work spreads over instruments, and how old the orders are that messages name.
//!
//! A run that succeeds prints counts and times only. A difference is printed to standard error with the
//! orders concerned.

use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::ExitCode;
use std::time::{Duration, Instant};
use tickwork_core::book::Book;
use tickwork_core::itch;
use tickwork_core::refbook::RefBook;

const CHUNK: usize = 1 << 24;

/// Calls `each` with successive pieces of the input, every one a whole number of frames. The last
/// holds whatever is left, a cut frame included.
fn pieces(input: &mut dyn Read, mut each: impl FnMut(&[u8]) -> Result<(), String>) -> Result<u64, String> {
    let mut buffer = vec![0u8; CHUNK];
    let (mut held, mut bytes) = (0, 0u64);
    loop {
        let mut end = false;
        while held < buffer.len() && !end {
            let n = input.read(&mut buffer[held..]).map_err(|e| e.to_string())?;
            held += n;
            bytes += n as u64;
            end = n == 0;
        }
        let whole = if end { held } else { frames_end(&buffer[..held]) };
        if whole > 0 {
            each(&buffer[..whole])?;
        }
        if end {
            return Ok(bytes);
        }
        buffer.copy_within(whole..held, 0);
        held -= whole;
    }
}

/// Where the last whole frame ends.
fn frames_end(data: &[u8]) -> usize {
    let mut at = 0;
    while at + 2 <= data.len() {
        let next = at + 2 + usize::from(u16::from_be_bytes([data[at], data[at + 1]]));
        if next > data.len() {
            break;
        }
        at = next;
    }
    at
}

/// What the day held, counted from the messages.
struct Day {
    count: u64,
    unreadable: u64,
    peak: usize,
    listed: Vec<bool>,
    ordered: Vec<bool>,
}

impl Day {
    fn new() -> Day {
        let none = vec![false; 1 << 16];
        Day { count: 0, unreadable: 0, peak: 0, listed: none.clone(), ordered: none }
    }

    fn see(&mut self, msg: &itch::Message) {
        self.count += 1;
        if matches!(msg.body, itch::Body::Directory { .. }) {
            self.listed[usize::from(msg.header.locate)] = true;
        }
    }

    fn print(&self, bytes: u64) {
        let total = |seen: &[bool]| seen.iter().filter(|&&s| s).count();
        println!("bytes {bytes}, messages {}, unreadable frames {}", self.count, self.unreadable);
        println!("instruments listed {}, with orders {}", total(&self.listed), total(&self.ordered));
        println!("orders resting at the most {}", self.peak);
    }
}

fn compare(input: &mut dyn Read, every: u64) -> Result<(), String> {
    let (mut fast, mut slow) = (Book::new(), RefBook::default());
    let (mut day, mut full) = (Day::new(), 0u64);
    let bytes = pieces(input, |piece| {
        // Through `apply_all`, so that the whole day also checks the reading ahead.
        let (mut wrong, mut unreadable) = (Ok(()), 0);
        let readable = itch::messages(piece).filter_map(|item| item.inspect_err(|_| unreadable += 1).ok());
        fast.apply_all(readable, |fast, msg, effect| {
            if wrong.is_err() {
                return;
            }
            day.see(msg);
            slow.apply(msg);
            let count = day.count;
            let here = |e: String| format!("message {count}: {e}");
            wrong = (|| {
                if let Some(r) = effect.removed {
                    slow.compare_level(fast, r.locate, r.side, r.price).map_err(here)?;
                }
                if let Some(a) = effect.added {
                    day.ordered[usize::from(a.locate)] = true;
                    slow.compare_level(fast, a.locate, a.side, a.price).map_err(here)?;
                }
                if slow.len() != fast.len() || slow.anomalies != fast.anomalies {
                    return Err(here("order counts differ".into()));
                }
                day.peak = day.peak.max(fast.len());
                if count % every == 0 {
                    slow.compare(fast).map_err(here)?;
                    full += 1;
                }
                Ok(())
            })();
        });
        day.unreadable += unreadable;
        wrong
    })?;
    slow.compare(&fast).map_err(|e| format!("at the end: {e}"))?;
    day.print(bytes);
    println!("{:?}", fast.anomalies);
    println!("equal after every message; whole book compared {} times", full + 1);
    Ok(())
}

/// Turns `perf`'s counters on and off, if it asked to be told.
struct Counters(Option<(File, BufReader<File>)>);

impl Counters {
    fn from_env() -> Result<Counters, String> {
        let (Ok(ctl), Ok(ack)) = (std::env::var("PERF_CTL"), std::env::var("PERF_ACK")) else {
            return Ok(Counters(None));
        };
        let ctl = File::options().write(true).open(ctl).map_err(|e| format!("PERF_CTL: {e}"))?;
        let ack = File::open(ack).map_err(|e| format!("PERF_ACK: {e}"))?;
        Ok(Counters(Some((ctl, BufReader::new(ack)))))
    }

    fn tell(&mut self, word: &str) -> Result<(), String> {
        if let Some((ctl, ack)) = &mut self.0 {
            ctl.write_all(word.as_bytes()).map_err(|e| format!("perf: {e}"))?;
            let mut answer = String::new();
            ack.read_line(&mut answer).map_err(|e| format!("perf: {e}"))?;
        }
        Ok(())
    }
}

/// Counts in classes that grow by eights: 0, 1 to 7, 8 to 63 and so on.
#[derive(Default)]
struct Spread {
    classes: [u64; 12],
    sum: u64,
    count: u64,
}

impl Spread {
    fn add(&mut self, v: u64) {
        let class = if v == 0 { 0 } else { 1 + v.ilog2() as usize / 3 };
        self.classes[class.min(11)] += 1;
        self.sum += v;
        self.count += 1;
    }

    fn print(&self, what: &str) {
        let share = |n: u64| 100.0 * n as f64 / self.count.max(1) as f64;
        let mean = self.sum as f64 / self.count.max(1) as f64;
        print!("{what}: mean {mean:.1}; 0: {:.1}%", share(self.classes[0]));
        for (i, &n) in self.classes.iter().enumerate().skip(1).filter(|(_, n)| **n > 0) {
            print!(", {} to {}: {:.1}%", 1u64 << (3 * (i - 1)), (1u64 << (3 * i)) - 1, share(n));
        }
        println!();
    }
}

fn shape(input: &mut dyn Read) -> Result<(), String> {
    let mut book = Book::new();
    let mut day = Day::new();
    let mut kinds = [0u64; 7];
    let mut per_instrument = vec![0u64; 1 << 16];
    let (mut depth, mut better, mut age) = (Spread::default(), Spread::default(), Spread::default());
    let (mut made, mut gone, mut moved) = (0u64, 0u64, 0u64);
    let (mut newest, mut steps) = (0u64, Spread::default());
    let (mut resting, mut samples) = (0u64, 0u64);
    let bytes = pieces(input, |piece| {
        for item in itch::messages(piece) {
            let Ok(msg) = item else {
                day.unreadable += 1;
                continue;
            };
            day.see(&msg);
            let locate = msg.header.locate;
            // What the message names, and where it lands, before the book changes.
            let (kind, named, new) = match msg.body {
                itch::Body::Add { order, side, price, .. } => (0, None, Some((order, locate, side, price))),
                itch::Body::Executed { order, .. } | itch::Body::ExecutedWithPrice { order, .. } => {
                    (1, Some(order), None)
                }
                itch::Body::Cancel { order, .. } => (2, Some(order), None),
                itch::Body::Delete { order } => (3, Some(order), None),
                itch::Body::Replace { old, new, price, .. } => {
                    let new = book.order(old).map(|(l, side, _, _)| (new, l, side, price));
                    (4, Some(old), new)
                }
                itch::Body::Directory { .. } => (5, None, None),
                _ => (6, None, None),
            };
            kinds[kind] += 1;
            if kind < 5 {
                per_instrument[usize::from(locate)] += 1;
            }
            if let Some(id) = named {
                age.add(newest.saturating_sub(id));
                if let Some((l, side, price, _)) = book.order(id) {
                    let (levels, ahead, _) = book.standing(l, side, price);
                    depth.add(levels as u64);
                    better.add(ahead as u64);
                }
            }
            if let Some((id, l, side, price)) = new {
                let (levels, ahead, there) = book.standing(l, side, price);
                depth.add(levels as u64);
                better.add(ahead as u64);
                if !there {
                    made += 1;
                    moved += ahead as u64;
                }
                steps.add(id.saturating_sub(newest));
                newest = newest.max(id);
                day.ordered[usize::from(l)] = true;
            }
            let effect = book.apply(&msg);
            if let Some(r) = effect.removed
                && r.gone
                && book.level(r.locate, r.side, r.price).is_none()
            {
                gone += 1;
                moved += book.standing(r.locate, r.side, r.price).1 as u64;
            }
            day.peak = day.peak.max(book.len());
            if day.count.is_multiple_of(100_000) {
                resting += book.len() as u64;
                samples += 1;
            }
        }
        Ok(())
    })?;
    day.print(bytes);
    let messages = day.count.max(1) as f64;
    let names = ["add", "execute", "cancel", "delete", "replace", "directory", "other"];
    let mix: Vec<String> =
        names.iter().zip(kinds).map(|(n, k)| format!("{n} {:.1}%", 100.0 * k as f64 / messages)).collect();
    println!("kinds: {}", mix.join(", "));
    println!("orders resting on average {:.0}", resting as f64 / samples.max(1) as f64);
    per_instrument.retain(|&n| n > 0);
    per_instrument.sort_unstable_by(|a, b| b.cmp(a));
    let all: u64 = per_instrument.iter().sum();
    let top = |share: f64| {
        let n = ((per_instrument.len() as f64 * share).ceil() as usize).max(1);
        100.0 * per_instrument.iter().take(n).sum::<u64>() as f64 / all.max(1) as f64
    };
    println!(
        "of {} instruments, the busiest 1% take {:.0}% of the book messages, 10% take {:.0}%, half take {:.0}%",
        per_instrument.len(),
        top(0.01),
        top(0.1),
        top(0.5)
    );
    depth.print("levels on the side a message touches");
    better.print("levels better than the one it touches");
    println!(
        "a level is made or emptied {:.3} times a message, with {:.1} levels moved each time",
        (made + gone) as f64 / messages,
        moved as f64 / (made + gone).max(1) as f64
    );
    age.print("orders numbered since the one a message names");
    steps.print("step from one new order number to the next");
    println!("highest order number {newest}");
    Ok(())
}

fn speed(input: &mut dyn Read, one_by_one: bool) -> Result<(), String> {
    let mut counters = Counters::from_env()?;
    let mut book = Book::new();
    let mut day = Day::new();
    let (mut reading, mut booking) = (Duration::ZERO, Duration::ZERO);
    let start = Instant::now();
    let bytes = pieces(input, |piece| {
        let t = Instant::now();
        for item in itch::messages(piece) {
            std::hint::black_box(&item);
        }
        reading += t.elapsed();
        counters.tell("enable\n")?;
        let t = Instant::now();
        if one_by_one {
            for msg in itch::messages(piece).flatten() {
                std::hint::black_box(book.apply(&msg));
            }
        } else {
            book.apply_all(itch::messages(piece).flatten(), |_, _, effect| {
                std::hint::black_box(effect);
            });
        }
        booking += t.elapsed();
        counters.tell("disable\n")?;
        // Counted outside the timed passes.
        for item in itch::messages(piece) {
            match item {
                Ok(msg) => {
                    day.see(&msg);
                    if let itch::Body::Add { .. } = msg.body {
                        day.ordered[usize::from(msg.header.locate)] = true;
                    }
                }
                Err(_) => day.unreadable += 1,
            }
        }
        day.peak = day.peak.max(book.len());
        Ok(())
    })?;
    let rate = |d: Duration| day.count as f64 / d.as_secs_f64() / 1e6;
    day.print(bytes);
    println!("(orders resting are looked at once every {} MiB of input)", CHUNK >> 20);
    println!("read {:.2} s, {:.1} million messages a second", reading.as_secs_f64(), rate(reading));
    println!(
        "read into the book {:.2} s, {:.1} million messages a second",
        booking.as_secs_f64(),
        rate(booking)
    );
    println!("whole run {:.0} s, waiting for the input included", start.elapsed().as_secs_f64());
    Ok(())
}

/// The most memory this process has held, where the system says (Linux).
fn peak_memory() -> Option<String> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find(|l| l.starts_with("VmHWM:"))?;
    let kib: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(format!("most memory held {} MiB", kib / 1024))
}

fn run() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let path = args.next().ok_or("usage: verify FILE|- [--every N | --speed | --one-by-one | --shape]")?;
    let mut input: Box<dyn Read> = if path == "-" {
        Box::new(std::io::stdin().lock())
    } else {
        Box::new(File::open(&path).map_err(|e| format!("{path}: {e}"))?)
    };
    match (args.next().as_deref(), args.next()) {
        (Some("--speed"), None) => speed(&mut input, false)?,
        (Some("--one-by-one"), None) => speed(&mut input, true)?,
        (Some("--shape"), None) => shape(&mut input)?,
        (Some("--every"), Some(n)) => compare(&mut input, n.parse().map_err(|e| format!("--every: {e}"))?)?,
        (None, _) => compare(&mut input, 1_000_000)?,
        _ => return Err("usage: verify FILE|- [--every N | --speed | --one-by-one | --shape]".into()),
    }
    if let Some(line) = peak_memory() {
        println!("{line}");
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
