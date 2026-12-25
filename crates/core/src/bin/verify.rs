//! Replays a day into the books, from a file or from standard input, a piece at a time.
//!
//! `verify FILE|- [--every N]`: two books side by side; after every message the touched prices are
//! compared, and every N messages (default 1,000,000) the whole book of every instrument. Stops at the
//! first difference.
//!
//! `verify FILE|- --speed`: the book alone. Times reading the messages, and then reading them into the
//! book, without the time spent waiting for the input.
//!
//! A run that succeeds prints counts and times only. A difference is printed to standard error with the
//! orders concerned.

use std::fs::File;
use std::io::Read;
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
        for item in itch::messages(piece) {
            let Ok(msg) = item else {
                day.unreadable += 1;
                continue;
            };
            day.see(&msg);
            slow.apply(&msg);
            let effect = fast.apply(&msg);
            let count = day.count;
            let here = |e: String| format!("message {count}: {e}");
            if let Some(r) = effect.removed {
                slow.compare_level(&fast, r.locate, r.side, r.price).map_err(here)?;
            }
            if let Some(a) = effect.added {
                day.ordered[usize::from(a.locate)] = true;
                slow.compare_level(&fast, a.locate, a.side, a.price).map_err(here)?;
            }
            if slow.len() != fast.len() || slow.anomalies != fast.anomalies {
                return Err(here("order counts differ".into()));
            }
            day.peak = day.peak.max(fast.len());
            if count % every == 0 {
                slow.compare(&fast).map_err(here)?;
                full += 1;
            }
        }
        Ok(())
    })?;
    slow.compare(&fast).map_err(|e| format!("at the end: {e}"))?;
    day.print(bytes);
    println!("{:?}", fast.anomalies);
    println!("equal after every message; whole book compared {} times", full + 1);
    Ok(())
}

fn speed(input: &mut dyn Read) -> Result<(), String> {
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
        let t = Instant::now();
        for msg in itch::messages(piece).flatten() {
            std::hint::black_box(book.apply(&msg));
        }
        booking += t.elapsed();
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
    let path = args.next().ok_or("usage: verify FILE|- [--every N | --speed]")?;
    let mut input: Box<dyn Read> = if path == "-" {
        Box::new(std::io::stdin().lock())
    } else {
        Box::new(File::open(&path).map_err(|e| format!("{path}: {e}"))?)
    };
    match (args.next().as_deref(), args.next()) {
        (Some("--speed"), None) => speed(&mut input)?,
        (Some("--every"), Some(n)) => compare(&mut input, n.parse().map_err(|e| format!("--every: {e}"))?)?,
        (None, _) => compare(&mut input, 1_000_000)?,
        _ => return Err("usage: verify FILE|- [--every N | --speed]".into()),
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
