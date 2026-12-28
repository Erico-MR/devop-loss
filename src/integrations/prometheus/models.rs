//! Prometheus HTTP API models and result parsing into normalized structures.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::integrations::IntegrationError;
use crate::metrics::{MetricSample, MetricType};

/// Envelope shared by every `/api/v1/*` JSON response.
#[derive(Debug, Clone, Deserialize)]
pub struct ApiEnvelope {
    pub status: String,
    #[serde(default)]
    pub data: Value,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(rename = "errorType", default)]
    pub error_type: Option<String>,
    #[serde(default)]
    pub warnings: Vec<String>,
    #[serde(default)]
    pub infos: Vec<String>,
}

impl ApiEnvelope {
    /// Returns `data` when `status == "success"`, otherwise an API error with
    /// the Prometheus error type and message.
    pub fn into_data(self) -> Result<Value, IntegrationError> {
        if self.status == "success" {
            Ok(self.data)
        } else {
            let kind = self.error_type.unwrap_or_else(|| "error".to_string());
            let message = self
                .error
                .unwrap_or_else(|| "Prometheus returned an error".to_string());
            Err(IntegrationError::api(None, format!("{kind}: {message}")))
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum QueryResultKind {
    Vector,
    Matrix,
    Scalar,
    String,
    #[default]
    Unknown,
}

impl QueryResultKind {
    pub fn label(self) -> &'static str {
        match self {
            QueryResultKind::Vector => "vector",
            QueryResultKind::Matrix => "matrix",
            QueryResultKind::Scalar => "scalar",
            QueryResultKind::String => "string",
            QueryResultKind::Unknown => "unknown",
        }
    }
}

/// One instant sample (vector element or scalar).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PrometheusSample {
    pub metric: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub labels: BTreeMap<String, String>,
    pub timestamp: DateTime<Utc>,
    pub value: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legend: Option<String>,
}

/// One range series with its `(timestamp, value)` points.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PrometheusSeries {
    pub metric: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub labels: BTreeMap<String, String>,
    pub points: Vec<SeriesPoint>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legend: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SeriesPoint {
    pub timestamp: DateTime<Utc>,
    pub value: f64,
}

/// Normalized result of an instant or range query. The representation is
/// independent from Grafana and from the terminal renderer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct QueryResult {
    pub kind: QueryResultKind,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub samples: Vec<PrometheusSample>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub series: Vec<PrometheusSeries>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expr: Option<String>,
}

impl QueryResult {
    pub fn is_empty(&self) -> bool {
        self.samples.is_empty() && self.series.is_empty() && self.text.is_none()
    }

    /// Normalizes the result into `MetricSample`s usable by the existing
    /// history store and metric commands.
    pub fn to_metric_samples(&self, source: &str, fallback_name: &str) -> Vec<MetricSample> {
        let mut out = Vec::new();
        let fallback = if fallback_name.trim().is_empty() {
            "prometheus.query"
        } else {
            fallback_name.trim()
        };
        let name_of = |metric: &str| {
            if metric.trim().is_empty() {
                fallback.to_string()
            } else {
                metric.to_string()
            }
        };
        for sample in &self.samples {
            out.push(sample_to_metric(sample, source, &name_of(&sample.metric)));
        }
        for series in &self.series {
            let name = name_of(&series.metric);
            for point in &series.points {
                out.push(
                    MetricSample::new(
                        name.clone(),
                        point.value,
                        point.timestamp,
                        source,
                        MetricType::Gauge,
                    )
                    .with_labels(series.labels.clone()),
                );
            }
        }
        if self.samples.is_empty()
            && self.series.is_empty()
            && let Some(text) = &self.text
            && let Ok(value) = text.trim().parse::<f64>()
        {
            out.push(MetricSample::gauge(fallback, value, Utc::now(), source));
        }
        out.retain(MetricSample::is_finite);
        out
    }
}

trait WithLabels {
    fn with_labels(self, labels: BTreeMap<String, String>) -> Self;
}

impl WithLabels for MetricSample {
    fn with_labels(mut self, labels: BTreeMap<String, String>) -> Self {
        self.labels = labels;
        self
    }
}

fn sample_to_metric(sample: &PrometheusSample, source: &str, name: &str) -> MetricSample {
    let mut metric = MetricSample::gauge(name.to_string(), sample.value, sample.timestamp, source);
    metric.labels = sample.labels.clone();
    metric
}

fn parse_f64(value: &Value) -> Option<f64> {
    match value {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => text.trim().parse::<f64>().ok(),
        _ => None,
    }
    .filter(|number| number.is_finite())
}

