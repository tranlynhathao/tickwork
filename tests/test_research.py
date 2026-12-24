import numpy as np

import tickwork
from tickwork import data, research


def test_a_signal_that_knows_the_future_scores_one():
    close = data.synthetic(seed=1, days=80, names=12).close
    truth = research.forward_returns(close, delay=1)
    ic = research.rank_ic(truth, truth)
    assert np.allclose(ic[~np.isnan(ic)], 1.0)
    assert research.report(truth, close)["sharpe_day"] > 1


def test_more_tries_make_a_result_count_for_less():
    rng = np.random.default_rng(0)
    returns = rng.normal(0.001, 0.01, 500)
    few = research.deflated_sharpe(returns, rng.normal(0, 0.05, 2))
    many = research.deflated_sharpe(returns, rng.normal(0, 0.05, 2000))
    assert many < few


def test_the_ledger_counts_each_formula_once(tmp_path):
    path = str(tmp_path / "trials.jsonl")
    ledger = research.Ledger(path)
    ledger.add("d", "rank(close)", 0.1)
    ledger.add("d", "Rank( close )", 0.1)
    ledger.add("d", "rank(open)", 0.2)
    ledger.add("other", "rank(open)", 0.3)
    assert len(research.Ledger(path).sharpes("d")) == 2


def test_a_backtest_repeats_from_its_seed():
    day = tickwork.generate(seed=2, instruments=1, messages=20_000)
    one, two = (tickwork.backtest(day, seed=4) for _ in range(2))
    assert one == two and one["fills"]
    cash = -sum(side * price * shares for _, _, side, price, shares, _ in one["fills"]) - one["fees"]
    assert cash == one["cash"]
