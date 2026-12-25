"""A panel of daily bars: read from Parquet, Arrow or CSV, or made up."""

from dataclasses import dataclass

import numpy as np
import pandas as pd

FIELDS = ("open", "high", "low", "close", "volume", "vwap")


@dataclass(frozen=True)
class Panel:
    """Each field is ``(days, names)``; a day without a bar is NaN."""

    dates: np.ndarray
    symbols: np.ndarray
    open: np.ndarray
    high: np.ndarray
    low: np.ndarray
    close: np.ndarray
    volume: np.ndarray
    vwap: np.ndarray
    # The group (sector, say) of each symbol, if the data names one.
    groups: np.ndarray | None = None

    def fields(self) -> list[np.ndarray]:
        return [np.ascontiguousarray(getattr(self, f), dtype=np.float64) for f in FIELDS]

    def table(self) -> pd.DataFrame:
        """One row per day and symbol."""
        days, names = self.close.shape
        columns = {"date": np.repeat(self.dates, names), "symbol": np.tile(self.symbols, days)}
        if self.groups is not None:
            columns["group"] = np.tile(self.groups, days)
        columns |= {f: getattr(self, f).ravel() for f in FIELDS}
        return pd.DataFrame(columns).dropna(subset=["close"])


def from_table(table: pd.DataFrame) -> Panel:
    """From columns date, symbol, open, high, low, close, volume and, if there, vwap and group (or
    sector)."""
    table = table.rename(columns=str.lower)
    if "vwap" not in table:
        # Without trade data the mean of high, low and close stands in for the average price.
        table = table.assign(vwap=(table["high"] + table["low"] + table["close"]) / 3)
    missing = {"date", "symbol", *FIELDS} - set(table.columns)
    if missing:
        raise ValueError(f"columns missing: {', '.join(sorted(missing))}")
    wide = table.pivot(index="date", columns="symbol", values=list(FIELDS)).sort_index()
    values = {f: wide[f].to_numpy(np.float64) for f in FIELDS}
    symbols = wide["close"].columns
    named = next((c for c in ("group", "sector") if c in table), None)
    groups = None
    if named:
        groups = table.groupby("symbol")[named].first().reindex(symbols).fillna("").astype(str).to_numpy()
    return Panel(wide.index.to_numpy(), symbols.to_numpy(), groups=groups, **values)


def load(path: str) -> Panel:
    if path.endswith((".arrow", ".feather")):
        return from_table(pd.read_feather(path))
    if path.endswith(".csv"):
        return from_table(pd.read_csv(path))
    return from_table(pd.read_parquet(path))


def synthetic(seed: int = 1, days: int = 750, names: int = 100) -> Panel:
    """Made-up bars with one weak effect planted in them: what rose over five days tends to fall
    back. Prices are rounded to cents, so ranks meet ties, and some bars are missing."""
    rng = np.random.default_rng(seed)
    returns = np.zeros((days, names))
    for t in range(days):
        returns[t] = 0.02 * rng.standard_normal(names) - 0.012 * returns[max(t - 5, 0) : t].sum(axis=0)
    close = np.round(50 * np.exp(np.cumsum(returns, axis=0)), 2)
    before = np.vstack([close[:1], close[:-1]])
    open_ = np.round(before * (1 + 0.004 * rng.standard_normal((days, names))), 2)
    high = np.round(np.maximum(open_, close) * (1 + 0.006 * np.abs(rng.standard_normal((days, names)))), 2)
    low = np.round(np.minimum(open_, close) * (1 - 0.006 * np.abs(rng.standard_normal((days, names)))), 2)
    vwap = np.round((open_ + high + low + close) / 4, 4)
    volume = np.round(rng.lognormal(11, 0.5, (days, names)) * (1 + 10 * np.abs(returns)), -2)
    absent = rng.random((days, names)) < 0.002
    for late in range(0, names, 10):
        absent[: rng.integers(0, days // 4), late] = True
    bars = [np.where(absent, np.nan, x) for x in (open_, high, low, close, volume, vwap)]
    dates = pd.bdate_range("2020-01-01", periods=days).to_numpy()
    groups = np.array([f"G{i % 5}" for i in range(names)])
    return Panel(dates, np.array([f"S{i:04d}" for i in range(names)]), *bars, groups=groups)


def swinging(seed: int = 3, days: int = 600, names: int = 40) -> Panel:
    """Made-up bars in which price and traded value turn every day, by a growing amount. A formula that
    ranks a slow average over a few days meets ties on ordinary bars and may never have a value there."""
    rng = np.random.default_rng(seed)
    day = np.arange(days)[:, None]
    turn = np.where(day % 2 == 0, 1.0, -1.0)
    close = np.round(50 * np.exp(0.03 * turn + 0.02 * rng.standard_normal((days, names))), 2)
    open_ = np.round(close * np.exp(0.005 * rng.standard_normal((days, names))), 2)
    high = np.round(np.maximum(open_, close) * 1.01, 2)
    low = np.round(np.minimum(open_, close) * 0.99, 2)
    vwap = np.round((open_ + high + low + close) / 4, 4)
    # The swing of the traded value grows, so its 60-day average rises and falls on alternate days.
    traded = 1e8 * (1 + turn * 0.8 * (day + 1) / days + 0.02 * rng.standard_normal((days, names)))
    volume = np.round(traded / vwap, -2)
    dates = pd.bdate_range("2020-01-01", periods=days).to_numpy()
    return Panel(dates, np.array([f"S{i:04d}" for i in range(names)]), open_, high, low, close, volume, vwap)
