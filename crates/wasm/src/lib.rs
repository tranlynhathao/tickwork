//! The engine for a web page: a day replayed against a strategy, and formulas scored on a panel.
//!
//! The interface is plain C, so that no generated glue is needed (`demo/engine.js` calls it). A
//! request is bytes written into memory from [`tw_alloc`]; an answer is a length in four bytes,
//! little-endian, followed by that many bytes, and is given back with [`tw_release`].

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use tickwork_alpha::costs::{self, Costs};
use tickwork_alpha::score;
use tickwork_core::backtest::{Config, Imbalance, Maker, Sim};
use tickwork_core::book::Book;
use tickwork_core::grade::{Graded, Grader, Grading};
use tickwork_core::itch::{self, Side};
use tickwork_core::join::{self, Listing};
use tickwork_core::synth::{self, TICK};

struct Panel {
    days: usize,
    names: usize,
    fields: [Vec<f64>; 6],
    /// Market value and the codes of sector, industry and subindustry; the value is not sent.
    extra: [Option<Vec<f64>>; 4],
}

#[derive(Default)]
struct State {
    day: Vec<u8>,
    panel: Option<Panel>,
    /// The daily Sharpe ratio of every formula scored since the panel was loaded.
    tried: HashMap<String, f64>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::default();
}

#[unsafe(no_mangle)]
pub extern "C" fn tw_alloc(len: usize) -> *mut u8 {
    Box::into_raw(vec![0u8; len].into_boxed_slice()) as *mut u8
}

/// # Safety
/// `ptr` and `len` are those of an earlier [`tw_alloc`], not yet released.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tw_release(ptr: *mut u8, len: usize) {
    // SAFETY: the caller's contract.
    drop(unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(ptr, len)) });
}

fn answer(bytes: &[u8]) -> *mut u8 {
    let mut out = Vec::with_capacity(4 + bytes.len());
    out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(bytes);
    Box::into_raw(out.into_boxed_slice()) as *mut u8
}

/// # Safety
/// `ptr` points at `len` bytes that live as long as the slice.
unsafe fn request<'a>(ptr: *const u8, len: usize) -> &'a [u8] {
    // SAFETY: the caller's contract.
    unsafe { std::slice::from_raw_parts(ptr, len) }
}

