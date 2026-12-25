//! Python bindings. Arrays go in and come out with a day per row.

use numpy::{PyArray1, PyArray2, PyArrayMethods, PyReadonlyArray2, PyUntypedArrayMethods};
use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use pyo3::types::{PyBytes, PyDict};
use tickwork_core::backtest::{Config, Imbalance, Maker, Sim};
use tickwork_core::book::Book;
use tickwork_core::itch::{self, Body, Side};
use tickwork_core::synth;

fn wrong(e: impl std::fmt::Display) -> PyErr {
    PyValueError::new_err(e.to_string())
}

/// Formulas compiled into one graph.
#[pyclass(frozen)]
struct Plan(tickwork_alpha::Plan);

#[pymethods]
impl Plan {
    #[new]
    fn new(formulas: Vec<String>) -> PyResult<Self> {
        tickwork_alpha::Plan::compile(&formulas).map(Plan).map_err(wrong)
    }

    /// Distinct operations to compute.
    #[getter]
    fn nodes(&self) -> usize {
        self.0.nodes.len()
    }

    /// Operations as the formulas write them.
    #[getter]
    fn written(&self) -> usize {
        self.0.written
    }

    /// `fields` are open, high, low, close, volume and vwap; `extra`, market value and the codes
    /// of sector, industry and subindustry, each there or `None`. Every array is `(days, names)`.
    #[pyo3(signature = (fields, extra=None))]
    fn evaluate<'py>(
        &self,
        py: Python<'py>,
        fields: [PyReadonlyArray2<'py, f64>; 6],
        extra: Option<[Option<PyReadonlyArray2<'py, f64>>; 4]>,
    ) -> PyResult<Vec<Bound<'py, PyArray2<f64>>>> {
        let shape = fields[0].shape().to_vec();
        if fields.iter().any(|f| f.shape() != shape) {
            return Err(wrong("the six fields differ in shape"));
        }
        let (days, names) = (shape[0], shape[1]);
        let mut slices: [&[f64]; 6] = [&[]; 6];
        for (slot, field) in slices.iter_mut().zip(&fields) {
            *slot = field.as_slice().map_err(|_| wrong("fields must be contiguous, row by row"))?;
        }
        let extra = extra.unwrap_or_default();
        if extra.iter().flatten().any(|f| f.shape() != shape) {
            return Err(wrong("an extra field differs in shape from the others"));
        }
        let mut others: [Option<&[f64]>; 4] = [None; 4];
        for (slot, field) in others.iter_mut().zip(&extra) {
            if let Some(field) = field {
                *slot = Some(field.as_slice().map_err(|_| wrong("fields must be contiguous, row by row"))?);
            }
        }
        let inputs = tickwork_alpha::Inputs { days, names, fields: slices, extra: others };
        let results = py.detach(|| tickwork_alpha::evaluate(&self.0, &inputs)).map_err(wrong)?;
        results.into_iter().map(|r| PyArray1::from_vec(py, r).reshape([days, names])).collect()
    }
}

/// A generated trading day as ITCH 5.0 bytes.
#[pyfunction]
#[pyo3(signature = (seed=1, instruments=8, messages=100_000, gap_ns=200_000))]
fn generate(py: Python<'_>, seed: u64, instruments: u16, messages: usize, gap_ns: u64) -> Bound<'_, PyBytes> {
    let day = synth::Day { seed, instruments, messages, gap_ns };
    PyBytes::new(py, &py.detach(|| synth::generate(day)))
}

/// Symbol to stock locate, from the directory messages.
#[pyfunction]
fn symbols(data: &[u8]) -> Vec<(String, u16)> {
    itch::messages(data)
        .filter_map(Result::ok)
        .filter_map(|m| match m.body {
            Body::Directory { stock, .. } => {
                Some((String::from_utf8_lossy(stock).trim_end().to_string(), m.header.locate))
            }
            _ => None,
        })
        .collect()
}

/// `(time, bids, asks, resting, position, cash, fills)`: prices with shares, then side, price,
/// shares and shares ahead of each order of the strategy.
type Frame = (u64, Vec<(u32, u64)>, Vec<(u32, u64)>, Vec<(i8, u32, u32, u64)>, i64, i64, usize);

fn top(book: &Book, locate: u16, side: Side, depth: usize) -> Vec<(u32, u64)> {
    book.levels(locate, side).take(depth).map(|l| (l.price, l.shares)).collect()
}

fn sign(side: Side) -> i8 {
    if side == Side::Buy { 1 } else { -1 }
}

/// Replays one instrument against a built-in strategy. With `every > 0` the state of the book and
/// of the strategy's orders is kept every that many messages of the instrument.
#[pyfunction]
#[pyo3(signature = (data, locate=1, strategy="maker", seed=1, feed_ns=20_000, order_ns=30_000,
    jitter_ns=10_000, size=100, limit=500, back=0, ratio=3, every=0, frames=0))]
#[allow(clippy::too_many_arguments)]
fn backtest<'py>(
    py: Python<'py>,
    data: &[u8],
    locate: u16,
    strategy: &str,
    seed: u64,
    feed_ns: u64,
    order_ns: u64,
    jitter_ns: u64,
    size: u32,
    limit: i64,
    back: u32,
    ratio: u64,
    every: usize,
    frames: usize,
) -> PyResult<Bound<'py, PyDict>> {
    let config = Config { locate, seed, feed_ns, order_ns, jitter_ns, ..Config::default() };
    let messages = itch::messages(data).filter_map(Result::ok);
    let mut sim = Sim::new(config);
    let (mut kept, mut count): (Vec<Frame>, usize) = (Vec::new(), 0);
    let watch = |time: u64, sim: &Sim| {
        count += 1;
        if every > 0 && count % every == 0 && kept.len() < frames {
            let resting =
                sim.resting.iter().map(|r| (sign(r.side), r.price, r.shares, r.shares_ahead())).collect();
            let account = sim.report.account;
            kept.push((
                time,
                top(&sim.book, locate, Side::Buy, 8),
                top(&sim.book, locate, Side::Sell, 8),
                resting,
                account.position,
                account.cash,
                sim.report.fills.len(),
            ));
        }
    };
    match strategy {
        "maker" => sim.run(messages, &mut Maker::new(size, limit, back), watch),
        "imbalance" => sim.run(messages, &mut Imbalance::new(size, limit, ratio), watch),
        other => return Err(wrong(format!("unknown strategy {other:?}: maker or imbalance"))),
    }
    let report = &sim.report;
    let out = PyDict::new(py);
    let fills: Vec<(u64, u64, i8, u32, u32, bool)> =
        report.fills.iter().map(|f| (f.time, f.order, sign(f.side), f.price, f.shares, f.passive)).collect();
    out.set_item("fills", fills)?;
    out.set_item("orders", report.orders.len())?;
    out.set_item("cash", report.account.cash)?;
    out.set_item("position", report.account.position)?;
    out.set_item("fees", report.account.fees)?;
    out.set_item("shares_traded", report.account.shares_traded)?;
    out.set_item("value", report.value())?;
    out.set_item("digest", format!("{:016x}", report.digest()))?;
    out.set_item("frames", kept)?;
    Ok(out)
}

#[pymodule]
fn _core(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_class::<Plan>()?;
    m.add_function(wrap_pyfunction!(generate, m)?)?;
    m.add_function(wrap_pyfunction!(symbols, m)?)?;
    m.add_function(wrap_pyfunction!(backtest, m)?)
}
