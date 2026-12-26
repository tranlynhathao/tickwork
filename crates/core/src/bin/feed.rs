//! Sends a day over two lines of MoldUDP64 on this machine, spoils them, and checks that the book
//! built from the network, a packet at a time, equals the one read from the file after every message.
//!
//! `feed [--file FILE] [--drop 0.05] [--duplicate 0.02] [--reorder 0.05] [--seed 1] [--gap-us 30]`
//!
//! Without a file it uses a generated day of 500,000 messages.

use std::process::ExitCode;
use std::time::Duration;
use tickwork_core::synth;
use tickwork_core::udp::{Faults, Mirror, replay_packets};

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().collect();
    let value = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1));
    let number = |name: &str, default: f64| -> Result<f64, String> {
        value(name).map_or(Ok(default), |v| v.parse().map_err(|e| format!("{name}: {e}")))
    };
    let data = match value("--file") {
        Some(path) => std::fs::read(path).map_err(|e| format!("{path}: {e}"))?,
        None => {
            synth::generate(synth::Day { seed: 1, instruments: 100, messages: 500_000, ..Default::default() })
        }
    };
    let faults = Faults {
        drop: number("--drop", 0.05)?,
        duplicate: number("--duplicate", 0.02)?,
        reorder: number("--reorder", 0.05)?,
        seed: number("--seed", 1.0)? as u64,
    };
    let gap = Duration::from_micros(number("--gap-us", 30.0)? as u64);
    let mut mirror = Mirror::new(&data);
    let mut wrong = None;
    let (sent, got) = replay_packets(&data, faults, gap, Duration::from_secs(600), |first, frames| {
        if wrong.is_none() {
            wrong = mirror.apply_packet(first, frames).err();
        }
    })
    .map_err(|e| e.to_string())?;
    if let Some(e) = wrong {
        return Err(e);
    }
    mirror.finish()?;
    println!("messages {}, packets {} on each of two lines", sent.messages, sent.packets);
    println!(
        "spoilt: {} dropped, {} sent twice, {} delivered late",
        sent.dropped, sent.duplicated, sent.reordered
    );
    println!(
        "received: {} packets, {} messages a second time, {} held for an earlier one",
        got.packets, got.duplicates, got.held
    );
    println!("asked again {} times, answered {}", got.requests, sent.answered);
    println!(
        "the book from the network equalled the book from the file after all {} messages",
        mirror.messages
    );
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
