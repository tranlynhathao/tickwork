"""Formulas on one-minute bars read off the order books, traded with the costs those books showed.

Each session stands alone: a formula looks back only within its day, no return runs overnight, and
whatever is held is sold in the last minute. The combined book weighs the formulas on one day and
trades them the next."""

import html
import math

import numpy as np

import tickwork
from tickwork import research
from tickwork.data import Panel
from tickwork.report import STYLE

SIZES = (1e3, 1e4, 1e5)


def study(
    panel: Panel,
    formulas: list[str],
    capital: float = 1e6,
    delay: int = 1,
    names: list[str] | None = None,
) -> dict:
    """Every number the report shows. With ``names``, formulas are called by them."""
    session = panel.session
    lengths = np.bincount(session)
    if len(lengths) < 3 or len(set(lengths.tolist())) != 1:
        raise ValueError("needs at least three sessions of the same number of bars")
    bars, days = int(lengths[0]), len(lengths)
    each_day = [panel.rows(session == day) for day in range(days)]
    evaluated = [tickwork.evaluate(formulas, part) for part in each_day]
    signals = [np.concatenate([found[k] for found in evaluated]) for k in range(len(formulas))]
    liquid = [research.liquidity(p.close, p.volume, p.vwap, research.Costs().window) for p in each_day]
    adv, sigma = (np.concatenate([x[i] for x in liquid]) for i in (0, 1))
    forward = research.forward_returns(panel.close, delay, session=session)
    measured = research.Measured(
        panel.measured["half_spread"],
        SIZES,
        np.stack([panel.measured[f"walk_{size}"] for size in ("1k", "10k", "100k")]),
        np.isnan(forward).all(axis=1),
    )
    costs = research.Costs(capital=capital, borrow_percent=0.0, measured=measured)

    def daily(values: np.ndarray) -> np.ndarray:
        return values.reshape(days, bars).sum(axis=1)

    def book(weights: np.ndarray) -> dict:
        traded = research.execute(weights, forward, adv, sigma, costs)
        return {name: daily(traded[name]) for name in ("gross", "spread", "impact", "net", "traded")}

    rows = [
        {"formula": label, **book(research.weights(signal))}
        for label, signal in zip(names or formulas, signals, strict=True)
    ]
    walked = research.walk_forward(signals, panel.close, "ic", bars, bars, delay, session=session)
    combined = {name: values[1:] for name, values in book(walked["weights"]).items()}
    aware = research.cost_aware(walked["weights"], forward, adv, sigma, costs, bars, bars, bars, delay)
    less = {name: daily(aware[name])[2:] for name in ("gross", "spread", "impact", "net", "traded")}

    market = []
    for part in each_day:
        spread = _by_name(part.measured["mean_half_spread"])
        market.append(
            {
                "day": str(part.dates[0])[:10],
                "half_spread": np.percentile(spread, (10, 50, 90)),
                "depth": float(np.median(_by_name(part.measured["depth"]))),
                **{
                    f"walk_{size}": float(np.nanmedian(part.measured[f"walk_{size}"]))
                    for size in ("1k", "10k", "100k")
                },
            }
        )
    return {
        "days": days,
        "bars": bars,
        "names": len(panel.symbols),
        "capital": capital,
        "formulas": rows,
        "combined": combined,
        "less": less,
        "stayed_out": sum(width is None for width in aware["chosen"]),
        "blocks": len(aware["chosen"]),
        "market": market,
    }


def _by_name(values: np.ndarray) -> np.ndarray:
    """Each name's mean over a session, without those that were never quoted in it."""
    return np.nanmean(values[:, ~np.isnan(values).all(axis=0)], axis=0)


def _per_dollar(book: dict) -> tuple[float, float]:
    """Basis points earned before costs, and paid, for each dollar traded."""
    traded = float(np.sum(book["traded"]))
    if traded == 0:
        return math.nan, math.nan
    return (
        float(np.sum(book["gross"])) / traded * 1e4,
        float(np.sum(book["spread"] + book["impact"])) / traded * 1e4,
    )


def _tables(found: dict) -> list[tuple[str, list[str], list[list[str]]]]:
    """Title, column names and rows: the same for the page and the printout."""

    def percent(v: float) -> str:
        return f"{100 * v:+.2f}%"

    market = [
        [
            m["day"],
            f"{m['half_spread'][1]:.2f}",
            f"{m['half_spread'][0]:.2f} to {m['half_spread'][2]:.2f}",
            f"{m['depth']:,.0f}",
            f"{m['walk_1k']:.2f}",
            f"{m['walk_10k']:.2f}",
            f"{m['walk_100k']:.2f}",
        ]
        for m in found["market"]
    ]

    def by_day(book: dict, first: int) -> list[list[str]]:
        out = []
        for i, gross in enumerate(book["gross"]):
            one = {name: values[i : i + 1] for name, values in book.items()}
            earned, paid = _per_dollar(one)
            out.append(
                [
                    found["market"][first + i]["day"],
                    percent(gross),
                    percent(-book["spread"][i]),
                    percent(-book["impact"][i]),
                    percent(book["net"][i]),
                    f"{book['traded'][i]:.1f}",
                    "-" if math.isnan(earned) else f"{earned:+.3f}",
                    "-" if math.isnan(paid) else f"{paid:.3f}",
                ]
            )
        return out

    day_columns = [
        "day",
        "before costs",
        "half spread",
        "walking the book",
        "left",
        "traded, times capital",
        "earned per dollar, bp",
        "paid per dollar, bp",
    ]
    each = []
    for row in found["formulas"]:
        earned, paid = _per_dollar(row)
        each.append(
            [
                row["formula"],
                "-" if math.isnan(earned) else f"{earned:+.3f}",
                "-" if math.isnan(paid) else f"{paid:.3f}",
                f"{int(np.sum(row['gross'] > 0))} of {found['days']}",
                percent(float(np.mean(row["gross"]))),
                percent(float(np.mean(row["net"]))),
                f"{float(np.mean(row['traded'])):.1f}",
            ]
        )
    return [
        (
            "What the books showed: medians over the names, basis points of the midpoint",
            [
                "day",
                "half spread",
                "10th to 90th name",
                "dollars at the best",
                "take $1k",
                "take $10k",
                "take $100k",
            ],
            market,
        ),
        ("The formulas combined, weighed on the day before", day_columns, by_day(found["combined"], 1)),
        ("The same, trading only where it had paid", day_columns, by_day(found["less"], 2)),
        (
            "Each formula by itself, all days, a day on average",
            [
                "formula",
                "earned per dollar, bp",
                "paid per dollar, bp",
                "days it earned",
                "before costs a day",
                "left a day",
                "traded",
            ],
            each,
        ),
    ]


