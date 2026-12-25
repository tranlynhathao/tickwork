"""One page of HTML that says what a set of formulas would have been worth, and how far to believe it."""

import html
import math
from dataclasses import dataclass, field, replace

import numpy as np

import tickwork
from tickwork import research
from tickwork.data import Panel

CAPITALS = (1e5, 1e6, 1e7, 1e8)


@dataclass(frozen=True)
class Settings:
    delay: int = 1
    costs: research.Costs = field(default_factory=research.Costs)
    train: int = 252
    test: int = 63
    method: str = "ic"
    neutralize: bool = True
    blocks: int = 16


def study(
    panel: Panel,
    formulas: list[str],
    settings: Settings,
    ledger: research.Ledger,
    key: str,
    names: list[str] | None = None,
) -> dict:
    """Every number the report shows. With ``names``, the page calls the formulas by them and does not
    print their text."""
    signals = tickwork.evaluate(formulas, panel)
    neutral = settings.neutralize and panel.groups is not None
    if neutral:
        signals = [research.neutralize(s, panel.groups) for s in signals]
    close, delay, costs = panel.close, settings.delay, settings.costs
    forward = research.forward_returns(close, delay)
    adv, sigma = research.liquidity(close, panel.volume, panel.vwap, costs.window)
    rows, daily = [], []
    for label, formula, signal in zip(names or formulas, formulas, signals, strict=True):
        r = research.report(signal, close, delay)
        p = research.execute(research.weights(signal), forward, adv, sigma, costs)
        ledger.add(key, formula, r["sharpe_day"])
        daily.append(p["net"])
        rows.append({"formula": label, **r, "net_sharpe": research.annual_sharpe(p["net"])})

    methods, weights = {}, {}
    for method in research.METHODS:
        walked = research.walk_forward(signals, close, method, settings.train, settings.test, delay)
        weights[method] = walked["weights"]
        p = research.execute(walked["weights"], forward, adv, sigma, costs)
        # Days before the first fit hold nothing and are left out.
        p = {name: values[settings.train :] for name, values in p.items()}
        methods[method] = {
            **p,
            "gross_sharpe": research.annual_sharpe(p["ideal"]),
            "net_sharpe": research.annual_sharpe(p["net"]),
            "turnover": float(p["traded"].mean() / 2),
            "built": float(p["size"].mean()),
        }
    # The same weights traded with less money and with more.
    capacity = []
    for capital in CAPITALS:
        sized = replace(costs, capital=capital)
        p = research.execute(weights[settings.method], forward, adv, sigma, sized)
        net, size = p["net"][settings.train :], p["size"][settings.train :]
        capacity.append(
            {
                "capital": capital,
                "return": float(net.mean() * research.YEAR),
                "sharpe": research.annual_sharpe(net),
                "built": float(size.mean()),
            }
        )
    aware = _aware(weights[settings.method], forward, adv, sigma, settings)
    # The formulas tried on this data before, and the three ways of combining them, are all trials.
    tried = list(ledger.sharpes(key))
    tried += [
        m["net_sharpe"] / math.sqrt(research.YEAR) for m in methods.values() if math.isfinite(m["net_sharpe"])
    ]
    for row in rows:
        row["deflated"] = research.deflated_sharpe(row["returns"], np.array(tried))
    for m in methods.values():
        m["deflated"] = research.deflated_sharpe(m["net"], np.array(tried))

    overfit = None
    if len(formulas) > 1:
        overfit = research.probability_of_overfitting(np.column_stack(daily), settings.blocks)
    days, instruments = close.shape
    return {
        "days": days,
        "names": instruments,
        "from": str(panel.dates[0])[:10],
        "to": str(panel.dates[-1])[:10],
        "neutral": neutral,
        "settings": settings,
        "rows": rows,
        "methods": methods,
        "capacity": capacity,
        "aware": aware,
        "trials": len(tried),
        "overfit": overfit,
    }


