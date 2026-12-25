//! What a signal was worth on a panel: the same definitions as `tickwork.research` in Python.
//!
//! Signals and prices are `days * names` values with a day per row. A signal of day `t` is traded at
//! the close of day `t + delay`.

/// The return from the close of `t + delay` over `horizon` days.
pub fn forward_returns(close: &[f64], names: usize, delay: usize, horizon: usize) -> Vec<f64> {
    let mut out = vec![f64::NAN; close.len()];
    let (skip, span) = (delay * names, horizon * names);
    for i in 0..close.len().saturating_sub(skip + span) {
        out[i] = close[i + skip + span] / close[i + skip] - 1.0;
    }
    out
}

/// Ranks from 1 of the values that are present, ties averaged.
fn ranks(row: &[f64], out: &mut [f64]) {
    let mut present: Vec<(f64, usize)> =
        row.iter().enumerate().filter(|(_, v)| !v.is_nan()).map(|(i, &v)| (v, i)).collect();
    present.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
    out.fill(f64::NAN);
    let mut from = 0;
    for group in present.chunk_by(|a, b| a.0 == b.0) {
        let rank = (2 * from + group.len() + 1) as f64 / 2.0;
        group.iter().for_each(|&(_, i)| out[i] = rank);
        from += group.len();
    }
}

fn mean(values: &[f64]) -> f64 {
    values.iter().sum::<f64>() / values.len() as f64
}

/// The standard deviation with `n - ddof` below the line.
fn deviation(values: &[f64], ddof: usize) -> f64 {
    if values.len() <= ddof {
        return f64::NAN;
    }
    let m = mean(values);
    (values.iter().map(|v| (v - m) * (v - m)).sum::<f64>() / (values.len() - ddof) as f64).sqrt()
}

/// Per day with at least three pairs, the Spearman correlation between signal and forward return.
pub fn rank_ic(signal: &[f64], forward: &[f64], names: usize) -> Vec<f64> {
    let (mut a, mut b) = (vec![0.0; names], vec![0.0; names]);
    let (mut x, mut y) = (vec![0.0; names], vec![0.0; names]);
    let mut out = Vec::new();
    for (s, f) in signal.chunks_exact(names).zip(forward.chunks_exact(names)) {
        let mut pairs = 0;
        for i in 0..names {
            let both = !s[i].is_nan() && !f[i].is_nan();
            pairs += usize::from(both);
            x[i] = if both { s[i] } else { f64::NAN };
            y[i] = if both { f[i] } else { f64::NAN };
        }
        if pairs < 3 {
            continue;
        }
        ranks(&x, &mut a);
        ranks(&y, &mut b);
        // Both sides hold the ranks 1 to `pairs`, so their mean is known.
        let middle = (pairs + 1) as f64 / 2.0;
        let (mut ab, mut aa, mut bb) = (0.0, 0.0, 0.0);
        for i in (0..names).filter(|&i| !a[i].is_nan()) {
            let (p, q) = (a[i] - middle, b[i] - middle);
            ab += p * q;
            aa += p * p;
            bb += q * q;
        }
        let ic = ab / (aa * bb).sqrt();
        if ic.is_finite() {
            out.push(ic);
        }
    }
    out
}

/// Long what ranks high and short what ranks low, no net position, one unit in all.
pub fn weights(signal: &[f64], names: usize) -> Vec<f64> {
    let mut out = vec![0.0; signal.len()];
    let mut ranked = vec![0.0; names];
    for (s, w) in signal.chunks_exact(names).zip(out.chunks_exact_mut(names)) {
        ranks(s, &mut ranked);
        let count = ranked.iter().filter(|v| !v.is_nan()).count();
        let middle = (count + 1) as f64 / 2.0;
        let gross: f64 = ranked.iter().filter(|v| !v.is_nan()).map(|v| (v - middle).abs()).sum();
        if gross > 0.0 {
            for (w, &r) in w.iter_mut().zip(&ranked) {
                *w = if r.is_nan() { 0.0 } else { (r - middle) / gross };
            }
        }
    }
    out
}

#[derive(Clone, Debug)]
pub struct Report {
    /// The mean daily information coefficient and its t statistic.
    pub ic: f64,
    pub ic_t: f64,
    /// Sharpe ratio of one day, not annualised.
    pub sharpe_day: f64,
    /// Half the daily sum of weight changes.
    pub turnover: f64,
    /// The information coefficient over 1, 2, 5 and 10 days.
    pub decay: [f64; 4],
    /// The portfolio's return on each day it holds something.
    pub returns: Vec<f64>,
}

