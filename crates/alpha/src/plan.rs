//! Types, and one graph for all formulas with every distinct subexpression once.

use crate::parse::{Expr, parse};
use std::collections::HashMap;
use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error(pub String);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

/// The names a formula may use, besides `returns` and `adv{d}`.
pub const FIELDS: [&str; 6] = ["open", "high", "low", "close", "volume", "vwap"];
/// Inputs a panel may or may not have: market value, and the class of each instrument at three
/// levels, as numbers that are equal inside a class. `sector`, `industry` and `subindustry` are
/// short for the last three.
pub const EXTRA: [&str; 4] = ["cap", "indclass.sector", "indclass.industry", "indclass.subindustry"];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Op {
    /// The bits of a constant.
    Const(u64),
    Input(u8),
    Neg,
    Not,
    Abs,
    Log,
    Sign,
    Add,
    Sub,
    Mul,
    Div,
    Pow,
    SignedPower,
    Min,
    Max,
    Lt,
    Gt,
    Le,
    Ge,
    Eq,
    Ne,
    And,
    Or,
    If,
    Rank,
    Scale,
    Delay,
    Delta,
    Sum,
    Mean,
    Std,
    TsMin,
    TsMax,
    ArgMin,
    ArgMax,
    TsRank,
    Product,
    Decay,
    Corr,
    Cov,
    Neutralize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Node {
    pub op: Op,
    args: [usize; 3],
    n_args: u8,
    /// Days, for the rolling operations.
    pub window: usize,
}

impl Node {
    pub fn args(&self) -> &[usize] {
        &self.args[..usize::from(self.n_args)]
    }
}

/// What a value is: one number, a value per day and instrument, a truth value of those, or a
/// classification, which only `indneutralize` takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Type {
    Number,
    Series,
    Condition,
    Group,
}

#[derive(Clone, Debug, Default)]
pub struct Plan {
    /// Each node comes after its arguments.
    pub nodes: Vec<Node>,
    /// The node of each formula.
    pub outputs: Vec<usize>,
    /// Operations as written, before equal ones were joined.
    pub written: usize,
    types: Vec<Type>,
    seen: HashMap<Node, usize>,
}

impl Plan {
    pub fn compile<S: AsRef<str>>(formulas: &[S]) -> Result<Plan, Error> {
        let mut plan = Plan::default();
        for (i, formula) in formulas.iter().enumerate() {
            let fail = |e: Error| Error(format!("formula {}: {e}", i + 1));
            let expr = parse(formula.as_ref()).map_err(fail)?;
            let node = plan.value_of(&expr).map_err(fail)?;
            plan.outputs.push(node);
        }
        Ok(plan)
    }

    fn node(&mut self, op: Op, args: &[usize], window: usize, kind: Type) -> usize {
        self.written += 1;
        let mut node = Node { op, args: [0; 3], n_args: args.len() as u8, window };
        node.args[..args.len()].copy_from_slice(args);
        // Sums and products do not depend on the order of their two sides, to the bit.
        if matches!(op, Op::Add | Op::Mul) {
            node.args[..2].sort_unstable();
        }
        *self.seen.entry(node).or_insert_with(|| {
            self.nodes.push(node);
            self.types.push(kind);
            self.nodes.len() - 1
        })
    }

    /// Lowers an expression that is to be computed with, which a classification cannot be.
    fn value_of(&mut self, expr: &Expr) -> Result<usize, Error> {
        let node = self.lower(expr)?;
        match self.types[node] {
            Type::Group => Err(Error("a classification can only be given to indneutralize".into())),
            _ => Ok(node),
        }
    }

    fn number(&mut self, v: f64) -> usize {
        self.node(Op::Const(v.to_bits()), &[], 0, Type::Number)
    }

