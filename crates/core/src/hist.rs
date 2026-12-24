//! A histogram of durations in nanoseconds, exact below 64 and within 1.6 % above.

const SUB: u32 = 6;

#[derive(Clone)]
pub struct Histogram {
    counts: Vec<u64>,
    pub total: u64,
    pub max: u64,
}

fn bucket(v: u64) -> usize {
    let shift = (64 - v.leading_zeros()).saturating_sub(SUB + 1);
    ((shift as usize) << SUB) + (v >> shift) as usize
}

/// The largest value of a bucket.
fn upper(b: usize) -> u64 {
    let shift = (b >> SUB).saturating_sub(1);
    let low = (b - (shift << SUB)) as u64;
    (low << shift) + ((1 << shift) - 1)
}

impl Default for Histogram {
    fn default() -> Self {
        Histogram { counts: vec![0; bucket(u64::MAX) + 1], total: 0, max: 0 }
    }
}

impl Histogram {
    pub fn record(&mut self, ns: u64) {
        self.counts[bucket(ns)] += 1;
        self.total += 1;
        self.max = self.max.max(ns);
    }

    /// The value that at least the share `q` of the records do not exceed.
    pub fn quantile(&self, q: f64) -> u64 {
        let want = (q * self.total as f64).ceil().max(1.0) as u64;
        let mut seen = 0;
        for (b, &n) in self.counts.iter().enumerate() {
            seen += n;
            if seen >= want {
                return upper(b).min(self.max);
            }
        }
        self.max
    }

    /// `(largest value of the bucket, records in it)` for the buckets in use.
    pub fn buckets(&self) -> impl Iterator<Item = (u64, u64)> + '_ {
        self.counts.iter().enumerate().filter(|(_, n)| **n > 0).map(|(b, &n)| (upper(b), n))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buckets_hold_their_values_closely() {
        for v in (0..5_000).chain([u64::MAX / 3, u64::MAX]) {
            let top = upper(bucket(v));
            assert!(top >= v && (top - v) as f64 <= v as f64 / 64.0, "{v} -> {top}");
        }
        let mut h = Histogram::default();
        (1..=1000).for_each(|v| h.record(v));
        assert!((500..=508).contains(&h.quantile(0.5)));
        assert_eq!((h.quantile(1.0), h.max), (1000, 1000));
    }
}
