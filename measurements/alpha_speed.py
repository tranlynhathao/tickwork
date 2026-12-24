"""Eight formulas in tickwork, pandas and polars: the same results, and the time each takes.

    RAYON_NUM_THREADS=4 POLARS_MAX_THREADS=4 uv run python measurements/alpha_speed.py

Only operations that pandas and polars have built in are used, so that neither runs Python code per
window. Making each library's own input from the arrays is not timed.
"""

import argparse
import os
import platform
import time

import numpy as np
import pandas as pd
import polars as pl

import tickwork
from tickwork import data

FORMULAS = [
    "rank(-delta(close, 5))",
    "rank(volume / mean(volume, 20))",
    "-correlation(close, volume, 10)",
    "stddev(returns, 20)",
    "(close - ts_min(low, 10)) / (ts_max(high, 10) - ts_min(low, 10))",
    "rank(mean(returns, 5)) - rank(mean(returns, 60))",
    "-rank(correlation(vwap, volume, 20))",
    "rank(delta(close, 1)) * rank(delta(volume, 1))",
]


def with_pandas(f: dict[str, pd.DataFrame]) -> list[np.ndarray]:
    close, high, low, volume, vwap = f["close"], f["high"], f["low"], f["volume"], f["vwap"]
    returns = close / close.shift(1) - 1

    def rank(x):
        return x.rank(axis=1, pct=True)

    floor, ceiling = low.rolling(10).min(), high.rolling(10).max()
    out = [
        rank(-close.diff(5)),
        rank(volume / volume.rolling(20).mean()),
        -close.rolling(10).corr(volume),
        returns.rolling(20).std(),
        (close - floor) / (ceiling - floor),
        rank(returns.rolling(5).mean()) - rank(returns.rolling(60).mean()),
        -rank(vwap.rolling(20).corr(volume)),
        rank(close.diff(1)) * rank(volume.diff(1)),
    ]
    return [x.to_numpy() for x in out]


def with_polars(table: pl.LazyFrame, shape: tuple[int, int]) -> list[np.ndarray]:
    def by_name(x):
        return x.over("symbol")

    def rank(x):
        x = x.fill_nan(None)
        return (x.rank("average") / x.count()).over("date")

    returns = by_name(pl.col("close") / pl.col("close").shift(1) - 1)
    first = table.with_columns(returns=returns)
    floor, ceiling = by_name(pl.col("low").rolling_min(10)), by_name(pl.col("high").rolling_max(10))
    parts = first.with_columns(
        d5=by_name(pl.col("close").diff(5)),
        adv=by_name(pl.col("volume").rolling_mean(20)),
        c10=by_name(pl.rolling_corr("close", "volume", window_size=10)),
        s20=by_name(pl.col("returns").rolling_std(20)),
        floor=floor,
        ceiling=ceiling,
        m5=by_name(pl.col("returns").rolling_mean(5)),
        m60=by_name(pl.col("returns").rolling_mean(60)),
        c20=by_name(pl.rolling_corr("vwap", "volume", window_size=20)),
        d1=by_name(pl.col("close").diff(1)),
        v1=by_name(pl.col("volume").diff(1)),
    )
    result = parts.select(
        a=rank(-pl.col("d5")),
        b=rank(pl.col("volume") / pl.col("adv")),
        c=-pl.col("c10"),
        d=pl.col("s20"),
        e=(pl.col("close") - pl.col("floor")) / (pl.col("ceiling") - pl.col("floor")),
        f=rank(pl.col("m5")) - rank(pl.col("m60")),
        g=-rank(pl.col("c20")),
        h=rank(pl.col("d1")) * rank(pl.col("v1")),
    ).collect()
    return [result[c].to_numpy().reshape(shape) for c in result.columns]


def best(run, times: int) -> tuple[float, list[np.ndarray]]:
    seconds = []
    for _ in range(times):
        start = time.perf_counter()
        out = run()
        seconds.append(time.perf_counter() - start)
    return min(seconds), out


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--days", type=int, default=1250)
    parser.add_argument("--names", type=int, default=3000)
    parser.add_argument("--times", type=int, default=3)
    args = parser.parse_args()
    panel = data.synthetic(seed=1, days=args.days, names=args.names)
    shape = panel.close.shape
    arrays = dict(zip(data.FIELDS, panel.fields(), strict=True))
    frames = {k: pd.DataFrame(v) for k, v in arrays.items()}
    long = {"date": np.repeat(np.arange(shape[0]), shape[1]), "symbol": np.tile(np.arange(shape[1]), shape[0])}
    table = pl.DataFrame(long | {k: v.ravel() for k, v in arrays.items()}).with_columns(
        pl.col(list(data.FIELDS)).fill_nan(None)
    )
    plan = tickwork.Plan(FORMULAS)
    runs = {
        "tickwork": lambda: plan.evaluate(panel.fields()),
        "pandas": lambda: with_pandas(frames),
        "polars": lambda: with_polars(table.lazy(), shape),
    }
    threads = os.environ.get("RAYON_NUM_THREADS", "all")
    print(f"{len(FORMULAS)} formulas, {shape[0]} days x {shape[1]} instruments, best of {args.times}")
    print(f"tickwork and polars threads: {threads}; pandas uses one; {platform.machine()} {platform.system()}")
    print(f"pandas {pd.__version__}, polars {pl.__version__}, numpy {np.__version__}")
    ours = None
    for name, run in runs.items():
        seconds, out = best(run, args.times)
        if ours is None:
            ours = out
            print(f"{name}: {seconds:.3f} s")
            continue
        # The share of cells on which the two agree to 1e-6, a missing value agreeing with a missing one.
        close = [
            np.isclose(a, b, rtol=1e-6, atol=1e-6, equal_nan=True).mean() for a, b in zip(ours, out, strict=True)
        ]
        print(f"{name}: {seconds:.3f} s; agrees with tickwork on at least {min(close):.4%} of cells per formula")


if __name__ == "__main__":
    main()
