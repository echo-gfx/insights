//! Hybrid exact + compact log-linear HDR duration histogram for fast preview quantiles.
//!
//! Keeps exact nanosecond samples while `count <= 64`, then promotes to a compact
//! octave-windowed HDR sketch with 64 linear sub-buckets per power-of-two octave
//! (~0.78% max relative error using bucket midpoints, clamped to `[min_ns, max_ns]`).

const EXACT_CAP: usize = 64;
const SUB_BITS: u32 = 6;
const SUB_BUCKETS: usize = 1 << SUB_BITS; // 64
const SUB_MASK: u64 = (SUB_BUCKETS as u64) - 1;

#[inline]
fn percentile_index(len: u64, pct: f64) -> u64 {
    if len == 0 {
        return 0;
    }
    let clamped = pct.clamp(0.0, 100.0);
    let rank = ((clamped * len as f64) / 100.0).ceil().max(1.0) as u64;
    rank.saturating_sub(1).min(len - 1)
}

#[inline]
fn encode(value: u64) -> (u8, usize) {
    debug_assert!(value > 0);
    let exp = (u64::BITS - 1 - value.leading_zeros()) as u8;
    let sub = if u32::from(exp) >= SUB_BITS {
        ((value >> (u32::from(exp) - SUB_BITS)) & SUB_MASK) as usize
    } else {
        (value - (1_u64 << exp)) as usize
    };
    (exp, sub)
}

#[inline]
fn decode_midpoint(exp: u8, sub: usize) -> u64 {
    let base = 1_u64 << exp;
    if u32::from(exp) >= SUB_BITS {
        let shift = u32::from(exp) - SUB_BITS;
        let width = 1_u64 << shift;
        let lo = base | ((sub as u64) << shift);
        lo.saturating_add(width >> 1)
    } else {
        base | (sub as u64)
    }
}

#[derive(Clone, Debug)]
struct HdrSketch {
    total: u64,
    zero_count: u64,
    min_ns: u64,
    max_ns: u64,
    first_exp: u8,
    num_exp: u8,
    counts: Vec<u32>,
}

impl HdrSketch {
    fn with_exp_range(min_exp: u8, max_exp: u8) -> Self {
        let first_exp = min_exp;
        let num_exp = max_exp.saturating_sub(first_exp).saturating_add(1).max(1);
        Self {
            total: 0,
            zero_count: 0,
            min_ns: u64::MAX,
            max_ns: 0,
            first_exp,
            num_exp,
            counts: vec![0_u32; usize::from(num_exp) << SUB_BITS],
        }
    }

    #[cold]
    #[inline(never)]
    fn grow_for(&mut self, exp: u8) {
        let last_exp = self.first_exp + self.num_exp - 1;
        if exp < self.first_exp {
            let grow = usize::from(self.first_exp - exp);
            let old_len = self.counts.len();
            self.counts.resize(old_len + grow * SUB_BUCKETS, 0);
            self.counts.copy_within(0..old_len, grow * SUB_BUCKETS);
            self.counts[..grow * SUB_BUCKETS].fill(0);
            self.first_exp = exp;
            self.num_exp += grow as u8;
        } else if exp > last_exp {
            let grow = usize::from(exp - last_exp);
            self.counts
                .resize(self.counts.len() + grow * SUB_BUCKETS, 0);
            self.num_exp += grow as u8;
        }
    }

    #[inline]
    fn record(&mut self, value: u64) {
        self.total = self.total.saturating_add(1);
        if value < self.min_ns {
            self.min_ns = value;
        }
        if value > self.max_ns {
            self.max_ns = value;
        }
        if value == 0 {
            self.zero_count = self.zero_count.saturating_add(1);
            return;
        }
        let (exp, sub) = encode(value);
        let off = exp.wrapping_sub(self.first_exp);
        if off >= self.num_exp {
            self.grow_for(exp);
        }
        let off = exp - self.first_exp;
        let idx = (usize::from(off) << SUB_BITS) | sub;
        self.counts[idx] = self.counts[idx].saturating_add(1);
    }