def _aware(weights, forward, adv, sigma, s: Settings) -> dict | None:
    """The same weights traded at every change and only where it had paid, over the same days."""
    begin = s.train + s.test
    if len(weights) - s.delay - 1 <= begin + 1:
        return None
    blind = research.execute(weights, forward, adv, sigma, s.costs)
    aware = research.cost_aware(weights, forward, adv, sigma, s.costs, s.train, s.train, s.test, s.delay)
    chosen = aware.pop("chosen")
    return {
        "from": begin,
        "blind": {name: values[begin:] for name, values in blind.items()},
        "aware": {name: values[begin:] for name, values in aware.items()},
        "chosen": chosen,
    }


def _number(v: float, places: int = 2) -> str:
    return "n/a" if v is None or not math.isfinite(v) else f"{v:.{places}f}"


def _percent(v: float) -> str:
    return "n/a" if not math.isfinite(v) else f"{100 * v:.0f}%"


def _curves(lines: list[tuple[str, str, np.ndarray]], first: str, last: str) -> str:
    """Sums of daily returns as one SVG; each line is (class, name, returns)."""
    width, height, left, bottom = 900, 320, 52, 22
    sums = [np.cumsum(r) for _, _, r in lines]
    low = min(0.0, *(float(s.min()) for s in sums))
    high = max(0.0, *(float(s.max()) for s in sums))
    span = high - low or 1.0

    def y(v: float) -> float:
        return 8 + (high - v) / span * (height - bottom - 8)

    def path(values: np.ndarray) -> str:
        x = np.linspace(left, width - 4, len(values))
        return "M" + "L".join(f"{a:.1f},{y(b):.1f}" for a, b in zip(x, values, strict=True))

    step = next(s for s in (0.02, 0.05, 0.1, 0.2, 0.5, 1, 2, 5, 10) if span / s <= 6)
    parts = [f'<svg viewBox="0 0 {width} {height}" role="img" aria-label="Sum of daily returns over time">']
    for v in np.arange(math.ceil(low / step) * step, high + 1e-9, step):
        kind = "zero" if abs(v) < 1e-9 else "grid"
        parts.append(f'<line class="{kind}" x1="{left}" x2="{width - 4}" y1="{y(v):.1f}" y2="{y(v):.1f}"/>')
        parts.append(f'<text x="{left - 8}" y="{y(v) + 4:.1f}" text-anchor="end">{round(v * 100)}%</text>')
    parts.append(f'<text x="{left}" y="{height - 4}">{first}</text>')
    parts.append(f'<text x="{width - 4}" y="{height - 4}" text-anchor="end">{last}</text>')
    for (kind, _, _), values in zip(lines, sums, strict=True):
        parts.append(f'<path class="{kind}" d="{path(values)}"/>')
    parts.append("</svg>")
    key = "".join(f'<span><i class="{kind}"></i>{html.escape(name)}</span>' for kind, name, _ in lines)
    return "".join(parts) + f'<p class="key">{key}</p>'


def _money(v: float) -> str:
    return f"${v / 1e6:g} million" if v >= 1e6 else f"${v:,.0f}"


def _yearly(returns: np.ndarray) -> str:
    return f"{100 * float(np.mean(returns)) * research.YEAR:+.1f}%"