fn quoted(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' | '\\' => out.extend(['\\', c]),
            c if c < ' ' => {
                let _ = write!(out, "\\u{:04x}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn failed(message: &str) -> *mut u8 {
    answer(format!("{{\"error\":{}}}", quoted(message)).as_bytes())
}

fn number(v: f64) -> String {
    if v.is_finite() { v.to_string() } else { "null".into() }
}

fn list<T>(items: impl IntoIterator<Item = T>, show: impl Fn(T) -> String) -> String {
    format!("[{}]", items.into_iter().map(show).collect::<Vec<_>>().join(","))
}

/// How many price levels on each side of an order are shown with it.
const AROUND: u32 = 6;
/// Moments at which an order's surroundings are kept.
const MOMENTS: usize = 140;

/// One graded order's life, gathered message by message.
struct Life {
    graded: Graded,
    /// The messages shown: from a little before it is placed to a little after it leaves.
    from: usize,
    to: usize,
    /// Where in those it was placed and left, counted from `from`.
    placed: usize,
    left: usize,
    every: usize,
    low: u32,
    at: Vec<usize>,
    /// Signed shares by moment and then by price, lowest first.
    grid: Vec<i64>,
    /// Real shares traded; the shares ahead and traded under the two rules shown.
    real: Vec<u32>,
    known: Vec<u64>,
    guessed: Vec<u64>,
    /// When each traded, and how much by then: real, queue known, queue guessed.
    fills: [Vec<(usize, u32)>; 3],
}

impl Life {
    fn see(&mut self, message: usize, grader: &Grader) {
        let Some(peek) = grader.peek(self.graded.order) else { return };
        let here = message - self.from;
        for (fills, filled) in self.fills.iter_mut().zip([peek.real, peek.filled[0], peek.filled[2]]) {
            if filled > fills.last().map_or(0, |f| f.1) {
                fills.push((here, filled));
            }
        }
        if !here.is_multiple_of(self.every) {
            return;
        }
        self.at.push(here);
        self.real.push(peek.real);
        self.known.push(peek.ahead[0]);
        self.guessed.push(peek.ahead[2]);
        let start = self.grid.len();
        self.grid.resize(start + 2 * AROUND as usize + 1, 0);
        for (side, sign) in [(Side::Buy, 1), (Side::Sell, -1)] {
            for level in grader.book.levels(self.graded.locate, side) {
                if let Some(row) = level.price.checked_sub(self.low).map(|d| (d / TICK) as usize)
                    && row <= 2 * AROUND as usize
                {
                    self.grid[start + row] = sign * level.shares as i64;
                }
            }
        }
    }

    fn show(&self) -> String {
        let g = &self.graded;
        let fills = |f: &[(usize, u32)]| list(f, |(at, shares)| format!("[{at},{shares}]"));
        format!(
            "{{\"side\":{},\"price\":{},\"shares\":{},\"ahead\":{},\"placed\":{},\"left\":{},\"low\":{},\
             \"rows\":{},\"at\":{},\"grid\":{},\"real\":{},\"known\":{},\"guessed\":{},\"fills\":{{\
             \"real\":{},\"known\":{},\"guessed\":{}}}}}",
            if g.side == Side::Buy { 1 } else { -1 },
            g.price,
            g.shares,
            g.ahead,
            self.placed,
            self.left,
            self.low,
            2 * AROUND + 1,
            list(&self.at, usize::to_string),
            list(&self.grid, i64::to_string),
            list(&self.real, u32::to_string),
            list(&self.known, u64::to_string),
            list(&self.guessed, u64::to_string),
            fills(&self.fills[0]),
            fills(&self.fills[1]),
            fills(&self.fills[2]),
        )
    }
}

/// Grades a generated day with the shape of a real one and hands back a few of its orders whole, to
/// show one real order beside the copy the backtest puts in its place, with the count over all of
/// them that had a fill.
#[unsafe(no_mangle)]
pub extern "C" fn tw_fills(seed: u32) -> *mut u8 {
    let day = synth::Crowded { seed: u64::from(seed), instruments: 1, messages: 60_000, resting: 150 };
    let data = synth::crowded(day);
    let messages: Vec<_> = itch::messages(&data).filter_map(Result::ok).collect();
    let grading = Grading { one_in: 2, seed: u64::from(seed), from: 0, until: u64::MAX, end: u64::MAX };
    let mut grader = Grader::new(grading);
    messages.iter().for_each(|m| grader.message(m));
    grader.finish();

    let traded: Vec<&Graded> = grader.graded.iter().filter(|g| g.real.filled > 0).collect();
    // The copy did the same: as many shares, and the first of them at the same message.
    let same = |g: &Graded, rule: usize| {
        let copy = g.said[1][rule];
        copy.first == g.real.first && copy.filled == g.real.filled
    };
    let share = |holds: &dyn Fn(&Graded) -> bool| traded.iter().filter(|g| holds(g)).count();
    let tally = format!(
        "{{\"filled\":{},\"known\":{},\"guessed\":{},\"early\":{},\"hidden\":{}}}",
        traded.len(),
        share(&|g| same(g, 0)),
        share(&|g| same(g, 2)),
        share(&|g| g.said[1][2].first.is_some_and(|at| Some(at) < g.real.first)),
        share(&|g| g.said[0][0].filled > 0),
    );

    // Orders that filled whole after waiting a while behind others: some where guessing the queue
    // comes to the same, some where it does not.
    let index = |time: u64| messages.partition_point(|m| m.header.timestamp < time);
    let mut chosen: Vec<&Graded> = grader
        .graded
        .iter()
        .filter(|g| !g.open && g.real.filled == g.shares && g.ahead >= 300)
        .filter(|g| (60..6_000).contains(&(index(g.ended) - index(g.placed))))
        .collect();
    chosen.sort_by_key(|g| (std::cmp::Reverse(g.ahead), g.order));
    let (alike, apart): (Vec<&Graded>, Vec<&Graded>) = chosen.into_iter().partition(|g| same(g, 2));
    let mut lives: Vec<Life> = apart
        .iter()
        .take(4)
        .zip(alike.iter().take(4).map(Some).chain(std::iter::repeat(None)))
        .flat_map(|(a, b)| std::iter::once(*a).chain(b.copied()))
        .map(|g| {
            let (placed, left) = (index(g.placed), index(g.ended));
            let lasted = left - placed;
            let (from, to) = (placed.saturating_sub(lasted / 8), left + lasted / 4);
            Life {
                graded: *g,
                from,
                to,
                placed: placed - from,
                left: left - from,
                every: (to - from).div_ceil(MOMENTS).max(1),
                low: g.price.saturating_sub(AROUND * TICK),
                at: Vec::new(),
                grid: Vec::new(),
                real: Vec::new(),
                known: Vec::new(),
                guessed: Vec::new(),
                fills: Default::default(),
            }
        })
        .collect();

    // The same day and draw once more, grading and watching only those.
    let mut grader = Grader::new(grading);
    grader.only = Some(lives.iter().map(|life| life.graded.order).collect());
    for (i, message) in messages.iter().enumerate() {
        grader.message(message);
        for life in lives.iter_mut().filter(|life| (life.from..=life.to).contains(&i)) {
            life.see(i, &grader);
        }
    }
    let out = format!("{{\"tick\":{TICK},\"tally\":{tally},\"examples\":{}}}", list(&lives, Life::show));
    answer(out.as_bytes())
}

/// The panel file of `demo/build.py`: `TWP2`, days and names, then open, high, low, close, volume
/// and vwap as integers, `i32::MIN` standing for a missing value, and then the codes of each
/// stock's sector, industry and subindustry.
fn read_panel(bytes: &[u8]) -> Option<Panel> {
    let mut words = bytes.strip_prefix(b"TWP2")?.as_chunks::<4>().0.iter().copied();
    let days = u32::from_le_bytes(words.next()?) as usize;
    let names = u32::from_le_bytes(words.next()?) as usize;
    let cells = days.checked_mul(names).filter(|&n| n > 0 && n <= bytes.len() / 24)?;
    // Prices are in cents, volume in hundreds of shares and vwap in hundredths of a cent.
    let scale: [fn(f64) -> f64; 6] =
        [|v| v / 100.0, |v| v / 100.0, |v| v / 100.0, |v| v / 100.0, |v| v * 100.0, |v| v / 10_000.0];
    let mut field = |f: fn(f64) -> f64| {
        let values: Vec<f64> = words
            .by_ref()
            .take(cells)
            .map(i32::from_le_bytes)
            .map(|v| if v == i32::MIN { f64::NAN } else { f(f64::from(v)) })
            .collect();
        (values.len() == cells).then_some(values)
    };
    let [a, b, c, d, e, f] = scale.map(&mut field);
    let fields = [a?, b?, c?, d?, e?, f?];
    let mut class = || {
        let codes: Vec<f64> = words.by_ref().take(names).map(|w| f64::from(u32::from_le_bytes(w))).collect();
        (codes.len() == names).then(|| codes.repeat(days))
    };
    let extra = [None, Some(class()?), Some(class()?), Some(class()?)];
    Some(Panel { days, names, fields, extra })
}

/// Loads a panel and forgets the formulas tried before.
///
/// # Safety
/// As [`request`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tw_panel(ptr: *const u8, len: usize) -> *mut u8 {
    // SAFETY: the caller's contract.
    let Some(panel) = read_panel(unsafe { request(ptr, len) }) else { return failed("not a panel file") };
    let out = format!("{{\"days\":{},\"names\":{}}}", panel.days, panel.names);
    STATE.with_borrow_mut(|s| {
        s.panel = Some(panel);
        s.tried.clear();
    });
    answer(out.as_bytes())
}

type Signals = (tickwork_alpha::Plan, Vec<Vec<f64>>);

fn evaluate(panel: &Panel, text: &[u8]) -> Result<(Vec<String>, Signals), String> {
    let text = std::str::from_utf8(text).map_err(|_| "formulas must be UTF-8")?;
    let formulas: Vec<String> = text.lines().filter(|l| !l.trim().is_empty()).map(String::from).collect();
    let plan = tickwork_alpha::Plan::compile(&formulas).map_err(|e| e.0)?;
    let inputs = tickwork_alpha::Inputs {
        days: panel.days,
        names: panel.names,
        fields: std::array::from_fn(|i| panel.fields[i].as_slice()),
        extra: std::array::from_fn(|i| panel.extra[i].as_deref()),
    };
    let signals = tickwork_alpha::evaluate(&plan, &inputs).map_err(|e| e.0)?;
    Ok((formulas, (plan, signals)))
}

/// The values of each formula, one per line of the request, as `f64` little-endian. Empty if a
/// formula is wrong.
///
/// # Safety
/// As [`request`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tw_signals(ptr: *const u8, len: usize) -> *mut u8 {
    // SAFETY: the caller's contract.
    let text = unsafe { request(ptr, len) };
    STATE.with_borrow(|s| match s.panel.as_ref().map(|p| evaluate(p, text)) {
        Some(Ok((_, (_, signals)))) => {
            answer(&signals.iter().flatten().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>())
        }
        _ => answer(&[]),
    })
}

