"""The formulas of Z. Kakushadze, "101 Formulaic Alphas", arXiv:1601.00991.

WorldQuant LLC holds the copyright of the formulas, so this package does not contain them. It
downloads the paper from arXiv to your machine and reads them out of the PDF.
"""

import os
import re
import urllib.request
from pathlib import Path

import tickwork
from tickwork import data, reference

URL = "https://arxiv.org/pdf/1601.00991v3"
CACHE = Path(os.environ.get("TICKWORK_CACHE", Path.home() / ".cache" / "tickwork"))
OTHER_INPUTS = re.compile(r"indclass|indneutralize|\bcap\b", re.IGNORECASE)


def extract(text: str) -> dict[int, str]:
    """Number to formula, from the text of the paper."""
    start = text.index("Alpha#1:")
    body = text[start : text.index("Functions and Operators", start)]
    body = body[: body.rindex("A.")]
    # A line holding only digits is a page number.
    body = "\n".join(line for line in body.splitlines() if not line.strip().isdigit())
    parts = re.split(r"Alpha#\s*(\d+)\s*:", body)
    return {int(n): " ".join(f.split()) for n, f in zip(parts[1::2], parts[2::2], strict=True)}


def read() -> dict[int, str]:
    """All formulas, downloading the paper once."""
    try:
        from pypdf import PdfReader
    except ImportError as e:
        raise SystemExit("reading the paper needs pypdf: pip install 'tickwork[paper]'") from e
    pdf = CACHE / "1601.00991v3.pdf"
    if not pdf.exists():
        CACHE.mkdir(parents=True, exist_ok=True)
        request = urllib.request.Request(URL, headers={"User-Agent": "tickwork"})
        with urllib.request.urlopen(request, timeout=60) as response:
            pdf.write_bytes(response.read())
    return extract("\n".join(page.extract_text() for page in PdfReader(pdf).pages))


def formulas(panel: data.Panel | None = None) -> dict[str, str]:
    """By name. With ``panel``, only those whose inputs it has: some need classes or market value."""
    named = {f"alpha{n:03d}": f for n, f in sorted(read().items())}
    if panel is None:
        return named
    has = {
        r"\bcap\b": panel.cap,
        r"indclass\s*\.\s*sector\b": panel.groups,
        r"indclass\s*\.\s*industry\b": panel.industry,
        r"indclass\s*\.\s*subindustry\b": panel.subindustry,
    }
    absent = [pattern for pattern, values in has.items() if values is None]
    return {name: f for name, f in named.items() if not any(re.search(p, f, re.IGNORECASE) for p in absent)}


def check(out: str | None = None, days: int = 400) -> int:
    """Each formula in the engine and in pandas on the same made-up bars. 0 if every one was compared
    and none differs.

    Formulas of price and volume run on 8 stocks; those with classes or market value on 40, so that a
    class has more than one member. Both being empty shows nothing, so a formula with no value on the
    ordinary bars is run again on bars that turn every day (:func:`tickwork.data.swinging`); if it is
    empty there too, it is reported as such."""
    chosen = formulas()
    more = {n for n, f in chosen.items() if OTHER_INPUTS.search(f)}
    outcome: dict[str, str] = {}
    rows: dict[str, str] = {}
    sets = [
        ("price and volume", {n: f for n, f in chosen.items() if n not in more}, 8),
        ("classes or market value", {n: f for n, f in chosen.items() if n in more}, 40),
    ]
    header = "alpha,inputs,result,largest_relative_difference,cells_with_a_value,bars"
    print(header)
    for inputs, wanted, names in sets:
        panels = {"plain": lambda n=names: data.synthetic(7, days, n), "swinging": data.swinging}
        for bars, make in panels.items():
            left = {n: f for n, f in wanted.items() if outcome.get(n, "no values") == "no values"}
            if not left:
                break
            panel = make()
            slow = reference.Reference(panel)
            for name, formula in left.items():
                # A message from either side names at most one word of the formula.
                try:
                    got = tickwork.evaluate([formula], panel)[0]
                    same, worst = reference.agreement(got, slow(formula))
                except ValueError as e:
                    outcome[name] = "not run"
                    rows[name] = f"{name},{inputs},not run: {str(e).replace(',', ';')},,,{bars}"
                    print(rows[name], flush=True)
                    continue
                cells = int((got == got).sum())
                outcome[name] = "differs" if not same else "agrees" if cells else "no values"
                rows[name] = f"{name},{inputs},{outcome[name]},{worst:.3g},{cells},{bars}"
                if outcome[name] != "no values" or bars == "swinging":
                    print(rows[name], flush=True)
    if out:
        Path(out).write_text("\n".join([header, *(rows[n] for n in sorted(rows))]) + "\n")
    kinds = ("agrees", "no values", "differs", "not run")
    named = {kind: [n for n, o in outcome.items() if o == kind] for kind in kinds}
    print(f"of {len(chosen)} formulas: " + ", ".join(f"{len(v)} {k}" for k, v in named.items()))
    for kind in kinds[1:]:
        if named[kind]:
            print(f"{kind}:", " ".join(sorted(named[kind])))
    return int(bool(named["differs"] or named["not run"]))
