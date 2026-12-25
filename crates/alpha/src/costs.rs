//! What trading a book costs: the same definitions as `Costs`, `liquidity` and `execute` in
//! `tickwork.research`. Every array has a day per row and `names` values in a row.

/// A trade of `Q` dollars in a stock that trades `V` dollars a day and moves `sigma` a day costs half
/// the spread and `impact * sigma * sqrt(Q / V)` of `Q`, the square-root law (Toth et al., 2011,
/// eq. 1). `max_share` limits `Q / V`; what is left over is traded on later days.
#[derive(Clone, Copy, Debug)]
pub struct Costs {
    /// Dollars that one unit of weight stands for.
    pub capital: f64,
    pub half_spread_bps: f64,
    pub impact: f64,
    /// A year, on the value sold short.
    pub borrow_percent: f64,
    pub max_share: Option<f64>,
    /// Days behind the usual traded value and the volatility.
    pub window: usize,
}

impl Default for Costs {
    fn default() -> Self {
        Costs {
            capital: 1e6,
            half_spread_bps: 5.0,
            impact: 1.0,
            borrow_percent: 0.5,
            max_share: Some(0.05),
            window: 20,
        }
    }
}

const YEAR: f64 = 252.0;
/// Values a window needs before it gives a mean or a deviation.
const LEAST: usize = 5;

/// For each day and stock, from that day and those before: the mean value traded in a day, and the
/// standard deviation of the daily return.
pub fn liquidity(
    close: &[f64],
    volume: &[f64],
    vwap: &[f64],
    names: usize,
    window: usize,
) -> (Vec<f64>, Vec<f64>) {
    let (mut adv, mut sigma) = (vec![f64::NAN; close.len()], vec![f64::NAN; close.len()]);
    let days = close.len() / names.max(1);
    let mut seen = Vec::with_capacity(window);
    for n in 0..names {
        for t in 0..days {
            let from = (t + 1).saturating_sub(window);
            seen.clear();
            seen.extend(
                (from..=t).map(|d| volume[d * names + n] * vwap[d * names + n]).filter(|v| !v.is_nan()),
            );
            if seen.len() >= LEAST {
                adv[t * names + n] = seen.iter().sum::<f64>() / seen.len() as f64;
            }
            seen.clear();
            seen.extend(
                (from.max(1)..=t)
                    .map(|d| close[d * names + n] / close[(d - 1) * names + n] - 1.0)
                    .filter(|v| !v.is_nan()),
            );
            if seen.len() >= LEAST {
                let mean = seen.iter().sum::<f64>() / seen.len() as f64;
                let squares: f64 = seen.iter().map(|v| (v - mean) * (v - mean)).sum();
                sigma[t * names + n] = (squares / (seen.len() - 1) as f64).sqrt();
            }
        }
    }
    (adv, sigma)
}

/// One value per day on which some return is known, each as a share of the capital.
#[derive(Clone, Debug, Default)]
pub struct Book {
    /// The return of the target book.
    pub ideal: Vec<f64>,
    /// The return of the book the limit allowed.
    pub gross: Vec<f64>,
    pub spread: Vec<f64>,
    pub impact: Vec<f64>,
    pub borrow: Vec<f64>,
    /// The value traded, and the value held, long and short together.
    pub traded: Vec<f64>,
    pub size: Vec<f64>,
}

/// Trades towards the weights `target` day by day and charges for it. A stock whose traded value or
/// volatility is not known that day is not traded. `forward` is the return each day's book earns.
///
/// With `band`, a stock is left as it is while it is within its band of the target, and otherwise
/// brought to the edge of the band.
pub fn execute(
    target: &[f64],
    forward: &[f64],
    adv: &[f64],
    sigma: &[f64],
    names: usize,
    costs: &Costs,
    band: Option<&[f64]>,
) -> Book {
    let mut book = trade(target, forward, adv, sigma, names, costs, band);
    // Only the days on which some return is known.
    let earned: Vec<bool> = forward.chunks_exact(names).map(|row| row.iter().any(|v| !v.is_nan())).collect();
    let Book { ideal, gross, spread, impact, borrow, traded, size } = &mut book;
    for days in [ideal, gross, spread, impact, borrow, traded, size] {
        let mut day = earned.iter();
        days.retain(|_| day.next() == Some(&true));
    }
    book
}

