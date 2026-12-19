//! Typed Prometheus HTTP API client built on top of `PrometheusClient`.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use serde_json::Value;

use crate::integrations::prometheus::client::{HttpOptions, PrometheusClient};
use crate::integrations::prometheus::models::{
    ApiEnvelope, BuildInfo, MetricMetadata, QueryResult, RuleGroupInfo, TargetInfo, parse_metadata,
    parse_query_result, parse_rules, parse_series_list, parse_string_list, parse_targets,
};
use crate::integrations::{IntegrationError, encode_segment};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HealthInfo {
    pub reachable: bool,
    pub version: Option<String>,
    pub latency_ms: u128,
}

pub struct PrometheusApi {
    client: PrometheusClient,
}

impl std::fmt::Debug for PrometheusApi {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PrometheusApi")
            .field("client", &self.client)
            .finish()
    }
}

fn parse_envelope(value: Value) -> Result<ApiEnvelope, IntegrationError> {
    serde_json::from_value::<ApiEnvelope>(value.clone()).map_err(|err| {
        IntegrationError::parse(format!("unexpected Prometheus response shape: {err}"))
    })
}

fn format_timestamp(ts: DateTime<Utc>) -> String {
    let seconds = ts.timestamp() as f64 + ts.timestamp_subsec_millis() as f64 / 1000.0;
    format!("{seconds:.3}")
}

impl PrometheusApi {
    pub fn new(options: &HttpOptions) -> Result<Self, IntegrationError> {
        Ok(Self {
            client: PrometheusClient::new(options)?,
        })
    }

    pub fn from_client(client: PrometheusClient) -> Self {
        Self { client }
    }

    pub fn client(&self) -> &PrometheusClient {
        &self.client
    }

    fn data(&self, value: Value) -> Result<Value, IntegrationError> {
        parse_envelope(value)?.into_data()
    }

    fn query_request(
        &self,
        path: &str,
        mut params: Vec<(String, String)>,
        timeout: Option<Duration>,
    ) -> Result<QueryResult, IntegrationError> {
        let expr = params
            .iter()
            .find(|(key, _)| key == "query")
            .map(|(_, value)| value.clone());
        if let Some(timeout) = timeout {
            params.push((
                "timeout".to_string(),
                format!("{}ms", timeout.as_millis().max(1)),
            ));
        }
        let value = self.client.post_form_value(path, &params, None)?;
        let envelope = parse_envelope(value)?;
        parse_query_result(envelope, expr)
    }

    /// Instant query (`/api/v1/query`).
    pub fn query(
        &self,
        expr: &str,
        time: Option<DateTime<Utc>>,
        timeout: Option<Duration>,
    ) -> Result<QueryResult, IntegrationError> {
        if expr.trim().is_empty() {
            return Err(IntegrationError::config(
                "PromQL expression must not be empty",
            ));
        }
        let mut params = vec![("query".to_string(), expr.to_string())];
        if let Some(time) = time {
            params.push(("time".to_string(), format_timestamp(time)));
        }
        self.query_request("/api/v1/query", params, timeout)
    }

    /// Range query (`/api/v1/query_range`).
    pub fn query_range(
        &self,
        expr: &str,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
        step: &str,
        timeout: Option<Duration>,
    ) -> Result<QueryResult, IntegrationError> {
        if expr.trim().is_empty() {
            return Err(IntegrationError::config(
                "PromQL expression must not be empty",
            ));
        }
        if end < start {
            return Err(IntegrationError::config("range end must be after start"));
        }
        if step.trim().is_empty() {
            return Err(IntegrationError::config("range step must not be empty"));
        }
        let params = vec![
            ("query".to_string(), expr.to_string()),
            ("start".to_string(), format_timestamp(start)),
            ("end".to_string(), format_timestamp(end)),
            ("step".to_string(), step.trim().to_string()),
        ];
        self.query_request("/api/v1/query_range", params, timeout)
    }

    pub fn labels(&self) -> Result<Vec<String>, IntegrationError> {
        let value = self.client.get_value("/api/v1/labels", &[], None)?;
        parse_string_list(self.data(value)?)
    }

    pub fn label_values(&self, label: &str) -> Result<Vec<String>, IntegrationError> {
        let label = label.trim();
        if label.is_empty() {
            return Err(IntegrationError::config("label name must not be empty"));
        }
        let path = format!("/api/v1/label/{}/values", encode_segment(label));
        let value = self.client.get_value(&path, &[], None)?;
        parse_string_list(self.data(value)?)
    }

