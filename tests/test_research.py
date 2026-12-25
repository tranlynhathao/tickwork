import itertools
import math
import re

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


def test_every_cost_by_hand():
    """Two stocks that each trade 10 million dollars and move 2% a day, a book of 1 million: the
    limit of 5% of a day is half a unit of weight."""
    target = np.array([[0.5, -0.5], [0.5, -0.5], [-0.5, 0.5], [-0.5, 0.5]])
    forward = np.array([[0.01, -0.01], [0.0, 0.0], [0.02, 0.04], [0.03, 0.01]])
    adv, sigma = np.full((4, 2), 1e7), np.full((4, 2), 0.02)
    costs = research.Costs(capital=1e6, half_spread_bps=10, impact=1.0, borrow_percent=2.52, max_share=0.05)
    out = research.execute(target, forward, adv, sigma, costs)
    # Built on the first day; on the third the limit lets through only half of the reversal.
    assert np.allclose(out["traded"], [1.0, 0, 1.0, 1.0])
    assert np.allclose(out["size"], [1.0, 1.0, 0, 1.0])
    assert np.allclose(out["spread"], [0.001, 0, 0.001, 0.001])
    # Each trade is half a unit, 500,000 dollars, a twentieth of a day: 0.5 * 0.02 * sqrt(0.05) twice.
    charge = 2 * 0.5 * 0.02 * math.sqrt(0.05)
    assert np.allclose(out["impact"], [charge, 0, charge, charge])
    assert np.allclose(out["borrow"], [0.00005, 0.00005, 0, 0.00005])  # 2.52% / 252 on half a unit
    assert np.allclose(out["ideal"], [0.01, 0, 0.01, -0.01])
    assert np.allclose(out["gross"], [0.01, 0, 0, -0.01])
    assert np.allclose(out["limit"], [0, 0, 0.01, 0])
    paid = out["limit"] + out["spread"] + out["impact"] + out["borrow"]
    assert np.allclose(out["net"], out["ideal"] - paid)


def test_impact_grows_with_the_square_root_of_the_money():
    panel = data.synthetic(seed=4, days=120, names=15)
    w = research.weights(research.forward_returns(panel.close, 2))
    one, four = (research.portfolio(w, panel, research.Costs(capital=c, max_share=None)) for c in (1e6, 4e6))
    assert np.allclose(four["impact"], 2 * one["impact"]) and one["impact"].sum() > 0
    for same in ("ideal", "spread", "borrow", "gross"):
        assert np.allclose(one[same], four[same]), same


def test_without_charges_the_book_is_the_target():
    panel = data.synthetic(seed=4, days=120, names=15)
    w = research.weights(panel.close / np.vstack([panel.close[:1], panel.close[:-1]]))
    free = research.Costs(half_spread_bps=0, impact=0, borrow_percent=0, max_share=None)
    out = research.portfolio(w, panel, free)
    assert np.allclose(out["net"][20:], out["ideal"][20:])


def test_liquidity_looks_only_back():
    days = 60
    close = 100 * np.cumprod(np.where(np.arange(days) % 2 == 0, 1.01, 0.99))[:, None]
    volume, vwap = np.full((days, 1), 3000.0), np.full((days, 1), 50.0)
    adv, sigma = research.liquidity(close, volume, vwap)
    assert np.isnan(adv[:4]).all() and np.allclose(adv[4:], 150_000)
    # Ten days of +1% and ten of -1%.
    assert np.isnan(sigma[:5]).all() and np.allclose(sigma[20:], 0.01 * math.sqrt(20 / 19))
    short = research.liquidity(close[:31], volume[:31], vwap[:31])
    assert np.allclose(short[1], sigma[:31], equal_nan=True)


def test_a_band_by_hand():
    """A position is left alone inside its band and brought to the band's edge outside it."""
    target = np.array([[0.5, -0.5], [0.45, -0.45], [-0.5, 0.5], [-0.5, 0.5]])
    ones = np.ones((4, 2))
    free = research.Costs(half_spread_bps=0, impact=0, borrow_percent=0, max_share=None)
    out = research.execute(target, 0 * ones, 1e9 * ones, 0.02 * ones, free, band=0.1 * ones)
    assert np.allclose(out["size"], [0.8, 0.8, 0.8, 0.8])
    assert np.allclose(out["traded"], [0.8, 0.0, 1.6, 0.0])