    /// The number a node stands for, if it is made of constants alone.
    fn value(&self, node: usize) -> Option<f64> {
        if self.types[node] != Type::Number {
            return None;
        }
        let node = self.nodes[node];
        let arg = |i| self.value(node.args()[i]);
        match node.op {
            Op::Const(bits) => Some(f64::from_bits(bits)),
            Op::Neg => Some(-arg(0)?),
            Op::Add => Some(arg(0)? + arg(1)?),
            Op::Sub => Some(arg(0)? - arg(1)?),
            Op::Mul => Some(arg(0)? * arg(1)?),
            Op::Div => Some(arg(0)? / arg(1)?),
            _ => None,
        }
    }

    fn arithmetic(&mut self, op: Op, args: &[usize]) -> usize {
        let constant = args.iter().all(|&a| self.types[a] == Type::Number);
        self.node(op, args, 0, if constant { Type::Number } else { Type::Series })
    }

    fn condition(&self, node: usize, of: &str) -> Result<usize, Error> {
        match self.types[node] {
            Type::Series => Err(Error(format!("{of} needs a condition, such as x < y"))),
            _ => Ok(node),
        }
    }

    /// Windows are constants; a fraction is rounded down, as in the paper.
    fn window(&self, node: usize, of: &str) -> Result<usize, Error> {
        match self.value(node).map(f64::floor) {
            Some(d) if (1.0..=100_000.0).contains(&d) => Ok(d as usize),
            _ => Err(Error(format!("{of}: the window must be a constant from 1 to 100000"))),
        }
    }

    fn name(&mut self, name: &str) -> Result<usize, Error> {
        if let Some(i) = FIELDS.iter().position(|f| *f == name) {
            return Ok(self.node(Op::Input(i as u8), &[], 0, Type::Series));
        }
        let short = matches!(name, "sector" | "industry" | "subindustry");
        let long = if short { format!("indclass.{name}") } else { name.to_string() };
        if let Some(i) = EXTRA.iter().position(|f| *f == long) {
            let kind = if i == 0 { Type::Series } else { Type::Group };
            return Ok(self.node(Op::Input((FIELDS.len() + i) as u8), &[], 0, kind));
        }
        if name == "returns" {
            let close = self.name("close")?;
            let before = self.node(Op::Delay, &[close], 1, Type::Series);
            let ratio = self.arithmetic(Op::Div, &[close, before]);
            let one = self.number(1.0);
            return Ok(self.arithmetic(Op::Sub, &[ratio, one]));
        }
        if let Some(days) = name.strip_prefix("adv").and_then(|d| d.parse::<f64>().ok()) {
            let days = self.number(days);
            let window = self.window(days, "adv")?;
            let (vwap, volume) = (self.name("vwap")?, self.name("volume")?);
            let dollars = self.arithmetic(Op::Mul, &[vwap, volume]);
            return Ok(self.node(Op::Mean, &[dollars], window, Type::Series));
        }
        Err(Error(format!("unknown name {name:?}")))
    }

