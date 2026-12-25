"""Order books from exchange data, queue-aware backtests and formulaic alphas."""

from collections.abc import Sequence

import numpy as np

from tickwork._core import Plan, backtest, generate, symbols
from tickwork.data import FIELDS, Panel

__all__ = ["FIELDS", "Panel", "Plan", "backtest", "evaluate", "generate", "symbols"]


def evaluate(formulas: Sequence[str], panel: Panel) -> list[np.ndarray]:
    """One ``(days, names)`` array per formula; equal subexpressions are computed once."""
    return Plan(list(formulas)).evaluate(panel.fields(), panel.extra())
