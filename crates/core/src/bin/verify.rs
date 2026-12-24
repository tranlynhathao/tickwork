//! Replays a file into both books and stops at the first difference.
//!
//! `verify FILE [--every N]`: after every message the touched prices are compared, and every N
//! messages (default 1,000,000) the whole book of every instrument.

use std::process::ExitCode;
use tickwork_core::book::Book;
use tickwork_core::itch;
use tickwork_core::refbook::RefBook;

fn run() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let path = args.next().ok_or("usage: verify FILE [--every N]")?;
    let every: u64 = match (args.next().as_deref(), args.next()) {
        (Some("--every"), Some(n)) => n.parse().map_err(|e| format!("--every: {e}"))?,
        _ => 1_000_000,
    };
    let data = std::fs::read(&path).map_err(|e| format!("{path}: {e}"))?;
    let (mut fast, mut slow) = (Book::new(), RefBook::default());
    let (mut count, mut unreadable, mut full) = (0u64, 0u64, 0u64);
    let mut peak = 0;
    for item in itch::messages(&data) {
        let msg = match item {
            Ok(msg) => msg,
            Err(_) => {
                unreadable += 1;
                continue;
            }
        };
        count += 1;
        slow.apply(&msg);
        let effect = fast.apply(&msg);
        let here = |e: String| format!("message {count}: {e}");
        if let Some(r) = effect.removed {
            slow.compare_level(&fast, r.locate, r.side, r.price).map_err(here)?;
        }
        if let Some(a) = effect.added {
            slow.compare_level(&fast, a.locate, a.side, a.price).map_err(here)?;
        }
        if slow.len() != fast.len() || slow.anomalies != fast.anomalies {
            return Err(here("order counts differ".into()));
        }
        peak = peak.max(fast.len());
        if count % every == 0 {
            slow.compare(&fast).map_err(here)?;
            full += 1;
        }
    }
    slow.compare(&fast).map_err(|e| format!("at the end: {e}"))?;
    println!("messages {count}, unreadable frames {unreadable}");
    println!("orders at the end {}, at the most {peak}", fast.len());
    println!("instruments with orders {}", slow.locates().len());
    println!("{:?}", fast.anomalies);
    println!("equal after every message; whole book compared {} times", full + 1);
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
