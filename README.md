# tickwork

Exchange data to order book to backtest, and formulaic alphas over a panel of instruments, in Rust with Python bindings. It is a tool for research on trading signals: it never trades and makes no claim about profit.

![The demo page: a heat map of the shares waiting to buy and to sell at each price over time, with the strategy's own orders and fills on it.](docs/demo.png)

The demo page replays a generated day and scores typed formulas with this engine compiled to WebAssembly, in the browser. It is not published yet; [run it locally](#run-it).

## What it does

- **Reads NASDAQ TotalView-ITCH 5.0** without copying, and keeps the order book of every instrument with its first-in, first-out queues. A second, plainly written book checks it.
- **Backtests** one instrument against a strategy, repeatable from a seed: feed and order delays, the exact place in the queue (the full feed numbers every order ahead), partial fills, fees, integer accounts.
- **Computes formulas** such as `-correlation(rank(close), rank(volume), 10)` in a small typed language. All formulas share one graph, so a common part is computed once, and columns run in parallel.
- **Says how far to believe them.** `tickwork report` writes one HTML page from Parquet, Arrow or CSV: the formulas combined walk-forward, with trading costs and group neutralisation, the [deflated Sharpe ratio](https://doi.org/10.3905/jpm.2014.40.5.094) over every formula you have tried, and the [probability of backtest overfitting](https://doi.org/10.21314/JCF.2016.322).

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/diagrams/tickwork.dark.svg">
  <img src="docs/diagrams/tickwork.light.svg" width="920" alt="An ITCH file or a generated day is parsed into order books, which a second plain book must equal; the backtest runs a strategy against them. Daily bars and formulas go through a column engine, which must agree with a pandas reference, into a report.">
</picture>

## What was checked

| Check | Result | Repeat it |
|---|---|---|
| Book against the plain book, first 200 MiB of a real NASDAQ day | equal after each of 7,145,408 messages, at the touched prices; whole books 8 times ([log](measurements/real-sample/verify.txt)) | `cargo run --release --bin verify -- day.itch` |
| Queue under every interleaving, with [loom](https://github.com/tokio-rs/loom) | passes; weakening one `Release` to `Relaxed` is caught | `RUSTFLAGS="--cfg loom" cargo test --release --test spsc_loom` |
| Damaged input | no panic, both books still equal | `cargo test --release`, `cargo +nightly fuzz run feed` |
| No look into the future | cutting the data off changes nothing before the cut, in backtests and formulas | `cargo test --release`, `uv run pytest` |
| [101 Formulaic Alphas](https://arxiv.org/abs/1601.00991) against pandas | all 82 that need only price and volume agree, to within 7.2e-12 relative ([per formula](measurements/runner/paper101.csv)) | `uv run tickwork paper check` |
| Browser engine against the native one | 2,175,000 formula values identical to the bit; three backtests with the same orders and fills | the `web` job in [CI](.github/workflows/ci.yml) |
| Overfitting measure on data with a known answer | about one half among noise, near 0 with one real edge, near 1 when good halves must be paid back | `uv run pytest tests/test_research.py` |

## Speed

On GitHub's shared runners (4 vCPUs, Linux, threads pinned), with a generated day of 3,000,502 messages and 500 instruments. Runners differ: three runs parsed and kept the books at 8.3, 10.8 and 14.9 million messages a second. The table is the last of them, on an AMD EPYC 9V45; its raw output is in [`measurements/runner`](measurements/runner). Nothing has been measured on a quiet Mac.

Parse alone runs at 94 million messages a second, parse and keep the books at 14.9 million.

| Latency | p50 | p99 | p99.9 |
|---|---|---|---|
| One message into the books | 91 ns | 403 ns | 1.3 µs |
| Tick to order, one thread | 120 ns | 1.3 µs | 4.2 µs |
| Tick to order through both queues, 500,000 messages/s | 263 ns | 39 µs | 172 µs |
| Tick to order through both queues, 2,000,000 messages/s | 221 ns | 3.1 ms | 3.2 ms |

*Tick to order* is timed for the 134,956 messages that lead to an order: a strategy on each instrument keeps a quote at the best price, and the clock stops when its last order is encoded (one thread) or put on the outgoing queue. No network is in the path. Through the queues the clock starts when the message was due, so a stall shows in every message it delays; at 2,000,000 messages a second this runner does not keep up in the tail.

**Formulas**, eight of them over 1250 days of 3000 instruments, AMD EPYC 7763, best of 3. They use only operations that pandas and polars have built in, and all three gave the same results to 1e-6 on every cell ([script](measurements/alpha_speed.py), [output](measurements/runner/speed.txt)):

| | 1 thread | 4 threads |
|---|---|---|
| tickwork | 1.81 s | 0.83 s |
| polars 2.2.0 | 3.40 s | 1.77 s |
| pandas 3.1.2 | 4.17 s | (uses one) |

## Research on made-up bars

The sample bars have a weak reversal planted in them. Combined walk-forward, the ten example formulas reach a Sharpe ratio of 0.57 a year before costs and −2.09 after 5 basis points a trade: the effect does not pay for its own turnover ([output](measurements/runner/report.txt)). The report is there to show this kind of thing before real money would.

## Run it

Needs [Rust](https://rustup.rs) and [uv](https://docs.astral.sh/uv/).

```sh
uv sync --extra paper
uv run tickwork sample bars.parquet                       # made-up bars with a weak planted effect
uv run tickwork eval bars.parquet "rank(-delta(close, 5))"
uv run tickwork report bars.parquet                       # writes report.html
uv run tickwork backtest                                  # a generated day, or --itch FILE --symbol AAPL
uv run tickwork paper check                               # downloads the paper, compares with pandas
uv run pytest && cargo test --release
cargo run --release --bin bench
rustup target add wasm32-unknown-unknown                  # once, for the demo page
uv run python demo/build.py && python3 -m http.server -d demo   # then open localhost:8000
```

NASDAQ publishes [sample days](https://emi.nasdaq.com/ITCH/). I found no terms that allow passing them on, so none of their data is in this repository.

## Missing values and ties

A missing value stays missing through every operation, comparisons included, and a result that is not finite becomes missing. A rolling operation needs its whole window, and a correlation over a constant window is missing. Ties in a rank share the average rank; `ts_argmax` counts from the oldest day, starting at 1, and takes the first of equal values. `alpha096` nests three-day correlations of ranks of a 60-day average, and on ordinary made-up bars it never has a value; it is checked on bars whose traded value turns every day.

The formulas of the paper are under WorldQuant's copyright, so they are not in this repository: `tickwork paper` reads them from your own download. 19 of the 101 need industry classes or market value and are left out.

## What it cannot do

- The backtest follows one instrument, and its orders do not move the market: the replayed day goes on as if they had never been there.
- Only ITCH 5.0 from a file: no network feed (MoldUDP64), no other exchange.
- Daily bars held in memory. Costs are a flat rate with no market impact or borrowing; groups come from a column of your data, and the formula language has no `indneutralize`.
- The speed figures include no network card, kernel or exchange gateway.

[hftbacktest](https://github.com/nkaz001/hftbacktest) goes much further in modelling latency and queues and can trade live; [Alphalens](https://github.com/stefan-jansen/alphalens-reloaded) has a far richer factor report. tickwork is smaller, and checks each fast part against a plain one.

Apache-2.0.
