//! `grade FILE|- [--one-in N] [--seed N] [--any-time]`: how close the backtest's fill rule comes to orders that
//! really rested, over one day. The method is in `tickwork_core::grade`. Prints counts and shares
//! of counts only. `--any-time` drops the session hours, for a generated day, which lasts seconds.

use std::fs::File;
use std::io::Read;
use std::process::ExitCode;
use tickwork_core::grade::{Graded, Grader, Grading, MARKETS, MODELS, Told, Why};
use tickwork_core::itch::{self, pieces};

fn percent(part: u64, whole: u64) -> String {
    if whole == 0 { "-".into() } else { format!("{:.2}", 100.0 * part as f64 / whole as f64) }
}

fn count<'a>(orders: &[&'a Graded], holds: impl Fn(&'a Graded) -> bool) -> u64 {
    orders.iter().filter(|g| holds(g)).count() as u64
}

fn row(name: &str, cells: &[String]) {
    print!("{name:<34}");
    cells.iter().for_each(|cell| print!("{cell:>12}"));
    println!();
}

fn heading(title: &str, columns: &[&str]) {
    println!("\n## {title}");
    row("", &columns.iter().map(|c| c.to_string()).collect::<Vec<_>>());
}

/// The rules in one market, against what happened, over all orders.
fn rules(all: &[&Graded], market: usize) {
    heading(
        &format!("Rules when the real order is {}", MARKETS[market]),
        &["known", "behind", "proportion", "ahead"],
    );
    let said = |g: &Graded, rule: usize| -> Told { g.said[market][rule] };
    let filled = count(all, |g| g.real.filled > 0);
    let unfilled = all.len() as u64 - filled;
    let shares: u64 = all.iter().map(|g| u64::from(g.real.filled)).sum();
    let each = |f: &dyn Fn(usize) -> String| (0..MODELS.len()).map(f).collect::<Vec<_>>();
    row("orders it fills, %", &each(&|r| percent(count(all, |g| said(g, r).filled > 0), all.len() as u64)));
    row(
        "of real fills it has, %",
        &each(&|r| percent(count(all, |g| g.real.filled > 0 && said(g, r).filled > 0), filled)),
    );
    row(
        "of real non-fills it fills, %",
        &each(&|r| percent(count(all, |g| g.real.filled == 0 && said(g, r).filled > 0), unfilled)),
    );
    row(
        "shares it fills, % of real shares",
        &each(&|r| percent(all.iter().map(|g| u64::from(said(g, r).filled)).sum(), shares)),
    );
    row(
        "orders with the exact shares, %",
        &each(&|r| percent(count(all, |g| said(g, r).filled == g.real.filled), all.len() as u64)),
    );
}

/// What filled the copy under the backtest's rule, apart for orders that really traded and not.
fn causes(all: &[&Graded]) {
    heading(
        "What first filled the copy, queue known, % of the copies filled",
        &["out:right", "out:wrong", "on:right", "on:wrong"],
    );
    let filled = |market: usize, traded: bool| -> Vec<&Graded> {
        let both = |g: &&Graded| g.said[market][0].filled > 0 && (g.real.filled > 0) == traded;
        all.iter().copied().filter(both).collect()
    };
    let groups = [filled(0, true), filled(0, false), filled(1, true), filled(1, false)];
    for (why, name) in [
        (Why::Turn, "an order behind it at its price traded"),
        (Why::Through, "a trade went past its price"),
        (Why::Crossing, "a new order on the other side reached it"),
    ] {
        let cells: Vec<String> = groups
            .iter()
            .enumerate()
            .map(|(i, orders)| {
                percent(count(orders, |g| g.said[i / 2][0].why == Some(why)), orders.len() as u64)
            })
            .collect();
        row(name, &cells);
    }
    row("copies", &groups.iter().map(|g| g.len().to_string()).collect::<Vec<_>>());
}

/// When a rule says the first share traded, for real orders that filled completely; each was
/// followed for 60 seconds after it had.
fn timing(all: &[&Graded]) {
    let whole: Vec<&Graded> = all.iter().copied().filter(|g| !g.open && g.real.filled == g.shares).collect();
    let n = whole.len() as u64;
    for (market, name) in MARKETS.iter().enumerate() {
        heading(
            &format!("First share against the real time, {n} orders that filled completely, {name}, %"),
            &["known", "behind", "proportion", "ahead"],
        );
        let classes: [Delay; 5] = [
            ("earlier", |d| d < 0),
            ("same nanosecond", |d| d == 0),
            ("later, up to 1 ms", |d| d > 0 && d <= 1_000_000),
            ("later, 1 ms to 1 s", |d| d > 1_000_000 && d <= 1_000_000_000),
            ("later than 1 s", |d| d > 1_000_000_000),
        ];
        let after = |g: &Graded, rule: usize| {
            Some(g.said[market][rule].first? as i64 - g.real.first.expect("it filled") as i64)
        };
        for (class, holds) in classes {
            let cells: Vec<String> = (0..MODELS.len())
                .map(|r| percent(count(&whole, |g| after(g, r).is_some_and(holds)), n))
                .collect();
            row(class, &cells);
        }
        let never = (0..MODELS.len()).map(|r| percent(count(&whole, |g| after(g, r).is_none()), n));
        row("not within 60 s of the real fill", &never.collect::<Vec<_>>());
        for (label, at) in
            [("any share by the real time", None), ("1 s later", Some(0)), ("60 s later", Some(1))]
        {
            let cells: Vec<String> = (0..MODELS.len())
                .map(|r| {
                    let shares =
                        |g: &Graded| at.map_or(g.said[market][r].filled, |a| g.said[market][r].late[a]);
                    percent(count(&whole, |g| shares(g) > 0), n)
                })
                .collect();
            row(label, &cells);
        }
    }
}

