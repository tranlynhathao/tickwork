# tickwork

Exchange data to order book to backtest, in Rust, for research on trading signals. It reads NASDAQ TotalView-ITCH 5.0, rebuilds the book of every instrument, replays a day against a strategy, and computes formulaic alphas over a panel of instruments. It never trades and makes no claim about profit.

## What works today

- **Feed and book.** An ITCH 5.0 parser that borrows from its input, and a book with first-in, first-out queues. A second, plainly written book checks it: on 7,145,408 messages of a real NASDAQ day the touched prices and order counts were equal after every message, and the whole books 8 times over ([log](measurements/real-sample/verify.txt)).
- **A lock-free queue** between the reading and the book thread, model-checked with [loom](https://github.com/tokio-rs/loom), and a benchmark of throughput and latency.
- **Backtest.** Event-driven and repeatable from a seed: feed and order delays, exact queue position (the full feed numbers every order ahead), partial fills, fees, integer accounts. Tests cut the day off to show that nothing looks ahead.
- **Formulas.** A small typed language (`rank`, `delta`, `correlation`, `decay_linear`, `ts_rank`, …) compiled into one graph that computes each shared part once, then run over columns in parallel. Every operation is compared with a second, plain implementation in pandas.
- **Python and command line.** Parquet, Arrow or CSV in; information coefficient, turnover, decay and the [deflated Sharpe ratio](https://papers.ssrn.com/sol3/papers.cfm?abstract_id=2460551) out, with a ledger that counts every formula you have tried.

## Run it

Needs [Rust](https://rustup.rs) and [uv](https://docs.astral.sh/uv/).

```sh
uv sync --extra paper
uv run tickwork sample bars.parquet              # made-up bars with a weak planted effect
uv run tickwork eval bars.parquet "rank(-delta(close, 5))"
uv run tickwork backtest                         # a generated day, or --itch FILE --symbol AAPL
uv run tickwork paper check                      # 101 Formulaic Alphas against pandas
uv run pytest

cargo test --release
RUSTFLAGS="--cfg loom" cargo test --release --test spsc_loom
cargo run --release --bin bench                 # a generated day, the same everywhere
cargo run --release --bin verify -- day.itch    # your own ITCH file, uncompressed
cargo +nightly fuzz run feed                    # needs cargo-fuzz
```

NASDAQ publishes [sample days](https://emi.nasdaq.com/ITCH/); none of their data is in this repository.

## Missing values and ties

A missing value stays missing through every operation, comparisons included, and a result that is not finite becomes missing. A rolling operation needs its whole window. Ties in a rank share the average rank; `ts_argmax` counts from the oldest day, starting at 1, and takes the first of equal values.

[101 Formulaic Alphas](https://arxiv.org/abs/1601.00991) by Z. Kakushadze gives formulas whose copyright is WorldQuant's, so they are not in this repository: `tickwork paper` downloads the paper to your machine and reads them from it. 19 of them need industry classes or market value and are left out.

## What it cannot do yet

- A browser demo is being built.
- Daily bars held in memory; no industry neutralisation, and the scores count no trading costs.
- The backtest follows one instrument, and its orders do not move the market: the replayed day goes on as if they had never been there.
- Only ITCH 5.0 from a file; no network feed (MoldUDP64), no other exchange.

Apache-2.0.
