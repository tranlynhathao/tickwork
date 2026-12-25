//! One account quoting many instruments of a generated day, with the risk gate in front of every
//! order. Runs the day twice and checks that both runs sent and filled the same.
//!
//! `desk [--instruments 50] [--messages 1000000] [--seed 1] [--position 500] [--gross 200000]
//! [--loss 2000]`: the position in shares, the value held and the day's loss in dollars.

use std::process::ExitCode;
use tickwork_core::backtest::Config;
use tickwork_core::desk::{Outcome, Setup, run};
use tickwork_core::itch;
use tickwork_core::risk::Limits;
use tickwork_core::synth::{self, Day};

const DOLLAR: i64 = 10_000;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let number = |name: &str, default: u64| {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1))
            .map_or(Ok(default), |v| v.parse().map_err(|e| format!("{name}: {e}")))
    };
    match report(number) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

fn report(number: impl Fn(&str, u64) -> Result<u64, String>) -> Result<(), String> {
    let names = u16::try_from(number("--instruments", 50)?).map_err(|e| format!("--instruments: {e}"))?;
    let seed = number("--seed", 1)?;
    let day = Day {
        seed,
        instruments: names,
        messages: number("--messages", 1_000_000)? as usize,
        gap_ns: 100_000,
    };
    let data = synth::generate(day);
    let limits = Limits {
        position: u32::try_from(number("--position", 500)?).map_err(|e| format!("--position: {e}"))?,
        gross: number("--gross", 200_000)? as i64 * DOLLAR,
        loss: number("--loss", 2_000)? as i64 * DOLLAR,
    };
    let setup = Setup {
        config: Config { seed, ..Config::default() },
        limits,
        size: 300,
        own_limit: 1_000_000,
        ..Setup::default()
    };
    let instruments: Vec<u16> = (1..=names).collect();
    let replay = || run(itch::messages(&data).filter_map(Result::ok), &instruments, &setup);
    let (first, second): (Outcome, Outcome) = (replay(), replay());
    let orders: usize = first.reports.iter().map(|(_, r)| r.orders.len()).sum();
    let fills: usize = first.reports.iter().map(|(_, r)| r.fills.len()).sum();
    println!("{names} instruments, one account, seed {seed}");
    println!("orders sent {orders}, fills {fills}");
    let [halted, position, gross] = first.blocked;
    println!(
        "orders refused: {position} over the position limit, {gross} over the value limit, {halted} after a halt"
    );
    println!("most value held and on order {} dollars", first.most_gross / DOLLAR);
    match first.halted {
        Some((at, why)) => println!(
            "halted by {why:?} at {:.3} s after the open",
            at.saturating_sub(34_200_000_000_000) as f64 / 1e9
        ),
        None => println!("not halted"),
    }
    println!("day's result {:.2} dollars", first.value as f64 / DOLLAR as f64);
    if first.digest() != second.digest() {
        return Err("the second run differed".into());
    }
    println!("run twice: the same orders and fills, digest {:016x}", first.digest());
    Ok(())
}