/// Scores each formula, one per line of the request, and counts it among those tried.
///
/// # Safety
/// As [`request`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tw_score(ptr: *const u8, len: usize) -> *mut u8 {
    // SAFETY: the caller's contract.
    let text = unsafe { request(ptr, len) };
    STATE.with_borrow_mut(|state| {
        let Some(panel) = state.panel.as_ref() else { return failed("no panel loaded") };
        let (formulas, (plan, signals)) = match evaluate(panel, text) {
            Ok(done) => done,
            Err(e) => return failed(&e),
        };
        let close = &panel.fields[3];
        let reports: Vec<score::Report> =
            signals.iter().map(|s| score::report(s, close, panel.names, 1)).collect();
        for (formula, r) in formulas.iter().zip(&reports) {
            let key = formula.split_whitespace().collect::<String>().to_lowercase();
            if r.sharpe_day.is_finite() {
                state.tried.entry(key).or_insert(r.sharpe_day);
            }
        }
        let mut tried: Vec<f64> = state.tried.values().copied().collect();
        tried.sort_by(f64::total_cmp);
        let rows = list(&reports, |r| {
            let mut total = 0.0;
            let curve = r.returns.iter().map(|v| {
                total += v;
                total
            });
            format!(
                "{{\"ic\":{},\"ic_t\":{},\"sharpe_day\":{},\"turnover\":{},\"deflated\":{},\"decay\":{},\"curve\":{}}}",
                number(r.ic),
                number(r.ic_t),
                number(r.sharpe_day),
                number(r.turnover),
                number(score::deflated_sharpe(&r.returns, &tried)),
                list(r.decay, number),
                list(curve.collect::<Vec<_>>(), number),
            )
        });
        let out = format!(
            "{{\"written\":{},\"computed\":{},\"tried\":{},\"reports\":{rows}}}",
            plan.written,
            plan.nodes.len(),
            tried.len()
        );
        answer(out.as_bytes())
    })
}