type Bucket = (&'static str, fn(&Graded) -> bool);

/// A name and the delays, sim after real in nanoseconds, that it covers.
type Delay = (&'static str, fn(i64) -> bool);

/// The fills of each market and rule, order by order, for one way of dividing the orders.
fn divided(all: &[&Graded], title: &str, buckets: &[Bucket]) {
    heading(
        &format!("Orders filled at all by {title}, %"),
        &["orders", "really", "out:known", "on:known", "on:behind", "on:propor.", "on:ahead"],
    );
    let some = |name: &str, orders: &[&Graded]| {
        let n = orders.len() as u64;
        let share = |holds: &dyn Fn(&Graded) -> bool| percent(count(orders, holds), n);
        let mut cells =
            vec![n.to_string(), share(&|g| g.real.filled > 0), share(&|g| g.said[0][0].filled > 0)];
        cells.extend((0..MODELS.len()).map(|r| share(&|g| g.said[1][r].filled > 0)));
        row(name, &cells);
    };
    for &(name, holds) in buckets {
        let orders: Vec<&Graded> = all.iter().copied().filter(|g| holds(g)).collect();
        some(name, &orders);
    }
    some("all", all);

    heading(
        &format!("Wrong by {title}, passed on: filled though not / not though filled, % of orders"),
        &["behind", "behind", "propor.", "propor.", "ahead", "ahead"],
    );
    for &(name, holds) in buckets {
        let orders: Vec<&Graded> = all.iter().copied().filter(|g| holds(g)).collect();
        let n = orders.len() as u64;
        let cells: Vec<String> = (1..MODELS.len())
            .flat_map(|r| {
                [
                    percent(count(&orders, |g| g.said[1][r].filled > 0 && g.real.filled == 0), n),
                    percent(count(&orders, |g| g.said[1][r].filled == 0 && g.real.filled > 0), n),
                ]
            })
            .collect();
        row(name, &cells);
    }
}

fn report(grader: &Grader) {
    let all: Vec<&Graded> = grader.graded.iter().collect();
    let n = all.len() as u64;
    let filled = count(&all, |g| g.real.filled > 0);
    println!("orders graded {n}, of them still resting at 16:00: {}", count(&all, |g| g.open));
    println!(
        "really filled completely {}%, partly {}%, not at all {}%",
        percent(count(&all, |g| g.real.filled == g.shares), n),
        percent(count(&all, |g| g.real.filled > 0 && g.real.filled < g.shares), n),
        percent(n - filled, n),
    );
    println!(
        "of the {filled} with a fill, another order waited behind at one of them or more: {}%",
        percent(count(&all, |g| g.behind > 0), filled)
    );
    println!(
        "all executions while watched: {}, not of the first order in line: {}%, of which at another price \
         than the order shows: {}%",
        grader.executions,
        percent(grader.not_first, grader.executions),
        percent(grader.other_price, grader.not_first)
    );
    rules(&all, 0);
    rules(&all, 1);
    causes(&all);
    timing(&all);
    divided(
        &all,
        "size in shares",
        &[
            ("under 100", |g| g.shares < 100),
            ("100", |g| g.shares == 100),
            ("101 to 499", |g| g.shares > 100 && g.shares < 500),
            ("500 and more", |g| g.shares >= 500),
        ],
    );
    divided(
        &all,
        "price levels better than its own",
        &[
            ("none: at the best", |g| g.better == 0),
            ("1", |g| g.better == 1),
            ("2 to 4", |g| (2..5).contains(&g.better)),
            ("5 and more", |g| g.better >= 5),
        ],
    );
    divided(
        &all,
        "shares ahead when placed",
        &[
            ("none", |g| g.ahead == 0),
            ("1 to 499", |g| (1..500).contains(&g.ahead)),
            ("500 to 1999", |g| (500..2000).contains(&g.ahead)),
            ("2000 and more", |g| g.ahead >= 2000),
        ],
    );
}

fn run() -> Result<(), String> {
    let usage = "usage: grade FILE|- [--one-in N] [--seed N] [--any-time]";
    let mut args = std::env::args().skip(1);
    let path = args.next().ok_or(usage)?;
    let mut config = Grading::default();
    while let Some(flag) = args.next() {
        if flag == "--any-time" {
            config = Grading { from: 0, until: u64::MAX, end: u64::MAX, ..config };
            continue;
        }
        let value: u64 = args.next().ok_or(usage)?.parse().map_err(|e| format!("{flag}: {e}"))?;
        match flag.as_str() {
            "--one-in" => config.one_in = value,
            "--seed" => config.seed = value,
            _ => return Err(usage.into()),
        }
    }
    let mut input: Box<dyn Read> = if path == "-" {
        Box::new(std::io::stdin().lock())
    } else {
        Box::new(File::open(&path).map_err(|e| format!("{path}: {e}"))?)
    };
    let mut grader = Grader::new(config);
    let (mut messages, mut unreadable) = (0u64, 0u64);
    pieces(&mut input, |piece| {
        for item in itch::messages(piece) {
            match item {
                Ok(msg) => {
                    messages += 1;
                    grader.message(&msg);
                }
                Err(_) => unreadable += 1,
            }
        }
        Ok(())
    })?;
    grader.finish();
    println!("messages {messages}, unreadable frames {unreadable}");
    println!("one new order in {} graded, seed {}", config.one_in, config.seed);
    report(&grader);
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
