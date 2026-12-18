//! Metric samples and bounded in-memory time-series history.

pub mod history;
pub mod sample;

pub use history::{HistoryStore, SeriesBuffer, SeriesEntry, SeriesPoint, SeriesSummary};
pub use sample::{MetricSample, MetricType, normalize_metric_name, series_key};
