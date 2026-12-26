# Measurements

Raw outputs are in the folders here; this page puts them side by side. GitHub's shared runners (4 vCPUs, Linux) differ and share their machine, so compare only numbers from one row or one run. Nothing has been measured on a quiet Mac. No NASDAQ data is in this repository, only counts and aggregates made from it.

## The fill rule against real orders

[`fills/`](fills), one file a day, made by `gh workflow run real-day.yml -f file=MMDDYYYY.NASDAQ_ITCH50.gz -f what=grade` (or `gunzip -c day.gz | grade -`). The method is fixed in [`grade.rs`](../crates/core/src/grade.rs). One new resting order in 1000, placed from 09:35 to 15:30, is replaced by an identical simulated one. 30 January 2019 was used to find mistakes; the other six days give the numbers.

Six days, 885,059 orders graded, 27,687 of them with a fill. *Seen in time* means the copy had traded by the time the real order left the book. *Passed on* gives what the real order traded to whoever waited behind it at its price; *only hidden* drops its messages and changes nothing else.

| | every order ahead known | shares only, cancels behind | in proportion | ahead |
|---|---|---|---|---|
| real order only hidden: real fills seen by the time the order left, % | 41.09 | 31.98 | 48.87 | 50.33 |
| real order only hidden: filled though the real one was not, % | 0.01 | 0.01 | 0.10 | 0.17 |
| its trades passed on: real fills seen by the time the order left, % | 49.67 | 45.82 | 56.26 | 57.14 |
| its trades passed on: filled though the real one was not, % | 0.01 | 0.01 | 0.10 | 0.17 |
| passed on, orders filled completely: first share before the real one, % | 0.00 | 0.07 | 5.73 | 7.77 |
| passed on, orders filled completely: in the same nanosecond, % | 48.46 | 43.47 | 49.43 | 48.55 |
| passed on, orders filled completely: seen within 1 s after, % | 82.01 | 80.95 | 82.99 | 83.25 |
| passed on, orders filled completely: seen within 60 s after, % | 93.27 | 92.88 | 93.68 | 93.78 |

Each day, every order ahead known, trades passed on:

| day | orders graded | really filled, % | another waited behind, % | fills seen in time, % | filled though not, % |
|---|---|---|---|---|---|
| 2019-03-27 | 192,302 | 2.68 | 48.11 | 48.15 | 0.01 |
| 2019-07-30 | 120,259 | 3.89 | 50.52 | 50.70 | 0.01 |
| 2019-08-30 | 135,314 | 3.00 | 50.91 | 51.35 | 0.01 |
| 2019-10-30 | 130,449 | 3.52 | 48.34 | 48.93 | 0.01 |
| 2019-12-30 | 118,957 | 3.12 | 49.06 | 49.62 | 0.01 |
| 2020-01-30 | 187,778 | 2.92 | 48.75 | 49.61 | 0.01 |

Where it goes wrong, pooled. A share above 100 means the rule filled more copies than real orders filled.

By size in shares, its trades passed on:

| | orders | really filled, % | copies filled, % of real: every order known | in proportion | ahead |
|---|---|---|---|---|---|
| under 100 | 77,467 | 9.43 | 43 | 49 | 50 |
| 100 | 562,854 | 2.75 | 50 | 60 | 63 |
| 101 to 499 | 131,419 | 2.72 | 58 | 69 | 73 |
| 500 and more | 113,319 | 1.17 | 67 | 83 | 92 |
| all | 885,059 | 3.13 | 50 | 59 | 62 |

By price levels better than its own, its trades passed on:

| | orders | really filled, % | copies filled, % of real: every order known | in proportion | ahead |
|---|---|---|---|---|---|
| none: at the best | 425,060 | 5.46 | 50 | 59 | 62 |
| 1 | 92,093 | 2.36 | 48 | 59 | 62 |
| 2 to 4 | 122,664 | 1.06 | 50 | 57 | 60 |
| 5 and more | 245,242 | 0.41 | 60 | 67 | 68 |
| all | 885,059 | 3.13 | 50 | 59 | 62 |

By shares ahead when placed, its trades passed on:

| | orders | really filled, % | copies filled, % of real: every order known | in proportion | ahead |
|---|---|---|---|---|---|
| none | 263,700 | 3.53 | 39 | 39 | 39 |
| 1 to 499 | 270,633 | 4.37 | 48 | 60 | 62 |
| 500 to 1999 | 189,897 | 2.17 | 65 | 84 | 90 |
| 2000 and more | 160,829 | 1.52 | 75 | 91 | 103 |
| all | 885,059 | 3.13 | 50 | 59 | 62 |