    pub fn series(
        &self,
        matches: &[String],
        start: Option<DateTime<Utc>>,
        end: Option<DateTime<Utc>>,
    ) -> Result<Vec<BTreeMap<String, String>>, IntegrationError> {
        let mut params = Vec::new();
        for selector in matches {
            if !selector.trim().is_empty() {
                params.push(("match[]".to_string(), selector.trim().to_string()));
            }
        }
        if let Some(start) = start {
            params.push(("start".to_string(), format_timestamp(start)));
        }
        if let Some(end) = end {
            params.push(("end".to_string(), format_timestamp(end)));
        }
        let value = self.client.get_value("/api/v1/series", &params, None)?;
        parse_series_list(self.data(value)?)
    }

    pub fn metadata(
        &self,
        metric: Option<&str>,
    ) -> Result<BTreeMap<String, Vec<MetricMetadata>>, IntegrationError> {
        let mut params = Vec::new();
        if let Some(metric) = metric.map(str::trim).filter(|m| !m.is_empty()) {
            params.push(("metric".to_string(), metric.to_string()));
        }
        let value = self.client.get_value("/api/v1/metadata", &params, None)?;
        parse_metadata(self.data(value)?)
    }

    pub fn targets(&self) -> Result<Vec<TargetInfo>, IntegrationError> {
        let value = self.client.get_value("/api/v1/targets", &[], None)?;
        parse_targets(self.data(value)?)
    }

    pub fn rules(&self) -> Result<Vec<RuleGroupInfo>, IntegrationError> {
        let value = self.client.get_value("/api/v1/rules", &[], None)?;
        parse_rules(self.data(value)?)
    }

    /// Reads `/api/v1/status/buildinfo`; returns `None` when the endpoint does
    /// not exist (some Prometheus-compatible servers).
    pub fn build_info(&self) -> Result<Option<BuildInfo>, IntegrationError> {
        match self.client.get_value("/api/v1/status/buildinfo", &[], None) {
            Ok(value) => {
                let data = self.data(value)?;
                let info = serde_json::from_value::<BuildInfo>(data).unwrap_or_default();
                Ok(Some(info))
            }
            Err(IntegrationError::Api {
                status: Some(404), ..
            }) => Ok(None),
            Err(IntegrationError::Api {
                status: Some(405), ..
            }) => Ok(None),
            Err(err) => Err(err),
        }
    }

    /// Connection validation: build info when available, otherwise a minimal
    /// `up` query. Returns latency and the server version when known.
    pub fn health_check(&self) -> Result<HealthInfo, IntegrationError> {
        let started = Instant::now();
        let version = match self.build_info() {
            Ok(Some(info)) => Some(info.version).filter(|v| !v.is_empty()),
            Ok(None) => {
                self.query("up", None, None)?;
                None
            }
            Err(err) => return Err(err),
        };
        Ok(HealthInfo {
            reachable: true,
            version,
            latency_ms: started.elapsed().as_millis(),
        })
    }

    /// Runs several independent instant queries concurrently.
    pub fn query_many(&self, exprs: &[String]) -> Vec<Result<QueryResult, IntegrationError>> {
        if exprs.is_empty() {
            return Vec::new();
        }
        let workers = exprs.len().min(8);
        let chunk_size = exprs.len().div_ceil(workers).max(1);
        let results: std::sync::Mutex<Vec<(usize, Result<QueryResult, IntegrationError>)>> =
            std::sync::Mutex::new(Vec::with_capacity(exprs.len()));
        std::thread::scope(|scope| {
            for (chunk_index, chunk) in exprs.chunks(chunk_size).enumerate() {
                let results = &results;
                scope.spawn(move || {
                    for (offset, expr) in chunk.iter().enumerate() {
                        let index = chunk_index * chunk_size + offset;
                        let outcome = self.query(expr, None, None);
                        if let Ok(mut guard) = results.lock() {
                            guard.push((index, outcome));
                        }
                    }
                });
            }
        });
        let mut collected = results.into_inner().unwrap_or_default();
        collected.sort_by_key(|(index, _)| *index);
        collected.into_iter().map(|(_, outcome)| outcome).collect()
    }
}
