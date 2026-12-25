import numpy as np
import pytest

import tickwork
from tickwork import data, reference
from tickwork.examples import CHECKS


@pytest.fixture(scope="module")
def panel():
    return data.synthetic(seed=3, days=90, names=9)


@pytest.fixture(scope="module")
def results(panel):
    return dict(zip(CHECKS, tickwork.evaluate(CHECKS, panel), strict=True))


@pytest.mark.parametrize("formula", CHECKS)
def test_the_engine_agrees_with_pandas(panel, results, formula):
    want = reference.Reference(panel)(formula)
    same, worst = reference.agreement(results[formula], want)
    assert same, f"largest relative difference {worst}"


def test_nothing_looks_ahead(panel, results):
    cut = 60
    short = data.Panel(panel.dates[:cut], panel.symbols, *(f[:cut] for f in panel.fields()))
    for formula, got in zip(CHECKS, tickwork.evaluate(CHECKS, short), strict=True):
        assert np.array_equal(got, results[formula][:cut], equal_nan=True), formula


def test_shared_parts_are_computed_once():
    plan = tickwork.Plan(["rank(close) + 1", "rank(close) * 2"])
    assert plan.nodes < plan.written


@pytest.mark.parametrize("formula", ["rank(", "foo(close)", "delay(close, volume)", "cap"])
def test_mistakes_are_refused(formula):
    with pytest.raises(ValueError):
        tickwork.Plan([formula])


def test_swinging_bars_give_values_to_short_ranks_of_slow_averages():
    formula = "ts_rank(decay_linear(ts_argmax(correlation(ts_rank(close, 7), ts_rank(adv60, 4), 3), 12), 14), 13)"
    plain, swinging = data.synthetic(7, 300, 8), data.swinging(days=300, names=8)
    share = [np.isfinite(tickwork.evaluate([formula], p)[0][100:]).mean() for p in (plain, swinging)]
    assert share[1] > 0.3 and share[1] > 20 * share[0], share
    same, _ = reference.agreement(
        tickwork.evaluate([formula], swinging)[0], reference.Reference(swinging)(formula)
    )
    assert same
