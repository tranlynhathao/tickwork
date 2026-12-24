"""Makes the two files the page reads: ``uv run python demo/build.py``."""

import json
import math
from pathlib import Path

import numpy as np

import tickwork
from tickwork import data, research
from tickwork.examples import EXAMPLES

HERE = Path(__file__).parent / "data"


def number(x: float, places: int = 4):
    return round(float(x), places) if math.isfinite(x) else None


def day() -> None:
    """One generated instrument, a market maker at the best price, and the state every few
    messages."""
    every, frames = 4, 1500
    raw = tickwork.generate(seed=11, instruments=1, messages=every * frames)
    run = tickwork.backtest(raw, strategy="maker", seed=1, size=200, limit=600, every=every, frames=frames)
    out = {"every": every, "frames": run["frames"], "fills": run["fills"], "orders": run["orders"]}
    (HERE / "day.json").write_text(json.dumps(out, separators=(",", ":")))
    print(f"day: {len(run['frames'])} frames, {len(run['fills'])} fills, digest {run['digest']}")


def formulas() -> None:
    panel = data.synthetic(seed=1, days=750, names=100)
    plan = tickwork.Plan(list(EXAMPLES.values()))
    reports = [research.report(s, panel.close) for s in plan.evaluate(panel.fields())]
    tried = np.array([r["sharpe_day"] for r in reports])
    rows = []
    for (name, formula), r in zip(EXAMPLES.items(), reports, strict=True):
        total = np.cumsum(r["returns"])
        rows.append(
            {
                "name": name,
                "formula": formula,
                "ic": number(r["ic"]),
                "ic_t": number(r["ic_t"], 1),
                "sharpe": number(r["sharpe_day"] * math.sqrt(research.YEAR), 2),
                "turnover": number(r["turnover"], 2),
                "deflated": number(research.deflated_sharpe(r["returns"], tried), 3),
                "decay": {h: number(v) for h, v in r["decay"].items()},
                "curve": [number(v) for v in total[::3]],
            }
        )
    out = {"days": 750, "names": 100, "written": plan.written, "computed": plan.nodes, "rows": rows}
    (HERE / "formulas.json").write_text(json.dumps(out, separators=(",", ":")))
    print(f"formulas: {len(rows)}")


if __name__ == "__main__":
    HERE.mkdir(exist_ok=True)
    day()
    formulas()
