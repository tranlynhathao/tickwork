"""One-minute bars with measured costs: sessions stay apart, and the books say what a trade costs."""

import numpy as np
import pandas as pd

import tickwork
from tickwork import data, intraday, research

BARS, NAMES, DAYS = 60, 12, 4
FORMULAS = ["rank(-delta(close, 3))", "rank(volume / adv5)"]


def table(half_spread: float = 2.0) -> pd.DataFrame:
    rng = np.random.default_rng(3)
    rows = []
    for day in range(DAYS):
        minutes = pd.date_range(f"2019-0{day + 3}-27 09:30", periods=BARS, freq="min")
        price = 50 * np.exp(np.cumsum(1e-3 * rng.standard_normal((BARS, NAMES)), axis=0))
        for t, minute in enumerate(minutes):
            for n in range(NAMES):
                volume = 1000.0 * (1 + n) * rng.uniform(0.5, 1.5)
                rows.append(
                    {
                        "date": str(minute)[:16],
                        "symbol": f"S{n:02d}",
                        **dict.fromkeys(("open", "high", "low", "close", "vwap"), price[t, n]),
                        "volume": volume,
                        "half_spread": half_spread,
                        "walk_1k": half_spread,
                        "walk_10k": half_spread + 1,
                        "walk_100k": half_spread + 5,
                        "mean_half_spread": half_spread,
                        "depth": 5000.0,
                    }
                )
    return pd.DataFrame(rows)


def test_sessions_do_not_run_into_one_another():
    panel = data.from_table(table())
    assert panel.session.tolist() == [d for d in range(DAYS) for _ in range(BARS)]
    forward = research.forward_returns(panel.close, 1, session=panel.session)
    for day in range(DAYS):
        end = (day + 1) * BARS
        assert np.isnan(forward[end - 2 : end]).all()
        assert not np.isnan(forward[day * BARS : end - 2]).any()
    # A formula sees its own day only: the second day's signal is that of the second day alone.
    found = intraday.study(panel, FORMULAS)
    alone = tickwork.evaluate(FORMULAS, panel.rows(panel.session == 1))
    both = tickwork.evaluate(FORMULAS, panel.rows(panel.session <= 1))
    assert np.isnan(alone[0][:3]).all() and not np.isnan(both[0][BARS : BARS + 3]).any()
    assert len(found["formulas"][0]["gross"]) == DAYS


def test_costs_come_from_the_book_and_the_book_is_sold_at_the_close():
    panel = data.from_table(table())
    flat = np.zeros(BARS, bool)
    flat[-2:] = True
    measured = research.Measured(
        panel.measured["half_spread"][:BARS],
        intraday.SIZES,
        np.stack([panel.measured[f"walk_{s}"][:BARS] for s in ("1k", "10k", "100k")]),
        flat,
    )
    costs = research.Costs(capital=1e6, max_share=None, measured=measured)
    target = np.zeros((BARS, NAMES))
    target[:, 0], target[:, 1] = 0.001, -0.001  # $1,000 each
    forward = research.forward_returns(panel.close[:BARS], 1)
    some = np.ones((BARS, NAMES))
    done = research.execute(target, forward, some, some, costs)
    # Bought and sold short at the start, both closed out in the flat bars: four trades of $1,000.
    assert np.flatnonzero(done["traded"]).tolist() == [0, BARS - 2]
    np.testing.assert_allclose(done["traded"].sum(), 0.004)
    np.testing.assert_allclose(done["spread"].sum(), 0.004 * 2.0e-4)
    np.testing.assert_allclose(done["impact"], 0, atol=1e-15)
    # Ten times the size walks one basis point further.
    larger = research.execute(10 * target, forward, some, some, costs)
    np.testing.assert_allclose(larger["impact"].sum(), 0.04 * 1e-4)
    cost = measured.cost(np.full((BARS, NAMES), 5_500.0))
    np.testing.assert_allclose(cost, 2.5)


def test_the_report_says_what_the_costs_were(tmp_path):
    # One name is not quoted at all on the third day.
    frame = table()
    frame = frame[(frame["symbol"] != "S10") | ~frame["date"].str.startswith("2019-05")]
    # And one is called what a reader of CSV takes for a missing value.
    frame = frame.replace({"symbol": {"S11": "NA"}})
    path = tmp_path / "bars.csv"
    frame.to_csv(path, index=False)
    panel = data.load(str(path), universe=5)
    assert panel.symbols.tolist() == ["NA", *(f"S{n:02d}" for n in range(7, NAMES - 1))]
    found = intraday.study(panel, FORMULAS)
    assert len(found["combined"]["net"]) == DAYS - 1 and len(found["less"]["net"]) == DAYS - 2
    for row in found["formulas"]:
        assert np.isfinite(row["net"]).all()
        np.testing.assert_allclose(row["net"], row["gross"] - row["spread"] - row["impact"])
        assert (row["spread"] > 0).all()
    page = intraday.render(found)
    assert "paid per dollar" in page and "paid per dollar" in intraday.summary(found)
