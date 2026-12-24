"""Formulas written for this project, for the tests and the demo. None is from a paper."""

EXAMPLES = {
    "reversal_5d": "rank(-delta(close, 5))",
    "reversal_volume": "rank(-delta(close, 3)) * rank(volume / adv20)",
    "vwap_gap": "rank((vwap - close) / close)",
    "close_in_range": "rank((close - low) / (high - low))",
    "smooth_reversal": "-decay_linear(returns, 8)",
    "volume_price": "-correlation(rank(close), rank(volume), 10)",
    "new_high": "ts_argmax(close, 20) / 20",
    "trend_or_fade": "stddev(returns, 20) > 0.02 ? -delta(close, 5) : delta(close, 5)",
    "scaled_momentum": "scale(mean(returns, 20) / stddev(returns, 20))",
    "low_volatility": "rank(-stddev(returns, 30))",
}

CHECKS = [
    *EXAMPLES.values(),
    "delay(close, 2) - open",
    "sum(returns, 7) + product(1 + returns, 4)",
    "ts_min(low, 9) / ts_max(high, 9)",
    "min(close, 5) + max(close, 2 * 3)",
    "min(close, open) - max(vwap, delay(close, 1))",
    "ts_argmin(low, 11) - ts_argmax(high, 11)",
    "ts_rank(volume, 15.7)",
    "covariance(high, volume, 6)",
    "correlation(close, open, 2)",
    "signedpower(returns, 0.5) + abs(delta(vwap, 1)) ^ 2",
    "log(volume) * sign(delta(close, 1))",
    "rank(sign(delta(close, 1)))",
    "rank(ts_rank(close, 5) * ts_rank(volume, 5))",
    "scale(delta(close, 1), 2)",
    "(close > open && volume > adv10) || !(low < delay(low, 1)) ? 1 : -1",
    "(high >= low) * (close <= high) + (open == close) - (open != close)",
    "adv20 / (1 + adv5)",
    "-rank(open) ^ 0.5",
    "close / (close - close)",
]
