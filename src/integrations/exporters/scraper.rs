//! Prometheus text exposition parser and direct exporter scraper.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::core::error::redact_text;
use crate::datasources::config::{ExporterConfig, TlsConfig, resolve_auth_from_env};
use crate::integrations::IntegrationError;
use crate::integrations::exporters::adapters::AdapterRegistry;
use crate::integrations::prometheus::client::{HttpOptions, PrometheusClient, validate_http_url};
use crate::metrics::{MetricSample, MetricType};

const MAX_SAMPLES: usize = 200_000;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ParsedSample {
    pub name: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub labels: BTreeMap<String, String>,
    pub value: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetricFamilyInfo {
    pub name: String,
    pub help: String,
    #[serde(rename = "type")]
    pub metric_type: MetricType,
    pub samples: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ParsedMetrics {
    pub families: Vec<MetricFamilyInfo>,
    pub samples: Vec<ParsedSample>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

impl ParsedMetrics {
    pub fn family_names(&self) -> Vec<String> {
        self.families.iter().map(|f| f.name.clone()).collect()
    }

    /// Converts parsed samples into the normalized metric representation.
    pub fn to_metric_samples(&self, source: &str) -> Vec<MetricSample> {
        let types: BTreeMap<&str, MetricType> = self
            .families
            .iter()
            .map(|family| (family.name.as_str(), family.metric_type))
            .collect();
        let mut out = Vec::with_capacity(self.samples.len());
        for sample in &self.samples {
            let family = base_family_name(&sample.name, &types);
            let metric_type = types.get(family).copied().unwrap_or(MetricType::Unknown);
            let metric = MetricSample::new(
                sample.name.clone(),
                sample.value,
                sample.timestamp.unwrap_or_else(Utc::now),
                source,
                metric_type,
            );
            let mut metric = metric;
            metric.labels = sample.labels.clone();
            if metric.is_finite() {
                out.push(metric);
            }
        }
        out
    }
}

fn base_family_name<'a>(name: &'a str, types: &BTreeMap<&'a str, MetricType>) -> &'a str {
    for suffix in ["_bucket", "_sum", "_count"] {
        if let Some(base) = name.strip_suffix(suffix)
            && types.contains_key(base)
        {
            return types
                .get_key_value(base)
                .map(|(key, _)| *key)
                .unwrap_or(name);
        }
    }
    name
}

fn parse_metric_type(raw: &str) -> MetricType {
    match raw.trim().to_ascii_lowercase().as_str() {
        "counter" => MetricType::Counter,
        "gauge" => MetricType::Gauge,
        _ => MetricType::Unknown,
    }
}

fn unescape_label_value(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('\\') => out.push('\\'),
                Some('"') => out.push('"'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(ch);
        }
    }
    out
}

/// Splits `name{labels} rest` into `(name, labels_raw, rest)`.
fn split_sample_line(line: &str) -> Option<(&str, Option<&str>, &str)> {
    let open = line.find('{');
    let name_end =
        open.unwrap_or_else(|| line.find(|c: char| c.is_whitespace()).unwrap_or(line.len()));
    let name = &line[..name_end];
    if name.is_empty() {
        return None;
    }
    let Some(open_pos) = open else {
        let rest = line[name_end..].trim();
        return Some((name, None, rest));
    };
    if open_pos != name_end {
        return None;
    }
    // Find the closing brace, ignoring escaped quotes.
    let bytes = line.as_bytes();
    let mut index = open_pos + 1;
    let mut in_quotes = false;
    let mut escaped = false;
    let mut close = None;
    while index < bytes.len() {
        let ch = bytes[index] as char;
        if escaped {
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == '"' {
            in_quotes = !in_quotes;
        } else if ch == '}' && !in_quotes {
            close = Some(index);
            break;
        }
        index += 1;
    }
    let close = close?;
    let labels = &line[open_pos + 1..close];
    let rest = line[close + 1..].trim();
    Some((name, Some(labels), rest))
}

fn parse_labels(raw: &str) -> Result<BTreeMap<String, String>, String> {
    let mut labels = BTreeMap::new();
    let bytes = raw.as_bytes();
    let mut index = 0usize;
    while index < raw.len() {
        while index < raw.len() && (bytes[index] as char).is_ascii_whitespace() {
            index += 1;
        }
        if index >= raw.len() {
            break;
        }
        let key_start = index;
        while index < raw.len()
            && ((bytes[index] as char).is_ascii_alphanumeric() || bytes[index] == b'_')
        {
            index += 1;
        }
        let key = &raw[key_start..index];
        if key.is_empty() {
            return Err("label name is empty".into());
        }
        while index < raw.len() && (bytes[index] as char).is_ascii_whitespace() {
            index += 1;
        }
        if index >= raw.len() || bytes[index] != b'=' {
            return Err(format!("label `{key}` is missing `=`"));
        }
        index += 1;
        while index < raw.len() && (bytes[index] as char).is_ascii_whitespace() {
            index += 1;
        }
        if index >= raw.len() || bytes[index] != b'"' {
            return Err(format!("label `{key}` value must be quoted"));
        }
        index += 1;
        let value_start = index;
        let mut escaped = false;
        while index < raw.len() {
            let ch = bytes[index] as char;
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                break;
            }
            index += 1;
        }
        if index >= raw.len() {
            return Err(format!("label `{key}` value is not terminated"));
        }
        let value = unescape_label_value(&raw[value_start..index]);
        labels.insert(key.to_string(), value);
        index += 1; // closing quote
        while index < raw.len() && (bytes[index] as char).is_ascii_whitespace() {
            index += 1;
        }
        if index < raw.len() {
            if bytes[index] != b',' {
                return Err(format!("unexpected character after label `{key}`"));
            }
            index += 1;
        }
    }
    Ok(labels)
}

/// Parses the Prometheus text exposition format (0.0.4).
///
/// HELP/TYPE comments and samples are supported. Invalid lines are recorded
/// as warnings and skipped; non-finite values are skipped. An input with no
/// valid sample and at least one invalid line returns an error.
pub fn parse_prometheus_text(text: &str) -> Result<ParsedMetrics, IntegrationError> {
    let mut samples: Vec<ParsedSample> = Vec::new();
    let mut help: BTreeMap<String, String> = BTreeMap::new();
    let mut types: BTreeMap<String, MetricType> = BTreeMap::new();
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut warnings = Vec::new();
    let mut invalid_lines = 0usize;

    for (line_number, raw_line) in text.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(comment) = line.strip_prefix('#') {
            let comment = comment.trim();
            if let Some(rest) = comment.strip_prefix("HELP ") {
                if let Some((name, text)) = rest.split_once(char::is_whitespace) {
                    help.insert(name.to_string(), unescape_label_value(text.trim()));
                }
            } else if let Some(rest) = comment.strip_prefix("TYPE ") {
                let mut parts = rest.split_whitespace();
                if let (Some(name), Some(kind)) = (parts.next(), parts.next()) {
                    types.insert(name.to_string(), parse_metric_type(kind));
                }
            }
            continue;
        }
        if samples.len() >= MAX_SAMPLES {
            warnings.push(format!(
                "sample limit of {MAX_SAMPLES} reached; remaining lines were skipped"
            ));
            break;
        }
        let parsed = split_sample_line(line)
            .ok_or_else(|| "invalid metric line".to_string())
            .and_then(|(name, labels_raw, rest)| {
                let labels = match labels_raw {
                    Some(raw) => parse_labels(raw)?,
                    None => BTreeMap::new(),
                };
                let mut parts = rest.split_whitespace();
                let value_raw = parts
                    .next()
                    .ok_or_else(|| "missing sample value".to_string())?;
                let value = value_raw
                    .trim()
                    .parse::<f64>()
                    .map_err(|_| format!("invalid value `{value_raw}`"))?;
                let timestamp = match parts.next() {
                    Some(raw) => {
                        let millis = raw
                            .parse::<i64>()
                            .map_err(|_| format!("invalid timestamp `{raw}`"))?;
                        Some(
                            DateTime::<Utc>::from_timestamp_millis(millis).unwrap_or_else(Utc::now),
                        )
                    }
                    None => None,
                };
                if parts.next().is_some() {
                    return Err("unexpected trailing tokens".to_string());
                }
                Ok((name.to_string(), labels, value, timestamp))
            });
        match parsed {
            Ok((_, _, value, _)) if !value.is_finite() => continue,
            Ok((name, labels, value, timestamp)) => {
                let family = base_family_for_count(&name, &types);
                if !types.contains_key(&family) {
                    counts.entry(name.clone()).or_insert(0);
                }
                *counts.entry(family).or_insert(0) += 1;
                samples.push(ParsedSample {
                    name,
                    labels,
                    value,
                    timestamp,
                });
            }
            Err(message) => {
                invalid_lines += 1;
                warnings.push(format!("line {}: {message}", line_number + 1));
            }
        }
    }

    let mut family_names: Vec<String> = counts.keys().cloned().collect();
    for name in types.keys() {
        if !family_names.contains(name) {
            family_names.push(name.clone());
        }
    }
    family_names.sort();
    let families = family_names
        .into_iter()
        .map(|name| MetricFamilyInfo {
            help: help.get(&name).cloned().unwrap_or_default(),
            metric_type: types.get(&name).copied().unwrap_or(MetricType::Unknown),
            samples: counts.get(&name).copied().unwrap_or(0),
            name,
        })
        .collect();

    if samples.is_empty() && invalid_lines > 0 {
        return Err(IntegrationError::parse(format!(
            "no valid metric sample found ({invalid_lines} invalid lines)"
        )));
    }
    Ok(ParsedMetrics {
        families,
        samples,
        warnings,
    })
}

fn base_family_for_count(name: &str, types: &BTreeMap<String, MetricType>) -> String {
    for suffix in ["_bucket", "_sum", "_count"] {
        if let Some(base) = name.strip_suffix(suffix)
            && types.contains_key(base)
        {
            return base.to_string();
        }
    }
    name.to_string()
}

/// One direct scrape attempt against an exporter `/metrics` endpoint.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScrapeOutcome {
    pub exporter: String,
    pub url: String,
    pub adapter: String,
    pub adapter_display: String,
    pub reachable: bool,
    pub timestamp: DateTime<Utc>,
    pub duration_ms: u128,
    pub status: Option<u16>,
    pub family_count: usize,
    pub sample_count: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub families: Vec<MetricFamilyInfo>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub samples: Vec<MetricSample>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl ScrapeOutcome {
    pub fn is_success(&self) -> bool {
        self.reachable && self.error.is_none()
    }
}

fn failed_outcome(
    config: &ExporterConfig,
    adapter_id: &str,
    adapter_display: &str,
    started: Instant,
    status: Option<u16>,
    error: String,
) -> ScrapeOutcome {
    ScrapeOutcome {
        exporter: config.name.trim().to_string(),
        url: config.url.trim().to_string(),
        adapter: adapter_id.to_string(),
        adapter_display: adapter_display.to_string(),
        reachable: false,
        timestamp: Utc::now(),
        duration_ms: started.elapsed().as_millis(),
        status,
        family_count: 0,
        sample_count: 0,
        families: Vec::new(),
        samples: Vec::new(),
        warnings: Vec::new(),
        error: Some(redact_text(&error)),
    }
}

/// Scrapes an exporter endpoint synchronously using the shared HTTP client.
/// Failures are reported in the returned outcome (never as a panic or secret).
pub fn scrape_endpoint(config: &ExporterConfig, registry: &AdapterRegistry) -> ScrapeOutcome {
    let started = Instant::now();
    let declared_type = config.exporter_type.trim();
    let declared = registry.detect(declared_type, &[]);
    let declared_info = declared.info();
    let url = match validate_http_url(&config.url) {
        Ok(url) => url,
        Err(err) => {
            return failed_outcome(
                config,
                declared_info.id,
                declared_info.display_name,
                started,
                None,
                err.to_string(),
            );
        }
    };
    let auth = match resolve_auth_from_env(config.auth.as_ref()) {
        Ok(auth) => auth,
        Err(err) => {
            return failed_outcome(
                config,
                declared_info.id,
                declared_info.display_name,
                started,
                None,
                format!("cannot resolve credentials: {err}"),
            );
        }
    };
    let timeout = if config.scrape_timeout.as_duration().is_zero() {
        Duration::from_secs(5)
    } else {
        config.scrape_timeout.as_duration()
    };
    let options = HttpOptions {
        base_url: url.clone(),
        timeout,
        connect_timeout: Duration::from_secs(2).min(timeout),
        auth,
        headers: config
            .headers
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
        tls: if config.tls == TlsConfig::default() {
            TlsConfig::default()
        } else {
            config.tls.clone()
        },
    };
    let client = match PrometheusClient::new(&options) {
        Ok(client) => client,
        Err(err) => {
            return failed_outcome(
                config,
                declared_info.id,
                declared_info.display_name,
                started,
                None,
                err.to_string(),
            );
        }
    };
    let text = match client.get_text_url(&url) {
        Ok(text) => text,
        Err(err) => {
            let status = match &err {
                IntegrationError::Api { status, .. } => *status,
                _ => None,
            };
            return failed_outcome(
                config,
                declared_info.id,
                declared_info.display_name,
                started,
                status,
                err.to_string(),
            );
        }
    };
    let parsed = match parse_prometheus_text(&text) {
        Ok(parsed) => parsed,
        Err(err) => {
            return failed_outcome(
                config,
                declared_info.id,
                declared_info.display_name,
                started,
                Some(200),
                err.to_string(),
            );
        }
    };
    let families_names = parsed.family_names();
    let adapter = registry.detect(declared_type, &families_names);
    let info = adapter.info();
    let samples = parsed.to_metric_samples(&config.name);
    ScrapeOutcome {
        exporter: config.name.trim().to_string(),
        url,
        adapter: info.id.to_string(),
        adapter_display: info.display_name.to_string(),
        reachable: true,
        timestamp: Utc::now(),
        duration_ms: started.elapsed().as_millis(),
        status: Some(200),
        family_count: parsed.families.len(),
        sample_count: parsed.samples.len(),
        families: parsed.families,
        samples,
        warnings: parsed.warnings,
        error: None,
    }
}

/// Returns true when a direct scrape is due for the given last success.
pub fn due_for_scrape(
    last_success: Option<DateTime<Utc>>,
    interval: Duration,
    now: DateTime<Utc>,
) -> bool {
    match last_success {
        None => true,
        Some(last) => {
            let elapsed = now.signed_duration_since(last);
            elapsed.num_milliseconds() >= interval.as_millis() as i64
        }
    }
}

/// Tracks direct scrape state for periodic scheduling (health, last success).
#[derive(Debug, Clone, Default)]
pub struct ScrapeState {
    pub last_success: Option<DateTime<Utc>>,
    pub last_attempt: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
    pub consecutive_failures: u32,
    pub sample_count: usize,
}

impl ScrapeState {
    pub fn record(&mut self, outcome: &ScrapeOutcome) {
        self.last_attempt = Some(outcome.timestamp);
        if outcome.is_success() {
            self.last_success = Some(outcome.timestamp);
            self.last_error = None;
            self.consecutive_failures = 0;
            self.sample_count = outcome.sample_count;
        } else {
            self.consecutive_failures = self.consecutive_failures.saturating_add(1);
            self.last_error = outcome
                .error
                .clone()
                .or_else(|| Some("scrape failed".into()));
        }
    }

    pub fn is_healthy(&self) -> bool {
        self.last_error.is_none() && self.last_success.is_some()
    }

    pub fn is_due(&self, interval: Duration, now: DateTime<Utc>) -> bool {
        due_for_scrape(self.last_success, interval, now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"# HELP node_cpu_seconds_total Seconds the CPUs spent in each mode.
# TYPE node_cpu_seconds_total counter
node_cpu_seconds_total{cpu="0",mode="idle"} 12345.5
node_cpu_seconds_total{cpu="0",mode="user"} 42
# TYPE node_load1 gauge
node_load1 0.75 1700000000000
node_weird{path="a\"b\\c\n",empty=""} 1
# a plain comment
"#;

    #[test]
    fn parses_prometheus_text_format() {
        let parsed = parse_prometheus_text(SAMPLE).unwrap();
        assert_eq!(parsed.samples.len(), 4);
        assert_eq!(parsed.families.len(), 3);
        let cpu = parsed
            .families
            .iter()
            .find(|f| f.name == "node_cpu_seconds_total")
            .unwrap();
        assert_eq!(cpu.metric_type, MetricType::Counter);
        assert_eq!(cpu.samples, 2);
        assert!(cpu.help.contains("Seconds the CPUs"));
        let load = parsed
            .samples
            .iter()
            .find(|s| s.name == "node_load1")
            .unwrap();
        assert_eq!(load.value, 0.75);
        assert_eq!(
            load.timestamp.unwrap().timestamp_millis(),
            1_700_000_000_000
        );
        let weird = parsed
            .samples
            .iter()
            .find(|s| s.name == "node_weird")
            .unwrap();
        assert_eq!(
            weird.labels.get("path").map(String::as_str),
            Some("a\"b\\c\n")
        );
        assert_eq!(weird.labels.get("empty").map(String::as_str), Some(""));
        let metrics = parsed.to_metric_samples("node-exporter");
        assert_eq!(metrics[0].metric_type, MetricType::Counter);
        assert!(
            metrics
                .iter()
                .any(|m| m.name == "node_load1" && m.metric_type == MetricType::Gauge)
        );
    }

    #[test]
    fn handles_histograms_and_invalid_lines() {
        let text = "# TYPE http_duration_seconds histogram\nhttp_duration_seconds_bucket{le=\"1\"} 3\nhttp_duration_seconds_bucket{le=\"+Inf\"} 5\nhttp_duration_seconds_sum 1.2\nhttp_duration_seconds_count 5\nbroken line here\nnot_a_number 12x\ninf_metric +Inf\n";
        let parsed = parse_prometheus_text(text).unwrap();
        // +Inf is skipped as non-finite; broken lines produce warnings.
        assert_eq!(parsed.samples.len(), 4);
        assert_eq!(parsed.warnings.len(), 2);
        let family = parsed
            .families
            .iter()
            .find(|f| f.name == "http_duration_seconds")
            .unwrap();
        assert_eq!(family.samples, 4);
        assert_eq!(family.metric_type, MetricType::Unknown);

        let err = parse_prometheus_text("only invalid\n").unwrap_err();
        assert!(err.to_string().contains("no valid metric sample"));
        assert!(parse_prometheus_text("").unwrap().samples.is_empty());
    }

    #[test]
    fn parses_label_edge_cases() {
        assert!(parse_labels("a=\"1\",b=\"2\"").unwrap().len() == 2);
        assert!(parse_labels("a=\"1\"").is_ok());
        assert!(parse_labels("a=\"unterminated").is_err());
        assert!(parse_labels("a=1").is_err());
        assert!(parse_labels("a=\"1\" b=\"2\"").is_err());
        assert!(parse_labels("= \"x\"").is_err());
        assert!(split_sample_line("metric{a=\"}\"} 1").is_some());
        assert!(split_sample_line("metric{} 1").is_some());
    }

    #[test]
    fn schedules_scrapes_and_tracks_state() {
        let now = Utc::now();
        assert!(due_for_scrape(None, Duration::from_secs(15), now));
        assert!(due_for_scrape(
            Some(now - chrono::Duration::seconds(20)),
            Duration::from_secs(15),
            now
        ));
        assert!(!due_for_scrape(
            Some(now - chrono::Duration::seconds(5)),
            Duration::from_secs(15),
            now
        ));

        let config = ExporterConfig {
            name: "node".into(),
            url: "http://127.0.0.1:1/metrics".into(),
            ..ExporterConfig::default()
        };
        let mut outcome = failed_outcome(
            &config,
            "node-exporter",
            "Node Exporter",
            Instant::now(),
            None,
            "connection refused".into(),
        );
        let mut state = ScrapeState::default();
        state.record(&outcome);
        assert!(!state.is_healthy());
        assert_eq!(state.consecutive_failures, 1);
        outcome.reachable = true;
        outcome.error = None;
        outcome.sample_count = 10;
        state.record(&outcome);
        assert!(state.is_healthy());
        assert_eq!(state.sample_count, 10);
        assert_eq!(state.consecutive_failures, 0);
        assert!(state.last_error.is_none());
    }
}