fn parse_timestamp(value: &Value) -> Option<DateTime<Utc>> {
    if let Value::String(text) = value
        && text.trim().parse::<f64>().is_err()
    {
        return DateTime::parse_from_rfc3339(text.trim())
            .ok()
            .map(|dt| dt.with_timezone(&Utc));
    }
    let seconds = parse_f64(value)?;
    if !seconds.is_finite() || seconds < 0.0 {
        return None;
    }
    DateTime::<Utc>::from_timestamp_millis((seconds * 1000.0).round() as i64)
}

fn parse_metric_labels(value: &Value) -> BTreeMap<String, String> {
    let mut labels = BTreeMap::new();
    if let Some(map) = value.as_object() {
        for (key, raw) in map {
            if key == "__name__" {
                continue;
            }
            let text = match raw {
                Value::String(text) => text.clone(),
                Value::Null => continue,
                other => other.to_string(),
            };
            labels.insert(key.clone(), text);
        }
    }
    labels
}

fn metric_name(value: &Value) -> String {
    value
        .get("__name__")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

fn parse_pair(value: &Value) -> Option<(DateTime<Utc>, f64)> {
    let pair = value.as_array()?;
    if pair.len() < 2 {
        return None;
    }
    let timestamp = parse_timestamp(&pair[0])?;
    let number = parse_f64(&pair[1])?;
    Some((timestamp, number))
}

/// Parses the `data` member of `/api/v1/query` or `/api/v1/query_range`.
/// Non-finite values (`NaN`, `+Inf`, `-Inf`) are skipped.
pub fn parse_query_result(
    envelope: ApiEnvelope,
    expr: Option<String>,
) -> Result<QueryResult, IntegrationError> {
    let warnings = envelope.warnings.clone();
    let data = envelope.into_data()?;
    let result_type = data.get("resultType").and_then(Value::as_str).unwrap_or("");
    let result = data.get("result").cloned().unwrap_or(Value::Null);
    let mut out = QueryResult {
        warnings,
        expr,
        ..QueryResult::default()
    };
    match result_type {
        "vector" => {
            out.kind = QueryResultKind::Vector;
            let items = result.as_array().cloned().unwrap_or_default();
            for item in items {
                let metric = item.get("metric").cloned().unwrap_or(Value::Null);
                let Some((timestamp, value)) =
                    parse_pair(item.get("value").unwrap_or(&Value::Null))
                else {
                    continue;
                };
                out.samples.push(PrometheusSample {
                    metric: metric_name(&metric),
                    labels: parse_metric_labels(&metric),
                    timestamp,
                    value,
                    legend: None,
                });
            }
        }
        "matrix" => {
            out.kind = QueryResultKind::Matrix;
            let items = result.as_array().cloned().unwrap_or_default();
            for item in items {
                let metric = item.get("metric").cloned().unwrap_or(Value::Null);
                let points = item
                    .get("values")
                    .and_then(Value::as_array)
                    .map(|values| {
                        values
                            .iter()
                            .filter_map(parse_pair)
                            .map(|(timestamp, value)| SeriesPoint { timestamp, value })
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                out.series.push(PrometheusSeries {
                    metric: metric_name(&metric),
                    labels: parse_metric_labels(&metric),
                    points,
                    legend: None,
                });
            }
        }
        "scalar" => {
            out.kind = QueryResultKind::Scalar;
            if let Some((timestamp, value)) = parse_pair(&result) {
                out.samples.push(PrometheusSample {
                    metric: String::new(),
                    labels: BTreeMap::new(),
                    timestamp,
                    value,
                    legend: None,
                });
            }
        }
        "string" => {
            out.kind = QueryResultKind::String;
            let text = result
                .as_array()
                .and_then(|items| items.get(1))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            out.text = Some(text);
        }
        other => {
            return Err(IntegrationError::parse(format!(
                "unsupported Prometheus resultType `{other}`"
            )));
        }
    }
    Ok(out)
}

/// Parses `data` of `/api/v1/labels` or `/api/v1/label/{name}/values`.
pub fn parse_string_list(data: Value) -> Result<Vec<String>, IntegrationError> {
    let list = data.as_array().ok_or_else(|| {
        IntegrationError::parse("expected an array of strings in Prometheus response")
    })?;
    Ok(list
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect())
}

/// Parses `data` of `/api/v1/series`.
pub fn parse_series_list(data: Value) -> Result<Vec<BTreeMap<String, String>>, IntegrationError> {
    let list = data
        .as_array()
        .ok_or_else(|| IntegrationError::parse("expected a series array in Prometheus response"))?;
    let mut out = Vec::new();
    for item in list {
        let Some(map) = item.as_object() else {
            continue;
        };
        let mut labels = BTreeMap::new();
        for (key, value) in map {
            if let Some(text) = value.as_str() {
                labels.insert(key.clone(), text.to_string());
            }
        }
        out.push(labels);
    }
    Ok(out)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct MetricMetadata {
    #[serde(rename = "type", default)]
    pub metric_type: String,
    #[serde(default)]
    pub help: String,
    #[serde(default)]
    pub unit: String,
}

/// Parses `data` of `/api/v1/metadata`: metric name -> metadata entries.
pub fn parse_metadata(
    data: Value,
) -> Result<BTreeMap<String, Vec<MetricMetadata>>, IntegrationError> {
    let map = data.as_object().ok_or_else(|| {
        IntegrationError::parse("expected a metadata object in Prometheus response")
    })?;
    let mut out = BTreeMap::new();
    for (name, raw_list) in map {
        let mut entries = Vec::new();
        if let Some(list) = raw_list.as_array() {
            for raw in list {
                let entry: MetricMetadata = serde_json::from_value(raw.clone()).unwrap_or_default();
                entries.push(entry);
            }
        }
        out.insert(name.clone(), entries);
    }
    Ok(out)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetInfo {
    pub job: String,
    pub instance: String,
    pub scrape_url: String,
    pub health: String,
    pub last_error: String,
    pub last_scrape: Option<DateTime<Utc>>,
    pub scrape_interval: String,
    pub scrape_timeout: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub labels: BTreeMap<String, String>,
}

/// Parses `data.activeTargets` of `/api/v1/targets`.
pub fn parse_targets(data: Value) -> Result<Vec<TargetInfo>, IntegrationError> {
    let list = data
        .get("activeTargets")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            IntegrationError::parse("expected activeTargets array in targets response")
        })?;
    let mut out = Vec::new();
    for item in list {
        let labels_value = item.get("labels").cloned().unwrap_or(Value::Null);
        let labels = parse_metric_labels(&labels_value);
        let get_str = |key: &str| {
            item.get(key)
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        };
        let last_scrape = item
            .get("lastScrape")
            .and_then(parse_timestamp)
            .filter(|ts| ts.timestamp() > 0);
        out.push(TargetInfo {
            job: labels
                .get("job")
                .cloned()
                .unwrap_or_else(|| get_str("scrapePool")),
            instance: labels.get("instance").cloned().unwrap_or_default(),
            scrape_url: get_str("scrapeUrl"),
            health: get_str("health"),
            last_error: get_str("lastError"),
            last_scrape,
            scrape_interval: get_str("scrapeInterval"),
            scrape_timeout: get_str("scrapeTimeout"),
            labels,
        });
    }
    Ok(out)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct RuleInfo {
    pub name: String,
    pub query: String,
    #[serde(rename = "type", default)]
    pub rule_type: String,
    #[serde(default)]
    pub health: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub duration: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct RuleGroupInfo {
    pub name: String,
    #[serde(default)]
    pub file: String,
    #[serde(default)]
    pub rules: Vec<RuleInfo>,
}

/// Parses `data.groups` of `/api/v1/rules`.
pub fn parse_rules(data: Value) -> Result<Vec<RuleGroupInfo>, IntegrationError> {
    let groups = data
        .get("groups")
        .and_then(Value::as_array)
        .ok_or_else(|| IntegrationError::parse("expected groups array in rules response"))?;
    let mut out = Vec::new();
    for group in groups {
        let mut info = RuleGroupInfo {
            name: group
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            file: group
                .get("file")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            rules: Vec::new(),
        };
        if let Some(rules) = group.get("rules").and_then(Value::as_array) {
            for rule in rules {
                info.rules.push(RuleInfo {
                    name: rule
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    query: rule
                        .get("query")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    rule_type: rule
                        .get("type")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    health: rule
                        .get("health")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    state: rule
                        .get("state")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    duration: rule.get("duration").and_then(Value::as_f64).unwrap_or(0.0),
                });
            }
        }
        out.push(info);
    }
    Ok(out)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct BuildInfo {
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub revision: String,
    #[serde(rename = "goVersion", default)]
    pub go_version: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn envelope(data: Value) -> ApiEnvelope {
        ApiEnvelope {
            status: "success".into(),
            data,
            error: None,
            error_type: None,
            warnings: vec!["partial response".into()],
            infos: vec![],
        }
    }

    #[test]
    fn parses_vector_results_and_normalizes_samples() {
        let data = serde_json::json!({
            "resultType": "vector",
            "result": [
                {"metric": {"__name__": "up", "job": "node", "instance": "host:9100"}, "value": [1700000000.5, "1"]},
                {"metric": {"__name__": "up", "job": "api"}, "value": [1700000000, "NaN"]}
            ]
        });
        let result = parse_query_result(envelope(data), Some("up".into())).unwrap();
        assert_eq!(result.kind, QueryResultKind::Vector);
        assert_eq!(result.samples.len(), 1);
        assert_eq!(result.samples[0].metric, "up");
        assert_eq!(
            result.samples[0].labels.get("job").map(String::as_str),
            Some("node")
        );
        assert!(!result.samples[0].labels.contains_key("__name__"));
        assert_eq!(result.warnings, vec!["partial response".to_string()]);
        let samples = result.to_metric_samples("prom", "up");
        assert_eq!(samples.len(), 1);
        assert_eq!(samples[0].name, "up");
        assert_eq!(samples[0].source, "prom");
        assert!(samples[0].is_finite());
    }

    #[test]
    fn parses_matrix_scalar_and_string_results() {
        let matrix = serde_json::json!({
            "resultType": "matrix",
            "result": [{"metric": {"__name__": "rate(x[5m])", "job": "a"}, "values": [[1700000000, "1.5"], [1700000015, "2.5"], [1700000030, "NaN"]]}]
        });
        let result = parse_query_result(envelope(matrix), None).unwrap();
        assert_eq!(result.kind, QueryResultKind::Matrix);
        assert_eq!(result.series.len(), 1);
        assert_eq!(result.series[0].points.len(), 2);
        assert_eq!(result.to_metric_samples("prom", "fallback").len(), 2);

        let scalar = serde_json::json!({"resultType": "scalar", "result": [1700000000, "42"]});
        let result = parse_query_result(envelope(scalar), None).unwrap();
        assert_eq!(result.kind, QueryResultKind::Scalar);
        assert_eq!(result.samples[0].value, 42.0);
        assert_eq!(
            result.to_metric_samples("prom", "my_scalar")[0].name,
            "my_scalar"
        );

        let string = serde_json::json!({"resultType": "string", "result": [1700000000, "hello"]});
        let result = parse_query_result(envelope(string), None).unwrap();
        assert_eq!(result.text.as_deref(), Some("hello"));
    }

    #[test]
    fn surfaces_api_errors() {
        let envelope = ApiEnvelope {
            status: "error".into(),
            data: Value::Null,
            error: Some("parse error at char 3: unexpected identifier".into()),
            error_type: Some("bad_data".into()),
            warnings: vec![],
            infos: vec![],
        };
        let err = parse_query_result(envelope, None).unwrap_err();
        assert!(err.to_string().contains("bad_data"));
        assert!(err.to_string().contains("parse error"));
    }

    #[test]
    fn parses_labels_series_metadata_targets_and_rules() {
        let labels = parse_string_list(serde_json::json!(["__name__", "job", "instance"])).unwrap();
        assert_eq!(labels.len(), 3);

        let series =
            parse_series_list(serde_json::json!([{"__name__": "up", "job": "node"}])).unwrap();
        assert_eq!(series[0].get("job").map(String::as_str), Some("node"));

        let metadata = parse_metadata(serde_json::json!({
            "node_cpu_seconds_total": [{"type": "counter", "help": "CPU time", "unit": "seconds"}]
        }))
        .unwrap();
        assert_eq!(metadata["node_cpu_seconds_total"][0].metric_type, "counter");

        let targets = parse_targets(serde_json::json!({
            "activeTargets": [{
                "labels": {"job": "node", "instance": "10.0.0.1:9100"},
                "scrapeUrl": "http://10.0.0.1:9100/metrics",
                "health": "up",
                "lastError": "",
                "lastScrape": "2024-01-01T00:00:00Z",
                "scrapeInterval": "15s",
                "scrapeTimeout": "10s"
            }]
        }))
        .unwrap();
        assert_eq!(targets[0].job, "node");
        assert_eq!(targets[0].health, "up");
        assert!(targets[0].last_scrape.is_some());

        let rules = parse_rules(serde_json::json!({
            "groups": [{"name": "basic", "file": "/etc/rules.yml", "rules": [{"name": "up", "query": "up == 0", "type": "alerting", "health": "ok", "state": "inactive"}]}]
        }))
        .unwrap();
        assert_eq!(rules[0].rules[0].query, "up == 0");
    }

    #[test]
    fn rejects_invalid_shapes() {
        let err = parse_string_list(serde_json::json!({"not": "array"})).unwrap_err();
        assert!(err.to_string().contains("array"));
        let err = parse_query_result(
            envelope(serde_json::json!({"resultType": "weird", "result": []})),
            None,
        )
        .unwrap_err();
        assert!(err.to_string().contains("unsupported"));
    }
}
