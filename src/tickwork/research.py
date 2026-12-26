"""What a signal is worth, and how many signals were tried before this one was shown."""

import json
import math
from dataclasses import dataclass
from itertools import combinations
from pathlib import Path
from statistics import NormalDist

import numpy as np
import pandas as pd

YEAR = 252


def forward_returns(
    close: np.ndarray, delay: int = 1, horizon: int = 1, session: np.ndarray | None = None
) -> np.ndarray:
    """For a signal known at the close of day t: the return from the close of t + ``delay``, over
    ``horizon`` days. With ``session``, bars are of parts of days, and no return runs from one
    session into another."""
    out = np.full(close.shape, np.nan)
    ahead = delay + horizon
    if len(close) > ahead:
        out[:-ahead] = close[ahead:] / close[delay:-horizon] - 1
        if session is not None:
            out[:-ahead][session[:-ahead] != session[ahead:]] = np.nan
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


@dataclass(frozen=True)
class Costs:
    """What trading a book costs. The sizes are assumptions, to be replaced by one's own.

    A trade of ``Q`` dollars in a stock that trades ``V`` dollars a day and moves ``sigma`` a day
    costs half the spread and ``impact * sigma * sqrt(Q / V)`` of ``Q``, the square-root law (Toth et
    al., "Anomalous price impact and the critical nature of liquidity in financial markets", 2011,
    eq. 1, which finds the factor of order one). ``max_share`` limits ``Q / V``: what is left over is
    traded on later days."""

    capital: float = 1e6
    """Dollars that one unit of weight stands for."""
    half_spread_bps: float = 5.0
    impact: float = 1.0
    borrow_percent: float = 0.5
    """A year, on the value sold short."""
    max_share: float | None = 0.05
    window: int = 20
    """Days behind the usual traded value and the volatility."""
    measured: "Measured | None" = None
    """Costs read off the order books, which then replace the assumed spread, impact and borrowing."""


@dataclass(frozen=True, eq=False)
class Measured:
    """What trading cost, read off the order books: one value per bar and stock, in basis points of
    the midpoint."""

    half_spread: np.ndarray
    sizes: tuple[float, ...]
    """Dollars taken at once, rising."""
    walk: np.ndarray
    """``(sizes, bars, stocks)``: what taking that much paid above the midpoint."""
    flat: np.ndarray
    """The bars at which whatever is held has to be sold: nothing is carried into another session."""

    def cost(self, dollars: np.ndarray) -> np.ndarray:
        """What each trade of so many dollars pays: the half spread for a trade of nothing, along
        straight lines between the measured sizes, and no more than at the largest beyond it."""
        out = self.half_spread.copy()
        below, at_below = 0.0, self.half_spread
        for size, at in zip(self.sizes, self.walk, strict=True):
            part = np.clip((dollars - below) / (size - below), 0.0, 1.0)
            out += part * (at - at_below)
            below, at_below = size, at
        return out


ITEMS = {
    "limit": "trading limit",
    "spread": "half the spread",
    "impact": "price impact",
    "borrow": "borrowing",
}


def liquidity(
    close: np.ndarray, volume: np.ndarray, vwap: np.ndarray, window: int = 20
) -> tuple[np.ndarray, np.ndarray]:
    """For each day and stock, from that day and those before: the mean value traded in a day, and
    the standard deviation of the daily return. NaN until there are five of them."""
    before = np.vstack([np.full((1, close.shape[1]), np.nan), close[:-1]])
    rolled = pd.DataFrame(volume * vwap).rolling(window, min_periods=5)
    spread = pd.DataFrame(close / before - 1).rolling(window, min_periods=5)
    return rolled.mean().to_numpy(), spread.std().to_numpy()


def execute(
    target: np.ndarray,
    forward: np.ndarray,
    adv: np.ndarray,
    sigma: np.ndarray,
    costs: Costs,
    band: np.ndarray | None = None,
) -> dict:
    """Trades towards the weights ``target`` day by day and charges for it. A stock whose traded value
    or volatility is not known that day is not traded. Every array of the answer has one value per
    day, as a share of the capital:

    ``ideal`` is the return of the target book, ``gross`` of the book the limit allowed, ``limit``
    their difference; ``spread``, ``impact`` and ``borrow`` are what was paid, and ``net`` is what is
    left. ``traded`` is the value traded and ``size`` the value held, long and short together.

    With ``band``, a stock is left as it is while it is within ``band`` of its target, and otherwise
    brought to the edge of the band.

    With measured costs every row is kept: the bars on which nothing can be earned any more are
    where the book is sold, and that is paid for."""
    days = _trade(target, forward, adv, sigma, costs, band)
    return days if costs.measured is not None else _earned(days, forward)


def _earned(days: dict, forward: np.ndarray) -> dict:
    """The days on which some return is known."""
    earned = ~np.isnan(forward).all(axis=1)
    return {key: value[earned] for key, value in days.items()}


