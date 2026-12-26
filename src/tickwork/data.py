"""A panel of daily bars: read from Parquet, Arrow or CSV, or made up."""

from dataclasses import dataclass, replace

import numpy as np
import pandas as pd

FIELDS = ("open", "high", "low", "close", "volume", "vwap")
# What bars read off the order books carry besides: costs in basis points, and dollars at the best.
MEASURED = ("half_spread", "walk_1k", "walk_10k", "walk_100k", "mean_half_spread", "depth")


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
    # What a stock belongs to at three levels, one label per symbol, if the data names it. ``groups``
    # is the sector (a column called sector or group).
    groups: np.ndarray | None = None
    industry: np.ndarray | None = None
    subindustry: np.ndarray | None = None
    # Market value, ``(days, names)``.
    cap: np.ndarray | None = None
    # For bars shorter than a day: which session each row belongs to, and the measured costs.
    session: np.ndarray | None = None
    measured: dict[str, np.ndarray] | None = None

    def rows(self, at: np.ndarray | slice) -> "Panel":
        """The panel of these rows alone."""
        kept = {name: getattr(self, name)[at] for name in ("dates", *FIELDS)}
        kept["cap"] = None if self.cap is None else self.cap[at]
        kept["session"] = None if self.session is None else self.session[at]
        kept["measured"] = None if self.measured is None else {k: v[at] for k, v in self.measured.items()}
        return replace(self, **kept)

    def fields(self) -> list[np.ndarray]:
        return [np.ascontiguousarray(getattr(self, f), dtype=np.float64) for f in FIELDS]

    def extra(self) -> list[np.ndarray | None]:
        """Market value and the codes of sector, industry and subindustry, each ``(days, names)`` or
        None, as :meth:`tickwork.Plan.evaluate` takes them. A missing label is a missing value."""

        def codes(labels: np.ndarray | None) -> np.ndarray | None:
            if labels is None:
                return None
            numbers = pd.factorize(np.where(labels == "", None, labels.astype(object)))[0].astype(np.float64)
            numbers[numbers < 0] = np.nan
            return np.ascontiguousarray(np.tile(numbers, (len(self.dates), 1)))

        cap = None if self.cap is None else np.ascontiguousarray(self.cap, dtype=np.float64)
        return [cap, *(codes(x) for x in (self.groups, self.industry, self.subindustry))]

    def table(self) -> pd.DataFrame:
        """One row per day and symbol."""
        days, names = self.close.shape
        columns = {"date": np.repeat(self.dates, names), "symbol": np.tile(self.symbols, days)}
        labels = {"sector": self.groups, "industry": self.industry, "subindustry": self.subindustry}
        columns |= {name: np.tile(x, days) for name, x in labels.items() if x is not None}
        columns |= {f: getattr(self, f).ravel() for f in FIELDS}
        if self.cap is not None:
            columns["cap"] = self.cap.ravel()
        return pd.DataFrame(columns).dropna(subset=["close"])


def from_table(table: pd.DataFrame) -> Panel:
    """From columns date, symbol, open, high, low, close, volume and, if there, vwap, cap, sector (or
    group), industry and subindustry. A symbol keeps the first class it is given."""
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

    def labels(*columns: str) -> np.ndarray | None:
        named = next((c for c in columns if c in table), None)
        if named is None:
            return None
        return table.groupby("symbol")[named].first().reindex(symbols).fillna("").astype(str).to_numpy()

    cap = None
    if "cap" in table:
        cap = table.pivot(index="date", columns="symbol", values="cap").sort_index().to_numpy(np.float64)
    session = measured = None
    if "half_spread" in table:
        session = pd.factorize(pd.to_datetime(wide.index).normalize())[0]
        measured = {}
        for name in MEASURED:
            values_of = table.pivot(index="date", columns="symbol", values=name).sort_index()
            # A minute without a quote is charged what the stock's session usually cost.
            usual = values_of.groupby(session).transform("median")
            measured[name] = values_of.fillna(usual).to_numpy(np.float64)
    return Panel(
        wide.index.to_numpy(),
        symbols.to_numpy(),
        groups=labels("sector", "group"),
        industry=labels("industry"),
        subindustry=labels("subindustry"),
        cap=cap,
        session=session,
        measured=measured,
        **values,
    )


def most_traded(table: pd.DataFrame, names: int) -> pd.DataFrame:
    """The rows of the ``names`` symbols that traded the most money on the first day of the table, so
    that the choice looks at nothing that came later."""
    day = pd.to_datetime(table["date"]).dt.normalize()
    first = table[day == day.min()]
    money = (first["volume"] * first["vwap"]).groupby(first["symbol"]).sum()
    return table[table["symbol"].isin(money.sort_values(ascending=False, kind="stable").index[:names])]


def load(path: str, universe: int | None = None) -> Panel:
    if path.endswith((".arrow", ".feather")):
        table = pd.read_feather(path)
    elif path.endswith((".csv", ".csv.gz")):
        # In bars read off the books a symbol may well be NA or NULL: only an empty cell is missing.
        ours = "half_spread" in pd.read_csv(path, nrows=0).columns
        table = pd.read_csv(path, keep_default_na=not ours, na_values=[""] if ours else None)
    else:
        table = pd.read_parquet(path)
    if universe:
        table = most_traded(table.rename(columns=str.lower), universe)
    return from_table(table)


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
    return _classed(Panel(dates, np.array([f"S{i:04d}" for i in range(names)]), *bars))


def _classed(panel: Panel) -> Panel:
    """Five sectors, ten industries and twenty subindustries, each inside the one before, and a market
    value from a made-up number of shares. Nothing is drawn at random, so the bars stay as they are."""
    names = len(panel.symbols)
    levels = [
        np.array([f"{letter}{i % n}" for i in range(names)]) for letter, n in (("G", 5), ("I", 10), ("S", 20))
    ]
    shares = 1e6 * (1 + (37 * np.arange(names)) % 101)
    return replace(panel, groups=levels[0], industry=levels[1], subindustry=levels[2], cap=panel.close * shares)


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
    symbols = np.array([f"S{i:04d}" for i in range(names)])
    return _classed(Panel(dates, symbols, open_, high, low, close, volume, vwap))