    fn lower(&mut self, expr: &Expr) -> Result<usize, Error> {
        Ok(match expr {
            Expr::Number(v) => self.number(*v),
            Expr::Name(n) => self.name(n)?,
            Expr::Unary(op, x) => {
                let x = self.value_of(x)?;
                match *op {
                    "-" => match self.value(x) {
                        Some(v) => self.number(-v),
                        None => self.arithmetic(Op::Neg, &[x]),
                    },
                    _ => {
                        let x = self.condition(x, "!")?;
                        self.node(Op::Not, &[x], 0, Type::Condition)
                    }
                }
            }
            Expr::Binary(op, a, b) => {
                let args = [self.value_of(a)?, self.value_of(b)?];
                let (code, truth) = match *op {
                    "+" => (Op::Add, false),
                    "-" => (Op::Sub, false),
                    "*" => (Op::Mul, false),
                    "/" => (Op::Div, false),
                    "^" => (Op::Pow, false),
                    "<" => (Op::Lt, true),
                    ">" => (Op::Gt, true),
                    "<=" => (Op::Le, true),
                    ">=" => (Op::Ge, true),
                    "==" => (Op::Eq, true),
                    "!=" => (Op::Ne, true),
                    "&&" => (Op::And, true),
                    _ => (Op::Or, true),
                };
                if matches!(code, Op::And | Op::Or) {
                    self.condition(args[0], op)?;
                    self.condition(args[1], op)?;
                }
                if truth { self.node(code, &args, 0, Type::Condition) } else { self.arithmetic(code, &args) }
            }
            Expr::Choice(c, a, b) => {
                let c = self.value_of(c)?;
                let c = self.condition(c, "?:")?;
                let args = [c, self.value_of(a)?, self.value_of(b)?];
                self.node(Op::If, &args, 0, Type::Series)
            }
            Expr::Call(name, args) if name == "indneutralize" => {
                let [x, group] = args.as_slice() else {
                    return Err(Error("indneutralize: wrong number of arguments".into()));
                };
                let x = self.value_of(x)?;
                let group = self.lower(group)?;
                if self.types[group] != Type::Group {
                    return Err(Error("indneutralize needs a classification, such as sector".into()));
                }
                self.node(Op::Neutralize, &[x, group], 0, Type::Series)
            }
            Expr::Call(name, args) => {
                let args = args.iter().map(|a| self.value_of(a)).collect::<Result<Vec<_>, _>>()?;
                self.call(name, &args)?
            }
        })
    }

    fn call(&mut self, name: &str, args: &[usize]) -> Result<usize, Error> {
        let wrong = || Error(format!("{name}: wrong number of arguments"));
        let rolling = match name {
            "delay" => Some(Op::Delay),
            "delta" => Some(Op::Delta),
            "sum" | "ts_sum" => Some(Op::Sum),
            "mean" | "ts_mean" | "sma" => Some(Op::Mean),
            "stddev" | "ts_std" => Some(Op::Std),
            "ts_min" => Some(Op::TsMin),
            "ts_max" => Some(Op::TsMax),
            "ts_argmin" => Some(Op::ArgMin),
            "ts_argmax" => Some(Op::ArgMax),
            "ts_rank" => Some(Op::TsRank),
            "product" => Some(Op::Product),
            "decay_linear" => Some(Op::Decay),
            // With a constant second argument these look back in time; otherwise they compare.
            "min" if args.len() == 2 && self.value(args[1]).is_some() => Some(Op::TsMin),
            "max" if args.len() == 2 && self.value(args[1]).is_some() => Some(Op::TsMax),
            _ => None,
        };
        if let Some(op) = rolling {
            let &[x, d] = args else { return Err(wrong()) };
            let window = self.window(d, name)?;
            return Ok(self.node(op, &[x], window, Type::Series));
        }
        Ok(match (name, args) {
            ("abs", &[x]) => self.arithmetic(Op::Abs, &[x]),
            ("log", &[x]) => self.arithmetic(Op::Log, &[x]),
            ("sign", &[x]) => self.arithmetic(Op::Sign, &[x]),
            ("min", &[a, b]) => self.arithmetic(Op::Min, &[a, b]),
            ("max", &[a, b]) => self.arithmetic(Op::Max, &[a, b]),
            ("signedpower", &[a, b]) => self.arithmetic(Op::SignedPower, &[a, b]),
            ("rank", &[x]) => self.node(Op::Rank, &[x], 0, Type::Series),
            ("scale", &[x]) => {
                let one = self.number(1.0);
                self.node(Op::Scale, &[x, one], 0, Type::Series)
            }
            ("scale", &[x, a]) => self.node(Op::Scale, &[x, a], 0, Type::Series),
            ("correlation" | "covariance", &[a, b, d]) => {
                let window = self.window(d, name)?;
                let op = if name == "correlation" { Op::Corr } else { Op::Cov };
                self.node(op, &[a, b], window, Type::Series)
            }
            (
                "abs" | "log" | "sign" | "min" | "max" | "signedpower" | "rank" | "scale" | "correlation",
                _,
            )
            | ("covariance", _) => return Err(wrong()),
            _ => return Err(Error(format!("unknown function {name:?}"))),
        })
    }
}
