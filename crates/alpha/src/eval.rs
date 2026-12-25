//! Columns in memory are one instrument's history, so that rolling operations read straight
//! through memory. The rolling loops run over the lag on the outside and over days on the inside,
//! which the compiler turns into vector instructions; every window is summed afresh, oldest day
//! first, so no error builds up along the series.

use crate::plan::{EXTRA, Error, FIELDS, Node, Op, Plan};
use rayon::prelude::*;
use std::sync::Arc;

/// The inputs, each `days * names` values with a day per row: the six that every panel has, and
/// those of [`EXTRA`] that this one has.
pub struct Inputs<'a> {
    pub days: usize,
    pub names: usize,
    pub fields: [&'a [f64]; 6],
    pub extra: [Option<&'a [f64]>; 4],
}

#[derive(Clone)]
enum Value {
    Number(f64),
    Series(Arc<Vec<f64>>),
}

/// Turns rows of `width` into columns, or back with `width` the other length.
fn transpose(data: &[f64], width: usize) -> Vec<f64> {
    let rows = data.len() / width;
    let mut out = vec![0.0; data.len()];
    out.par_chunks_mut(rows).enumerate().for_each(|(c, column)| {
        column.iter_mut().enumerate().for_each(|(r, v)| *v = data[r * width + c]);
    });
    out
}

fn finite(v: f64) -> f64 {
    if v.is_finite() { v } else { f64::NAN }
}

fn map1(a: &Value, days: usize, f: impl Fn(f64) -> f64 + Sync) -> Value {
    match a {
        Value::Number(a) => Value::Number(finite(f(*a))),
        Value::Series(a) => {
            let mut out = vec![0.0; a.len()];
            out.par_chunks_mut(days).zip(a.par_chunks(days)).for_each(|(out, a)| {
                out.iter_mut().zip(a).for_each(|(o, &a)| *o = finite(f(a)));
            });
            Value::Series(Arc::new(out))
        }
    }
}

fn map2(a: &Value, b: &Value, days: usize, f: impl Fn(f64, f64) -> f64 + Sync) -> Value {
    match (a, b) {
        (&Value::Number(a), _) => map1(b, days, |b| f(a, b)),
        (_, &Value::Number(b)) => map1(a, days, |a| f(a, b)),
        (Value::Series(a), Value::Series(b)) => {
            let mut out = vec![0.0; a.len()];
            let pairs = a.par_chunks(days).zip(b.par_chunks(days));
            out.par_chunks_mut(days).zip(pairs).for_each(|(out, (a, b))| {
                out.iter_mut().zip(a.iter().zip(b)).for_each(|(o, (&a, &b))| *o = finite(f(a, b)));
            });
            Value::Series(Arc::new(out))
        }
    }
}

/// Missing if either side is, else `f`.
fn both(f: impl Fn(f64, f64) -> bool + Sync) -> impl Fn(f64, f64) -> f64 + Sync {
    move |a, b| if a.is_nan() || b.is_nan() { f64::NAN } else { f64::from(u8::from(f(a, b))) }
}

/// The smaller value, missing if either is.
fn lower(a: f64, b: f64) -> f64 {
    if b < a || b.is_nan() { b } else { a }
}
fn higher(a: f64, b: f64) -> f64 {
    if b > a || b.is_nan() { b } else { a }
}

/// Folds `f` over the lags of every window: `acc[i]` sees `x[i]`, `x[i+1]`, …, oldest first.
fn fold(acc: &mut [f64], x: &[f64], from: usize, d: usize, f: impl Fn(f64, f64, usize) -> f64) {
    for k in from..d {
        for (a, &v) in acc.iter_mut().zip(&x[k..]) {
            *a = f(*a, v, k);
        }
    }
}

/// One column of a rolling operation; `out` holds the days that have a whole window.
fn roll(op: Op, d: usize, x: &[f64], out: &mut [f64]) {
    let n = out.len();
    let first = &x[..n];
    match op {
        Op::Sum | Op::Mean => {
            out.copy_from_slice(first);
            fold(out, x, 1, d, |a, v, _| a + v);
            if op == Op::Mean {
                out.iter_mut().for_each(|a| *a /= d as f64);
            }
        }
        Op::Product => {
            out.copy_from_slice(first);
            fold(out, x, 1, d, |a, v, _| a * v);
        }
        Op::TsMin | Op::TsMax => {
            out.copy_from_slice(first);
            let pick = if op == Op::TsMin { lower } else { higher };
            fold(out, x, 1, d, |a, v, _| pick(a, v));
        }
        Op::Decay => {
            out.copy_from_slice(first);
            fold(out, x, 1, d, |a, v, k| a + v * (k + 1) as f64);
            let weights = (d * (d + 1) / 2) as f64;
            out.iter_mut().for_each(|a| *a /= weights);
        }
        Op::Std => {
            let mut mean = vec![0.0; n];
            roll(Op::Mean, d, x, &mut mean);
            let (mut low, mut high) = (mean.clone(), mean.clone());
            roll(Op::TsMin, d, x, &mut low);
            roll(Op::TsMax, d, x, &mut high);
            out.fill(0.0);
            for k in 0..d {
                for ((a, &v), &m) in out.iter_mut().zip(&x[k..]).zip(&mean) {
                    *a += (v - m) * (v - m);
                }
            }
            for ((a, &low), &high) in out.iter_mut().zip(&low).zip(&high) {
                // A constant window has no spread, whatever rounding says about its mean.
                *a = if d < 2 {
                    f64::NAN
                } else if low == high {
                    0.0
                } else {
                    (*a / (d - 1) as f64).sqrt()
                };
            }
        }
        Op::ArgMin | Op::ArgMax => {
            let mut best = first.to_vec();
            let mut missing: Vec<bool> = first.iter().map(|v| v.is_nan()).collect();
            out.fill(1.0);
            for k in 1..d {
                for i in 0..n {
                    let v = x[i + k];
                    let better = if op == Op::ArgMin { v < best[i] } else { v > best[i] };
                    best[i] = if better { v } else { best[i] };
                    out[i] = if better { (k + 1) as f64 } else { out[i] };
                    missing[i] |= v.is_nan();
                }
            }
            out.iter_mut().zip(missing).filter(|(_, m)| *m).for_each(|(a, _)| *a = f64::NAN);
        }
        Op::TsRank => {
            let last = &x[d - 1..];
            let (mut less, mut equal) = (vec![0.0; n], vec![0.0; n]);
            let mut missing = vec![false; n];
            for k in 0..d {
                for i in 0..n {
                    let v = x[i + k];
                    less[i] += f64::from(u8::from(v < last[i]));
                    equal[i] += f64::from(u8::from(v == last[i]));
                    missing[i] |= v.is_nan();
                }
            }
            for (i, a) in out.iter_mut().enumerate() {
                let rank = (less[i] + (equal[i] + 1.0) / 2.0) / d as f64;
                *a = if missing[i] { f64::NAN } else { rank };
            }
        }
        _ => unreachable!("not a rolling operation of one series"),
    }
}

/// Sample covariance or correlation of one column.
fn roll_pair(op: Op, d: usize, x: &[f64], y: &[f64], out: &mut [f64]) {
    let n = out.len();
    let mut stats = [x, y].map(|s| {
        let mut mean = vec![0.0; n];
        roll(Op::Mean, d, s, &mut mean);
        let (mut low, mut high) = (mean.clone(), mean.clone());
        roll(Op::TsMin, d, s, &mut low);
        roll(Op::TsMax, d, s, &mut high);
        (mean, low, high, vec![0.0; n])
    });
    let [sx, sy] = &mut stats;
    out.fill(0.0);
    for k in 0..d {
        for i in 0..n {
            let (dx, dy) = (x[i + k] - sx.0[i], y[i + k] - sy.0[i]);
            out[i] += dx * dy;
            sx.3[i] += dx * dx;
            sy.3[i] += dy * dy;
        }
    }
    for (i, a) in out.iter_mut().enumerate() {
        *a = if d < 2 {
            f64::NAN
        } else if op == Op::Cov {
            *a / (d - 1) as f64
        } else if sx.1[i] == sx.2[i] || sy.1[i] == sy.2[i] {
            f64::NAN
        } else {
            (*a / (sx.3[i] * sy.3[i]).sqrt()).clamp(-1.0, 1.0)
        };
    }
}

/// Runs a day at a time over all instruments. `f` gets the day, the values that are present, with
/// their instrument, and writes its results.
fn across(x: &[f64], days: usize, f: impl Fn(usize, &mut Vec<(f64, usize)>, &mut [f64]) + Sync) -> Vec<f64> {
    let names = x.len() / days;
    let mut rows = vec![f64::NAN; x.len()];
    rows.par_chunks_mut(names).enumerate().for_each_init(Vec::new, |present, (t, row)| {
        present.clear();
        present.extend((0..names).map(|n| (x[n * days + t], n)).filter(|(v, _)| !v.is_nan()));
        f(t, present, row);
    });
    transpose(&rows, names)
}

fn series(v: &Value, len: usize) -> Arc<Vec<f64>> {
    match v {
        Value::Number(n) => Arc::new(vec![*n; len]),
        Value::Series(s) => s.clone(),
    }
}

fn apply(node: &Node, args: &[Value], days: usize, len: usize) -> Value {
    let d = node.window;
    let a = || &args[0];
    let one = |f: fn(f64) -> f64| map1(a(), days, f);
    let two = |f: fn(f64, f64) -> f64| map2(a(), &args[1], days, f);
    let done = |v: Vec<f64>| Value::Series(Arc::new(v));
    // A rolling operation over one or two columns, with non-finite results made missing.
    let rolled = |f: &(dyn Fn(usize, &mut [f64]) + Sync)| {
        let mut out = vec![f64::NAN; len];
        if d <= days {
            out.par_chunks_mut(days).enumerate().for_each(|(c, column)| {
                f(c * days, &mut column[d - 1..]);
                column.iter_mut().for_each(|v| *v = finite(*v));
            });
        }
        done(out)
    };
    match node.op {
        Op::Const(bits) => Value::Number(f64::from_bits(bits)),
        Op::Input(_) => unreachable!("inputs are filled in before"),
        Op::Neg => one(|a| -a),
        Op::Not => one(|a| if a.is_nan() { a } else { f64::from(u8::from(a == 0.0)) }),
        Op::Abs => one(f64::abs),
        Op::Log => one(libm::log),
        Op::Sign => one(sign),
        Op::Add => two(|a, b| a + b),
        Op::Sub => two(|a, b| a - b),
        Op::Mul => two(|a, b| a * b),
        Op::Div => two(|a, b| a / b),
        // IEEE says 1 for `NaN^0` and `1^NaN`; here a missing input stays missing.
        Op::Pow => two(|a, b| if a.is_nan() || b.is_nan() { f64::NAN } else { libm::pow(a, b) }),
        Op::SignedPower => {
            two(|a, b| if a.is_nan() || b.is_nan() { f64::NAN } else { sign(a) * libm::pow(a.abs(), b) })
        }
        Op::Min => two(lower),
        Op::Max => two(higher),
        Op::Lt => map2(a(), &args[1], days, both(|a, b| a < b)),
        Op::Gt => map2(a(), &args[1], days, both(|a, b| a > b)),
        Op::Le => map2(a(), &args[1], days, both(|a, b| a <= b)),
        Op::Ge => map2(a(), &args[1], days, both(|a, b| a >= b)),
        Op::Eq => map2(a(), &args[1], days, both(|a, b| a == b)),
        Op::Ne => map2(a(), &args[1], days, both(|a, b| a != b)),
        Op::And => map2(a(), &args[1], days, both(|a, b| a != 0.0 && b != 0.0)),
        Op::Or => map2(a(), &args[1], days, both(|a, b| a != 0.0 || b != 0.0)),
        Op::If => {
            let (c, x, y) = (series(&args[0], len), series(&args[1], len), series(&args[2], len));
            done(
                (0..len)
                    .into_par_iter()
                    .with_min_len(4096)
                    .map(|i| {
                        if c[i].is_nan() {
                            c[i]
                        } else if c[i] != 0.0 {
                            x[i]
                        } else {
                            y[i]
                        }
                    })
                    .collect(),
            )
        }
        Op::Rank => done(across(&series(a(), len), days, |_, present, row| {
            present.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
            let count = present.len() as f64;
            let mut from = 0;
            for group in present.chunk_by(|a, b| a.0 == b.0) {
                // Positions from + 1 to from + len share their average.
                let rank = (2 * from + group.len() + 1) as f64 / 2.0;
                group.iter().for_each(|&(_, n)| row[n] = rank / count);
                from += group.len();
            }
        })),
        Op::Scale => {
            let size = match args[1] {
                Value::Number(v) => v,
                Value::Series(_) => f64::NAN,
            };
            done(across(&series(a(), len), days, |_, present, row| {
                let total: f64 = present.iter().fold(0.0, |s, v| s + v.0.abs());
                present.iter().for_each(|&(v, n)| row[n] = finite(v * size / total));
            }))
        }
        Op::Neutralize => {
            let class = series(&args[1], len);
            done(across(&series(a(), len), days, |t, present, row| {
                let of = |n: usize| class[n * days + t];
                present.retain(|&(_, n)| !of(n).is_nan());
                // A stable sort, so that each class is summed in instrument order.
                present.sort_by(|a, b| of(a.1).total_cmp(&of(b.1)));
                for members in present.chunk_by(|a, b| of(a.1) == of(b.1)) {
                    let mean = members.iter().fold(0.0, |s, v| s + v.0) / members.len() as f64;
                    members.iter().for_each(|&(v, n)| row[n] = finite(v - mean));
                }
            }))
        }
        Op::Delay | Op::Delta => {
            let x = series(a(), len);
            let mut out = vec![f64::NAN; len];
            out.par_chunks_mut(days).zip(x.par_chunks(days)).for_each(|(out, x)| {
                for t in d..days {
                    out[t] = if node.op == Op::Delay { x[t - d] } else { finite(x[t] - x[t - d]) };
                }
            });
            done(out)
        }
        Op::Corr | Op::Cov => {
            let (x, y) = (series(&args[0], len), series(&args[1], len));
            rolled(&|at, out| roll_pair(node.op, d, &x[at..at + days], &y[at..at + days], out))
        }
        op => {
            let x = series(a(), len);
            rolled(&|at, out| roll(op, d, &x[at..at + days], out))
        }
    }
}

fn sign(a: f64) -> f64 {
    if a > 0.0 {
        1.0
    } else if a < 0.0 {
        -1.0
    } else {
        a * 0.0
    }
}

/// One `days * names` result per formula, with a day per row.
pub fn evaluate(plan: &Plan, inputs: &Inputs<'_>) -> Result<Vec<Vec<f64>>, Error> {
    let (days, names) = (inputs.days, inputs.names);
    let len = days.checked_mul(names).filter(|&n| n > 0).ok_or_else(|| Error("an empty panel".into()))?;
    let given = inputs.fields.iter().map(|&f| Some(f)).chain(inputs.extra);
    let all: Vec<(&str, Option<&[f64]>)> = FIELDS.into_iter().chain(EXTRA).zip(given).collect();
    if let Some((name, _)) = all.iter().find(|(_, f)| f.is_some_and(|f| f.len() != len)) {
        return Err(Error(format!("{name} does not have {days} x {names} values")));
    }
    // A node's value is dropped after its last reader.
    let mut readers = vec![0usize; plan.nodes.len()];
    plan.nodes.iter().flat_map(Node::args).chain(&plan.outputs).for_each(|&a| readers[a] += 1);
    let mut values: Vec<Option<Value>> = vec![None; plan.nodes.len()];
    for (i, node) in plan.nodes.iter().enumerate() {
        let value = match node.op {
            Op::Input(f) => {
                let (name, field) = all[usize::from(f)];
                let field =
                    field.ok_or_else(|| Error(format!("{name} is used, but this data does not have it")))?;
                let clean: Vec<f64> = field.iter().map(|&v| finite(v)).collect();
                Value::Series(Arc::new(transpose(&clean, names)))
            }
            _ => {
                let args: Vec<Value> =
                    node.args().iter().map(|&a| values[a].clone().expect("arguments come first")).collect();
                apply(node, &args, days, len)
            }
        };
        values[i] = Some(value);
        for &a in node.args() {
            readers[a] -= 1;
            if readers[a] == 0 {
                values[a] = None;
            }
        }
    }
    let output =
        |&node: &usize| transpose(&series(values[node].as_ref().expect("outputs are kept"), len), days);
    Ok(plan.outputs.iter().map(output).collect())
}
