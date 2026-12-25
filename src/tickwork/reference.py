"""The same formula language, written plainly in pandas, to check the Rust engine against.

It has its own parser and one loop per window. It is slow on purpose.
"""

import functools
import math
import operator
import re

import numpy as np
import pandas as pd

from tickwork.data import FIELDS, Panel

TOKEN = re.compile(r"\s*(?:(\d+\.?\d*|\.\d+)|([A-Za-z_][\w.]*)|(\|\||&&|==|!=|<=|>=|[-+*/^!?:(),<>]))")
BINDS = {"||": 1, "&&": 2, "==": 3, "!=": 3, "<": 4, ">": 4, "<=": 4, ">=": 4, "+": 5, "-": 5, "*": 6, "/": 6}


def parse(text: str) -> tuple:
    tokens, at = [], 0
    while text[at:].strip():
        m = TOKEN.match(text, at)
        if not m:
            # The text may be a formula that is not to be printed.
            raise ValueError(f"cannot read the formula at position {at}")
        number, name, symbol = m.groups()
        tokens.append(("num", float(number)) if number else ("name", name.lower()) if name else ("sym", symbol))
        at = m.end()
    tokens.append(("end", None))
    pos = 0

    def eat(symbol: str) -> bool:
        nonlocal pos
        found = tokens[pos] == ("sym", symbol)
        pos += found
        return found

    def need(symbol: str) -> None:
        if not eat(symbol):
            raise ValueError(f"expected {symbol!r}")

    def choice() -> tuple:
        node = binary(1)
        if eat("?"):
            then = choice()
            need(":")
            node = ("if", node, then, choice())
        return node

    def binary(least: int) -> tuple:
        nonlocal pos
        node = unary()
        while tokens[pos][0] == "sym" and BINDS.get(tokens[pos][1], 0) >= least:
            op = tokens[pos][1]
            pos += 1
            node = ("bin", op, node, binary(BINDS[op] + 1))
        return node

    def unary() -> tuple:
        if eat("-"):
            return ("neg", unary())
        if eat("!"):
            return ("not", unary())
        node = atom()
        return ("bin", "^", node, unary()) if eat("^") else node

    def atom() -> tuple:
        nonlocal pos
        if eat("("):
            node = choice()
            need(")")
            return node
        kind, value = tokens[pos]
        pos += 1
        if kind == "num":
            return ("num", value)
        if kind != "name":
            raise ValueError("a value is missing")
        if not eat("("):
            return ("name", value)
        args = [choice()]
        while eat(","):
            args.append(choice())
        need(")")
        return ("call", value, args)

    tree = choice()
    if tokens[pos][0] != "end":
        raise ValueError("text left over after the formula")
    return tree


def total(values) -> float:
    """Left to right. The built-in ``sum`` compensates rounding and would differ in the last bits."""
    return functools.reduce(operator.add, values.tolist())


def constant(w) -> bool:
    return w.max() == w.min()


def _std(w):
    if len(w) < 2:
        return math.nan
    if constant(w):
        return 0.0
    mean = total(w) / len(w)
    return math.sqrt(total((w - mean) * (w - mean)) / (len(w) - 1))


def _cov(x, y):
    mx, my = total(x) / len(x), total(y) / len(y)
    return total((x - mx) * (y - my)) / (len(x) - 1) if len(x) > 1 else math.nan


def _corr(x, y):
    if len(x) < 2 or constant(x) or constant(y):
        return math.nan
    dx, dy = x - total(x) / len(x), y - total(y) / len(y)
    return min(1.0, max(-1.0, total(dx * dy) / math.sqrt(total(dx * dx) * total(dy * dy))))


