import itertools

import numpy as np
import pytest

import tickwork
from tickwork import cli, data, research
from tickwork import report as reporting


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


def prices(returns: np.ndarray) -> np.ndarray:
    return 100 * np.cumprod(1 + returns, axis=0)


def planted(seed: int, days: int = 1200, names: int = 50):
    """Two independent signals that each move the return two days later, and one that does nothing."""
    rng = np.random.default_rng(seed)
    first, second, noise = rng.standard_normal((3, days, names))
    returns = 0.02 * rng.standard_normal((days, names))
    returns[2:] += 0.002 * first[:-2] + 0.002 * second[:-2]
    return [first, second, noise], prices(returns)


def test_neutralising_leaves_no_bet_between_groups():
    groups = np.array(["a", "a", "a", "b", "b", "c"])
    signal = np.random.default_rng(1).standard_normal((20, 6))
    signal[3, 1] = np.nan
    out = research.neutralize(signal, groups)
    for group in "abc":
        assert np.allclose(np.nansum(out[:, groups == group], axis=1), 0)
    only_group = np.tile([5.0, 5, 5, -1, -1, 9], (4, 1))
    assert np.allclose(research.neutralize(only_group, groups), 0)
    assert np.isnan(out[3, 1])


def test_costs_are_charged_on_what_is_traded():
    signal = np.array([[1.0, 0.0], [0.0, 1.0]] * 10)
    close = prices(np.random.default_rng(2).normal(0, 0.01, (20, 2)))
    p = research.portfolio(research.weights(signal), close, cost_bps=7)
    # Buying one unit from nothing, then turning the whole book over every day.
    assert np.allclose(p["traded"], [1.0] + [2.0] * (len(p["traded"]) - 1))
    assert np.allclose(p["gross"] - p["net"], 7e-4 * p["traded"])


def test_walk_forward_weighs_the_formulas_that_work():
    signals, close = planted(seed=5)
    flipped = [signals[0], -signals[1], signals[2]]
    for method in ("ic", "ridge"):
        walked = research.walk_forward(flipped, close, method, train=250, test=50)
        mean = walked["coefficients"].mean(axis=0)
        assert mean[0] > 0.3 and mean[1] < -0.3 and abs(mean[2]) < 0.15, (method, mean)
    together = research.walk_forward(signals, close, "ic", train=250, test=50)["weights"]
    alone = [research.portfolio(research.weights(s), close)["gross"][250:] for s in signals]
    combined = research.annual_sharpe(research.portfolio(together, close)["gross"][250:])
    assert combined > max(research.annual_sharpe(r) for r in alone)


@pytest.mark.parametrize("method", list(research.METHODS))
def test_walk_forward_does_not_look_ahead(method):
    signals, close = planted(seed=6, days=500, names=12)
    whole = research.walk_forward(signals, close, method, train=120, test=40)["weights"]
    for cut in (161, 300, 437):
        short = research.walk_forward([s[:cut] for s in signals], close[:cut], method, train=120, test=40)
        # The same to the last rounding: einsum may add a shorter block in another order.
        assert np.allclose(short["weights"], whole[:cut], rtol=0, atol=1e-12), cut
    assert np.allclose(np.abs(whole[120:]).sum(axis=1), 1)


def test_neutralising_finds_a_signal_hidden_under_a_group_bet():
    rng = np.random.default_rng(7)
    days, names = 800, 40
    groups = np.arange(names) % 4
    own = rng.standard_normal((days, names))
    returns = 0.01 * rng.standard_normal((days, names)) + 0.02 * rng.standard_normal((days, 4))[:, groups]
    returns[2:] += 0.002 * own[:-2]
    close = prices(returns)
    seen = own + 4 * rng.standard_normal((days, 4))[:, groups]
    before = research.report(seen, close)["ic"]
    after = research.report(research.neutralize(seen, groups), close)["ic"]
    assert after > 2 * before > 0


def test_overfitting_is_a_coin_toss_among_noise():
    found = [
        research.probability_of_overfitting(np.random.default_rng(seed).standard_normal((320, 20)), blocks=10)[
            "pbo"
        ]
        for seed in range(40)
    ]
    assert 0.35 < np.mean(found) < 0.65, np.mean(found)


def test_overfitting_is_rare_when_one_strategy_is_really_better():
    returns = np.random.default_rng(8).standard_normal((640, 20))
    returns[:, 3] += 0.3
    found = research.probability_of_overfitting(returns)
    assert found["pbo"] < 0.01 and found["splits"] == 12_870


def test_overfitting_is_certain_when_good_halves_must_be_paid_back():
    # Every column sums to nothing, so whatever did well on one half did badly on the other.
    returns = np.random.default_rng(9).standard_normal((320, 20))
    returns -= returns.mean(axis=0)
    assert research.probability_of_overfitting(returns, blocks=10)["pbo"] > 0.95


def test_overfitting_matches_a_direct_count():
    returns = np.random.default_rng(10).standard_normal((40, 5))
    found = research.probability_of_overfitting(returns, blocks=4)
    cut = returns.reshape(4, 10, 5)
    low = []
    for taken in itertools.combinations(range(4), 2):
        rest = [b for b in range(4) if b not in taken]
        parts = [cut[list(half)].reshape(20, 5) for half in (taken, rest)]
        inside, outside = [p.mean(axis=0) / p.std(axis=0, ddof=1) for p in parts]
        low.append(sorted(outside).index(outside[inside.argmax()]) + 1 <= 3)
    assert found["pbo"] == pytest.approx(np.mean(low))


def test_the_report_command_writes_a_page(tmp_path, monkeypatch, capsys):
    bars = tmp_path / "bars.parquet"
    data.synthetic(seed=1, days=400, names=30).table().to_parquet(bars, index=False)
    out = tmp_path / "report.html"
    monkeypatch.setattr(
        "sys.argv", ["tickwork", "report", str(bars), "--out", str(out), "--ledger", str(tmp_path / "tried")]
    )
    cli.main()
    page = out.read_text()
    assert "13 trials" in capsys.readouterr().out
    assert "probability of backtest overfitting" in page and "group mean taken out" in page
    assert page.count("<svg") == 2 and "nan" not in page.lower()


def test_a_report_by_name_does_not_print_the_formulas(tmp_path):
    panel = data.synthetic(seed=1, days=300, names=20)
    formulas = ["rank(-delta(close, 5))", "rank(volume / adv20)"]
    ledger = research.Ledger(str(tmp_path / "tried"))
    found = reporting.study(panel, formulas, reporting.Settings(), ledger, "key", ["first", "second"])
    page = reporting.render(found)
    assert "first" in page and "second" in page
    assert not any(f in page for f in formulas) and "delta(" not in page