    fn merge(&mut self, other: &Self) {
        if other.total == 0 {
            return;
        }
        self.total = self.total.saturating_add(other.total);
        self.zero_count = self.zero_count.saturating_add(other.zero_count);
        if other.min_ns < self.min_ns {
            self.min_ns = other.min_ns;
        }
        if other.max_ns > self.max_ns {
            self.max_ns = other.max_ns;
        }
        let other_last = other.first_exp + other.num_exp - 1;
        let off_lo = other.first_exp.wrapping_sub(self.first_exp);
        if off_lo >= self.num_exp {
            self.grow_for(other.first_exp);
        }
        let off_hi = other_last.wrapping_sub(self.first_exp);
        if off_hi >= self.num_exp {
            self.grow_for(other_last);
        }
        let offset = usize::from(other.first_exp - self.first_exp) * SUB_BUCKETS;
        for (dst, &src) in self.counts[offset..offset + other.counts.len()]
            .iter_mut()
            .zip(other.counts.iter())
        {
            *dst = dst.saturating_add(src);
        }
    }

    fn quantile(&self, pct: f64) -> u64 {
        if self.total == 0 {
            return 0;
        }
        let target = percentile_index(self.total, pct);
        if target < self.zero_count {
            return 0;
        }
        let mut seen = self.zero_count;
        for exp_off in 0..usize::from(self.num_exp) {
            let base = exp_off * SUB_BUCKETS;
            for sub in 0..SUB_BUCKETS {
                let c = u64::from(self.counts[base + sub]);
                if c == 0 {
                    continue;
                }
                seen = seen.saturating_add(c);
                if seen > target {
                    let est = decode_midpoint(self.first_exp + exp_off as u8, sub);
                    return est.clamp(self.min_ns, self.max_ns);
                }
            }
        }
        self.max_ns
    }
}

/// Exact for `count <= 64`, compact log-linear HDR sketch beyond that.
#[derive(Clone, Debug)]
pub struct DurationHistogram(HistogramInner);

#[derive(Clone, Debug)]
enum HistogramInner {
    Exact(Vec<u64>),
    Sketch(HdrSketch),
}

impl Default for DurationHistogram {
    fn default() -> Self {
        Self(HistogramInner::Exact(Vec::new()))
    }
}

impl DurationHistogram {
    #[inline]
    pub fn record(&mut self, dur_ns: u64) {
        match &mut self.0 {
            HistogramInner::Exact(values) if values.len() < EXACT_CAP => values.push(dur_ns),
            HistogramInner::Exact(values) => {
                let mut sketch = Self::promote_slice(values, Some(dur_ns));
                sketch.record(dur_ns);
                self.0 = HistogramInner::Sketch(sketch);
            }
            HistogramInner::Sketch(sketch) => sketch.record(dur_ns),
        }
    }

    pub fn merge(&mut self, other: Self) {
        if other.is_empty() {
            return;
        }
        if self.is_empty() {
            *self = other;
            return;
        }
        match (&mut self.0, other.0) {
            (HistogramInner::Exact(dst), HistogramInner::Exact(src))
                if dst.len() + src.len() <= EXACT_CAP =>
            {
                dst.extend(src);
            }
            (dst @ HistogramInner::Exact(_), src) => {
                let mut sketch = Self::inner_to_sketch(dst);
                sketch.merge(&Self::inner_to_sketch(&src));
                *dst = HistogramInner::Sketch(sketch);
            }
            (HistogramInner::Sketch(dst), HistogramInner::Exact(values)) => {
                for v in values {
                    dst.record(v);
                }
            }
            (HistogramInner::Sketch(dst), HistogramInner::Sketch(src)) => {
                dst.merge(&src);
            }
        }
    }