def _trade(target, forward, adv, sigma, costs: Costs, band) -> dict:
    """:func:`execute` with a value for every day."""
    known = np.isfinite(adv) & np.isfinite(sigma) & (adv > 0)
    most = np.full(target.shape, np.inf)
    if costs.max_share is not None:
        most = costs.max_share * np.nan_to_num(adv) / costs.capital
    most = np.where(known, most, 0.0)
    measured = costs.measured
    if measured is not None:
        target = np.where(measured.flat[:, None], 0.0, target)
        most = np.where(measured.flat[:, None], np.inf, most)
        band = None if band is None else np.where(measured.flat[:, None], 0.0, band)
    held = np.zeros(target.shape)
    now = np.zeros(target.shape[1])
    for t in range(len(target)):
        want = target[t] if band is None else np.clip(now, target[t] - band[t], target[t] + band[t])
        now = now + np.clip(want - now, -most[t], most[t])
        held[t] = now
    size = np.abs(np.diff(held, axis=0, prepend=0.0))
    with np.errstate(invalid="ignore", divide="ignore"):
        share = np.where(known, size * costs.capital / adv, 0.0)
    returns = np.nan_to_num(forward)
    ideal = np.sum(target * returns, axis=1)
    gross = np.sum(held * returns, axis=1)
    if measured is None:
        spread = size.sum(axis=1) * costs.half_spread_bps * 1e-4
        impact = costs.impact * np.sum(size * np.nan_to_num(sigma) * np.sqrt(share), axis=1)
        borrow = np.maximum(-held, 0).sum(axis=1) * costs.borrow_percent / 100 / YEAR
    else:
        # The half spread, and what walking further into the book added to it. Nothing is borrowed
        # over night.
        # A stock never quoted in a session has no cost there, and nothing is traded in it.
        spread = np.sum(size * np.nan_to_num(measured.half_spread), axis=1) * 1e-4
        impact = np.sum(size * np.nan_to_num(measured.cost(size * costs.capital)), axis=1) * 1e-4 - spread
        borrow = np.zeros(len(size))
    return {
        "ideal": ideal,
        "gross": gross,
        "limit": ideal - gross,
        "spread": spread,
        "impact": impact,
        "borrow": borrow,
        "net": gross - spread - impact - borrow,
        "traded": size.sum(axis=1),
        "size": np.abs(held).sum(axis=1),
    }


def portfolio(w: np.ndarray, panel, costs: Costs, delay: int = 1) -> dict:
    """:func:`execute` on the bars of a panel."""
    adv, sigma = liquidity(panel.close, panel.volume, panel.vwap, costs.window)
    return execute(w, forward_returns(panel.close, delay), adv, sigma, costs)


# How far from its target a stock may stay, in average positions, for a stock of average cost.
BANDS = (0.0, 0.5, 1.0, 2.0, 4.0, 8.0, 16.0)


def band_shape(adv: np.ndarray, sigma: np.ndarray, costs: Costs) -> np.ndarray:
    """The band of one average position, wider where trading costs more: in proportion to what a trade
    of that size costs in the stock, as a share of the mean over the stocks that day."""
    names = adv.shape[1]
    known = np.isfinite(adv) & np.isfinite(sigma) & (adv > 0)
    if costs.measured is None:
        with np.errstate(invalid="ignore", divide="ignore"):
            impact = costs.impact * sigma * np.sqrt(costs.capital / names / adv)
        each = costs.half_spread_bps * 1e-4 + impact
    else:
        each = np.nan_to_num(costs.measured.cost(np.full(adv.shape, costs.capital / names))) * 1e-4
    cost = np.where(known, each, 0.0)
    total, count = cost.sum(axis=1, keepdims=True), known.sum(axis=1, keepdims=True)
    mean = np.divide(total, count, out=np.zeros_like(total), where=count > 0)
    relative = np.divide(cost, mean, out=np.where(known, 1.0, 0.0), where=mean > 0)
    return relative / names


def cost_aware(
    target: np.ndarray,
    forward: np.ndarray,
    adv: np.ndarray,
    sigma: np.ndarray,
    costs: Costs,
    first: int = 0,
    train: int = 252,
    test: int = 63,
    delay: int = 1,
) -> dict:
    """Trades towards ``target`` only as far as it has paid to.

    Each width of band in :data:`BANDS` is run over all days. Every ``test`` days the one that made
    the most after costs on the ``train`` days before is taken, and if none made anything the book is
    closed and stays out. As in :func:`walk_forward` a day counts only once its return is known.
    ``first`` is the first day ``target`` means anything; nothing is held before ``first + test``.

    The answer is that of :func:`execute` plus ``chosen``: the width taken for each block, None to
    stay out."""
    shape = band_shape(adv, sigma, costs)
    nets = np.stack([_trade(target, forward, adv, sigma, costs, k * shape)["net"] for k in BANDS])
    days = len(target)
    aim, band = np.zeros(target.shape), np.zeros(target.shape)
    chosen = []
    for start in range(first + test, days, test):
        # The last day fitted on is delay + 1 days before the first day traded.
        past = nets[:, max(first, start - train) : start - delay]
        score = past.mean(axis=1) if past.shape[1] else np.zeros(len(BANDS))
        best = int(np.argmax(score))
        width = BANDS[best] if score[best] > 0 else None
        chosen.append(width)
        if width is not None:
            aim[start : start + test] = target[start : start + test]
            band[start : start + test] = width * shape[start : start + test]
    out = execute(aim, forward, adv, sigma, costs, band)
    return {**out, "chosen": chosen}


def annual_sharpe(returns: np.ndarray) -> float:
    spread = returns.std(ddof=1) if len(returns) > 1 else 0.0
    return float(returns.mean() / spread * math.sqrt(YEAR)) if spread > 0 else math.nan


METHODS = {
    "ic": "by information coefficient",
    "ridge": "by mean and covariance of returns",
    "equal": "all the same",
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
    session: np.ndarray | None = None,
) -> dict:
    """Combines the signals as one would have had to: every ``test`` days the formulas are weighed on
    the ``train`` days before, and those weights are held until the next time.

    A return is used to fit only once it has happened: the last day fitted on is ``delay + 1`` days
    before the first day traded."""
    days = len(close)
    if train <= delay + 2 or days <= train:
        raise ValueError(f"walk-forward needs more than {train} days of data and a longer train than delay")
    each = np.stack([weights(s) for s in signals])
    forward = forward_returns(close, delay, session=session)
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