/// Trades what one formula says for, long what ranks high and short what ranks low, and charges for
/// it: the sums of daily returns before costs and after each, and what each takes in a year, as
/// shares of the capital. `max_share` of 0 or less means no trading limit.
///
/// # Safety
/// As [`request`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tw_costs(
    ptr: *const u8,
    len: usize,
    capital: f64,
    half_spread_bps: f64,
    impact: f64,
    borrow_percent: f64,
    max_share: f64,
) -> *mut u8 {
    // SAFETY: the caller's contract.
    let text = unsafe { request(ptr, len) };
    STATE.with_borrow(|state| {
        let Some(panel) = state.panel.as_ref() else { return failed("no panel loaded") };
        let signals = match evaluate(panel, text) {
            Ok((_, (_, signals))) => signals,
            Err(e) => return failed(&e),
        };
        let Some(signal) = signals.first() else { return failed("no formula") };
        let charges = Costs {
            capital,
            half_spread_bps,
            impact,
            borrow_percent,
            max_share: (max_share > 0.0).then_some(max_share),
            ..Costs::default()
        };
        let [_, _, _, close, volume, vwap] = &panel.fields;
        let (adv, sigma) = costs::liquidity(close, volume, vwap, panel.names, charges.window);
        let forward = score::forward_returns(close, panel.names, 1, 1);
        let target = score::weights(signal, panel.names);
        let book = costs::execute(&target, &forward, &adv, &sigma, panel.names, &charges, None);
        // The same target traded only where that had paid, chosen on the days before.
        let walk = costs::Walk { first: 0, train: 252, test: 63, delay: 1 };
        let (less_often, chosen) =
            costs::cost_aware(&target, &forward, &adv, &sigma, panel.names, &charges, walk);
        // What is left after each charge in turn, day by day.
        let less = |a: &[f64], b: &[f64]| a.iter().zip(b).map(|(a, b)| a - b).collect::<Vec<_>>();
        let spread = less(&book.gross, &book.spread);
        let impact = less(&spread, &book.impact);
        let net = less(&impact, &book.borrow);
        let curve = |days: &[f64]| {
            let mut total = 0.0;
            let sums: Vec<f64> = days
                .iter()
                .map(|v| {
                    total += v;
                    total
                })
                .collect();
            list(sums, number)
        };
        let yearly = |days: &[f64]| number(days.iter().sum::<f64>() / days.len() as f64 * 252.0);
        // Both ways of trading over the days the second one may trade.
        let from = (walk.first + walk.test).min(book.ideal.len().saturating_sub(1));
        let side = |b: &costs::Book| {
            let net = b.net();
            format!(
                "{{\"curve\":{},\"spread\":{},\"impact\":{},\"borrow\":{},\"net\":{},\"traded\":{}}}",
                curve(&net[from..]),
                yearly(&b.spread[from..]),
                yearly(&b.impact[from..]),
                yearly(&b.borrow[from..]),
                yearly(&net[from..]),
                number(b.traded[from..].iter().sum::<f64>() / (b.traded.len() - from) as f64),
            )
        };
        let aware = format!(
            "{{\"from\":{from},\"made\":{},\"curve\":{},\"every\":{},\"less\":{},\"stretches\":{},\"out\":{}}}",
            yearly(&book.ideal[from..]),
            curve(&book.ideal[from..]),
            side(&book),
            side(&less_often),
            chosen.len(),
            chosen.iter().filter(|c| c.is_none()).count(),
        );
        let out = format!(
            "{{\"curve\":{{\"ideal\":{},\"spread\":{},\"impact\":{},\"net\":{}}},\"yearly\":{{\"ideal\":{},\
             \"limit\":{},\"spread\":{},\"impact\":{},\"borrow\":{},\"net\":{}}},\"built\":{},\"traded\":{},\
             \"aware\":{aware}}}",
            curve(&book.ideal),
            curve(&spread),
            curve(&impact),
            curve(&net),
            yearly(&book.ideal),
            yearly(&less(&book.ideal, &book.gross)),
            yearly(&book.spread),
            yearly(&book.impact),
            yearly(&book.borrow),
            yearly(&net),
            number(book.size.iter().sum::<f64>() / book.size.len() as f64),
            number(book.traded.iter().sum::<f64>() / book.traded.len() as f64),
        );
        answer(out.as_bytes())
    })
}

