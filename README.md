# tickwork

Exchange data to order book to backtest, and formulaic alphas over a panel of instruments, in Rust with Python bindings. It is a tool for research on trading signals: it never trades and makes no claim about profit.

![The demo page: a heat map of the shares waiting to buy and to sell at each price over time, with the strategy's own orders and fills on it.](docs/demo.png)

The demo page replays a generated day, and shows what a typed rule keeps after trading costs, whether it follows every change or trades only where that had paid, how a listener that joins late catches up, with this engine compiled to WebAssembly, in the browser. It is not published yet; [run it locally](#run-it).

## What it does

- **Reads NASDAQ TotalView-ITCH 5.0** without copying, and keeps the order book of every instrument with its first-in, first-out queues. A second, plainly written book checks it.
- **Takes the feed off the network** as [MoldUDP64](https://www.nasdaqtrader.com/content/technicalsupport/specifications/dataproducts/moldudp64.pdf): two lines, lost, doubled and late packets, and requests for what neither line brought. It can join during the day: it takes a picture of the book the way [GLIMPSE](https://www.nasdaqtrader.com/content/technicalsupport/specifications/dataproducts/GLIMPSE_5_0.pdf) sends one, over [SoupBinTCP](https://www.nasdaqtrader.com/content/technicalsupport/specifications/dataproducts/soupbintcp.pdf), carries on from the first message the picture does not hold, and goes on into the next session.
- **Runs many instruments on one account**, behind limits checked before an order leaves (position per instrument, value held and on order, loss on the day) and a kill switch that also cancels what is resting.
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
| Book against the plain book, seven whole real NASDAQ days | equal after every message at the touched prices, 2,369,197,548 messages in all, and the whole books every 5 million ([logs](measurements/real-sample)) | the [`real day`](.github/workflows/real-day.yml) workflow, or `verify day.itch` |
| Joining late: 100 seeds with lost, late and doubled packets, and over real multicast and TCP into a second day | once the picture is in, the book equals the book read from the file after every message | `cargo test --release --test join` |
| Risk limits, partial fills included | no order leaves that would add past a limit; nothing leaves after a halt; a desk without limits equals each instrument run alone | `cargo test --release --test desk` |
| Queue under every interleaving, with [loom](https://github.com/tokio-rs/loom) | passes; weakening one `Release` to `Relaxed` is caught | `RUSTFLAGS="--cfg loom" cargo test --release --test spsc_loom` |
| A day sent over two UDP lines with about 1 packet in 20 lost, 1 in 20 late and 1 in 50 doubled on each | the book from the network equalled the book from the file after each of 500,102 messages | `cargo run --release --bin feed` |
| Damaged input and packets | no panic, both books still equal, messages in order | `cargo test --release`, `cargo +nightly fuzz run feed`, `… run mold` |
| No look into the future | cutting the data off changes nothing before the cut, in backtests and formulas | `cargo test --release`, `uv run pytest` |
| [101 Formulaic Alphas](https://arxiv.org/abs/1601.00991) against pandas | all 101 agree, to within 7.8e-13 relative ([per formula](measurements/runner/paper101.csv)) | `uv run tickwork paper check` |
| Browser engine against the native one | 2,475,000 formula values identical to the bit; 30 cost accounts to 1e-9; three backtests with the same orders and fills | the `web` job in [CI](.github/workflows/ci.yml) |
| Trading only where it paid, on data with a known answer | a strong planted effect is still traded and earns; on noise it trades 2% as much as the cost-blind book over 20 seeds, at most 10% | `uv run pytest tests/test_research.py` |
| Overfitting measure on data with a known answer | about one half among noise, near 0 with one real edge, near 1 when good halves must be paid back | `uv run pytest tests/test_research.py` |

## Speed

On GitHub's shared runners (4 vCPUs, Linux). Runners differ and share their machine, so compare only numbers from one row or one run. Nothing has been measured on a quiet Mac.

**A real day into the books** went about three times slower than the small generated day. The reason is the size of the book: each message waits on memory three times in a row, for the index from order number to order, for the order, and for its price level. In a profile of the real day about half the cycles fell on the index. The index is now one array, an order holds the slot of its level, and a reader that has the next messages at hand asks for what they will need while it applies this one. 30 January 2019, 368 million messages, before and after on the same machine, two rounds each, millions of messages a second:

| | before | new layout, one message at a time | new layout, reading ahead |
|---|---|---|---|
| Arm Neoverse-N2 ([output](measurements/runner/layout-arm.txt)) | 3.6 | 3.8 | 7.1 |
| Intel Xeon 6975P-C ([output](measurements/runner/layout-x86.txt)) | 3.8 to 3.9 | 4.4 to 4.6 | 7.1 to 7.2 |

Most of the gain needs the next messages in hand: it serves reading a file, not the latency of a single message, and the network receiver still applies one at a time.

Each sample day NASDAQ still served on 26 December 2026, reading ahead, three runs a day ([logs](measurements/real-sample)); one book held at most 169 MiB:

| day | messages | instruments | most orders resting | equal to the plain book | into the books | CPU |
|---|---|---|---|---|---|---|
| 30 Jan 2019 | 368 M | 8,713 | 1.74 M | yes | 8.0 M/s | AMD EPYC 9V74 |
| 27 Mar 2019 | 422 M | 8,712 | 1.82 M | yes | 8.8 to 9.1 M/s | AMD EPYC 9V45 |
| 30 Jul 2019 | 282 M | 8,849 | 1.96 M | yes | 6.7 to 6.8 M/s | AMD EPYC 7763 |
| 30 Aug 2019 | 310 M | 8,841 | 1.96 M | yes | 7.5 M/s | AMD EPYC 9V74 |
| 30 Oct 2019 | 294 M | 8,886 | 1.82 M | yes | 7.2 to 7.5 M/s | Intel Xeon 6975P-C |
| 30 Dec 2019 | 269 M | 8,906 | 1.92 M | yes | 5.5 to 5.7 M/s | Intel Xeon Platinum 8573C |
| 30 Jan 2020 | 423 M | 8,915 | 1.93 M | yes | 7.4 to 7.5 M/s | Intel Xeon 6975P-C |

**The generated day is easier than a real one.** The one the benchmarks use (3,000,502 messages, 500 instruments) rests 122,000 orders at most, 8 levels a side; the real day above rests 1.74 million, 158 levels on the side a message touches. `synth` without options writes a day close to the real shape (1.58 million resting on average against 1.57, 116 levels against 158, the busiest tenth of instruments taking 69% of the messages in both), which the books read a little slower than the real one. Latencies below are on the easy one, one run on an AMD EPYC 9V74 ([output](measurements/runner/summary.txt)):

| Latency | p50 | p99 | p99.9 |
|---|---|---|---|
| One message into the books | 191 ns | 503 ns | 695 ns |
| Tick to order, one thread | 211 ns | 463 ns | 1.9 µs |
| The same with the risk gate | 251 ns | 535 ns | 2.1 µs |
| Tick to order through two queues, 500,000 messages/s | 363 ns | 3.6 µs | 11 µs |
| Tick to order through two queues, 2,000,000 messages/s | 347 ns | 696 µs | 1.1 ms |
| Packet read from UDP to order sent by UDP, 50,000 messages/s | 12 µs | 18 µs | 29 µs |
| Packet due to order sent, over UDP loopback, 50,000 messages/s | 18 µs | 27 µs | 44 µs |
| Packet due to order sent, over UDP loopback, 100,000 messages/s | 19 µs | 2.8 ms | 5.2 ms |

*Tick to order* is timed only for messages that lead to an order. The first five rows stop when the order is encoded or queued: no network. Through queues and over UDP the clock starts when the message was due, so a stall shows in every message it delays. The UDP rows are one message a packet, sent on two lines: they hold the kernel's loopback, the sequencing, the book, the strategy and the send of the order, but no network card, wire, switch or exchange, and no packet was lost, so no recovery either.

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
cargo run --release --bin desk -- --loss 300              # 50 instruments on one account
cargo run --release --bin synth > day.itch                # a day shaped like a real one
rustup target add wasm32-unknown-unknown                  # once, for the demo page
uv run python demo/build.py && python3 -m http.server -d demo   # then open localhost:8000
```

NASDAQ publishes [sample days](https://emi.nasdaq.com/ITCH/). I found no terms that allow passing them on, so none of their data is in this repository.

## Missing values and ties

A missing value stays missing through every operation, comparisons included, and a result that is not finite becomes missing. A rolling operation needs its whole window, and a correlation over a constant window is missing. Ties in a rank share the average rank; `ts_argmax` counts from the oldest day, starting at 1, and takes the first of equal values. `alpha096` nests three-day correlations of ranks of a 60-day average, and on ordinary made-up bars it never has a value; it is checked on bars whose traded value turns every day.

The formulas of the paper are under WorldQuant's copyright, so they are not in this repository: `tickwork paper` reads them from your own download. 19 of them need industry classes or market value: they run when the data has `sector`, `industry`, `subindustry` and `cap` columns, and `indneutralize` is part of the language.

## What it cannot do

- Simulated orders do not move the market: the replayed day goes on as if they had never been there. The account of many instruments shares limits, not capital or a model of how they move together.
- The network side runs on this machine only: multicast on loopback, a stand-in for the picture server, no exchange gateway. Neither MoldUDP64 nor this login authenticates anyone, so whoever can send to the group can put messages in. ITCH 5.0 only, no other exchange.
- Daily bars held in memory. The costs are estimates from daily bars with assumed sizes, one spread for every stock; the formulas are weighed before costs, and trading less is one width for the whole book, taken from seven; a stock keeps one class.
- The speed figures include no network card or exchange gateway.

[hftbacktest](https://github.com/nkaz001/hftbacktest) goes much further in modelling latency and queues and can trade live; [Alphalens](https://github.com/stefan-jansen/alphalens-reloaded) has a far richer factor report. tickwork is smaller, and checks each fast part against a plain one.

Apache-2.0.
