# tickwork

**Turns NASDAQ's exchange feed into order books, backtests orders against them, and scores trading signals after their costs.**
For people who research trading signals and want to know how far to believe a backtest. Rust with Python bindings; it never trades and claims no profit.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/diagrams/tickwork.dark.svg">
  <img src="docs/diagrams/tickwork.light.svg" width="920" alt="ITCH from a file or from MoldUDP64 over UDP is parsed into order books, which a second plain book must equal; real orders from the feed grade the fill rule of the backtest, which runs a strategy against the books. Daily bars and formulas go through a column engine, which must agree with a pandas reference, into a report.">
</picture>

## What it found

**1. The backtest sees half of real fills on time, and almost never invents one.** 885,059 real resting orders on six NASDAQ days were each swapped for a simulated copy: same price, size, moment and place in line. By the time the real order had left the book, a copy that knows the whole line had traded for 50% of the orders that really traded, and for 0.01% of those that did not (41% with the real order merely hidden, instead of its trades passing to whoever waited behind). It is late more than wrong: of the orders that filled completely it had seen 82% a second later and 93% a minute later, because a replayed feed shows a fill only once something trades behind or past the order, and half the filled orders had nobody waiting. So it sees least of the orders with nothing ahead of them (39% of their fills) and most of those behind 2,000 shares or more (75%). Counting only the shares ahead, with cancels spread evenly, catches more (56%), is wrong ten times as often, and for 6 in 100 trades before the real order did. Grading also found a fault: orders ranked at a better price than the feed shows filled the copy early; fixing it on a seventh day cut false fills from 0.20% to 0.02%. ([method and tables](measurements/README.md#the-fill-rule-against-real-orders))

**2. On seven real days, trading formulas minute by minute loses to the spread.** The 500 most traded names, $1 million, costs read off the order books. Weighed on the day before, 82 of the [101 Formulaic Alphas](https://arxiv.org/abs/1601.00991) earned −0.013 basis points before costs on each dollar traded and paid 3.031; the ten examples earned −0.061 and paid 3.106. The median half spread alone was 2.3 to 2.9. The loss is far outside the noise from one day to the next; whether there is any small edge before costs, seven days cannot say. Nor does this cover waiting in line rather than crossing the spread. ([tables](measurements/README.md#one-minute-trading-on-seven-days))

**3. The books hold up on real data.** Seven whole NASDAQ days, 2,369,197,548 messages: equal to a second, plainly written book after every message at the touched prices, and whole books equal every 5 million. 30 January 2019, 368 million messages, goes in at 7 to 8 million messages a second on a shared runner. ([per day](measurements/README.md#books-on-real-days))

## What it does

- **Reads ITCH 5.0** without copying and keeps every instrument's book with its first-in, first-out queues.
- **Takes the feed off the network** as [MoldUDP64](https://www.nasdaqtrader.com/content/technicalsupport/specifications/dataproducts/moldudp64.pdf): two lines, lost, doubled and late packets, requests for what neither brought, and joining during the day from a picture of the book ([GLIMPSE](https://www.nasdaqtrader.com/content/technicalsupport/specifications/dataproducts/GLIMPSE_5_0.pdf) over [SoupBinTCP](https://www.nasdaqtrader.com/content/technicalsupport/specifications/dataproducts/soupbintcp.pdf)).
- **Backtests** a strategy, repeatable from a seed: feed and order delays, place in the queue, partial fills, fees, integer accounts; many instruments on one account behind risk limits and a kill switch.
- **Computes formulas** such as `-correlation(rank(close), rank(volume), 10)` in a small typed language that computes a common part once.
- **Reports how far to believe them** as one HTML page: walk-forward combination, every cost item by item ([square-root impact](https://arxiv.org/abs/1105.1694), borrowing, volume limits), the [deflated Sharpe ratio](https://doi.org/10.3905/jpm.2014.40.5.094) and the [probability of backtest overfitting](https://doi.org/10.21314/JCF.2016.322). Given one-minute bars with measured spreads, it charges those instead of assumed ones.

![The demo: a real order on the order book over time beside the simulator's copy of it, which only counts the shares ahead and trades too early.](docs/demo.png)

The [demo page](demo) runs the engine in the browser: the book as a heat map, one real order beside the copy the simulator follows, a listener that joins late, and what a typed rule keeps after costs. It is not published yet; run it locally.

## Checked against something simpler

Each fast part must agree with a plain one: the book with a second book, the formulas with pandas (all 101 to within 7.8e-13), the browser build with the native one, the queue under every interleaving with [loom](https://github.com/tokio-rs/loom), the network receiver with the file under lost, late and doubled packets. The [full list with commands](measurements/README.md#what-else-was-checked).

## Speed

One message goes into the books in 191 ns at the median and becomes an order in 211 ns (503 and 463 ns at p99), on a generated day much easier than a real one; over UDP loopback, a packet read becomes an order sent in 12 µs. Handing the books a whole packet at once raises throughput by 59% at 8 messages a packet and 75% at 30, and barely moves the latency over UDP. Eight formulas over 3000 instruments take 1.65 s on one thread, against 3.10 s for polars and 3.20 s for pandas. No network card or exchange is in any figure. ([all figures](measurements/README.md))

## Run it

Needs [Rust](https://rustup.rs) and [uv](https://docs.astral.sh/uv/).

```sh
uv sync --extra paper
uv run tickwork sample bars.parquet                  # made-up bars with a weak planted effect
uv run tickwork report bars.parquet                  # writes report.html
uv run tickwork backtest                             # a generated day, or --itch FILE --symbol AAPL
uv run tickwork paper check                          # downloads the paper, compares with pandas
uv run pytest && cargo test --release
cargo run --release --bin synth -- --messages 1000000 --instruments 500 --resting 100000 > day.itch
cargo run --release --bin grade -- day.itch --one-in 20 --any-time    # the fill rule against its orders
cargo run --release --bin bars -- NASDAQ_FILE 2019-01-30 > bars.csv   # a real day, then `tickwork report bars.csv --universe 500`
cargo run --release --bin feed                       # a day over UDP with packets lost
cargo run --release --bin bench
rustup target add wasm32-unknown-unknown             # once, for the demo page
uv run python demo/build.py && python3 -m http.server -d demo      # then open localhost:8000
```

NASDAQ publishes [sample days](https://emi.nasdaq.com/ITCH/). I found no terms that allow passing them on, so none of their data is in this repository.

## Missing values and formulas

A missing value stays missing through every operation, and a result that is not finite becomes missing. Ties in a rank share the average rank. The formulas of the paper are under WorldQuant's copyright, so they are not here: `tickwork paper` reads them from your own download. 19 of them need industry classes or market value and run when the data has them.

## What it cannot do

- Simulated orders do not move the market. A backtest learns of a fill only from what trades behind or past the order.
- One exchange format. The network side has run on one machine only, with no exchange gateway and no authentication: whoever can send to the group can put messages in.
- Daily or one-minute bars held in memory. From daily bars the costs are assumed sizes; from minute bars they are measured for orders that cross the spread at once, not for orders that wait.
- One year of seven sample days is not a sample of markets.

[hftbacktest](https://github.com/nkaz001/hftbacktest) goes much further in modelling latency and queues and can trade live; [Alphalens](https://github.com/stefan-jansen/alphalens-reloaded) has a far richer factor report. tickwork is smaller, and checks each fast part against a plain one.

Apache-2.0.
