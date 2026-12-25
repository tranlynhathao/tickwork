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


# Two amounts of money, one of them large enough for the trading limit to bind.
CHARGES = [{"capital": 1e6, "maxShare": 0.05}, {"capital": 5e7, "maxShare": 0.05}, {"capital": 1e7, "maxShare": 0}]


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

    charged = []
    signals = tickwork.evaluate(list(EXAMPLES.values()), panel)
    for params in CHARGES:
        costs = research.Costs(
            capital=params["capital"], max_share=params["maxShare"] if params["maxShare"] > 0 else None
        )
        for formula, signal in zip(EXAMPLES.values(), signals, strict=True):
            p = research.portfolio(research.weights(signal), panel, costs)
            spread = p["gross"] - p["spread"]
            yearly = {k: float(p[k].mean() * research.YEAR) for k in ("ideal", "net", *research.ITEMS)}
            curves = {"ideal": p["ideal"], "spread": spread, "impact": spread - p["impact"], "net": p["net"]}
            adv, sigma = research.liquidity(panel.close, panel.volume, panel.vwap, costs.window)
            forward = research.forward_returns(panel.close)
            less = research.cost_aware(research.weights(signal), forward, adv, sigma, costs)
            chosen = less.pop("chosen")
            # Both ways of trading from day 63, where the second may start.
            aware = {
                "stretches": len(chosen),
                "out": sum(width is None for width in chosen),
                **{
                    name: {
                        "curve": np.cumsum(book["net"][63:]).tolist(),
                        "net": float(book["net"][63:].mean() * research.YEAR),
                        "traded": float(book["traded"][63:].mean()),
                    }
                    for name, book in (("every", p), ("less", less))
                },
            }
            charged.append(
                {
                    "aware": aware,
                    "formula": formula,
                    "params": params,
                    "yearly": yearly,
                    "curve": {k: np.cumsum(v).tolist() for k, v in curves.items()},
                }
            )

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
        "costs": charged,
        "replays": replays,
    }
    (out / "expected.json").write_text(json.dumps(expected))


if __name__ == "__main__":
    main(Path(sys.argv[1]))
