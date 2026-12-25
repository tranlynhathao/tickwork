//! Writes a generated day to standard output, for `verify - --shape` and for measurements.
//!
//! `synth [--instruments 8000] [--messages 20000000] [--resting 1500000] [--seed 1]`: a day with
//! the shape of a real one ([`tickwork_core::synth::crowded`]). `synth --plain [--instruments 500]
//! [--messages 3000000]`: the day the benchmarks and tests use.

use std::io::Write;
use std::process::ExitCode;
use tickwork_core::synth;

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().collect();
    let number = |name: &str, default: u64| {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1))
            .map_or(Ok(default), |v| v.parse().map_err(|e| format!("{name}: {e}")))
    };
    let seed = number("--seed", 1)?;
    let plain = args.iter().any(|a| a == "--plain");
    let instruments = number("--instruments", if plain { 500 } else { 8000 })?;
    let instruments = u16::try_from(instruments).map_err(|e| format!("--instruments: {e}"))?;
    let messages = number("--messages", if plain { 3_000_000 } else { 20_000_000 })? as usize;
    let data = if plain {
        synth::generate(synth::Day { seed, instruments, messages, ..Default::default() })
    } else {
        let resting = number("--resting", 1_500_000)? as usize;
        synth::crowded(synth::Crowded { seed, instruments, messages, resting })
    };
    std::io::stdout().write_all(&data).map_err(|e| e.to_string())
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