    fn promote_slice(values: &[u64], extra: Option<u64>) -> HdrSketch {
        let mut min_exp = u8::MAX;
        let mut max_exp = 0_u8;
        for v in values.iter().copied().chain(extra) {
            if v > 0 {
                let exp = (u64::BITS - 1 - v.leading_zeros()) as u8;
                min_exp = min_exp.min(exp);
                max_exp = max_exp.max(exp);
            }
        }
        let mut sketch = if min_exp <= max_exp {
            HdrSketch::with_exp_range(min_exp.saturating_sub(1), (max_exp + 1).min(63))
        } else {
            HdrSketch::with_exp_range(0, 0)
        };
        for &v in values {
            sketch.record(v);
        }
        sketch
    }

    fn inner_to_sketch(inner: &HistogramInner) -> HdrSketch {
        match inner {
            HistogramInner::Exact(values) => Self::promote_slice(values, None),
            HistogramInner::Sketch(sketch) => sketch.clone(),
        }
    }

    #[inline]
    pub fn len(&self) -> u64 {
        match &self.0 {
            HistogramInner::Exact(values) => values.len() as u64,
            HistogramInner::Sketch(sketch) => sketch.total,
        }
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    #[inline]
    pub fn is_exact(&self) -> bool {
        matches!(self.0, HistogramInner::Exact(_))
    }

    /// Returns `(p50, p95, p99)` in nanoseconds.
    pub fn quantiles_p50_p95_p99(&self) -> (u64, u64, u64) {
        match &self.0 {
            HistogramInner::Exact(values) => {
                if values.is_empty() {
                    return (0, 0, 0);
                }
                let mut sorted = values.clone();
                crate::markers::select_percentiles(&mut sorted)
            }
            HistogramInner::Sketch(sketch) => (
                sketch.quantile(50.0),
                sketch.quantile(95.0),
                sketch.quantile(99.0),
            ),
        }
    }

    pub fn quantile(&self, pct: f64) -> u64 {
        match &self.0 {
            HistogramInner::Exact(values) => {
                if values.is_empty() {
                    return 0;
                }
                let mut sorted = values.clone();
                let idx = percentile_index(sorted.len() as u64, pct) as usize;
                *sorted.select_nth_unstable(idx).1
            }
            HistogramInner::Sketch(sketch) => sketch.quantile(pct),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_up_to_64_samples() {
        let mut hist = DurationHistogram::default();
        for v in (1..=64_u64).rev() {
            hist.record(v * 100);
        }
        assert!(hist.is_exact());
        assert_eq!(hist.len(), 64);
        assert_eq!(hist.quantiles_p50_p95_p99(), (3_200, 6_100, 6_400));
    }

    #[test]
    fn promotes_and_tracks_skewed_100k_within_two_percent() {
        let mut a = DurationHistogram::default();
        let mut b = DurationHistogram::default();
        let mut exact = Vec::with_capacity(100_000);
        let mut seed = 0x1234_5678_9abc_def0_u64;
        for i in 0..100_000_usize {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let v = if i % 100 == 0 {
                // Heavy tail up to ~50 ms
                5_000_000 + (seed % 45_000_000)
            } else if i % 20 == 0 {
                0
            } else {
                // Typical 50 us - 2 ms
                50_000 + (seed % 1_950_000)
            };
            exact.push(v);
            if i % 2 == 0 {
                a.record(v);
            } else {
                b.record(v);
            }
        }
        assert!(!a.is_exact());
        a.merge(b);
        assert_eq!(a.len(), 100_000);
        let (ep50, ep95, ep99) = crate::markers::select_percentiles(&mut exact);
        let (hp50, hp95, hp99) = a.quantiles_p50_p95_p99();
        for (label, est, truth) in [
            ("p50", hp50, ep50),
            ("p95", hp95, ep95),
            ("p99", hp99, ep99),
        ] {
            let rel_err = (est as f64 - truth as f64).abs() / truth.max(1) as f64;
            assert!(
                rel_err <= 0.02,
                "{label}: est={est} truth={truth} rel_err={:.4}",
                rel_err
            );
        }
    }
}