/// Shares that two books disagree on, price by price, over both sides of the one instrument.
fn apart(a: &Book, b: &Book) -> u64 {
    let mut wrong = 0;
    for side in [Side::Buy, Side::Sell] {
        let mut levels: BTreeMap<u32, i64> = a.levels(1, side).map(|l| (l.price, l.shares as i64)).collect();
        for level in b.levels(1, side) {
            *levels.entry(level.price).or_default() -= level.shares as i64;
        }
        wrong += levels.values().map(|v| v.unsigned_abs()).sum::<u64>();
    }
    wrong
}

/// Comes in late on the day made by [`tw_day`], at `join_permille` thousandths of the way through,
/// twice over: once only listening from then on, and once also asking for a picture of the book,
/// which arrives `delay_us` later. Reports at about `columns` moments how many shares each has wrong
/// against the book read from the start, the second only once its picture has come.
#[unsafe(no_mangle)]
pub extern "C" fn tw_join(join_permille: u32, delay_us: u32, columns: u32) -> *mut u8 {
    STATE.with_borrow(|state| {
        let frames: Vec<&[u8]> = itch::Frames::new(&state.day).filter_map(Result::ok).collect();
        if frames.is_empty() {
            return failed("no day made");
        }
        let time = |at: usize| itch::parse(frames[at]).map_or(0, |m| m.header.timestamp);
        let joined = (frames.len() - 1) * join_permille.min(1000) as usize / 1000;
        let due = time(joined) + u64::from(delay_us) * 1_000;
        let every = frames.len().div_ceil(columns.max(1) as usize).max(1);
        let (mut truth, mut alone, mut listing) = (Book::new(), Book::new(), Listing::default());
        // The picture on its way, and then the book made from it.
        let (mut sent, mut late, mut arrived) = (Vec::new(), None::<Book>, None);
        let (mut in_picture, mut equal) = (0, true);
        let (mut times, mut shares, mut listening, mut pictured) = (vec![], vec![], vec![], vec![]);
        for (at, frame) in frames.iter().enumerate() {
            let Ok(msg) = itch::parse(frame) else { continue };
            if at == joined {
                // The server's picture holds everything before this message, numbered from 1.
                in_picture = truth.len();
                sent = join::picture(&truth, &listing, at as u64 + 1);
            }
            listing.see(frame);
            truth.apply(&msg);
            if at >= joined {
                alone.apply(&msg);
            }
            if late.is_none() && at >= joined && (msg.header.timestamp >= due || at + 1 == frames.len()) {
                let Ok((mut book, next)) = join::load(&sent) else { return failed("a broken picture") };
                // What was kept while the picture travelled, then on with the feed.
                for held in &frames[next as usize - 1..=at] {
                    if let Ok(msg) = itch::parse(held) {
                        book.apply(&msg);
                    }
                }
                arrived = Some(at);
                late = Some(book);
            } else if let Some(book) = &mut late {
                book.apply(&msg);
            }
            let wrong = late.as_ref().map(|book| apart(&truth, book));
            equal &= wrong.is_none_or(|w| w == 0);
            if at % every == 0 || at == joined || Some(at) == arrived {
                times.push(msg.header.timestamp);
                shares.push(apart(&truth, &Book::new()));
                listening.push((at >= joined).then(|| apart(&truth, &alone)));
                pictured.push(wrong);
            }
        }
        let arrived = arrived.unwrap_or(joined);
        let maybe = |v: &Option<u64>| v.map_or("null".to_string(), |v| v.to_string());
        let out = format!(
            "{{\"time\":{},\"shares\":{},\"listening\":{},\"pictured\":{},\"joined\":{},\"arrived\":{},\
             \"orders\":{in_picture},\"bytes\":{},\"held\":{},\"unknown\":{},\"equal\":{equal}}}",
            list(&times, u64::to_string),
            list(&shares, u64::to_string),
            list(&listening, maybe),
            list(&pictured, maybe),
            time(joined),
            time(arrived),
            sent.len(),
            arrived - joined,
            alone.anomalies.unknown_order,
        );
        answer(out.as_bytes())
    })
}

