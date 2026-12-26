"""``tickwork sample | eval | report | backtest | paper``."""

import argparse
import hashlib
import math
import sys
import time
from pathlib import Path

import tickwork
from tickwork import data, intraday, paper, research
from tickwork import report as reporting
from tickwork.examples import EXAMPLES


def _fingerprint(panel: data.Panel) -> str:
    return hashlib.sha256(panel.close.tobytes()).hexdigest()[:16]


def _score(args, panel: data.Panel, formulas: list[str]) -> None:
    start = time.perf_counter()
    plan = tickwork.Plan(formulas)
    signals = plan.evaluate(panel.fields(), panel.extra())
    seconds = time.perf_counter() - start
    ledger, key = research.Ledger(args.ledger), _fingerprint(panel)
    reports = [research.report(s, panel.close, args.delay) for s in signals]
    for formula, r in zip(formulas, reports, strict=True):
        ledger.add(key, formula, r["sharpe_day"])
    tried = ledger.sharpes(key)
    days, names = panel.close.shape
    print(
        f"{days} days, {names} instruments; {plan.written} operations written, {plan.nodes} computed, "
        f"{seconds:.3f} s"
    )
    print(f"{'IC':>8} {'t':>6} {'Sharpe/yr':>9} {'turnover':>8} {'deflated':>8}  IC after 1, 2, 5, 10 days")
    for formula, r in zip(formulas, reports, strict=True):
        dsr = research.deflated_sharpe(r["returns"], tried)
        decay = " ".join(f"{v:+.3f}" for v in r["decay"].values())
        print(
            f"{r['ic']:+8.4f} {r['ic_t']:+6.1f} {r['sharpe_day'] * math.sqrt(research.YEAR):+9.2f} "
            f"{r['turnover']:8.2f} {dsr:8.3f}  {decay}  {formula[:60]}"
        )
    print(
        f"\n{len(tried)} formulas have been tried on this data. 'deflated' is the probability that the Sharpe "
        "ratio is real after\nallowing for that many tries; below 0.95 it is not told apart from luck. "
        "No costs are counted."
    )


def _report(args) -> None:
    panel = data.load(args.data, args.universe)
    # The paper's formulas are WorldQuant's: the page gives their numbers, not their text.
    named = paper.formulas(panel) if args.paper else None
    formulas = list(named.values()) if named else args.formula or list(EXAMPLES.values())
    settings = reporting.Settings(
        delay=args.delay,
        costs=research.Costs(
            capital=args.capital,
            half_spread_bps=args.half_spread_bps,
            impact=args.impact,
            borrow_percent=args.borrow,
            max_share=args.max_share / 100 if args.max_share > 0 else None,
        ),
        train=args.train,
        test=args.test,
        method=args.method,
        neutralize=not args.no_neutralize,
    )
    ledger, key = research.Ledger(args.ledger), _fingerprint(panel)
    if panel.measured is not None:
        # Bars read off the order books: the costs are measured, not the ones given here.
        labels = list(named) if named else None
        found = intraday.study(panel, formulas, args.capital, args.delay, labels)
        Path(args.out).write_text(intraday.render(found), encoding="utf-8")
        print(f"{intraday.summary(found)}\n{args.out}")
        return
    found = reporting.study(panel, formulas, settings, ledger, key, list(named) if named else None)
    Path(args.out).write_text(reporting.render(found), encoding="utf-8")
    main = found["methods"][args.method]
    line = f"walk-forward Sharpe {main['gross_sharpe']:.2f} before costs, {main['net_sharpe']:.2f} after"
    if found["aware"]:
        line += f", {research.annual_sharpe(found['aware']['aware']['net']):.2f} trading less"
    if found["overfit"]:
        line += f"; probability of backtest overfitting {found['overfit']['pbo']:.0%}"
    print(f"{line}; {found['trials']} trials\n{args.out}")


def _backtest(args) -> None:
    if args.itch:
        raw = Path(args.itch).read_bytes()
        listed = dict(tickwork.symbols(raw))
        if args.symbol not in listed:
            sys.exit(
                f"--symbol must be one of the file's {len(listed)} symbols, such as {next(iter(listed), '-')}"
            )
        locate = listed[args.symbol]
    else:
        raw, locate = tickwork.generate(seed=args.seed, instruments=1, messages=200_000), 1
        print("no --itch file: a generated day")
    r = tickwork.backtest(
        raw,
        locate=locate,
        strategy=args.strategy,
        seed=args.seed,
        size=args.size,
        limit=args.limit,
        feed_ns=args.feed_ns,
        order_ns=args.order_ns,
    )
    passive = sum(f[4] for f in r["fills"] if f[5])
    print(f"orders {r['orders']}, fills {len(r['fills'])}, shares {r['shares_traded']} ({passive} resting)")
    print(
        f"position {r['position']}, fees {r['fees'] / 1e4:+.2f} $, value at the last mid {r['value'] / 1e4:+.2f} $"
    )
    print(f"run digest {r['digest']}")