/// [`execute`] with a value for every day.
fn trade(
    target: &[f64],
    forward: &[f64],
    adv: &[f64],
    sigma: &[f64],
    names: usize,
    costs: &Costs,
    band: Option<&[f64]>,
) -> Book {
    let mut book = Book::default();
    let mut held = vec![0.0f64; names];
    let rows = target.chunks_exact(names).zip(forward.chunks_exact(names));
    let rows = rows.zip(adv.chunks_exact(names).zip(sigma.chunks_exact(names)));
    for (t, ((target, forward), (adv, sigma))) in rows.enumerate() {
        let (mut ideal, mut gross, mut traded, mut impact, mut short, mut size) =
            (0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
        for n in 0..names {
            let known = adv[n].is_finite() && sigma[n].is_finite() && adv[n] > 0.0;
            let most = match (known, costs.max_share) {
                (false, _) => 0.0,
                (true, None) => f64::INFINITY,
                (true, Some(share)) => share * adv[n] / costs.capital,
            };
            let want = match band {
                None => target[n],
                Some(band) => {
                    let wide = band[t * names + n];
                    held[n].clamp(target[n] - wide, target[n] + wide)
                }
            };
            let trade = (want - held[n]).clamp(-most, most);
            held[n] += trade;
            let done = trade.abs();
            if done > 0.0 {
                traded += done;
                impact += done * sigma[n] * (done * costs.capital / adv[n]).sqrt();
            }
            if !forward[n].is_nan() {
                ideal += target[n] * forward[n];
                gross += held[n] * forward[n];
            }
            short += (-held[n]).max(0.0);
            size += held[n].abs();
        }
        book.ideal.push(ideal);
        book.gross.push(gross);
        book.spread.push(traded * costs.half_spread_bps * 1e-4);
        book.impact.push(costs.impact * impact);
        book.borrow.push(short * costs.borrow_percent / 100.0 / YEAR);
        book.traded.push(traded);
        book.size.push(size);
    }
    book
}

impl Book {
    /// What is left of each day's return after every charge.
    pub fn net(&self) -> Vec<f64> {
        (0..self.gross.len())
            .map(|t| self.gross[t] - self.spread[t] - self.impact[t] - self.borrow[t])
            .collect()
    }
}

/// How far from its target a stock may stay, in average positions, for a stock of average cost.
pub const BANDS: [f64; 7] = [0.0, 0.5, 1.0, 2.0, 4.0, 8.0, 16.0];

/// The band of one average position, wider where trading costs more: in proportion to what a trade of
/// that size costs in the stock, as a share of the mean over the stocks that day.
pub fn band_shape(adv: &[f64], sigma: &[f64], names: usize, costs: &Costs) -> Vec<f64> {
    let mut shape = Vec::with_capacity(adv.len());
    for (adv, sigma) in adv.chunks_exact(names).zip(sigma.chunks_exact(names)) {
        let cost = |n: usize| {
            (adv[n].is_finite() && sigma[n].is_finite() && adv[n] > 0.0).then(|| {
                let impact = costs.impact * sigma[n] * (costs.capital / names as f64 / adv[n]).sqrt();
                costs.half_spread_bps * 1e-4 + impact
            })
        };
        let known = (0..names).filter(|&n| cost(n).is_some()).count();
        let total: f64 = (0..names).filter_map(cost).sum();
        let mean = if known > 0 { total / known as f64 } else { 0.0 };
        shape.extend((0..names).map(|n| {
            let relative = match cost(n) {
                Some(c) if mean > 0.0 => c / mean,
                Some(_) => 1.0,
                None => 0.0,
            };
            relative / names as f64
        }));
    }
    shape
}

/// How [`cost_aware`] looks back.
#[derive(Clone, Copy, Debug)]
pub struct Walk {
    /// The first day the target means anything; nothing is held before `first + test`.
    pub first: usize,
    pub train: usize,
    pub test: usize,
    /// Days between the signal and the trade.
    pub delay: usize,
}

/// Trades towards `target` only as far as it has paid to: `tickwork.research.cost_aware`.
///
/// Each width of band in [`BANDS`] is run over all days. Every `walk.test` days the one that made the
/// most after costs on the `walk.train` days before is taken, and if none made anything the book is
/// closed and stays out. A day counts only once its return is known. The widths taken are returned
/// with the book, `None` for staying out.
pub fn cost_aware(
    target: &[f64],
    forward: &[f64],
    adv: &[f64],
    sigma: &[f64],
    names: usize,
    costs: &Costs,
    walk: Walk,
) -> (Book, Vec<Option<f64>>) {
    let shape = band_shape(adv, sigma, names, costs);
    let nets: Vec<Vec<f64>> = BANDS
        .iter()
        .map(|k| {
            let band: Vec<f64> = shape.iter().map(|s| k * s).collect();
            trade(target, forward, adv, sigma, names, costs, Some(&band)).net()
        })
        .collect();
    let days = target.len() / names.max(1);
    let (mut aim, mut band) = (vec![0.0; target.len()], vec![0.0; target.len()]);
    let mut chosen = Vec::new();
    for start in (walk.first + walk.test..days).step_by(walk.test.max(1)) {
        // The last day fitted on is delay + 1 days before the first day traded.
        let from = walk.first.max(start.saturating_sub(walk.train));
        let to = start.saturating_sub(walk.delay).max(from);
        let (mut best, mut most) = (0, 0.0);
        for (k, net) in nets.iter().enumerate() {
            let total: f64 = net[from..to].iter().sum();
            if total > most {
                (best, most) = (k, total);
            }
        }
        let width = (most > 0.0).then_some(BANDS[best]);
        chosen.push(width);
        if let Some(width) = width {
            let cells = start * names..(start + walk.test).min(days) * names;
            aim[cells.clone()].copy_from_slice(&target[cells.clone()]);
            for c in cells {
                band[c] = width * shape[c];
            }
        }
    }
    (execute(&aim, forward, adv, sigma, names, costs, Some(&band)), chosen)
}
