//! `bars FILE|- DATE`: one-minute bars of every common stock of a day as CSV on standard output,
//! with the cost of trading measured on the books ([`tickwork_core::bars`]). The bars are derived
//! from the day's data, so they are for the machine that holds the day and not for passing on.

use std::fs::File;
use std::io::{BufWriter, Read, Write};
use std::process::ExitCode;
use tickwork_core::bars::{Bar, Bars};
use tickwork_core::itch::{self, pieces};

fn row(out: &mut impl Write, date: &str, bars: &Bars, b: Bar) -> std::io::Result<()> {
    let symbol = String::from_utf8_lossy(bars.symbol(b.locate));
    writeln!(
        out,
        "{date} {:02}:{:02},{},{},{},{},{},{},{:.6},{:.4},{:.4},{:.4},{:.4},{:.4},{:.0}",
        b.minute / 60,
        b.minute % 60,
        symbol.trim_end(),
        b.open,
        b.high,
        b.low,
        b.close,
        b.volume,
        b.vwap,
        b.half_spread,
        b.walk[0],
        b.walk[1],
        b.walk[2],
        b.mean_half_spread,
        b.depth,
    )
}

fn run() -> Result<(), String> {
    let usage = "usage: bars FILE|- DATE";
    let mut args = std::env::args().skip(1);
    let (path, date) = (args.next().ok_or(usage)?, args.next().ok_or(usage)?);
    let mut input: Box<dyn Read> = if path == "-" {
        Box::new(std::io::stdin().lock())
    } else {
        Box::new(File::open(&path).map_err(|e| format!("{path}: {e}"))?)
    };
    let mut out = BufWriter::new(std::io::stdout().lock());
    writeln!(
        out,
        "date,symbol,open,high,low,close,volume,vwap,half_spread,walk_1k,walk_10k,walk_100k,mean_half_spread,depth"
    )
    .map_err(|e| e.to_string())?;
    let mut bars = Bars::default();
    let (mut last, mut written) = (0, Ok(()));
    let mut keep = |bars: &Bars, bar: Bar| {
        if written.is_ok() {
            written = row(&mut out, &date, bars, bar);
        }
    };
    pieces(&mut input, |piece| {
        for msg in itch::messages(piece).flatten() {
            last = msg.header.timestamp;
            bars.message(&msg, &mut keep);
        }
        Ok(())
    })?;
    bars.finish(last, &mut keep);
    written.and_then(|()| out.flush()).map_err(|e| e.to_string())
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