def verdict(found: dict) -> str:
    """What these days can say and what they cannot, from the numbers."""
    combined = found["combined"]
    earned, paid = _per_dollar(combined)
    days = len(combined["gross"])
    up = int(np.sum(combined["gross"] > 0))
    mean = float(np.mean(combined["gross"]))
    error = float(np.std(combined["gross"], ddof=1) / math.sqrt(days))
    cheapest = min(m["half_spread"][1] for m in found["market"])
    out = (
        f"Over {days} days traded, the combined book earned {earned:+.3f} basis points before costs "
        f"on each dollar traded and paid {paid:.3f}. It was ahead before costs on {up} of the {days} days, "
        f"on average {100 * mean:+.2f}% of the capital a day with a standard error of {100 * error:.2f}%. "
    )
    if paid > earned:
        ratio = (
            f"they are {paid / earned:.0f} times what it earned"
            if earned > 0
            else "the formulas earned nothing against them"
        )
        out += (
            f"The costs can be relied on: they are read off every minute of every name, and {ratio}. "
            f"The typical half spread of the most liquid day, {cheapest:.2f} basis points, is already "
            f"{'more' if cheapest > earned else 'less'} than what a dollar traded earned. "
        )
    else:
        out += "It earned more than it paid, which seven days spread over a year cannot tell from luck. "
    always = sum(int(np.sum(row["gross"] > 0)) == found["days"] for row in found["formulas"])
    out += (
        f"Of {len(found['formulas'])} formulas taken one by one, {always} earned before costs on all "
        f"{found['days']} days; a coin tossed each day would give about "
        f"{len(found['formulas']) / 2 ** found['days']:.1f} such. "
    )
    out += (
        f"Whether the small return before costs is real cannot be told from {found['days']} days picked by what "
        "NASDAQ happens to publish: they say nothing about other regimes, and the day-to-day spread above is the "
        "whole of the evidence. The orders are assumed to trade at once against what is shown; waiting at the "
        "best price would pay less and fill less, and neither that nor the price's answer to the trade is here."
    )
    return out


def summary(found: dict) -> str:
    """The tables as text."""
    out = [
        f"{found['days']} days of {found['bars']} one-minute bars, {found['names']} names, "
        f"capital ${found['capital']:,.0f}"
    ]
    for title, columns, rows in _tables(found):
        widths = [max(len(str(r[i])) for r in [columns, *rows]) for i in range(len(columns))]
        widths[0] = min(widths[0], 44)
        out.append(f"\n## {title}")
        for row in [columns, *rows]:
            out.append(
                "  ".join(
                    f"{str(cell)[:w]:<{w}}" if i == 0 else f"{cell:>{w}}"
                    for i, (cell, w) in enumerate(zip(row, widths, strict=True))
                )
            )
    out.append(f"\nstayed out in {found['stayed_out']} of {found['blocks']} stretches when allowed to trade less")
    out.append(f"\n{verdict(found)}")
    return "\n".join(out)


def render(found: dict) -> str:
    def table(columns: list[str], rows: list[list[str]]) -> str:
        head = "".join(f"<th>{html.escape(c)}</th>" for c in columns)
        body = "".join(f"<tr>{''.join(f'<td>{html.escape(str(c))}</td>' for c in row)}</tr>" for row in rows)
        return f'<div class="wide"><table><tr>{head}</tr>{body}</table></div>'

    parts = "".join(
        f"<h2>{html.escape(title)}</h2>{table(columns, rows)}" for title, columns, rows in _tables(found)
    )
    first, last = found["market"][0]["day"], found["market"][-1]["day"]
    return f"""<!doctype html>
<html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<title>tickwork report, one-minute bars</title><style>{STYLE}</style>
<p class="soft">tickwork report · {found["days"]} sessions from {first} to {last},
{found["names"]} names, one-minute bars</p>
<h1>What these formulas were worth at the costs the order books showed</h1>
<p class="lead">{html.escape(verdict(found))}</p>
{parts}
<p class="soft">Bars are of midpoints; a signal of one minute is traded the next. Nothing is carried over
night. The cost of a trade is the measured half spread and what its size would have walked further into the
displayed book, straight lines between $1,000, $10,000 and $100,000. No trade is above 5% of what the stock
usually trades in a minute.</p>
</html>
"""