/// Makes the day that [`tw_replay`] replays: one instrument, `messages` book messages, `gap_us`
/// microseconds apart on average.
#[unsafe(no_mangle)]
pub extern "C" fn tw_day(seed: u32, messages: u32, gap_us: u32) {
    let day = synth::Day {
        seed: u64::from(seed),
        instruments: 1,
        messages: messages as usize,
        gap_ns: u64::from(gap_us) * 1_000,
    };
    STATE.with_borrow_mut(|s| s.day = synth::generate(day));
}

/// The book and the strategy's orders after one message.
struct Column {
    time: u64,
    /// Price and shares; bids positive, asks negative.
    levels: Vec<(u32, i64)>,
    best: (u32, u32),
    /// Side, price, shares left and shares ahead.
    resting: Vec<(i8, u32, u32, u64)>,
    position: i64,
    cash: i64,
    fills: usize,
}

fn column(time: u64, sim: &Sim) -> Column {
    let side = |book: &Book, side: Side, sign: i64| {
        book.levels(1, side).map(|l| (l.price, sign * l.shares as i64)).collect::<Vec<_>>()
    };
    let mut levels = side(&sim.book, Side::Buy, 1);
    levels.extend(side(&sim.book, Side::Sell, -1));
    let best = |s| sim.book.best(1, s).map_or(0, |l| l.price);
    let resting = sim
        .resting
        .iter()
        .map(|r| (if r.side == Side::Buy { 1 } else { -1 }, r.price, r.shares, r.shares_ahead()));
    Column {
        time,
        levels,
        best: (best(Side::Buy), best(Side::Sell)),
        resting: resting.collect(),
        position: sim.report.account.position,
        cash: sim.report.account.cash,
        fills: sim.report.fills.len(),
    }
}

