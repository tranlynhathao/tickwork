//! A small language for formulaic alphas over a panel of days and instruments.
//!
//! A set of formulas is parsed, type-checked and compiled into one graph in which equal
//! subexpressions are one node ([`Plan`]); the nodes are then evaluated in order, each over all
//! columns in parallel.
//!
//! Missing values are `NaN`. Every operation gives `NaN` if an input it needs is missing, a
//! comparison included, and a result that is not finite becomes missing. A rolling operation needs
//! its whole window. Ties in a rank get the average of their ranks.

pub mod costs;
mod eval;
mod parse;
mod plan;
pub mod score;

pub use eval::{Inputs, evaluate};
pub use plan::{Error, Plan};
