//! Normalized metric sample representation.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum MetricType {
    Gauge,
    Counter,
    #[default]
    Unknown,
}

impl MetricType {
    pub fn label(self) -> &'static str {
        match self {
            MetricType::Gauge => "gauge",
            MetricType::Counter => "counter",
            MetricType::Unknown => "unknown",
        }
    }
}

/// A single normalized metric sample.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MetricSample {
    pub name: String,
    pub value: f64,
    pub timestamp: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub labels: BTreeMap<String, String>,
    pub source: String,
    #[serde(rename = "type")]
    pub metric_type: MetricType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
}

impl MetricSample {
    pub fn new(
        name: impl Into<String>,
        value: f64,
        timestamp: DateTime<Utc>,
        source: impl Into<String>,
        metric_type: MetricType,
    ) -> Self {
        Self {
            name: name.into(),
            value,
            timestamp,
            labels: BTreeMap::new(),
            source: source.into(),
            metric_type,
            unit: None,
        }
    }

    pub fn gauge(
        name: impl Into<String>,
        value: f64,
        timestamp: DateTime<Utc>,
        source: impl Into<String>,
    ) -> Self {
        Self::new(name, value, timestamp, source, MetricType::Gauge)
    }

    pub fn counter(
        name: impl Into<String>,
        value: f64,
        timestamp: DateTime<Utc>,
        source: impl Into<String>,
    ) -> Self {
        Self::new(name, value, timestamp, source, MetricType::Counter)
    }

    pub fn with_label(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.labels.insert(key.into(), value.into());
        self
    }

    pub fn with_unit(mut self, unit: impl Into<String>) -> Self {
        self.unit = Some(unit.into());
        self
    }

    /// Returns true when the sample is usable for display and storage.
    pub fn is_finite(&self) -> bool {
        self.value.is_finite()
    }
}

/// Normalizes a raw metric name to the allowed character set
/// `[a-zA-Z0-9_.:]`, ensuring it starts with a letter or underscore.
pub fn normalize_metric_name(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for (index, ch) in raw.trim().chars().enumerate() {
        let allowed = ch.is_ascii_alphanumeric() || ch == '_' || ch == '.' || ch == ':';
        if allowed {
            if index == 0 && ch.is_ascii_digit() {
                out.push('_');
            }
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        "_unnamed".to_string()
    } else {
        out
    }
}

/// Stable key for a metric series: `name{k="v",k2="v2"}` with sorted labels.
pub fn series_key(sample: &MetricSample) -> String {
    if sample.labels.is_empty() {
        return sample.name.clone();
    }
    let labels = sample
        .labels
        .iter()
        .map(|(k, v)| format!("{k}={v:?}"))
        .collect::<Vec<_>>()
        .join(",");
    format!("{}{{{labels}}}", sample.name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constructs_gauge_with_labels_and_unit() {
        let ts = Utc::now();
        let sample = MetricSample::gauge("system.cpu.usage", 42.0, ts, "system")
            .with_label("core", "0")
            .with_unit("%");
        assert_eq!(sample.metric_type, MetricType::Gauge);
        assert_eq!(sample.labels.get("core").map(String::as_str), Some("0"));
        assert_eq!(sample.unit.as_deref(), Some("%"));
        assert!(sample.is_finite());
        assert_eq!(series_key(&sample), "system.cpu.usage{core=\"0\"}");
    }

    #[test]
    fn normalizes_metric_names() {
        assert_eq!(
            normalize_metric_name("system cpu/usage"),
            "system_cpu_usage"
        );
        assert_eq!(
            normalize_metric_name("1st.metric:total"),
            "_1st.metric:total"
        );
        assert_eq!(normalize_metric_name(""), "_unnamed");
        assert_eq!(normalize_metric_name("  valid_name  "), "valid_name");
    }

    #[test]
    fn series_key_without_labels_is_name() {
        let sample = MetricSample::gauge("x", 1.0, Utc::now(), "s");
        assert_eq!(series_key(&sample), "x");
    }
}