def test_the_band_is_wider_where_trading_costs_more():
    adv, sigma = np.array([[1e6, 4e6]]), np.full((1, 2), 0.02)
    flat = research.Costs(capital=2e4, half_spread_bps=10, impact=0)
    assert np.allclose(research.band_shape(adv, sigma, flat), 0.5)
    # A trade of 10,000 dollars is 1% of one stock's day and 0.25% of the other's: 20 and 10 basis
    # points of impact on top of no spread.
    root = research.Costs(capital=2e4, half_spread_bps=0, impact=1)
    assert np.allclose(research.band_shape(adv, sigma, root), [[2 / 3, 1 / 3]])


def aware(signal: np.ndarray, close: np.ndarray, costs: research.Costs):
    """The cost-blind and the cost-aware book of one signal, with equal trading days for all."""
    adv, sigma = np.full(close.shape, 1e9), np.full(close.shape, 0.02)
    w, forward = research.weights(signal), research.forward_returns(close)
    blind = research.execute(w, forward, adv, sigma, costs)
    return blind, research.cost_aware(w, forward, adv, sigma, costs, train=250, test=50)


def test_a_strong_effect_is_still_traded_and_still_pays():
    signals, close = planted(seed=11, days=900, names=40)
    costs = research.Costs(half_spread_bps=5, impact=0.1)
    blind, chosen = aware(signals[0], close, costs)
    assert None not in chosen["chosen"]
    assert chosen["net"][50:].mean() > 0.001 and chosen["net"][50:].mean() >= blind["net"][50:].mean()


def test_noise_is_hardly_traded():
    """A width can still look good on past days by luck, so this is a share, not zero."""
    shares = []
    for seed in range(20):
        rng = np.random.default_rng(seed)
        signal, returns = rng.standard_normal((900, 40)), 0.02 * rng.standard_normal((900, 40))
        blind, chosen = aware(signal, prices(returns), research.Costs(half_spread_bps=5, impact=0.1))
        shares.append(chosen["traded"].sum() / blind["traded"].sum())
        assert chosen["net"].sum() > blind["net"].sum(), seed
    assert np.mean(shares) < 0.03 and max(shares) < 0.1


def test_the_choice_of_band_does_not_look_ahead():
    signals, close = planted(seed=12, days=500, names=20)
    w, forward = research.weights(signals[0]), research.forward_returns(close)
    adv, sigma = np.full(close.shape, 1e9), np.full(close.shape, 0.02)
    costs = research.Costs(half_spread_bps=15, impact=0.1)
    whole = research.cost_aware(w, forward, adv, sigma, costs, train=120, test=40)
    for cut in (201, 333):
        short = research.cost_aware(
            w[:cut], research.forward_returns(close[:cut]), adv[:cut], sigma[:cut], costs, train=120, test=40
        )
        days = cut - 2
        assert np.allclose(short["traded"][:days], whole["traded"][:days], rtol=0, atol=1e-12), cut


def test_walk_forward_weighs_the_formulas_that_work():
    signals, close = planted(seed=5)
    flipped = [signals[0], -signals[1], signals[2]]
    for method in ("ic", "ridge"):
        walked = research.walk_forward(flipped, close, method, train=250, test=50)
        mean = walked["coefficients"].mean(axis=0)
        assert mean[0] > 0.3 and mean[1] < -0.3 and abs(mean[2]) < 0.15, (method, mean)
    together = research.walk_forward(signals, close, "ic", train=250, test=50)["weights"]
    forward = research.forward_returns(close)
    earned = lambda w: np.sum(w * np.nan_to_num(forward), axis=1)[250:-2]  # noqa: E731
    alone = [earned(research.weights(s)) for s in signals]
    combined = research.annual_sharpe(earned(together))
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
    assert "Trading less, knowing the costs" in page
    assert page.count("<svg") == 3 and not re.search(r"\bnan\b", page.lower())
    assert all(x in page for x in ("Where the return goes", "Price impact", "Borrowing", "$100 million"))


def test_a_report_by_name_does_not_print_the_formulas(tmp_path):
    panel = data.synthetic(seed=1, days=300, names=20)
    formulas = ["rank(-delta(close, 5))", "rank(volume / adv20)"]
    ledger = research.Ledger(str(tmp_path / "tried"))
    found = reporting.study(panel, formulas, reporting.Settings(), ledger, "key", ["first", "second"])
    page = reporting.render(found)
    assert "first" in page and "second" in page
    assert not any(f in page for f in formulas) and "delta(" not in page
