from dataclasses import replace

import numpy as np
import pytest

import tickwork
from tickwork import data, paper, reference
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
    cut_fields = {f: getattr(panel, f)[:cut] for f in data.FIELDS}
    short = replace(panel, dates=panel.dates[:cut], cap=panel.cap[:cut], **cut_fields)
    for formula, got in zip(CHECKS, tickwork.evaluate(CHECKS, short), strict=True):
        assert np.array_equal(got, results[formula][:cut], equal_nan=True), formula


def test_shared_parts_are_computed_once():
    plan = tickwork.Plan(["rank(close) + 1", "rank(close) * 2"])
    assert plan.nodes < plan.written


@pytest.mark.parametrize(
    "formula",
    ["rank(", "foo(close)", "delay(close, volume)", "rank(sector)", "indneutralize(close, volume)"],
)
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


def test_classes_come_from_the_data_and_a_missing_one_stays_missing():
    bars = data.synthetic(seed=3, days=30, names=10)
    table = bars.table()
    table.loc[table.symbol == "S0007", "sector"] = None
    panel = data.from_table(table)
    assert np.array_equal(panel.subindustry, bars.subindustry) and np.allclose(panel.cap, bars.cap, equal_nan=True)
    neutral, value = tickwork.evaluate(["indneutralize(close, sector)", "cap"], panel)
    assert np.isnan(neutral[:, 7]).all() and np.array_equal(value, panel.cap, equal_nan=True)
    # S0000 and S0005 are a sector of their own on ten stocks.
    pair = neutral[-1, [0, 5]]
    assert pair[0] == -pair[1] != 0

    bare = data.from_table(table.drop(columns=["sector", "industry", "subindustry", "cap"]))
    with pytest.raises(ValueError, match="does not have"):
        tickwork.evaluate(["indneutralize(close, industry)"], bare)


def test_formulas_that_need_absent_inputs_are_left_out(monkeypatch):
    made_up = {1: "rank(close)", 2: "indneutralize(close, IndClass.sector)", 3: "rank(cap)"}
    monkeypatch.setattr(paper, "read", lambda: made_up)
    bars = data.synthetic(seed=3, days=30, names=5)
    assert list(paper.formulas(bars)) == ["alpha001", "alpha002", "alpha003"]
    assert list(paper.formulas(replace(bars, groups=None))) == ["alpha001", "alpha003"]
    assert list(paper.formulas(replace(bars, cap=None))) == ["alpha001", "alpha002"]