Executions not of the first order in line: 1.15 to 1.63%, of which 92 to 98% at another price than the order shows.


One change to the rule was made on 30 January 2019 and none after: a trade counts at the price it was made, not the price the order shows ([before](fills/2019-01-30-before-the-change.txt), [after](fills/2019-01-30.txt): false fills 0.20% to 0.02%, fills before the real one 0.83% to none, fills seen in time 52% to 51%). Six days picked by what NASDAQ publishes say how the rule does on those days, not on every market.

## One-minute trading on seven days

[`bars/`](bars): for each name and minute, the spread, depth and the cost of taking $1,000, $10,000 and $100,000 are read off the order books, and the formulas are traded minute by minute, weighed on the day before, flat at each close. Made by `gh workflow run real-day.yml -f what=bars`.

| 500 most traded names, $1 million | 10 examples | 82 of the 101 (price and volume only) |
|---|---|---|
| Earned before costs, basis points per dollar traded | −0.061 | −0.013 |
| Paid | 3.106 | 3.031 |
| Days of 6 ahead before costs | 1 | 2 |
| Mean before costs, % of capital a day (standard error) | −0.14 (0.12) | −0.04 (0.15) |
| Formulas ahead before costs on all 7 days, alone | 0 (a coin: 0.1) | 1 (a coin: 0.6) |

Median half spread over the names, by day: 2.27 to 2.93 basis points. Taking $100,000 cost 5.19 to 8.51. Trading only where it had paid, the book hardly trades and ends the days within 0.03% of where it began.

## Books on real days

[`real-sample/`](real-sample), each sample day NASDAQ still served on 26 December 2026, reading ahead, three runs a day; one book held at most 169 MiB.

| day | messages | instruments | most orders resting | equal to the plain book | into the books | CPU |
|---|---|---|---|---|---|---|
| 30 Jan 2019 | 368 M | 8,713 | 1.74 M | yes | 8.0 M/s | AMD EPYC 9V74 |
| 27 Mar 2019 | 422 M | 8,712 | 1.82 M | yes | 8.8 to 9.1 M/s | AMD EPYC 9V45 |
| 30 Jul 2019 | 282 M | 8,849 | 1.96 M | yes | 6.7 to 6.8 M/s | AMD EPYC 7763 |
| 30 Aug 2019 | 310 M | 8,841 | 1.96 M | yes | 7.5 M/s | AMD EPYC 9V74 |
| 30 Oct 2019 | 294 M | 8,886 | 1.82 M | yes | 7.2 to 7.5 M/s | Intel Xeon 6975P-C |
| 30 Dec 2019 | 269 M | 8,906 | 1.92 M | yes | 5.5 to 5.7 M/s | Intel Xeon Platinum 8573C |
| 30 Jan 2020 | 423 M | 8,915 | 1.93 M | yes | 7.4 to 7.5 M/s | Intel Xeon 6975P-C |

A real day went into the books about three times slower than a small generated one: the book is larger, and each message waits on memory for the order index, the order and its price level. The index is now one array, an order holds the slot of its level, and a reader that has the next messages in hand asks for what they will need. 30 January 2019, before and after on the same machine, millions of messages a second ([`runner/layout-arm.txt`](runner/layout-arm.txt), [`layout-x86.txt`](runner/layout-x86.txt)):

| | before | new layout, one at a time | new layout, reading ahead |
|---|---|---|---|
| Arm Neoverse-N2 | 3.6 | 3.8 | 7.1 |
| Intel Xeon 6975P-C | 3.8 to 3.9 | 4.4 to 4.6 | 7.1 to 7.2 |

## The network receiver, a packet at a time

[`packets/crowded.txt`](packets/crowded.txt): a generated day shaped like a real one (8,000 instruments, 1.5 million orders resting), `cargo run --release --bin bench -- --crowded`, AMD EPYC 9V74.

| messages a packet | no network, one at a time | no network, a packet at a time | over UDP, p99 packet read to order sent, 50,000 messages/s, one at a time / packet |
|---|---|---|---|
| 1 | 3.52 M/s | 3.45 M/s | 22.8 µs / 23.8 µs |
| 8 | 3.56 M/s | 5.67 M/s | 29.2 µs / 29.4 µs |
| 30 | 3.67 M/s | 6.42 M/s | 40.4 µs / 36.9 µs |

The gain is in throughput. Over UDP the kernel's time hides most of it: p99 moved only at 30 messages a packet, by about a tenth, in one run. At 200,000 packets of one message a second neither way keeps up: the wait grows to seconds.

