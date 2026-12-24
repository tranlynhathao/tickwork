# tickwork

Exchange data to order book to backtest, and formulaic alphas over a panel of instruments, in Rust with Python bindings. It is a tool for research on trading signals: it never trades and makes no claim about profit.

![The demo: an order book with the strategy's own orders drawn at their place in the queue, and its latest fills.](docs/demo.png)

## What it does

- **Reads NASDAQ TotalView-ITCH 5.0** without copying, and keeps the order book of every instrument with its first-in, first-out queues. A second, plainly written book checks it.
- **Backtests** one instrument against a strategy, repeatable from a seed: feed and order delays, the exact place in the queue (the full feed numbers every order ahead), partial fills, fees, integer accounts.
- **Computes formulas** such as `-correlation(rank(close), rank(volume), 10)` in a small typed language. All formulas share one graph, so a common part is computed once, and columns run in parallel.
- **Scores signals** from Parquet, Arrow or CSV: information coefficient, turnover, decay and the [deflated Sharpe ratio](https://papers.ssrn.com/sol3/papers.cfm?abstract_id=2460551), with a ledger that counts every formula you have tried.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/diagrams/tickwork.dark.svg">
  <img src="docs/diagrams/tickwork.light.svg" width="920" alt="An ITCH file or a generated day is parsed into order books, which a second plain book must equal; the backtest runs a strategy against them. Daily bars and formulas go through a column engine, which must agree with a pandas reference, into scores.">
</picture>

## What was checked

| Check | Result | Repeat it |
|---|---|---|
| Book against the plain book, first 200 MiB of a real NASDAQ day | equal after each of 7,145,408 messages, at the touched prices; whole books 8 times ([log](measurements/real-sample/verify.txt)) | `cargo run --release --bin verify -- day.itch` |
| Queue under every interleaving, with [loom](https://github.com/tokio-rs/loom) | passes; weakening one `Release` to `Relaxed` is caught | `RUSTFLAGS="--cfg loom" cargo test --release --test spsc_loom` |
| Damaged input | no panic, both books still equal | `cargo test --release`, `cargo +nightly fuzz run feed` |
| No look into the future | cutting the data off changes nothing before the cut, in backtests and formulas | `cargo test --release`, `uv run pytest` |
| [101 Formulaic Alphas](https://arxiv.org/abs/1601.00991) against pandas | the 82 that need only price and volume: 81 agree to within 7.2e-12 relative, `alpha096` has no value on the test bars ([per formula](measurements/runner/paper101.csv)) | `uv run tickwork paper check` |

## Speed

On a GitHub runner (4 vCPUs, Linux). Shared runners vary: two runs of the same code parsed and kept the books at 8.3 and 10.8 million messages a second. These are the later figures; the raw output is in [`measurements/runner`](measurements/runner). The benchmark has not been measured on a quiet Mac yet.

**Feed and book**, a generated day of 3,000,502 messages and 500 instruments, AMD EPYC 9V74, threads pinned:

| | |
|---|---|
| Parse | 86 million messages/s |
| Parse and keep the books | 10.8 million messages/s |
| One message, p50 / p99 / p99.9 / max | 120 ns / 403 ns / 1.6 µs / 105 µs |
| Through the queue at 500,000 messages/s, p50 / p99 / p99.9 | 327 ns / 5.5 µs / 1.2 ms |
| Through the queue at 2,000,000 messages/s, p50 / p99 / p99.9 | 235 ns / 4.7 ms / 7.6 ms |

Latency through the queue counts from the moment a message was due, so a stall shows in every message it delays; on a shared runner the tail is mostly stalls. macOS on Apple silicon does not let a thread be tied to a core, so there the benchmark only asks for a performance core.

**Formulas**, eight of them over 1250 days of 3000 instruments, AMD EPYC 7763, best of 3. They use only operations that pandas and polars have built in, and all three gave the same results to 1e-6 on every cell ([script](measurements/alpha_speed.py), [output](measurements/runner/speed.txt)):

| | 1 thread | 4 threads |
|---|---|---|
| tickwork | 1.82 s | 0.82 s |
| polars 2.2.0 | 3.37 s | 1.73 s |
| pandas 3.1.2 | 4.19 s | (uses one) |

## Run it

Needs [Rust](https://rustup.rs) and [uv](https://docs.astral.sh/uv/).

```sh
uv sync --extra paper
uv run tickwork sample bars.parquet                       # made-up bars with a weak planted effect
uv run tickwork eval bars.parquet "rank(-delta(close, 5))"
uv run tickwork backtest                                  # a generated day, or --itch FILE --symbol AAPL
uv run tickwork paper check                               # downloads the paper, compares with pandas
python3 -m http.server -d demo                            # the demo, on localhost:8000
uv run pytest && cargo test --release
cargo run --release --bin bench
```

NASDAQ publishes [sample days](https://emi.nasdaq.com/ITCH/). I found no terms that allow passing them on, so none of their data is in this repository.

## Missing values and ties

A missing value stays missing through every operation, comparisons included, and a result that is not finite becomes missing. A rolling operation needs its whole window, and a correlation over a constant window is missing. Ties in a rank share the average rank; `ts_argmax` counts from the oldest day, starting at 1, and takes the first of equal values. Under these rules `alpha096`, which nests correlations of three days, almost never has a value.

The formulas of the paper are under WorldQuant's copyright, so they are not in this repository: `tickwork paper` reads them from your own download. 19 of the 101 need industry classes or market value and are left out.

## What it cannot do

- The backtest follows one instrument, and its orders do not move the market: the replayed day goes on as if they had never been there.
- Only ITCH 5.0 from a file: no network feed (MoldUDP64), no other exchange.
- Daily bars held in memory, no industry neutralisation, and the scores count no trading costs.

[hftbacktest](https://github.com/nkaz001/hftbacktest) goes much further in modelling latency and queues and can trade live; [Alphalens](https://github.com/stefan-jansen/alphalens-reloaded) has a far richer factor report. tickwork is smaller, and checks each fast part against a plain one.

Apache-2.0.
