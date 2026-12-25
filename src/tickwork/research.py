"""What a signal is worth, and how many signals were tried before this one was shown."""

import json
import math
from itertools import combinations
from pathlib import Path
from statistics import NormalDist

import numpy as np
import pandas as pd

YEAR = 252


def forward_returns(close: np.ndarray, delay: int = 1, horizon: int = 1) -> np.ndarray:
    """For a signal known at the close of day t: the return from the close of t + ``delay``, over
    ``horizon`` days."""
    out = np.full(close.shape, np.nan)
    if len(close) > delay + horizon:
        out[: -(delay + horizon)] = close[delay + horizon :] / close[delay:-horizon] - 1
    return out


def rank_ic(signal: np.ndarray, forward: np.ndarray) -> np.ndarray:
    """Per day, the Spearman correlation between signal and forward return across instruments."""
    both = ~np.isnan(signal) & ~np.isnan(forward)
    a = pd.DataFrame(np.where(both, signal, np.nan)).rank(axis=1)
    b = pd.DataFrame(np.where(both, forward, np.nan)).rank(axis=1)
    a, b = a.sub(a.mean(axis=1), axis=0), b.sub(b.mean(axis=1), axis=0)
    with np.errstate(all="ignore"):
        ic = (a * b).sum(axis=1) / np.sqrt((a * a).sum(axis=1) * (b * b).sum(axis=1))
    return ic.where(both.sum(axis=1) >= 3).to_numpy()


def weights(signal: np.ndarray) -> np.ndarray:
    """Long what ranks high and short what ranks low, no net position, one unit in all."""
    ranks = pd.DataFrame(signal).rank(axis=1)
    centred = ranks.sub(ranks.mean(axis=1), axis=0)
    return centred.div(centred.abs().sum(axis=1), axis=0).fillna(0.0).to_numpy()


def expected_maximum(sharpes: np.ndarray) -> float:
    """The best Sharpe ratio that luck alone would give among this many tries
    (Bailey and López de Prado, 2014)."""
    n = len(sharpes)
    if n < 2:
        return 0.0
    gamma, inverse = 0.5772156649015329, NormalDist().inv_cdf
    spread = float(np.std(sharpes, ddof=1))
    return spread * ((1 - gamma) * inverse(1 - 1 / n) + gamma * inverse(1 - 1 / (n * math.e)))


def deflated_sharpe(returns: np.ndarray, sharpes: np.ndarray) -> float:
    """The probability that the true Sharpe ratio is above zero, after allowing for the number of
    tries, the skew and the fat tails. ``sharpes`` are per day, one for each formula tried."""
    t = len(returns)
    deviation = returns - returns.mean()
    variance = float(np.mean(deviation**2))
    if t < 3 or variance == 0:
        return math.nan
    sharpe = float(returns.mean() / returns.std(ddof=1))
    skew = float(np.mean(deviation**3)) / variance**1.5
    kurtosis = float(np.mean(deviation**4)) / variance**2
    spread = math.sqrt(max(1 - skew * sharpe + (kurtosis - 1) / 4 * sharpe**2, 1e-12))
    return NormalDist().cdf((sharpe - expected_maximum(sharpes)) * math.sqrt(t - 1) / spread)


class Ledger:
    """Every formula ever tried on a data set, so that the count cannot be forgotten."""

    def __init__(self, path: str | None = None):
        self.path = Path(path) if path else None
        self.tried: dict[tuple[str, str], float] = {}
        if self.path and self.path.exists():
            for line in self.path.read_text().splitlines():
                row = json.loads(line)
                self.tried[row["data"], row["formula"]] = row["sharpe"]

    def add(self, data: str, formula: str, sharpe: float) -> None:
        key = data, "".join(formula.split()).lower()
        if key in self.tried or not math.isfinite(sharpe):
            return
        self.tried[key] = sharpe
        if self.path:
            with self.path.open("a") as f:
                f.write(json.dumps({"data": key[0], "formula": key[1], "sharpe": sharpe}) + "\n")

    def sharpes(self, data: str) -> np.ndarray:
        return np.array([s for (d, _), s in self.tried.items() if d == data])