def main() -> None:
    parser = argparse.ArgumentParser(prog="tickwork", description="Alphas and backtests on exchange data")
    sub = parser.add_subparsers(dest="command", required=True)
    sample = sub.add_parser("sample", help="write made-up daily bars with a weak planted effect")
    sample.add_argument("out")
    sample.add_argument("--seed", type=int, default=1)
    sample.add_argument("--days", type=int, default=750)
    sample.add_argument("--names", type=int, default=100)
    scoring = argparse.ArgumentParser(add_help=False)
    scoring.add_argument("--delay", type=int, default=1, help="days between the signal and the trade")
    scoring.add_argument("--ledger", default=".tickwork-trials.jsonl", help="where tried formulas are counted")
    ev = sub.add_parser("eval", parents=[scoring], help="score formulas on a Parquet, Arrow or CSV file")
    ev.add_argument("data")
    ev.add_argument("formula", nargs="+")
    rp = sub.add_parser(
        "report", parents=[scoring], help="walk-forward, costs, combination and overfitting, as one HTML page"
    )
    rp.add_argument("data")
    rp.add_argument("formula", nargs="*", help="the project's ten examples if none is given")
    rp.add_argument("--paper", action="store_true", help="the formulas of the paper, from your own copy")
    rp.add_argument("--out", default="report.html")
    rp.add_argument("--universe", type=int, help="keep the names that traded the most on the first day")
    costs = research.Costs()
    rp.add_argument("--capital", type=float, default=costs.capital, help="dollars the book holds")
    rp.add_argument(
        "--half-spread-bps", type=float, default=costs.half_spread_bps, help="on each trade, 1/100 of 1%%"
    )
    rp.add_argument("--impact", type=float, default=costs.impact, help="factor of the square-root law")
    rp.add_argument("--borrow", type=float, default=costs.borrow_percent, help="%% a year on short positions")
    rp.add_argument(
        "--max-share", type=float, default=100 * costs.max_share, help="%% of a usual day; 0 for no limit"
    )
    rp.add_argument("--train", type=int, default=252, help="days each fit looks back")
    rp.add_argument("--test", type=int, default=63, help="days each fit is used")
    rp.add_argument("--method", choices=list(research.METHODS), default="ic")
    rp.add_argument("--no-neutralize", action="store_true", help="keep the bets between groups")
    bt = sub.add_parser("backtest", help="replay one instrument against a built-in strategy")
    bt.add_argument("--itch", help="an uncompressed ITCH 5.0 file")
    bt.add_argument("--symbol")
    bt.add_argument("--strategy", choices=["maker", "imbalance"], default="maker")
    bt.add_argument("--seed", type=int, default=1)
    bt.add_argument("--size", type=int, default=100)
    bt.add_argument("--limit", type=int, default=500)
    bt.add_argument("--feed-ns", type=int, default=20_000)
    bt.add_argument("--order-ns", type=int, default=30_000)
    pp = sub.add_parser(
        "paper", parents=[scoring], help="the formulas of '101 Formulaic Alphas', from your own copy"
    )
    pp.add_argument("action", choices=["fetch", "check", "eval"])
    pp.add_argument("data", nargs="?")
    pp.add_argument("--out", help="check: write the result per formula to this CSV file")
    args = parser.parse_args()
    if args.command == "sample":
        data.synthetic(args.seed, args.days, args.names).table().to_parquet(args.out, index=False)
    elif args.command == "eval":
        _score(args, data.load(args.data), args.formula)
    elif args.command == "report":
        _report(args)
    elif args.command == "backtest":
        _backtest(args)
    elif args.action == "fetch":
        print(f"{len(paper.formulas())} formulas, in {paper.CACHE}")
    elif args.action == "check":
        sys.exit(paper.check(args.out))
    else:
        if not args.data:
            sys.exit("paper eval needs a data file")
        panel = data.load(args.data)
        _score(args, panel, list(paper.formulas(panel).values()))