pub fn report(signal: &[f64], close: &[f64], names: usize, delay: usize) -> Report {
    let w = weights(signal, names);
    let forward = forward_returns(close, names, delay, 1);
    let active: Vec<bool> = w.chunks_exact(names).map(|r| r.iter().any(|&v| v != 0.0)).collect();
    let returns: Vec<f64> = w
        .chunks_exact(names)
        .zip(forward.chunks_exact(names))
        .zip(&active)
        .filter(|((_, f), held)| **held && f.iter().any(|v| !v.is_nan()))
        .map(|((w, f), _)| w.iter().zip(f).filter(|(_, f)| !f.is_nan()).map(|(w, f)| w * f).sum())
        .collect();
    let traded: Vec<f64> = (1..active.len())
        .filter(|&t| active[t] && active[t - 1])
        .map(|t| {
            let (now, before) = (&w[t * names..(t + 1) * names], &w[(t - 1) * names..t * names]);
            now.iter().zip(before).map(|(a, b)| (a - b).abs()).sum::<f64>() / 2.0
        })
        .collect();
    let ic = rank_ic(signal, &forward, names);
    let decay =
        [1, 2, 5, 10].map(|h| mean(&rank_ic(signal, &forward_returns(close, names, delay, h), names)));
    let spread = deviation(&returns, 1);
    Report {
        ic: mean(&ic),
        ic_t: if ic.len() > 1 && deviation(&ic, 0) > 0.0 {
            mean(&ic) / deviation(&ic, 1) * (ic.len() as f64).sqrt()
        } else {
            f64::NAN
        },
        sharpe_day: if spread > 0.0 { mean(&returns) / spread } else { f64::NAN },
        turnover: mean(&traded),
        decay,
        returns,
    }
}

/// The inverse of the standard normal distribution function (Wichura, algorithm AS241).
#[allow(clippy::excessive_precision)]
fn normal_quantile(p: f64) -> f64 {
    fn ratio(r: f64, top: &[f64; 8], bottom: &[f64; 8]) -> f64 {
        let poly = |c: &[f64; 8]| c.iter().rev().fold(0.0, |acc, &k| acc * r + k);
        poly(top) / poly(bottom)
    }
    let q = p - 0.5;
    if q.abs() <= 0.425 {
        let top = [
            3.3871328727963666080e0,
            1.3314166789178437745e2,
            1.9715909503065514427e3,
            1.3731693765509461125e4,
            4.5921953931549871457e4,
            6.7265770927008700853e4,
            3.3430575583588128105e4,
            2.5090809287301226727e3,
        ];
        let bottom = [
            1.0,
            4.2313330701600911252e1,
            6.8718700749205790830e2,
            5.3941960214247511077e3,
            2.1213794301586595867e4,
            3.9307895800092710610e4,
            2.8729085735721942674e4,
            5.2264952788528545610e3,
        ];
        return q * ratio(0.180625 - q * q, &top, &bottom);
    }
    let r = libm::sqrt(-libm::log(if q < 0.0 { p } else { 1.0 - p }));
    let x = if r <= 5.0 {
        let top = [
            1.42343711074968357734e0,
            4.63033784615654529590e0,
            5.76949722146069140550e0,
            3.64784832476320460504e0,
            1.27045825245236838258e0,
            2.41780725177450611770e-1,
            2.27238449892691845833e-2,
            7.74545014278341407640e-4,
        ];
        let bottom = [
            1.0,
            2.05319162663775882187e0,
            1.67638483018380384940e0,
            6.89767334985100004550e-1,
            1.48103976427480074590e-1,
            1.51986665636164571966e-2,
            5.47593808499534494600e-4,
            1.05075007164441684324e-9,
        ];
        ratio(r - 1.6, &top, &bottom)
    } else {
        let top = [
            6.65790464350110377720e0,
            5.46378491116411436990e0,
            1.78482653991729133580e0,
            2.96560571828504891230e-1,
            2.65321895265761230930e-2,
            1.24266094738807843860e-3,
            2.71155556874348757815e-5,
            2.01033439929228813265e-7,
        ];
        let bottom = [
            1.0,
            5.99832206555887937690e-1,
            1.36929880922735805310e-1,
            1.48753612908506148525e-2,
            7.86869131145613259100e-4,
            1.84631831751005468180e-5,
            1.42151175831644588870e-7,
            2.04426310338993978564e-15,
        ];
        ratio(r - 5.0, &top, &bottom)
    };
    if q < 0.0 { -x } else { x }
}

/// The best Sharpe ratio that luck alone would give among this many tries (Bailey and López de
/// Prado, 2014).
// The constant of the paper's formula, written out: the toolchains in use do not all name it.
#[allow(clippy::approx_constant)]
pub fn expected_maximum(sharpes: &[f64]) -> f64 {
    let n = sharpes.len() as f64;
    if sharpes.len() < 2 {
        return 0.0;
    }
    let gamma = 0.577_215_664_901_532_9;
    let at = |p| normal_quantile(p);
    deviation(sharpes, 1)
        * ((1.0 - gamma) * at(1.0 - 1.0 / n) + gamma * at(1.0 - 1.0 / (n * std::f64::consts::E)))
}

/// The probability that the true Sharpe ratio is above zero, after allowing for the number of
/// tries, the skew and the fat tails.
pub fn deflated_sharpe(returns: &[f64], sharpes: &[f64]) -> f64 {
    if returns.len() < 3 {
        return f64::NAN;
    }
    let m = mean(returns);
    let moment = |k| returns.iter().map(|r| (r - m).powi(k)).sum::<f64>() / returns.len() as f64;
    let variance = moment(2);
    if variance == 0.0 {
        return f64::NAN;
    }
    let sharpe = m / deviation(returns, 1);
    let skew = moment(3) / libm::pow(variance, 1.5);
    let kurtosis = moment(4) / (variance * variance);
    let spread = (1.0 - skew * sharpe + (kurtosis - 1.0) / 4.0 * sharpe * sharpe).max(1e-12).sqrt();
    let z = (sharpe - expected_maximum(sharpes)) * ((returns.len() - 1) as f64).sqrt() / spread;
    0.5 * libm::erfc(-z / std::f64::consts::SQRT_2)
}