def daily_returns(signal: np.ndarray, close: np.ndarray, delay: int = 1) -> tuple[np.ndarray, np.ndarray]:
    """Weights per day, and the portfolio's return on the days it holds something."""
    w = weights(signal)
    forward = forward_returns(close, delay)
    held = (np.abs(w).sum(axis=1) > 0) & ~np.isnan(forward).all(axis=1)
    return w, np.sum(w * np.nan_to_num(forward), axis=1)[held]


def report(signal: np.ndarray, close: np.ndarray, delay: int = 1) -> dict:
    w, returns = daily_returns(signal, close, delay)
    ic = rank_ic(signal, forward_returns(close, delay))
    ic = ic[~np.isnan(ic)]
    active = np.abs(w).sum(axis=1) > 0
    traded = np.abs(np.diff(w, axis=0)).sum(axis=1)[active[1:] & active[:-1]] / 2
    spread = returns.std(ddof=1) if len(returns) > 1 else 0.0
    decay = {}
    for h in (1, 2, 5, 10):
        series = rank_ic(signal, forward_returns(close, delay, h))
        decay[h] = float(np.nanmean(series)) if np.isfinite(series).any() else math.nan
    return {
        "days": len(returns),
        "ic": float(ic.mean()) if len(ic) else math.nan,
        "ic_t": float(ic.mean() / ic.std(ddof=1) * math.sqrt(len(ic)))
        if len(ic) > 1 and ic.std() > 0
        else math.nan,
        "sharpe_day": float(returns.mean() / spread) if spread > 0 else math.nan,
        "turnover": float(traded.mean()) if len(traded) else math.nan,
        "decay": decay,
        "returns": returns,
    }


def neutralize(signal: np.ndarray, groups: np.ndarray) -> np.ndarray:
    """Takes from each value the mean of its group on that day, so that the signal no longer bets on
    one group against another. ``groups`` names the group of each instrument."""
    out = np.full(signal.shape, np.nan)
    for group in np.unique(groups):
        columns = groups == group
        block = signal[:, columns]
        count = (~np.isnan(block)).sum(axis=1, keepdims=True)
        mean = np.nansum(block, axis=1, keepdims=True) / np.maximum(count, 1)
        out[:, columns] = block - mean
    return out


def portfolio(w: np.ndarray, close: np.ndarray, delay: int = 1, cost_bps: float = 0.0) -> dict:
    """Daily returns of holding the weights ``w``, before and after a cost of ``cost_bps`` hundredths
    of a percent of everything bought or sold."""
    forward = forward_returns(close, delay)
    gross = np.sum(w * np.nan_to_num(forward), axis=1)
    traded = np.abs(np.diff(w, axis=0, prepend=0.0)).sum(axis=1)
    held = ~np.isnan(forward).all(axis=1)
    return {"gross": gross[held], "net": (gross - cost_bps * 1e-4 * traded)[held], "traded": traded[held]}


def annual_sharpe(returns: np.ndarray) -> float:
    spread = returns.std(ddof=1) if len(returns) > 1 else 0.0
    return float(returns.mean() / spread * math.sqrt(YEAR)) if spread > 0 else math.nan


METHODS = {
    "ic": "weigh each formula by its mean information coefficient",
    "ridge": "mean and covariance of the formulas' returns, shrunk",
    "equal": "weigh every formula the same",
}


def _coefficients(method: str, returns: np.ndarray, ics: np.ndarray) -> np.ndarray:
    """How much of each formula to hold, from past days only: ``(days, formulas)`` in, one weight per
    formula out, with absolute values adding to one."""
    count = returns.shape[1]
    if method == "equal":
        c = np.ones(count)
    elif method == "ic":
        present = (~np.isnan(ics)).sum(axis=0)
        c = np.nansum(ics, axis=0) / np.maximum(present, 1)
    elif method == "ridge":
        covariance = np.atleast_2d(np.cov(returns, rowvar=False))
        shrink = 0.1 * float(np.mean(np.diag(covariance))) or 1.0
        c = np.linalg.solve(covariance + shrink * np.eye(count), returns.mean(axis=0))
    else:
        raise ValueError(f"unknown method {method!r}: {', '.join(METHODS)}")
    total = np.abs(c).sum()
    return c / total if total > 0 else np.zeros(count)