## Latency on a small generated day

One run on an AMD EPYC 9V74 ([`runner/summary.txt`](runner/summary.txt)). That day (3,000,502 messages, 500 instruments, at most 122,000 orders resting) is much easier than a real one (1.74 million resting).

| | p50 | p99 | p99.9 |
|---|---|---|---|
| One message into the books | 191 ns | 503 ns | 695 ns |
| Tick to order, one thread | 211 ns | 463 ns | 1.9 µs |
| The same with the risk gate | 251 ns | 535 ns | 2.1 µs |
| Tick to order through two queues, 500,000 messages/s | 363 ns | 3.6 µs | 11 µs |
| Tick to order through two queues, 2,000,000 messages/s | 347 ns | 696 µs | 1.1 ms |
| Packet read from UDP to order sent by UDP, 50,000 messages/s | 12 µs | 18 µs | 29 µs |
| Packet due to order sent, over UDP loopback, 50,000 messages/s | 18 µs | 27 µs | 44 µs |
| Packet due to order sent, over UDP loopback, 100,000 messages/s | 19 µs | 2.8 ms | 5.2 ms |

*Tick to order* is timed only for messages that lead to an order. The first five rows stop when the order is encoded or queued. Through queues and over UDP the clock starts when the message was due, so a stall shows in every message it delays. The UDP rows include the kernel's loopback, sequencing, the book, the strategy and the send, but no network card, wire, switch or exchange, and nothing was lost.

## Formulas

Eight formulas over 1250 days of 3000 instruments, Intel Xeon 6975P-C, best of 3; they use only operations pandas and polars have built in, and all three agreed to 1e-6 on every cell ([`alpha_speed.py`](alpha_speed.py), [`runner/speed.txt`](runner/speed.txt)).

| | 1 thread | 4 threads |
|---|---|---|
| tickwork | 1.65 s | 0.78 s |
| polars 2.2.0 | 3.10 s | 1.49 s |
| pandas 3.1.2 | 3.20 s | (uses one) |

## Research on made-up bars

The sample bars have a weak reversal planted in them. Combined walk-forward on $1 million, a year, with the Sharpe ratio ([`runner/report.txt`](runner/report.txt)):

| | before costs | after costs | after costs, trading less |
|---|---|---|---|
| 10 examples | +4.7% (1.24) | −31.6% (−8.23) | −0.1% (−0.97) |
| 101 of the paper | +9.5% (1.88) | −37.0% (−7.32) | −0.4% (−0.19) |

It still loses. It loses less because it hardly trades: on these bars the effect does not pay for its own turnover.

## What else was checked

| Check | Result | Repeat it |
|---|---|---|
| Joining late: 100 seeds with lost, late and doubled packets, and over real multicast and TCP into a second day | once the picture is in, the book equals the book read from the file after every message | `cargo test --release --test join` |
| Risk limits, partial fills included | no order leaves that would add past a limit; nothing leaves after a halt; a desk without limits equals each instrument run alone | `cargo test --release --test desk` |
| Queue under every interleaving, with [loom](https://github.com/tokio-rs/loom) | passes; weakening one `Release` to `Relaxed` is caught | `RUSTFLAGS="--cfg loom" cargo test --release --test spsc_loom` |
| A day over two UDP lines with about 1 packet in 20 lost, 1 in 20 late and 1 in 50 doubled on each | the book from the network equalled the book from the file after each of 500,102 messages | `cargo run --release --bin feed` |
| Damaged input and packets | no panic, both books still equal, messages in order | `cargo test --release`, `cargo +nightly fuzz run feed`, `… run mold` |
| No look into the future | cutting the data off changes nothing before the cut, in backtests and formulas | `cargo test --release`, `uv run pytest` |
| [101 Formulaic Alphas](https://arxiv.org/abs/1601.00991) against pandas | all 101 agree, to within 7.8e-13 relative ([per formula](runner/paper101.csv)) | `uv run tickwork paper check` |
| Browser engine against the native one | 2,475,000 formula values identical to the bit; 30 cost accounts to 1e-9; three backtests with the same orders and fills | the `web` job in [CI](../.github/workflows/ci.yml) |
| Trading only where it paid, on data with a known answer | a strong planted effect is still traded and earns; on noise it trades 2% as much as the cost-blind book over 20 seeds, at most 10% | `uv run pytest tests/test_research.py` |
| Overfitting measure on data with a known answer | about one half among noise, near 0 with one real edge, near 1 when good halves must be paid back | `uv run pytest tests/test_research.py` |