def _costs(main: dict, c: research.Costs, capacity: list[dict]) -> str:
    """Where the return goes, item by item, and what more or less money would have made of it."""
    widest = max(abs(float(np.mean(main[k]))) for k in ("ideal", "net", *research.ITEMS)) or 1.0

    def row(name: str, values: np.ndarray, kind: str, note: str = "") -> str:
        width = 100 * abs(float(np.mean(values))) / widest
        return (
            f"<tr><td>{name}<br><span class='soft'>{note}</span></td><td>{_yearly(values)}</td>"
            f"<td class='bar'><i class='{kind}' style='width:{width:.1f}%'></i></td></tr>"
        )

    notes = {
        "limit": "not limited"
        if c.max_share is None
        else f"no trade above {100 * c.max_share:g}% of the stock's usual day",
        "spread": f"{c.half_spread_bps:g} basis points on every trade",
        "impact": f"{c.impact:g} &times; daily volatility &times; &radic;(trade &divide; a usual day's value)",
        "borrow": f"{c.borrow_percent:g}% a year on what is sold short",
    }
    rows = row("Before costs", main["ideal"], "gross")
    for key, name in research.ITEMS.items():
        label = name.capitalize() if key != "limit" else "Held back by the trading limit"
        rows += row(label, -main[key], "other", notes[key])
    rows += row("<b>Left after all of it</b>", main["net"], "net")
    sizes = "".join(
        f"<tr><td>{_money(x['capital'])}{' (above)' if x['capital'] == c.capital else ''}</td>"
        f"<td>{100 * x['return']:+.1f}%</td><td>{_number(x['sharpe'])}</td><td>{_percent(x['built'])}</td></tr>"
        for x in capacity
    )
    return f"""<h2>Where the return goes</h2>
<p>A year of the walk-forward book, as shares of its {_money(c.capital)}. The sizes of the charges are assumptions; set your own.</p>
<div class="wide"><table class="costs">{rows}</table></div>
<p>The same choices with less money and with more: impact grows with the size of each trade, and the limit leaves more of the book unbuilt.</p>
<div class="wide"><table><tr><th>Capital</th><th>a year, after all costs</th><th>Sharpe</th><th>book built</th></tr>{sizes}</table></div>"""


def _trading_less(found: dict, last: str) -> str:
    """Three columns over the same days: before costs, after them, and after them when the book trades
    only where it had paid to."""
    a, s = found["aware"], found["settings"]
    if not a:
        return ""
    blind, aware, chosen = a["blind"], a["aware"], a["chosen"]

    def sharpe(r: np.ndarray) -> str:
        return _number(research.annual_sharpe(r))

    def row(name: str, cells: list[str]) -> str:
        return f"<tr><td>{name}</td>{''.join(f'<td>{c}</td>' for c in cells)}</tr>"

    def paid(key: str) -> list[str]:
        return ["", _yearly(-blind[key]), _yearly(-aware[key])]

    rows = (
        row("Return a year", [_yearly(blind["ideal"]), _yearly(blind["net"]), _yearly(aware["net"])])
        + row("Sharpe ratio", [sharpe(blind["ideal"]), sharpe(blind["net"]), sharpe(aware["net"])])
        + row("Half the spread", paid("spread"))
        + row("Price impact", paid("impact"))
        + row("Borrowing", paid("borrow"))
        + row(
            "Traded a day, of the capital",
            ["", _percent(float(blind["traded"].mean())), f"{100 * float(aware['traded'].mean()):.1f}%"],
        )
    )
    out = sum(c is None for c in chosen)
    widths = sorted({c for c in chosen if c is not None})
    used = (
        f", and otherwise took bands of {', '.join(f'{w:g}' for w in widths)} average positions" if widths else ""
    )
    lines = [
        ("gross", "before costs", blind["ideal"]),
        ("other", "after costs, trading every change", blind["net"]),
        ("net", "after costs, trading only where it had paid", aware["net"]),
    ]
    return f"""<h2>Trading less, knowing the costs</h2>
<p>A stock is now left alone while it is within a band of its target, the band wider where a trade costs more. Every
{s.test} days the width that made the most after costs on the days before is taken, and if none made anything the book is
closed and waits. Over these {len(chosen)} stretches it stayed out in {out}{used}.</p>
{_curves(lines, f"day {a['from'] + 1}", last)}
<div class="wide"><table><tr><th></th><th>before costs</th><th>after costs</th><th>after costs, trading less</th></tr>{rows}</table></div>"""


