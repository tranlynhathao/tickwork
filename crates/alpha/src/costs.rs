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
pub fn execute(
    target: &[f64],
    forward: &[f64],
    adv: &[f64],
    sigma: &[f64],
    names: usize,
    costs: &Costs,
) -> Book {
    let mut book = Book::default();
    let mut held = vec![0.0; names];
    let rows = target.chunks_exact(names).zip(forward.chunks_exact(names));
    for ((target, forward), (adv, sigma)) in rows.zip(adv.chunks_exact(names).zip(sigma.chunks_exact(names)))
    {
        let (mut ideal, mut gross, mut traded, mut impact, mut short, mut size) =
            (0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
        for n in 0..names {
            let known = adv[n].is_finite() && sigma[n].is_finite() && adv[n] > 0.0;
            let most = match (known, costs.max_share) {
                (false, _) => 0.0,
                (true, None) => f64::INFINITY,
                (true, Some(share)) => share * adv[n] / costs.capital,
            };
            let trade = (target[n] - held[n]).clamp(-most, most);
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
        if forward.iter().any(|v| !v.is_nan()) {
            book.ideal.push(ideal);
            book.gross.push(gross);
            book.spread.push(traded * costs.half_spread_bps * 1e-4);
            book.impact.push(costs.impact * impact);
            book.borrow.push(short * costs.borrow_percent / 100.0 / YEAR);
            book.traded.push(traded);
            book.size.push(size);
        }
    }
    book
}
