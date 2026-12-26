"""Pools the grading outputs of the report days into tables: ``python3 pool.py FOLDER``.

The day used to find mistakes, 30 January 2019, is left out.
"""

import re
import sys
from pathlib import Path

TITLES = ["size in shares", "price levels better than its own", "shares ahead when placed"]
RULES = 4
TIMED = "First share against the real time, {:.0f} orders that filled completely, passed on"


def table(text: str, title: str) -> dict[str, list[float]]:
    """The rows of the table under `## title...`: name to cells."""
    lines = text[text.index(f"## {title}") :].split("\n\n")[0].splitlines()[2:]
    cells = [re.split(r"\s{2,}", line.strip()) for line in lines]
    return {row[0]: [float(v) for v in row[1:]] for row in cells}


def number(text: str, pattern: str) -> float:
    return float(re.search(pattern, text).group(1))


def one(path: Path) -> dict:
    text = path.read_text()
    whole = number(text, r"real time, (\d+) orders that filled completely")
    return {
        "day": path.stem,
        "graded": number(text, r"orders graded (\d+)"),
        "filled": number(text, r"of the (\d+) with a fill"),
        "whole": whole,
        "behind": number(text, r"waited behind at one of them or more: ([\d.]+)%"),
        "not_first": number(text, r"not of the first order in line: ([\d.]+)%"),
        "other": number(text, r"at another price than the order shows: ([\d.]+)%"),
        "out": table(text, "Rules when the real order is taken out"),
        "on": table(text, "Rules when the real order is passed on"),
        "timing": table(text, TIMED.format(whole)),
        **{title: table(text, f"Orders filled at all by {title}") for title in TITLES},
    }


def weigh(days: list[dict], part: str, row: str, column: int, weights: list[float]) -> float:
    """The mean over the days of one cell of one table."""
    return sum(d[part][row][column] * w for d, w in zip(days, weights, strict=True)) / sum(weights)


def head(columns: list[str]) -> None:
    print("| " + " | ".join(columns) + " |")
    print("|---" * len(columns) + "|")


def line(label: str, cells: list[str]) -> None:
    print(f"| {label} | " + " | ".join(cells) + " |")


def main(folder: str) -> None:
    files = sorted(p for p in Path(folder).glob("*.txt") if not p.stem.startswith("2019-01-30"))
    days = [one(p) for p in files]
    graded = sum(d["graded"] for d in days)
    filled = sum(d["filled"] for d in days)
    print(f"{len(days)} report days, {graded:,.0f} orders graded, {filled:,.0f} of them with a fill\n")

    columns = "day|orders graded|really filled, %|another waited behind, %|fills seen in time, %"
    head([*columns.split("|"), "filled though not, %"])
    for d in days:
        line(
            d["day"],
            [
                f"{d['graded']:,.0f}",
                f"{100 * d['filled'] / d['graded']:.2f}",
                f"{d['behind']:.2f}",
                f"{d['on']['of real fills it has, %'][0]:.2f}",
                f"{d['on']['of real non-fills it fills, %'][0]:.2f}",
            ],
        )

    fills = [d["filled"] for d in days]
    rest = [d["graded"] - d["filled"] for d in days]
    print("\nPooled, by rule:\n")
    rules = ["every order ahead known", "shares only, cancels behind", "in proportion", "ahead"]
    head(["", *rules])
    for market, name in (("out", "real order only hidden"), ("on", "its trades passed on")):
        for row, weights, label in (
            ("of real fills it has, %", fills, "real fills seen by the time the order left, %"),
            ("of real non-fills it fills, %", rest, "filled though the real one was not, %"),
        ):
            cells = [f"{weigh(days, market, row, r, weights):.2f}" for r in range(RULES)]
            line(f"{name}: {label}", cells)
    whole = [d["whole"] for d in days]
    for row, label in (
        ("earlier", "first share before the real one, %"),
        ("same nanosecond", "in the same nanosecond, %"),
        ("1 s later", "seen within 1 s after, %"),
        ("60 s later", "seen within 60 s after, %"),
    ):
        cells = [f"{weigh(days, 'timing', row, r, whole):.2f}" for r in range(RULES)]
        line(f"passed on, orders filled completely: {label}", cells)

    for title in TITLES:
        print(f"\nBy {title}, its trades passed on:\n")
        columns = "|orders|really filled, %|copies filled, % of real: every order known"
        head([*columns.split("|"), "in proportion", "ahead"])
        # Columns: orders, really, out:known, on:known, on:behind, on:proportion, on:ahead.
        for bucket in days[0][title]:
            orders = [d[title][bucket][0] for d in days]
            real = weigh(days, title, bucket, 1, orders)
            ratios = [f"{100 * weigh(days, title, bucket, c, orders) / real:.0f}" for c in (3, 5, 6)]
            line(bucket, [f"{sum(orders):,.0f}", f"{real:.2f}", *ratios])

    low, high = min(d["not_first"] for d in days), max(d["not_first"] for d in days)
    print(
        f"\nExecutions not of the first order in line: {low:.2f} to {high:.2f}%, of which "
        f"{min(d['other'] for d in days):.0f} to {max(d['other'] for d in days):.0f}% at another price "
        "than the order shows."
    )


main(sys.argv[1])
