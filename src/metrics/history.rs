//! Bounded in-memory time-series buffers and live history store.

use std::collections::{HashMap, VecDeque};
use std::time::Duration;

use chrono::{DateTime, Utc};

use crate::metrics::sample::{MetricSample, series_key};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SeriesPoint {
    pub timestamp: DateTime<Utc>,
    pub value: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SeriesSummary {
    pub min: f64,
    pub max: f64,
    pub avg: f64,
    pub count: usize,
}

/// Fixed-capacity ring buffer of time-ordered points.
#[derive(Debug, Clone)]
pub struct SeriesBuffer {
    max_points: usize,
    points: VecDeque<SeriesPoint>,
}

impl SeriesBuffer {
    pub fn new(max_points: usize) -> Self {
        Self {
            max_points: max_points.max(1),
            points: VecDeque::new(),
        }
    }

    pub fn max_points(&self) -> usize {
        self.max_points
    }

    pub fn len(&self) -> usize {
        self.points.len()
    }

    pub fn is_empty(&self) -> bool {
        self.points.is_empty()
    }

    /// Adds a point. Returns `false` and drops the point if it is older than
    /// the newest stored point (protects time ordering).
    pub fn push(&mut self, timestamp: DateTime<Utc>, value: f64) -> bool {
        if !value.is_finite() {
            return false;
        }
        if let Some(last) = self.points.back()
            && timestamp < last.timestamp
        {
            return false;
        }
        if self.points.len() >= self.max_points {
            self.points.pop_front();
        }
        self.points.push_back(SeriesPoint { timestamp, value });
        true
    }

    pub fn points(&self) -> impl Iterator<Item = &SeriesPoint> {
        self.points.iter()
    }

    pub fn values(&self) -> Vec<f64> {
        self.points.iter().map(|p| p.value).collect()
    }

    pub fn latest(&self) -> Option<SeriesPoint> {
        self.points.back().copied()
    }

    pub fn oldest(&self) -> Option<SeriesPoint> {
        self.points.front().copied()
    }

    /// Age of the newest point relative to `now`. Returns `ZERO` if the newest
    /// point is slightly in the future (clock adjustment).
    pub fn age(&self, now: DateTime<Utc>) -> Option<Duration> {
        let latest = self.latest()?;
        let delta = now.signed_duration_since(latest.timestamp);
        Some(delta.to_std().unwrap_or(Duration::ZERO))
    }

    /// Average time between consecutive points, if there are at least two.
    pub fn average_interval(&self) -> Option<Duration> {
        if self.points.len() < 2 {
            return None;
        }
        let first = self.points.front()?;
        let last = self.points.back()?;
        let span = last
            .timestamp
            .signed_duration_since(first.timestamp)
            .to_std()
            .ok()?;
        let intervals = (self.points.len() - 1) as u32;
        Some(span / intervals)
    }

    pub fn min(&self) -> Option<f64> {
        self.points.iter().map(|p| p.value).reduce(f64::min)
    }

    pub fn max(&self) -> Option<f64> {
        self.points.iter().map(|p| p.value).reduce(f64::max)
    }

    pub fn avg(&self) -> Option<f64> {
        if self.points.is_empty() {
            return None;
        }
        let sum: f64 = self.points.iter().map(|p| p.value).sum();
        Some(sum / self.points.len() as f64)
    }

    pub fn summary(&self) -> Option<SeriesSummary> {
        if self.points.is_empty() {
            return None;
        }
        Some(SeriesSummary {
            min: self.min()?,
            max: self.max()?,
            avg: self.avg()?,
            count: self.points.len(),
        })
    }

    /// Slope in units per second between the oldest and newest point.
    pub fn rate_per_second(&self) -> Option<f64> {
        if self.points.len() < 2 {
            return None;
        }
        let first = self.points.front()?;
        let last = self.points.back()?;
        let elapsed = last
            .timestamp
            .signed_duration_since(first.timestamp)
            .num_milliseconds() as f64
            / 1000.0;
        if elapsed <= 0.0 {
            return None;
        }
        Some((last.value - first.value) / elapsed)
    }

    /// Downsampled series for sparklines, returning at most `buckets` values.
    pub fn downsample(&self, buckets: usize) -> Vec<f64> {
        if buckets == 0 || self.points.is_empty() {
            return Vec::new();
        }
        if self.points.len() <= buckets {
            return self.values();
        }
        let len = self.points.len();
        let mut out = Vec::with_capacity(buckets);
        for bucket in 0..buckets {
            let start = bucket * len / buckets;
            let end = (((bucket + 1) * len) / buckets).max(start + 1).min(len);
            let slice = &self.points;
            let sum: f64 = (start..end).map(|i| slice[i].value).sum();
            out.push(sum / (end - start) as f64);
        }
        out
    }
}

#[derive(Debug, Clone)]
pub struct SeriesEntry {
    pub key: String,
    pub metric_name: String,
    pub buffer: SeriesBuffer,
    pub last_updated: DateTime<Utc>,
}

/// Bounded collection of named series. Prevents unbounded memory growth.
#[derive(Debug, Clone)]
pub struct HistoryStore {
    max_points: usize,
    max_series: usize,
    series: HashMap<String, SeriesEntry>,
}

impl HistoryStore {
    pub fn new(max_points: usize, max_series: usize) -> Self {
        Self {
            max_points: max_points.max(1),
            max_series: max_series.max(1),
            series: HashMap::new(),
        }
    }

    pub fn max_points(&self) -> usize {
        self.max_points
    }

    pub fn max_series(&self) -> usize {
        self.max_series
    }

    pub fn len(&self) -> usize {
        self.series.len()
    }

    pub fn is_empty(&self) -> bool {
        self.series.is_empty()
    }

    /// Records a sample. Non-finite values are ignored. Returns the key when
    /// recorded.
    pub fn record(&mut self, sample: &MetricSample) -> Option<String> {
        if !sample.value.is_finite() {
            return None;
        }
        let key = series_key(sample);
        if !self.series.contains_key(&key) && self.series.len() >= self.max_series {
            // Evict the least recently updated series.
            if let Some(oldest_key) = self
                .series
                .iter()
                .min_by_key(|(_, entry)| entry.last_updated)
                .map(|(key, _)| key.clone())
            {
                self.series.remove(&oldest_key);
            }
        }
        let entry = self
            .series
            .entry(key.clone())
            .or_insert_with(|| SeriesEntry {
                key: key.clone(),
                metric_name: sample.name.clone(),
                buffer: SeriesBuffer::new(self.max_points),
                last_updated: sample.timestamp,
            });
        if entry.buffer.push(sample.timestamp, sample.value) {
            if sample.timestamp > entry.last_updated {
                entry.last_updated = sample.timestamp;
            }
            Some(key)
        } else {
            None
        }
    }

    pub fn get(&self, key: &str) -> Option<&SeriesEntry> {
        self.series.get(key)
    }

    pub fn get_by_name(&self, metric_name: &str) -> Vec<&SeriesEntry> {
        let mut entries: Vec<_> = self
            .series
            .values()
            .filter(|entry| entry.metric_name == metric_name)
            .collect();
        entries.sort_by(|a, b| a.key.cmp(&b.key));
        entries
    }

    pub fn keys(&self) -> Vec<&str> {
        let mut keys: Vec<_> = self.series.keys().map(String::as_str).collect();
        keys.sort_unstable();
        keys
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn ts(seconds: i64) -> DateTime<Utc> {
        Utc.timestamp_opt(seconds, 0).single().unwrap()
    }

    #[test]
    fn buffer_is_bounded_and_drops_oldest() {
        let mut buffer = SeriesBuffer::new(3);
        for i in 0..5 {
            assert!(buffer.push(ts(i), i as f64));
        }
        assert_eq!(buffer.len(), 3);
        let values = buffer.values();
        assert_eq!(values, vec![2.0, 3.0, 4.0]);
        assert_eq!(buffer.oldest().unwrap().value, 2.0);
        assert_eq!(buffer.latest().unwrap().value, 4.0);
    }

    #[test]
    fn buffer_rejects_non_finite_and_out_of_order() {
        let mut buffer = SeriesBuffer::new(5);
        assert!(!buffer.push(ts(10), f64::NAN));
        assert!(buffer.push(ts(10), 1.0));
        assert!(!buffer.push(ts(5), 2.0));
        assert_eq!(buffer.len(), 1);
    }

    #[test]
    fn summary_and_rate() {
        let mut buffer = SeriesBuffer::new(10);
        buffer.push(ts(0), 10.0);
        buffer.push(ts(2), 20.0);
        buffer.push(ts(4), 30.0);
        let summary = buffer.summary().unwrap();
        assert_eq!(summary.min, 10.0);
        assert_eq!(summary.max, 30.0);
        assert_eq!(summary.avg, 20.0);
        assert_eq!(summary.count, 3);
        assert_eq!(buffer.rate_per_second(), Some(5.0));
        assert_eq!(buffer.average_interval(), Some(Duration::from_secs(2)));
    }

    #[test]
    fn empty_buffer_has_no_stats() {
        let buffer = SeriesBuffer::new(10);
        assert_eq!(buffer.summary(), None);
        assert_eq!(buffer.rate_per_second(), None);
        assert_eq!(buffer.age(ts(100)), None);
        assert_eq!(buffer.downsample(10), Vec::<f64>::new());
    }

    #[test]
    fn fresh_and_stale_detection() {
        let mut buffer = SeriesBuffer::new(10);
        buffer.push(ts(100), 1.0);
        assert_eq!(buffer.age(ts(103)), Some(Duration::from_secs(3)));
        assert_eq!(buffer.age(ts(99)), Some(Duration::ZERO));
    }

    #[test]
    fn downsampling_respects_bucket_count() {
        let mut buffer = SeriesBuffer::new(100);
        for i in 0..100 {
            buffer.push(ts(i), i as f64);
        }
        let sampled = buffer.downsample(10);
        assert_eq!(sampled.len(), 10);
        assert!(sampled[0] < sampled[9]);
        assert_eq!(buffer.downsample(1000).len(), 100);
    }

    #[test]
    fn history_store_bounds_series() {
        let mut store = HistoryStore::new(4, 2);
        let make = |name: &str, t: i64| MetricSample::gauge(name, 1.0, ts(t), "test");
        assert!(store.record(&make("a", 1)).is_some());
        assert!(store.record(&make("b", 2)).is_some());
        assert!(store.record(&make("c", 3)).is_some());
        assert_eq!(store.len(), 2);
        assert!(store.get("c").is_some());
        assert!(store.get("a").is_none());
    }

    #[test]
    fn history_store_tracks_labeled_series() {
        let mut store = HistoryStore::new(4, 8);
        for i in 0..3 {
            let sample =
                MetricSample::gauge("cpu", i as f64, ts(i), "system").with_label("core", "0");
            store.record(&sample);
        }
        let sample = MetricSample::gauge("cpu", 99.0, ts(5), "system").with_label("core", "1");
        store.record(&sample);
        assert_eq!(store.len(), 2);
        let core0 = store.get("cpu{core=\"0\"}").unwrap();
        assert_eq!(core0.buffer.len(), 3);
        assert_eq!(store.get_by_name("cpu").len(), 2);
    }

    #[test]
    fn history_store_ignores_non_finite_values() {
        let mut store = HistoryStore::new(4, 8);
        let sample = MetricSample::gauge("x", f64::INFINITY, ts(1), "test");
        assert!(store.record(&sample).is_none());
        assert!(store.is_empty());
    }
}