def walk_forward(
    signals: list[np.ndarray],
    close: np.ndarray,
    method: str = "ic",
    train: int = 252,
    test: int = 63,
    delay: int = 1,
) -> dict:
    """Combines the signals as one would have had to: every ``test`` days the formulas are weighed on
    the ``train`` days before, and those weights are held until the next time.

    A return is used to fit only once it has happened: the last day fitted on is ``delay + 1`` days
    before the first day traded."""
    days = len(close)
    if train <= delay + 2 or days <= train:
        raise ValueError(f"walk-forward needs more than {train} days of data and a longer train than delay")
    each = np.stack([weights(s) for s in signals])
    forward = forward_returns(close, delay)
    returns = np.einsum("kdn,dn->dk", each, np.nan_to_num(forward))
    ics = np.full((days, len(signals)), np.nan)
    known = ~np.isnan(forward).all(axis=1)
    for k, signal in enumerate(signals):
        ic = rank_ic(signal, forward)
        ics[: len(ic), k] = ic
    combined = np.zeros(close.shape)
    chosen = []
    for start in range(train, days, test):
        past = np.arange(start - train, start - delay)
        past = past[known[past]]
        c = _coefficients(method, returns[past], ics[past])
        chosen.append(c)
        block = np.einsum("k,kdn->dn", c, each[:, start : start + test])
        gross = np.abs(block).sum(axis=1, keepdims=True)
        combined[start : start + test] = np.divide(block, gross, out=np.zeros_like(block), where=gross > 0)
    return {"weights": combined, "coefficients": np.array(chosen), "first": train}


def probability_of_overfitting(returns: np.ndarray, blocks: int = 16) -> dict:
    """How often the strategy that looks best on half of the days is in the lower half on the other
    days (combinatorially symmetric cross-validation: Bailey, Borwein, López de Prado and Zhu, "The
    probability of backtest overfitting", 2016).

    ``returns`` is ``(days, strategies)``. The days are cut into ``blocks`` equal runs and every way
    of taking half of them as the sample is tried."""
    days, count = returns.shape
    if count < 2 or blocks % 2 or blocks < 2 or days < 2 * blocks:
        raise ValueError("needs two strategies, an even number of blocks and two days in each block")
    length = days // blocks
    cut = returns[days - blocks * length :].reshape(blocks, length, count)
    total, squares = cut.sum(axis=1), (cut**2).sum(axis=1)
    halves = np.array(list(combinations(range(blocks), blocks // 2)))
    inside = np.zeros((len(halves), blocks))
    np.put_along_axis(inside, halves, 1.0, axis=1)
    half = blocks // 2 * length

    def sharpe(take: np.ndarray) -> np.ndarray:
        mean = take @ total / half
        variance = (take @ squares - half * mean**2) / (half - 1)
        return np.divide(mean, np.sqrt(variance), out=np.zeros_like(mean), where=variance > 0)

    chosen_in, chosen_out = sharpe(inside), sharpe(1.0 - inside)
    best = chosen_in.argmax(axis=1)
    rows = np.arange(len(halves))
    out = chosen_out[rows, best]
    # The rank of the chosen one among all out of sample, 1 the worst, ties averaged.
    below = (chosen_out < out[:, None]).sum(axis=1)
    level = (chosen_out == out[:, None]).sum(axis=1)
    where = (below + (level + 1) / 2) / (count + 1)
    logits = np.log(where / (1 - where))
    return {
        "pbo": float(np.mean(logits <= 0)),
        "logits": logits,
        "in_sample": chosen_in[rows, best],
        "out_of_sample": out,
        "loss": float(np.mean(out <= 0)),
        "splits": len(halves),
    }