def _histogram(logits: np.ndarray) -> str:
    width, height, bottom = 900, 180, 22
    edge = max(1.0, float(np.abs(logits).max()))
    counts, edges = np.histogram(logits, bins=30, range=(-edge, edge))
    tall = counts.max() or 1
    parts = [
        f'<svg viewBox="0 0 {width} {height}" role="img" aria-label="Where the chosen formula ranks out of sample">'
    ]
    for count, a in zip(counts, edges[:-1], strict=True):
        x = (a + edge) / (2 * edge) * width
        h = count / tall * (height - bottom - 6)
        kind = "bad" if a < -1e-9 else "good"
        parts.append(
            f'<rect class="{kind}" x="{x + 1:.1f}" y="{height - bottom - h:.1f}" width="{width / 30 - 2:.1f}" height="{h:.1f}"/>'
        )
    parts.append(f'<line class="zero" x1="{width / 2}" x2="{width / 2}" y1="0" y2="{height - bottom}"/>')
    parts.append(f'<text x="0" y="{height - 4}">worse than the middle out of sample</text>')
    parts.append(f'<text x="{width}" y="{height - 4}" text-anchor="end">better than the middle</text></svg>')
    return "".join(parts)


STYLE = """
:root{color-scheme:light dark;--bg:#faf8f4;--ink:#17191e;--soft:#5d6370;--line:#ded9cf;--a:#0a7d4b;--b:#1f62c4;--c:#c4520c}
@media(prefers-color-scheme:dark){:root{--bg:#0b0e13;--ink:#ecedf0;--soft:#9aa2b1;--line:#29303b;--a:#3fe39b;--b:#5ba4ff;--c:#ff9642}}
body{margin:0 auto;max-width:62rem;padding:1.5rem 1rem 4rem;background:var(--bg);color:var(--ink);font:16px/1.5 system-ui,sans-serif}
h1{font-size:1.9rem;letter-spacing:-.02em;margin:.2rem 0 1rem}h2{margin:2.5rem 0 .5rem;font-size:1.25rem}
.lead{font-size:1.25rem;line-height:1.45}.soft,figcaption{color:var(--soft);font-size:.9rem}
svg{width:100%;height:auto;display:block}text{fill:var(--soft);font-size:12px}
line.grid{stroke:var(--line)}line.zero{stroke:var(--soft)}path{fill:none;stroke-width:2;vector-effect:non-scaling-stroke}
path.net{stroke:var(--a)}path.gross{stroke:var(--b)}path.other{stroke:var(--c)}rect.good{fill:var(--a)}rect.bad{fill:var(--c)}
.key{display:flex;flex-wrap:wrap;gap:1.2rem;color:var(--soft);font-size:.9rem}
.key i{display:inline-block;width:1.1rem;height:3px;margin-right:.4rem;vertical-align:middle}
i.net{background:var(--a)}i.gross{background:var(--b)}i.other{background:var(--c)}
.wide{overflow-x:auto}table{border-collapse:collapse;width:100%;font-variant-numeric:tabular-nums}
th,td{text-align:right;padding:.35rem .6rem;border-bottom:1px solid var(--line);white-space:nowrap}
th{color:var(--soft);font-weight:600;font-size:.85rem}th:first-child,td:first-child{text-align:left;padding-left:0}
td code{white-space:normal;font-size:.85rem}
table.costs td{white-space:normal}table.costs td.bar{width:45%}td.bar i{display:block;height:.8rem;border-radius:2px}
@media(max-width:34rem){table.costs td.bar{display:none}}
"""


