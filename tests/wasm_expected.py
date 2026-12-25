"""What the native engine gives, for tests/wasm_parity.mjs to hold the WebAssembly one against:
``uv run python tests/wasm_expected.py DIR``."""

import json
import math
import sys
from pathlib import Path

import numpy as np

import tickwork
from tickwork import data, research
from tickwork.examples import CHECKS, EXAMPLES

# The page's day: seed, messages and microseconds between them.
DAY = {"seed": 11, "messages": 12_000, "gap_us": 20_000}
REPLAYS = [
    {"strategy": 0, "size": 200, "limit": 600, "back": 0, "feedUs": 20, "orderUs": 30},
    {"strategy": 0, "size": 200, "limit": 600, "back": 1, "feedUs": 20, "orderUs": 200_000},
    {"strategy": 1, "size": 100, "limit": 500, "back": 0, "feedUs": 1_000, "orderUs": 1_000},
]


def finite(v: float) -> float | None:
    return float(v) if math.isfinite(v) else None


def main(out: Path) -> None:
    panel = data.synthetic(seed=1, days=750, names=100)
    np.stack(tickwork.evaluate(CHECKS, panel)).astype("<f8").tofile(out / "signals.f64")

    reports = [research.report(s, panel.close) for s in tickwork.evaluate(list(EXAMPLES.values()), panel)]
    tried = np.array([r["sharpe_day"] for r in reports if math.isfinite(r["sharpe_day"])])
    scores = [
        {
            **{key: finite(r[key]) for key in ("ic", "ic_t", "sharpe_day", "turnover")},
            "deflated": finite(research.deflated_sharpe(r["returns"], tried)),
            "decay": [finite(v) for v in r["decay"].values()],
            "curve": [finite(v) for v in np.cumsum(r["returns"])],
        }
        for r in reports
    ]

    raw = tickwork.generate(
        seed=DAY["seed"], instruments=1, messages=DAY["messages"], gap_ns=DAY["gap_us"] * 1_000
    )
    replays = []
    for p in REPLAYS:
        run = tickwork.backtest(
            raw,
            strategy=("maker", "imbalance")[p["strategy"]],
            seed=1,
            size=p["size"],
            limit=p["limit"],
            back=p["back"],
            feed_ns=p["feedUs"] * 1_000,
            order_ns=p["orderUs"] * 1_000,
        )
        replays.append(
            {
                "params": p,
                "digest": run["digest"],
                "orders": run["orders"],
                "fills": len(run["fills"]),
                "value": run["value"],
                "fees": run["fees"],
            }
        )
    expected = {
        "day": DAY,
        "checks": CHECKS,
        "examples": list(EXAMPLES.values()),
        "scores": scores,
        "replays": replays,
    }
    (out / "expected.json").write_text(json.dumps(expected))


if __name__ == "__main__":
    main(Path(sys.argv[1]))