/// Replays the day against a strategy (0: quote both sides; 1: take when one side is three times the
/// other) and keeps at most about `columns` states, evenly spaced in messages.
#[unsafe(no_mangle)]
pub extern "C" fn tw_replay(
    strategy: u32,
    size: u32,
    limit: u32,
    back: u32,
    feed_us: u32,
    order_us: u32,
    columns: u32,
) -> *mut u8 {
    STATE.with_borrow(|state| {
        if state.day.is_empty() {
            return failed("no day made");
        }
        let config = Config {
            feed_ns: u64::from(feed_us) * 1_000,
            order_ns: u64::from(order_us) * 1_000,
            ..Config::default()
        };
        let messages = || itch::messages(&state.day).filter_map(Result::ok);
        let total = messages().filter(|m| m.header.locate == 1).count();
        let every = total.div_ceil(columns.max(1) as usize).max(1);
        let (mut kept, mut count) = (Vec::new(), 0);
        let watch = |time: u64, sim: &Sim| {
            count += 1;
            if count % every == 0 {
                kept.push(column(time, sim));
            }
        };
        let mut sim = Sim::new(config);
        match strategy {
            0 => sim.run(messages(), &mut Maker::new(size, i64::from(limit), back), watch),
            _ => sim.run(messages(), &mut Imbalance::new(size, i64::from(limit), 3), watch),
        }
        let prices = || kept.iter().flat_map(|c| c.levels.iter().map(|l| l.0));
        let (low, high) = (prices().min().unwrap_or(0), prices().max().unwrap_or(0));
        let rows = ((high - low) / TICK + 1) as usize;
        // Signed shares by column and then by price, lowest first.
        let mut grid = vec![0i64; kept.len() * rows];
        for (x, c) in kept.iter().enumerate() {
            for &(price, shares) in &c.levels {
                grid[x * rows + ((price - low) / TICK) as usize] = shares;
            }
        }
        // The market's own trades, added up by column, price and the side that was waiting.
        let mut trades: BTreeMap<(usize, u32, i8), u64> = BTreeMap::new();
        let mut book = Book::new();
        for (i, m) in messages().filter(|m| m.header.locate == 1).enumerate() {
            if let Some(r) = book.apply(&m).removed
                && r.traded_at.is_some()
            {
                let waiting = if r.side == Side::Buy { 1 } else { -1 };
                *trades.entry((i / every, r.price, waiting)).or_default() += u64::from(r.shares);
            }
        }
        let report = &sim.report;
        let resting = kept.iter().enumerate().flat_map(|(x, c)| c.resting.iter().map(move |r| (x, r)));
        let out = format!(
            "{{\"tick\":{TICK},\"low\":{low},\"rows\":{rows},\"grid\":{},\"time\":{},\"bid\":{},\"ask\":{},\
             \"position\":{},\"cash\":{},\"done\":{},\"resting\":{},\"fills\":{},\"orders\":{},\"fees\":{},\
             \"value\":{},\"digest\":\"{:016x}\",\"trades\":{}}}",
            list(&grid, i64::to_string),
            list(&kept, |c| c.time.to_string()),
            list(&kept, |c| c.best.0.to_string()),
            list(&kept, |c| c.best.1.to_string()),
            list(&kept, |c| c.position.to_string()),
            list(&kept, |c| c.cash.to_string()),
            list(&kept, |c| c.fills.to_string()),
            list(resting, |(x, r)| format!("[{x},{},{},{},{}]", r.0, r.1, r.2, r.3)),
            list(&report.fills, |f| format!(
                "[{},{},{},{},{}]",
                f.time,
                if f.side == Side::Buy { 1 } else { -1 },
                f.price,
                f.shares,
                u8::from(f.passive)
            )),
            report.orders.len(),
            report.account.fees,
            report.value(),
            report.digest(),
            list(trades.iter().filter(|(k, _)| k.0 < kept.len()), |(k, n)| format!(
                "[{},{},{},{n}]",
                k.0, k.1, k.2
            )),
        );
        answer(out.as_bytes())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_few_orders_are_handed_over_whole() {
        let out = tw_fills(11);
        // SAFETY: an answer is its length in four bytes and then that many.
        let text = unsafe {
            let length = u32::from_le_bytes(*out.cast::<[u8; 4]>()) as usize;
            String::from_utf8(std::slice::from_raw_parts(out.add(4), length).to_vec()).expect("JSON")
        };
        println!("{} bytes: {}", text.len(), &text[..text.len().min(900)]);
        assert!(text.contains("\"examples\":[{\"side\":"), "{text}");
    }
}