ROLLING = {
    "sum": total,
    "ts_sum": total,
    "mean": lambda w: total(w) / len(w),
    "stddev": _std,
    "ts_std": _std,
    "ts_min": lambda w: w.min(),
    "ts_max": lambda w: w.max(),
    "ts_argmin": lambda w: float(np.argmin(w) + 1),
    "ts_argmax": lambda w: float(np.argmax(w) + 1),
    "ts_rank": lambda w: pd.Series(w).rank(pct=True).iloc[-1],
    "product": lambda w: functools.reduce(operator.mul, w.tolist()),
    "decay_linear": lambda w: total(w * np.arange(1, len(w) + 1)) / (len(w) * (len(w) + 1) // 2),
}
ROLLING["ts_mean"] = ROLLING["sma"] = ROLLING["mean"]
PAIRS = {"correlation": _corr, "covariance": _cov}
COMPARE = {
    "<": np.less,
    ">": np.greater,
    "<=": np.less_equal,
    ">=": np.greater_equal,
    "==": np.equal,
    "!=": np.not_equal,
    "&&": lambda a, b: (a != 0) & (b != 0),
    "||": lambda a, b: (a != 0) | (b != 0),
}
ARITHMETIC = {"+": np.add, "-": np.subtract, "*": np.multiply, "/": np.divide}


class Reference:
    def __init__(self, panel: Panel):
        self.shape = panel.close.shape
        self.fields = {f: self.frame(x) for f, x in zip(FIELDS, panel.fields(), strict=True)}
        cap, sector, industry, subindustry = panel.extra()
        if cap is not None:
            self.fields["cap"] = self.frame(cap)
        classes = {"sector": sector, "industry": industry, "subindustry": subindustry}
        self.classes = {name: self.frame(x) for name, x in classes.items() if x is not None}

    def frame(self, x) -> pd.DataFrame:
        if np.ndim(x) == 0:
            x = np.full(self.shape, float(x))
        frame = pd.DataFrame(np.array(x, dtype=np.float64))
        return frame.where(np.isfinite(frame))

    def __call__(self, formula: str) -> np.ndarray:
        with np.errstate(all="ignore"):
            return self.frame(self.value(parse(formula))).to_numpy()

    def rolling(self, f, window: float, *frames) -> pd.DataFrame:
        d = math.floor(window)
        arrays = [self.frame(x).to_numpy() for x in frames]
        out = np.full(self.shape, np.nan)
        for j in range(self.shape[1]):
            for t in range(d - 1, self.shape[0]):
                windows = [a[t - d + 1 : t + 1, j] for a in arrays]
                if not any(np.isnan(w).any() for w in windows):
                    out[t, j] = f(*windows)
        return self.frame(out)

    def known(self, a, b, result) -> pd.DataFrame:
        """``result`` where both inputs are there."""
        a, b = self.frame(a), self.frame(b)
        return self.frame(np.where(a.isna() | b.isna(), np.nan, result(a.to_numpy(), b.to_numpy())))

    def value(self, node: tuple):
        """A float for constants, a frame for everything else."""
        kind = node[0]
        if kind == "num":
            return node[1]
        if kind == "name":
            return self.name(node[1])
        if kind == "neg":
            x = self.value(node[1])
            return -x if isinstance(x, float) else self.frame(-x)
        if kind == "not":
            x = self.frame(self.value(node[1]))
            return self.known(x, x, lambda a, _: (a == 0).astype(float))
        if kind == "if":
            c, a, b = (self.frame(self.value(n)) for n in node[1:])
            chosen = np.where(c != 0, a, b)
            return self.frame(np.where(c.isna(), np.nan, chosen))
        if kind == "bin":
            _, op, left, right = node
            a, b = self.value(left), self.value(right)
            if op in COMPARE:
                return self.known(a, b, lambda x, y: COMPARE[op](x, y).astype(float))
            if op == "^":
                return self.known(a, b, np.power)
            if isinstance(a, float) and isinstance(b, float):
                return float(ARITHMETIC[op](a, b))
            return self.frame(ARITHMETIC[op](self.frame(a), self.frame(b)))
        return self.call(node[1], [self.value(n) for n in node[2]])

    def name(self, name: str):
        if name in self.fields:
            return self.fields[name]
        short = name.removeprefix("indclass.")
        if short in self.classes:
            return self.classes[short]
        if name == "returns":
            close = self.fields["close"]
            return self.frame(close / close.shift(1) - 1)
        if name.startswith("adv"):
            dollars = self.frame(self.fields["vwap"] * self.fields["volume"])
            return self.rolling(ROLLING["mean"], float(name[3:]), dollars)
        raise ValueError(f"unknown name {name!r}")

    def neutralize(self, x: pd.DataFrame, classes: pd.DataFrame) -> pd.DataFrame:
        """Each value less the mean of its class that day, the class summed in instrument order."""
        values, of = x.to_numpy(), classes.to_numpy()
        out = np.full(self.shape, np.nan)
        for t in range(self.shape[0]):
            for c in np.unique(of[t][~np.isnan(of[t])]):
                members = (of[t] == c) & ~np.isnan(values[t])
                if members.any():
                    out[t, members] = values[t, members] - total(values[t, members]) / members.sum()
        return self.frame(out)

    def call(self, name: str, args: list):
        if name in ("min", "max") and isinstance(args[1], float):
            name = "ts_" + name
        x = args[0]
        if name == "indneutralize":
            return self.neutralize(self.frame(x), args[1])
        if name in ROLLING:
            return self.rolling(ROLLING[name], args[1], x)
        if name in PAIRS:
            return self.rolling(PAIRS[name], args[2], x, args[1])
        if name in ("min", "max"):
            return self.known(x, args[1], np.minimum if name == "min" else np.maximum)
        if name == "signedpower":
            return self.known(x, args[1], lambda a, b: np.sign(a) * np.power(np.abs(a), b))
        if name in ("abs", "log", "sign"):
            return self.frame(getattr(np, name)(self.frame(x)))
        x = self.frame(x)
        if name == "rank":
            return x.rank(axis=1, pct=True)
        if name == "delay":
            return x.shift(math.floor(args[1]))
        if name == "delta":
            return self.frame(x - x.shift(math.floor(args[1])))
        if name == "scale":
            size = args[1] if len(args) > 1 else 1.0
            sums = [
                total(row[~np.isnan(row)].__abs__()) if (~np.isnan(row)).any() else 0.0 for row in x.to_numpy()
            ]
            return self.frame(x.to_numpy() * size / np.array(sums)[:, None])
        raise ValueError(f"unknown function {name!r}")


def agreement(got: np.ndarray, want: np.ndarray) -> tuple[bool, float]:
    """Whether the same cells are missing and every other agrees to 1e-9 of its size, and the largest
    relative difference."""
    if not np.array_equal(np.isnan(got), np.isnan(want)):
        return False, math.inf
    here = ~np.isnan(want)
    difference = np.abs(got[here] - want[here])
    size = np.maximum(np.abs(got[here]), np.abs(want[here]))
    worst = float(np.max(difference / np.maximum(size, 1e-3), initial=0.0))
    return bool(np.all(difference <= 1e-12 + 1e-9 * size)), worst
