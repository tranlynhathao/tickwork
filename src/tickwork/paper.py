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


def formulas() -> dict[str, str]:
    """Those that need only price and volume."""
    return {f"alpha{n:03d}": f for n, f in sorted(read().items()) if not OTHER_INPUTS.search(f)}


def check(out: str | None = None, days: int = 400, names: int = 8) -> int:
    """Each formula in the engine and in pandas on the same made-up bars. 0 if all agree."""
    panel = data.synthetic(seed=7, days=days, names=names)
    chosen = formulas()
    slow = reference.Reference(panel)
    results = tickwork.evaluate(list(chosen.values()), panel)
    rows, failed = ["alpha,agrees,largest_relative_difference,cells_with_a_value"], []
    for (name, formula), got in zip(chosen.items(), results, strict=True):
        same, worst = reference.agreement(got, slow(formula))
        cells = int((got == got).sum())
        rows.append(f"{name},{str(same).lower()},{worst:.3g},{cells}")
        if not same:
            failed.append(name)
        print(rows[-1], flush=True)
    if out:
        Path(out).write_text("\n".join(rows) + "\n")
    print(f"{len(chosen) - len(failed)} of {len(chosen)} agree on {days} days of {names} instruments")
    if failed:
        print("differ:", " ".join(failed))
    return int(bool(failed))