def render(found: dict) -> str:
    s: Settings = found["settings"]
    main = found["methods"][s.method]
    over = found["overfit"]
    trials = found["trials"]
    lead = (
        f"Combined the way one could have traded them, these {len(found['rows'])} formulas earned a Sharpe ratio of "
        f"<b>{_number(main['gross_sharpe'])}</b> a year before costs and <b>{_number(main['net_sharpe'])}</b> after "
        f"them: {_yearly(main['ideal'])} a year became {_yearly(main['net'])}. After {trials} trials, the chance that the figure "
        f"after costs is real is <b>{_percent(main['deflated'])}</b>."
    )
    if over:
        lead += (
            f" Choosing the single best formula instead would disappoint: it lands in the lower half on the days "
            f"it was not chosen on in <b>{_percent(over['pbo'])}</b> of splits."
            if over["pbo"] >= 0.5
            else f" The formula that looks best on half the days falls in the lower half on the rest in "
            f"<b>{_percent(over['pbo'])}</b> of splits."
        )
    lines = [
        ("gross", "before costs", main["ideal"]),
        ("other", "after the trading limit and the spread", main["gross"] - main["spread"]),
        ("net", "after price impact and borrowing too", main["net"]),
    ]
    first = f"day {s.train + 1}"
    methods = "".join(
        f"<tr><td>{html.escape(research.METHODS[name])}{' (shown above)' if name == s.method else ''}</td>"
        f"<td>{_number(m['gross_sharpe'])}</td><td>{_number(m['net_sharpe'])}</td>"
        f"<td>{_percent(m['turnover'])}</td><td>{_percent(m['deflated'])}</td></tr>"
        for name, m in found["methods"].items()
    )
    rows = "".join(
        f"<tr><td><code>{html.escape(r['formula'])}</code></td><td>{_number(r['ic'], 4)}</td><td>{_number(r['ic_t'], 1)}</td>"
        f"<td>{_number(r['sharpe_day'] * math.sqrt(research.YEAR))}</td><td>{_number(r['net_sharpe'])}</td>"
        f"<td>{_percent(r['turnover'])}</td><td>{_percent(r['deflated'])}</td></tr>"
        for r in sorted(found["rows"], key=lambda r: -np.nan_to_num(r["net_sharpe"], nan=-1e9))
    )
    overfit = ""
    if over:
        overfit = f"""<h2>Is picking the best one overfitting?</h2>
<p>The days are cut into {s.blocks} runs. For each of the {over["splits"]:,} ways of taking half of them, the formula with
the best Sharpe ratio after costs on that half is looked up on the other half. It falls in the lower half there in
<b>{_percent(over["pbo"])}</b> of the splits (the probability of backtest overfitting), and loses money there in
{_percent(over["loss"])}. Near 0% the choice carries over; near 50% it is a coin toss.</p>
{_histogram(over["logits"])}"""
    neutral = "each day's group mean taken out" if found["neutral"] else "no group neutralisation"
    return f"""<!doctype html>
<html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<title>tickwork report</title><style>{STYLE}</style>
<p class="soft">tickwork report · {found["days"]} days of {found["names"]} instruments, {found["from"]} to {found["to"]}</p>
<h1>What these formulas were worth, and how far to believe it</h1>
<p class="lead">{lead}</p>
<h2>Walking forward</h2>
<p>Every {s.test} days the formulas were weighed again on the {s.train} days before, using only returns that had already
happened. A signal of one day is traded {s.delay} day later; long what ranks high, short what ranks low, one unit in all;
{neutral}.</p>
{_curves(lines, first, found["to"])}
{_costs(main, s.costs, found["capacity"])}
{_trading_less(found, found["to"])}
<h2>Three ways to weigh the formulas</h2>
<div class="wide"><table><tr><th>Formulas weighed</th><th>Sharpe before costs</th><th>after costs</th><th>turnover a day</th><th>real after {trials} trials</th></tr>{methods}</table></div>
{overfit}
<h2>Each formula on all the days</h2>
<p class="soft">On the whole sample, so these flatter: nothing here was chosen without seeing the days it is measured on.</p>
<div class="wide"><table><tr><th>Formula</th><th>IC</th><th>t</th><th>Sharpe before costs</th><th>after costs</th><th>turnover a day</th><th>real after {trials} trials</th></tr>{rows}</table></div>
<p class="soft">"Real after N trials" is the deflated Sharpe ratio of Bailey and López de Prado (2014): the probability that the true
ratio is above zero once the number of formulas tried, the skew and the fat tails are allowed for. Price impact is the square-root
law of Tóth et al., "Anomalous price impact and the critical nature of liquidity in financial markets" (2011), eq. 1, charged in full
on each day's trade. The weights of the formulas are fitted before costs.</p>
</html>
"""
