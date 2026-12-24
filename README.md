# tickwork

Exchange data to order book to backtest, in Rust, for research on trading signals. It reads NASDAQ TotalView-ITCH 5.0, rebuilds the book of every instrument, and replays a day against a strategy. It never trades and makes no claim about profit.

## What works today

- **Feed and book.** An ITCH 5.0 parser that borrows from its input, and a book with first-in, first-out queues. A second, plainly written book checks it: on 7,145,408 messages of a real NASDAQ day the touched prices and order counts were equal after every message, and the whole books 8 times over ([log](measurements/real-sample/verify.txt)).
- **A lock-free queue** between the reading and the book thread, model-checked with [loom](https://github.com/tokio-rs/loom), and a benchmark of throughput and latency.
- **Backtest.** Event-driven and repeatable from a seed: feed and order delays, exact queue position (the full feed numbers every order ahead), partial fills, fees, integer accounts. Tests cut the day off to show that nothing looks ahead.

## Run it

Needs [Rust](https://rustup.rs).

```sh
cargo test --release
RUSTFLAGS="--cfg loom" cargo test --release --test spsc_loom
cargo run --release --bin bench                 # a generated day, the same everywhere
cargo run --release --bin verify -- day.itch    # your own ITCH file, uncompressed
cargo +nightly fuzz run feed                    # needs cargo-fuzz
```

NASDAQ publishes [sample days](https://emi.nasdaq.com/ITCH/); none of their data is in this repository.

## What it cannot do yet

- A formula language for alphas, the Python package and a browser demo are being built.
- The backtest follows one instrument, and its orders do not move the market: the replayed day goes on as if they had never been there.
- Only ITCH 5.0 from a file; no network feed (MoldUDP64), no other exchange.

Apache-2.0.
