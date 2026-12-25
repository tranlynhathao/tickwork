"""Builds what the page loads: ``uv run python demo/build.py``, then serve this folder.

Needs the WebAssembly target once: ``rustup target add wasm32-unknown-unknown``.
"""

import json
import shutil
import struct
import subprocess
from pathlib import Path

import numpy as np

from tickwork import data

HERE = Path(__file__).parent
OUT = HERE / "data"
ROOT = HERE.parent
MISSING = np.iinfo(np.int32).min
# Integer units of open, high, low, close (cents), volume (hundreds) and vwap (hundredths of a cent),
# and how crates/wasm reads them back.
UNITS = [(100, False), (100, False), (100, False), (100, False), (100, True), (10_000, False)]


def panel() -> None:
    """The bars of ``tickwork sample``, as integers that give back the same doubles."""
    bars = data.synthetic(seed=1, days=750, names=100)
    parts = [b"TWP2", struct.pack("<II", *bars.close.shape)]
    for values, (unit, coarse) in zip(bars.fields(), UNITS, strict=True):
        scaled = np.rint(values / unit if coarse else values * unit)
        back = scaled * unit if coarse else scaled / unit
        if not np.array_equal(back, values, equal_nan=True):
            raise ValueError("a bar does not survive being written as integers")
        parts.append(np.where(np.isnan(scaled), MISSING, scaled).astype("<i4").tobytes())
    # Sector, industry and subindustry: a code for each stock.
    parts += [codes[0].astype("<u4").tobytes() for codes in bars.extra()[1:]]
    (OUT / "panel.bin").write_bytes(b"".join(parts))


def wasm() -> None:
    build = ["cargo", "build", "--release", "-p", "tickwork-wasm", "--target", "wasm32-unknown-unknown"]
    subprocess.run([*build, "--message-format=short"], cwd=ROOT, check=True)
    about = subprocess.run(
        ["cargo", "metadata", "--no-deps", "--format-version=1"], cwd=ROOT, check=True, capture_output=True
    )
    target = Path(json.loads(about.stdout)["target_directory"])
    shutil.copy(target / "wasm32-unknown-unknown" / "release" / "tickwork_wasm.wasm", OUT / "tickwork.wasm")


if __name__ == "__main__":
    OUT.mkdir(exist_ok=True)
    panel()
    wasm()
    for made in sorted(OUT.iterdir()):
        print(f"{made.relative_to(ROOT)}: {made.stat().st_size:,} bytes")
