# tickwork

Exchange data to order book to backtest, and formulaic alphas over a panel of instruments, in Rust with Python bindings. It is a tool for research on trading signals: it never trades and makes no claim about profit.

![The demo page: a heat map of the shares waiting to buy and to sell at each price over time, with the strategy's own orders and fills on it.](docs/demo.png)

The demo page replays a generated day, and shows what a typed rule keeps after trading costs, whether it follows every change or trades only where that had paid, with this engine compiled to WebAssembly, in the browser. It is not published yet; [run it locally](#run-it).

## What it does

- **Reads NASDAQ TotalView-ITCH 5.0** without copying, and keeps the order book of every instrument with its first-in, first-out queues. A second, plainly written book checks it.
- **Takes the feed off the network** as [MoldUDP64](https://www.nasdaqtrader.com/content/technicalsupport/specifications/dataproducts/moldudp64.pdf): two lines, lost, doubled and late packets, and requests for what neither line brought.
- **Backtests** one instrument against a strategy, repeatable from a seed: feed and order delays, the exact place in the queue (the full feed numbers every order ahead), partial fills, fees, integer accounts.
- **Computes formulas** such as `-correlation(rank(close), rank(volume), 10)` in a small typed language. All formulas share one graph, so a common part is computed once, and columns run in parallel.
- **Says how far to believe them.** `tickwork report` writes one HTML page from Parquet, Arrow or CSV: the formulas combined walk-forward, with group neutralisation and the cost of each trade item by item (half the spread, [square-root price impact](https://arxiv.org/abs/1105.1694), borrowing, a limit on the share of a day's volume), the [deflated Sharpe ratio](https://doi.org/10.3905/jpm.2014.40.5.094) over every formula you have tried, the same book trading less where trading costs more, and the [probability of backtest overfitting](https://doi.org/10.21314/JCF.2016.322).

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/diagrams/tickwork.dark.svg">
  <img src="docs/diagrams/tickwork.light.svg" width="920" alt="ITCH from a file, a generated day or MoldUDP64 over UDP is parsed into order books, which a second plain book must equal; the backtest runs a strategy against them. Daily bars and formulas go through a column engine, which must agree with a pandas reference, into a report.">
</picture>

## What was checked

| Check | Result | Repeat it |
|---|---|---|
| Book against the plain book, a whole real NASDAQ day (30 January 2019) | equal after each of 368,366,634 messages, at the touched prices; whole books 74 times ([log](measurements/real-sample/day.txt)) | the [`real day`](.github/workflows/real-day.yml) workflow, or `verify day.itch` |
| Queue under every interleaving, with [loom](https://github.com/tokio-rs/loom) | passes; weakening one `Release` to `Relaxed` is caught | `RUSTFLAGS="--cfg loom" cargo test --release --test spsc_loom` |
| A day sent over two UDP lines with about 1 packet in 20 lost, 1 in 20 late and 1 in 50 doubled on each | the book from the network equalled the book from the file after each of 500,102 messages | `cargo run --release --bin feed` |
| Damaged input and packets | no panic, both books still equal, messages in order | `cargo test --release`, `cargo +nightly fuzz run feed`, `… run mold` |
| No look into the future | cutting the data off changes nothing before the cut, in backtests and formulas | `cargo test --release`, `uv run pytest` |
| [101 Formulaic Alphas](https://arxiv.org/abs/1601.00991) against pandas | all 101 agree, to within 7.8e-13 relative ([per formula](measurements/runner/paper101.csv)) | `uv run tickwork paper check` |
| Browser engine against the native one | 2,475,000 formula values identical to the bit; 30 cost accounts to 1e-9; three backtests with the same orders and fills | the `web` job in [CI](.github/workflows/ci.yml) |
| Trading only where it paid, on data with a known answer | a strong planted effect is still traded and earns; on noise it trades 2% as much as the cost-blind book over 20 seeds, at most 10% | `uv run pytest tests/test_research.py` |
| Overfitting measure on data with a known answer | about one half among noise, near 0 with one real edge, near 1 when good halves must be paid back | `uv run pytest tests/test_research.py` |

## Speed

On GitHub's shared runners (4 vCPUs, Linux, threads pinned), with a generated day of 3,000,502 messages and 500 instruments. Runners differ: four runs parsed and kept the books at 8.3, 9.9, 10.8 and 14.9 million messages a second. The table is from one of them, on an Intel Xeon Platinum 8573C (parse alone 62 million, parse and keep the books 9.9 million); raw output in [`measurements/runner`](measurements/runner). Nothing has been measured on a quiet Mac.

**A whole real day**, 368 million messages for 8,713 instruments with 1.7 million orders resting at the most, on the same kind of runner: the messages are read at 69 million a second and read into the books at 3.2 million a second (115 s in all, three runs within 0.3%), and one book holds at most 195 MiB. The day is unpacked while it is read, and the time spent waiting for it is not counted ([log](measurements/real-sample/day.txt)).

| Latency | p50 | p99 | p99.9 |
|---|---|---|---|
| One message into the books | 209 ns | 463 ns | 1.7 µs |
| Tick to order, one thread | 235 ns | 1.7 µs | 4.0 µs |
| Tick to order through two queues, 500,000 messages/s | 471 ns | 8.6 µs | 426 µs |
| Tick to order through two queues, 2,000,000 messages/s | 407 ns | 9.7 ms | 10 ms |
| Packet read from UDP to order sent by UDP, 50,000 messages/s | 9.7 µs | 17 µs | 21 µs |
| Packet due to order sent, over UDP loopback, 50,000 messages/s | 14 µs | 21 µs | 27 µs |
| Packet due to order sent, over UDP loopback, 100,000 messages/s | 14 µs | 24 µs | 40 µs |

*Tick to order* is timed only for messages that lead to an order. The first four rows stop when the order is encoded or queued: no network. Through queues and over UDP the clock starts when the message was due, so a stall shows in every message it delays; at 2,000,000 a second this runner does not keep up in the tail. The UDP rows are one message a packet, sent on two lines: they hold the kernel's loopback, the sequencing, the book, the strategy and the send of the order, but no network card, wire, switch or exchange, and no packet was lost, so no recovery either.

**Formulas**, eight of them over 1250 days of 3000 instruments, Intel Xeon 6975P-C, best of 3. They use only operations that pandas and polars have built in, and all three gave the same results to 1e-6 on every cell ([script](measurements/alpha_speed.py), [output](measurements/runner/speed.txt)):

| | 1 thread | 4 threads |
|---|---|---|
| tickwork | 1.65 s | 0.78 s |
| polars 2.2.0 | 3.10 s | 1.49 s |
| pandas 3.1.2 | 3.20 s | (uses one) |

## Research on made-up bars

The sample bars have a weak reversal planted in them. Combined walk-forward on a book of 1 million dollars, the ten example formulas reach a Sharpe ratio of 0.57 a year before costs (+2.2% a year) and −8.37 after them (−32.1%): half the spread takes 10%, price impact 24%. The 101 formulas of the paper go from 1.26 to −7.72.

The report then lets the book leave a stock alone while it is near its target, further off where a trade costs more, and every quarter takes the width, or staying out, that did best on the past year. Over the same days, a year, with the Sharpe ratio ([output](measurements/runner/report.txt)):

| | before costs | after costs | after costs, trading less |
|---|---|---|---|
| 10 examples | +4.7% (1.24) | −31.6% (−8.23) | −0.1% (−0.97) |
| 101 of the paper | +9.5% (1.88) | −37.0% (−7.32) | −0.4% (−0.19) |

It still loses. It loses less because it hardly trades (2% of the book a day for the paper's formulas instead of 94%, next to nothing for the examples): on these bars the effect does not pay for its own turnover.

## Run it

Needs [Rust](https://rustup.rs) and [uv](https://docs.astral.sh/uv/).

```sh
uv sync --extra paper
uv run tickwork sample bars.parquet                       # made-up bars with a weak planted effect
uv run tickwork eval bars.parquet "rank(-delta(close, 5))"
uv run tickwork report bars.parquet                       # writes report.html; --capital 1e7, --impact 0.5 …
uv run tickwork backtest                                  # a generated day, or --itch FILE --symbol AAPL
uv run tickwork paper check                               # downloads the paper, compares with pandas
uv run pytest && cargo test --release
cargo run --release --bin bench
cargo run --release --bin feed                            # a day over UDP; or --file FILE --drop 0.2
rustup target add wasm32-unknown-unknown                  # once, for the demo page
uv run python demo/build.py && python3 -m http.server -d demo   # then open localhost:8000
```

NASDAQ publishes [sample days](https://emi.nasdaq.com/ITCH/). I found no terms that allow passing them on, so none of their data is in this repository.

## Missing values and ties

A missing value stays missing through every operation, comparisons included, and a result that is not finite becomes missing. A rolling operation needs its whole window, and a correlation over a constant window is missing. Ties in a rank share the average rank; `ts_argmax` counts from the oldest day, starting at 1, and takes the first of equal values. `alpha096` nests three-day correlations of ranks of a 60-day average, and on ordinary made-up bars it never has a value; it is checked on bars whose traded value turns every day.

The formulas of the paper are under WorldQuant's copyright, so they are not in this repository: `tickwork paper` reads them from your own download. 19 of them need industry classes or market value: they run when the data has `sector`, `industry`, `subindustry` and `cap` columns, and `indneutralize` is part of the language.

## What it cannot do

- The backtest follows one instrument, and its orders do not move the market: the replayed day goes on as if they had never been there.
- The network feed is UDP to this machine's addresses: it does not join a multicast group, take a snapshot to start late, or carry over to a new session. ITCH 5.0 only, no other exchange.
- Daily bars held in memory. The costs are estimates from daily bars with assumed sizes, one spread for every stock; the formulas are weighed before costs, and trading less is one width for the whole book, taken from seven; a stock keeps one class.
- The speed figures include no network card or exchange gateway.

[hftbacktest](https://github.com/nkaz001/hftbacktest) goes much further in modelling latency and queues and can trade live; [Alphalens](https://github.com/stefan-jansen/alphalens-reloaded) has a far richer factor report. tickwork is smaller, and checks each fast part against a plain one.

Apache-2.0.
