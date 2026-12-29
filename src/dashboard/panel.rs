//! Panel execution and terminal rendering shared by the CLI and the TUI.
//! Prometheus execution is delegated to `integrations::prometheus`; this
//! module turns normalized Grafana options (units, mappings, overrides,
//! thresholds, transformations) into terminal-friendly text.

use std::collections::BTreeMap;
use std::time::Instant;

use chrono::{DateTime, Utc};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::dashboard::model::{
    Dashboard, DashboardPanel, PanelKind, PanelTarget, Threshold, ValueMappingSpec,
    validate_promql_basic,
};
use crate::datasources::registry::DatasourceRegistry;
use crate::format::{
    format_bar, format_bytes, format_sparkline, format_sparkline_scaled, format_value, truncate,
};
use crate::integrations::prometheus::{
    PrometheusApi, PrometheusSample, PrometheusSeries, QueryResult, QueryResultKind, TimeRange,
    parse_step,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PanelState {
    #[default]
    Pending,
    Loading,
    Success,
    Error,
    Skipped,
}

impl PanelState {
    pub fn label(self) -> &'static str {
        match self {
            PanelState::Pending => "pending",
            PanelState::Loading => "loading",
            PanelState::Success => "ok",
            PanelState::Error => "error",
            PanelState::Skipped => "skipped",
        }
    }
}

/// Result of executing one panel (its targets and normalized data).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct PanelResult {
    pub panel_id: String,
    pub panel_title: String,
    pub state: PanelState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub datasource: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<QueryResult>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    #[serde(default)]
    pub duration_ms: u128,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executed_at: Option<DateTime<Utc>>,
}

impl PanelResult {
    pub fn pending(panel: &DashboardPanel) -> Self {
        Self {
            panel_id: panel.id.clone(),
            panel_title: panel.title.clone(),
            state: PanelState::Pending,
            ..Self::default()
        }
    }

    pub fn error(panel: &DashboardPanel, message: impl Into<String>) -> Self {
        Self {
            panel_id: panel.id.clone(),
            panel_title: panel.title.clone(),
            state: PanelState::Error,
            error: Some(message.into()),
            executed_at: Some(Utc::now()),
            ..Self::default()
        }
    }
}

// ---------------------------------------------------------------------------
// Variable and built-in interval substitution
// ---------------------------------------------------------------------------

/// Replaces Grafana variables in a PromQL expression. Unknown variables are
/// left untouched so Prometheus reports them as errors.
pub fn resolve_expression(expr: &str, variables: &BTreeMap<String, String>, step: &str) -> String {
    resolve_internal(expr, variables, None, step)
}

/// Full variant with dashboard time range context (`$__range`, `$__from`,
/// `$__to`, `$__range_s`, `$__range_ms`) and a per-target step override.
pub fn resolve_expression_range(
    expr: &str,
    variables: &BTreeMap<String, String>,
    range: &TimeRange,
    step_override: Option<&str>,
) -> String {
    let step = step_override
        .and_then(|raw| parse_step(raw).ok())
        .unwrap_or_else(|| range.step.clone());
    resolve_internal(expr, variables, Some(range), &step)
}

fn resolve_internal(
    expr: &str,
    variables: &BTreeMap<String, String>,
    range: Option<&TimeRange>,
    step: &str,
) -> String {
    let chars: Vec<char> = expr.chars().collect();
    let mut out = String::with_capacity(expr.len() + 16);
    let mut index = 0usize;
    while index < chars.len() {
        if chars[index] == '$' {
            if index + 1 < chars.len() && chars[index + 1] == '{' {
                if let Some(close_rel) = chars[index + 2..].iter().position(|c| *c == '}') {
                    let close = index + 2 + close_rel;
                    let token: String = chars[index + 2..close].iter().collect();
                    let (name, format) = match token.split_once(':') {
                        Some((name, format)) => (name, Some(format)),
                        None => (token.as_str(), None),
                    };
                    let replacement = substitute_variable(name, format, variables, step, range);
                    out.push_str(&replacement);
                    index = close + 1;
                    continue;
                }
            } else {
                let mut end = index + 1;
                while end < chars.len() && (chars[end].is_ascii_alphanumeric() || chars[end] == '_')
                {
                    end += 1;
                }
                if end > index + 1 {
                    let name: String = chars[index + 1..end].iter().collect();
                    let replacement = substitute_variable(&name, None, variables, step, range);
                    out.push_str(&replacement);
                    index = end;
                    continue;
                }
            }
        }
        if chars[index] == '['
            && index + 1 < chars.len()
            && chars[index + 1] == '['
            && let Some(close_rel) = chars[index + 2..]
                .windows(2)
                .position(|pair| pair == [']', ']'])
        {
            let close = index + 2 + close_rel;
            let name: String = chars[index + 2..close].iter().collect();
            let name = name.trim();
            if let Some(value) = variables.get(name) {
                out.push_str(value);
            } else {
                out.push_str("[[");
                out.push_str(name);
                out.push_str("]]");
            }
            index = close + 2;
            continue;
        }
        out.push(chars[index]);
        index += 1;
    }
    out
}

fn substitute_variable(
    name: &str,
    format: Option<&str>,
    variables: &BTreeMap<String, String>,
    step: &str,
    range: Option<&TimeRange>,
) -> String {
    let builtin = match name {
        "__interval" => Some(step.to_string()),
        "__rate_interval" => Some(rate_interval(step)),
        "__interval_ms" => Some(format!(
            "{}",
            duration_ms(step).unwrap_or(0.0).round() as i64
        )),
        "__range" => Some(
            range
                .map(|range| format_range_duration(range_seconds(range)))
                .unwrap_or_else(|| step.to_string()),
        ),
        "__range_s" => Some(
            range
                .map(|range| format!("{}", range_seconds(range).round() as i64))
                .unwrap_or_else(|| step.to_string()),
        ),
        "__range_ms" => Some(
            range
                .map(|range| format!("{}", (range_seconds(range) * 1000.0).round() as i64))
                .unwrap_or_else(|| step.to_string()),
        ),
        "__from" => Some(
            range
                .map(|range| range.start.timestamp_millis().to_string())
                .unwrap_or_else(|| step.to_string()),
        ),
        "__to" => Some(
            range
                .map(|range| range.end.timestamp_millis().to_string())
                .unwrap_or_else(|| step.to_string()),
        ),
        _ => None,
    };
    if let Some(value) = builtin {
        return apply_format(&value, format);
    }
    match variables.get(name) {
        Some(value) => apply_format(value, format),
        None => match format {
            Some(format) => format!("${{{name}:{format}}}"),
            None => format!("${name}"),
        },
    }
}

/// Approximates Grafana's `$__rate_interval` without knowing the scrape
/// interval: `max(step + 15s, 60s)`, where 15 s is the usual Prometheus scrape
/// interval. This keeps `rate(...[$__rate_interval])` valid on short ranges.
fn rate_interval(step: &str) -> String {
    let step_ms = duration_ms(step).unwrap_or(15_000.0);
    let millis = (step_ms + 15_000.0).max(60_000.0);
    let seconds = (millis / 1000.0).ceil() as i64;
    format!("{}s", seconds.max(1))
}

fn range_seconds(range: &TimeRange) -> f64 {
    range
        .end
        .signed_duration_since(range.start)
        .num_milliseconds() as f64
        / 1000.0
}

fn format_range_duration(seconds: f64) -> String {
    let seconds = seconds.max(0.0);
    if seconds >= 3600.0 && (seconds % 3600.0).abs() < 0.5 {
        format!("{}h", (seconds / 3600.0).round() as i64)
    } else if seconds >= 60.0 && (seconds % 60.0).abs() < 0.5 {
        format!("{}m", (seconds / 60.0).round() as i64)
    } else {
        format!("{}s", seconds.round() as i64)
    }
}

fn duration_ms(step: &str) -> Option<f64> {
    let step = step.trim();
    let (number, factor) = if let Some(value) = step.strip_suffix("ms") {
        (value, 1.0)
    } else if let Some(value) = step.strip_suffix('s') {
        (value, 1000.0)
    } else if let Some(value) = step.strip_suffix('m') {
        (value, 60_000.0)
    } else if let Some(value) = step.strip_suffix('h') {
        (value, 3_600_000.0)
    } else {
        (step, 1000.0)
    };
    number
        .trim()
        .parse::<f64>()
        .ok()
        .map(|value| value * factor)
}

fn apply_format(value: &str, format: Option<&str>) -> String {
    match format {
        None => value.to_string(),
        Some("pipe") => split_multi(value).join("|"),
        Some("csv") => split_multi(value).join(","),
        Some("percentencode") => value
            .replace('|', "%7C")
            .replace('.', "%2E")
            .replace('-', "%2D"),
        Some("singlequote") => value.replace('\'', "\\'"),
        Some("doublequote") => value.replace('"', "\\\""),
        Some("json") => serde_json::to_string(value).unwrap_or_else(|_| value.to_string()),
        Some("regex") | Some("raw") | Some("text") | Some(_) => value.to_string(),
    }
}

fn split_multi(value: &str) -> Vec<String> {
    let trimmed = value.trim();
    let inner = trimmed
        .strip_prefix('(')
        .and_then(|inner| inner.strip_suffix(')'))
        .unwrap_or(trimmed);
    inner.split('|').map(str::to_string).collect()
}

// ---------------------------------------------------------------------------
// Panel execution
// ---------------------------------------------------------------------------

/// Executes one panel target set against the resolved datasource(s).
pub fn execute_panel(
    registry: &DatasourceRegistry,
    _dashboard: &Dashboard,
    panel: &DashboardPanel,
    range: &TimeRange,
    variables: &BTreeMap<String, String>,
    datasource_override: Option<&str>,
) -> PanelResult {
    let mut result = PanelResult {
        panel_id: panel.id.clone(),
        panel_title: panel.title.clone(),
        datasource: datasource_override
            .map(str::to_string)
            .or_else(|| panel.datasource.clone()),
        ..PanelResult::default()
    };
    if panel.kind == PanelKind::Text && panel.visible_targets().is_empty() {
        result.state = PanelState::Success;
        result.result = Some(QueryResult::default());
        result.executed_at = Some(Utc::now());
        return result;
    }
    if panel.kind == PanelKind::Unsupported && panel.visible_targets().is_empty() {
        result.state = PanelState::Skipped;
        result.error = Some(format!(
            "visualization `{}` is not supported in the terminal",
            panel.compatibility.grafana_type
        ));
        return result;
    }
    let targets = panel.visible_targets();
    if targets.is_empty() {
        result.state = if panel.kind.needs_query() {
            PanelState::Skipped
        } else {
            PanelState::Success
        };
        result.error = panel
            .kind
            .needs_query()
            .then(|| "panel has no query".to_string());
        result.executed_at = Some(Utc::now());
        return result;
    }

    let mut resolved_targets: Vec<(&PanelTarget, String)> = Vec::with_capacity(targets.len());
    for target in &targets {
        let datasource_name = datasource_override
            .map(str::to_string)
            .or_else(|| target.datasource.clone())
            .or_else(|| panel.datasource.clone());
        let Some(datasource_name) = datasource_name else {
            result.state = PanelState::Error;
            result.error = Some(format!(
                "{}: panel requires datasource configuration",
                target.ref_id
            ));
            result.executed_at = Some(Utc::now());
            return result;
        };
        resolved_targets.push((target, datasource_name));
    }
    if result.datasource.is_none() {
        result.datasource = resolved_targets
            .first()
            .map(|(_, datasource)| datasource.clone());
    }

    let mut apis: BTreeMap<String, Result<PrometheusApi, String>> = BTreeMap::new();
    for (_, datasource_name) in &resolved_targets {
        apis.entry(datasource_name.clone()).or_insert_with(|| {
            registry
                .get(datasource_name)
                .ok_or_else(|| format!("datasource `{datasource_name}` is not configured"))
                .and_then(|datasource| datasource.api().map_err(|err| err.to_string()))
        });
    }
    if let Some((_, name)) = resolved_targets
        .iter()
        .find(|(_, name)| apis.get(name).is_some_and(|api| api.is_err()))
    {
        result.state = PanelState::Error;
        result.datasource = Some(name.clone());
        result.error = Some(
            apis.get(name)
                .and_then(|api| api.as_ref().err())
                .cloned()
                .unwrap_or_else(|| "datasource error".to_string()),
        );
        result.executed_at = Some(Utc::now());
        return result;
    }

    let started = Instant::now();
    let mut combined = QueryResult::default();
    let mut warnings: Vec<String> = Vec::new();
    for (target, datasource_name) in resolved_targets {
        let expr = resolve_expression_range(&target.expr, variables, range, target.step.as_deref());
        if let Err(reason) = validate_promql_basic(&expr) {
            result.state = PanelState::Error;
            result.error = Some(format!("invalid query ({}): {reason}", target.ref_id));
            result.duration_ms = started.elapsed().as_millis();
            result.executed_at = Some(Utc::now());
            return result;
        }
        let api = match apis.get(&datasource_name) {
            Some(Ok(api)) => api,
            Some(Err(err)) => {
                result.state = PanelState::Error;
                result.error = Some(err.clone());
                result.duration_ms = started.elapsed().as_millis();
                result.executed_at = Some(Utc::now());
                return result;
            }
            None => continue,
        };
        let use_range = if target.instant {
            false
        } else if let Some(flag) = target.range {
            flag
        } else {
            panel.kind.prefers_range()
        };
        let outcome = if use_range {
            let step = target
                .step
                .as_deref()
                .and_then(|raw| parse_step(raw).ok())
                .unwrap_or_else(|| range.step.clone());
            api.query_range(&expr, range.start, range.end, &step, None)
        } else {
            api.query(&expr, Some(range.end), None)
        };
        match outcome {
            Ok(mut partial) => {
                warnings.extend(partial.warnings.iter().cloned());
                apply_legend(&mut partial, target.legend.as_deref());
                merge_result(&mut combined, partial, &expr);
            }
            Err(err) => {
                result.state = PanelState::Error;
                result.datasource = Some(datasource_name);
                result.error = Some(format!("{}: {err}", target.ref_id));
                result.duration_ms = started.elapsed().as_millis();
                result.executed_at = Some(Utc::now());
                return result;
            }
        }
    }
    apply_transformations(panel, &mut combined);
    result.state = PanelState::Success;
    result.result = Some(combined);
    result.warnings = warnings;
    result.duration_ms = started.elapsed().as_millis();
    result.executed_at = Some(Utc::now());
    result
}

fn render_legend_template(
    template: &str,
    labels: &BTreeMap<String, String>,
    metric: &str,
) -> String {
    let chars: Vec<char> = template.chars().collect();
    let mut out = String::with_capacity(template.len());
    let mut index = 0usize;
    while index < chars.len() {
        if chars[index] == '{'
            && index + 1 < chars.len()
            && chars[index + 1] == '{'
            && let Some(close_rel) = chars[index + 2..].windows(2).position(|p| p == ['}', '}'])
        {
            let close = index + 2 + close_rel;
            let token: String = chars[index + 2..close].iter().collect();
            let key = token.split(':').next().unwrap_or("").trim();
            if key == "__name__" {
                out.push_str(metric);
            } else if let Some(value) = labels.get(key) {
                out.push_str(value);
            }
            index = close + 2;
            continue;
        }
        out.push(chars[index]);
        index += 1;
    }
    out.trim().to_string()
}

fn apply_legend(result: &mut QueryResult, template: Option<&str>) {
    let Some(template) = template
        .map(str::trim)
        .filter(|template| !template.is_empty())
    else {
        return;
    };
    for sample in &mut result.samples {
        let name = render_legend_template(template, &sample.labels, &sample.metric);
        sample.legend = (!name.is_empty()).then_some(name);
    }
    for series in &mut result.series {
        let name = render_legend_template(template, &series.labels, &series.metric);
        series.legend = (!name.is_empty()).then_some(name);
    }
}

fn merge_result(combined: &mut QueryResult, partial: QueryResult, expr: &str) {
    if combined.kind == QueryResultKind::Unknown {
        combined.kind = partial.kind;
    }
    let has_series = !partial.series.is_empty();
    let has_samples = !partial.samples.is_empty();
    if has_samples {
        combined
            .samples
            .extend(partial.samples.into_iter().map(|sample| {
                if sample.metric.is_empty() {
                    PrometheusSample {
                        metric: expr.to_string(),
                        ..sample
                    }
                } else {
                    sample
                }
            }));
    }
    if has_series {
        combined
            .series
            .extend(partial.series.into_iter().map(|series| {
                if series.metric.is_empty() {
                    PrometheusSeries {
                        metric: expr.to_string(),
                        ..series
                    }
                } else {
                    series
                }
            }));
    }
    if let Some(text) = partial.text {
        match &mut combined.text {
            Some(existing) => {
                existing.push('\n');
                existing.push_str(&text);
            }
            None => combined.text = Some(text),
        }
    }
}

/// Executes every panel of a dashboard. Panels are queried concurrently in
/// bounded worker batches; results keep the panel order.
pub fn execute_dashboard(
    registry: &DatasourceRegistry,
    dashboard: &Dashboard,
    range: &TimeRange,
    variable_overrides: &BTreeMap<String, String>,
    datasource_override: Option<&str>,
) -> Vec<PanelResult> {
    let ordered = dashboard.ordered_panels();
    if ordered.is_empty() {
        return Vec::new();
    }
    let mut resolved_dashboard = dashboard.clone();
    populate_query_variables(
        registry,
        &mut resolved_dashboard,
        variable_overrides,
        datasource_override,
    );
    let variables = resolved_dashboard.variable_values(variable_overrides);
    let variables = &variables;
    let workers = ordered.len().min(6);
    let chunk_size = ordered.len().div_ceil(workers).max(1);
    let collected: std::sync::Mutex<Vec<(usize, PanelResult)>> =
        std::sync::Mutex::new(Vec::with_capacity(ordered.len()));
    std::thread::scope(|scope| {
        for (chunk_index, chunk) in ordered.chunks(chunk_size).enumerate() {
            let collected = &collected;
            scope.spawn(move || {
                for (offset, panel) in chunk.iter().enumerate() {
                    let index = chunk_index * chunk_size + offset;
                    let outcome = execute_panel(
                        registry,
                        dashboard,
                        panel,
                        range,
                        variables,
                        datasource_override,
                    );
                    if let Ok(mut guard) = collected.lock() {
                        guard.push((index, outcome));
                    }
                }
            });
        }
    });
    let mut results = collected.into_inner().unwrap_or_default();
    results.sort_by_key(|(index, _)| *index);
    results.into_iter().map(|(_, result)| result).collect()
}

// ---------------------------------------------------------------------------
// Units, reductions, mappings and field overrides
// ---------------------------------------------------------------------------

fn decimal_bytes(value: f64, decimals: Option<u32>) -> String {
    let value = value.max(0.0);
    let units = ["B", "kB", "MB", "GB", "TB", "PB"];
    let mut scaled = value;
    let mut index = 0usize;
    while scaled >= 1000.0 && index + 1 < units.len() {
        scaled /= 1000.0;
        index += 1;
    }
    let number = match decimals {
        Some(digits) if index == 0 => {
            let digits = digits as usize;
            format!("{scaled:.digits$}")
        }
        _ => {
            if scaled >= 100.0 || index == 0 {
                format!("{scaled:.0}")
            } else {
                format!("{scaled:.1}")
            }
        }
    };
    format!("{number} {}", units[index])
}

fn format_duration_seconds(seconds: f64) -> String {
    let total = seconds.abs();
    let suffix = if seconds < 0.0 { "-" } else { "" };
    if total >= 86400.0 {
        format!("{suffix}{:.1}d", total / 86400.0)
    } else if total >= 3600.0 {
        format!("{suffix}{:.1}h", total / 3600.0)
    } else if total >= 60.0 {
        format!("{suffix}{:.1}m", total / 60.0)
    } else if total >= 1.0 {
        format!("{suffix}{total:.1}s")
    } else {
        format!("{suffix}{:.0}ms", total * 1000.0)
    }
}

/// Splits function arguments at top-level commas, ignoring commas inside
/// braces, brackets, parentheses and quoted strings.
fn split_top_level_args(inner: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut start = 0usize;
    for (index, ch) in inner.char_indices() {
        if let Some(open) = quote {
            if ch == open {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' | '`' => quote = Some(ch),
            '(' | '{' | '[' => depth += 1,
            ')' | '}' | ']' => depth -= 1,
            ',' if depth == 0 => {
                parts.push(inner[start..index].trim());
                start = index + 1;
            }
            _ => {}
        }
    }
    parts.push(inner[start..].trim());
    parts.retain(|part| !part.is_empty());
    parts
}

/// Fills option lists for query variables that have no saved options/current
/// value (`label_values(label)`, `label_values(metric, label)`,
/// `query_result(promql)`), so `${var}` substitution has real candidates.
/// Variables already resolved earlier in the list are substituted into
/// dependent variable queries (`label_values(metric{job="$job"}, instance)`).
pub fn populate_query_variables(
    registry: &DatasourceRegistry,
    dashboard: &mut Dashboard,
    variable_overrides: &BTreeMap<String, String>,
    datasource_override: Option<&str>,
) {
    let mut resolved_values: BTreeMap<String, String> = BTreeMap::new();
    for index in 0..dashboard.variables.len() {
        let name = dashboard.variables[index].name.clone();
        let kind = dashboard.variables[index].kind.clone();
        let query = dashboard.variables[index].query.clone();
        let datasource = dashboard.variables[index].datasource.clone();
        let needs_lookup = kind.eq_ignore_ascii_case("query")
            && dashboard.variables[index].current.is_empty()
            && dashboard.variables[index].options.is_empty();
        if needs_lookup {
            let datasource_name = datasource_override
                .map(str::to_string)
                .or(datasource)
                .or_else(|| {
                    registry
                        .default_datasource()
                        .map(|datasource| datasource.name.clone())
                });
            if let Some(datasource_name) = datasource_name
                && let Some(datasource) = registry.get(&datasource_name)
                && let Ok(api) = datasource.api()
            {
                let query = resolve_expression(&query, &resolved_values, "1m");
                let query = query.trim();
                let mut options: Vec<String> = Vec::new();
                if let Some(inner) = query
                    .strip_prefix("label_values(")
                    .and_then(|rest| rest.strip_suffix(')'))
                {
                    let parts = split_top_level_args(inner);
                    match parts.as_slice() {
                        [label] => {
                            if let Ok(values) = api.label_values(label) {
                                options = values;
                            }
                        }
                        [metric, label] => {
                            let expr = format!("count by ({label}) ({metric})");
                            if let Ok(result) = api.query(&expr, None, None) {
                                options = result
                                    .samples
                                    .iter()
                                    .filter_map(|sample| sample.labels.get(*label).cloned())
                                    .collect();
                            }
                        }
                        _ => {}
                    }
                } else if let Some(inner) = query
                    .strip_prefix("query_result(")
                    .and_then(|rest| rest.strip_suffix(')'))
                    && let Ok(result) = api.query(inner, None, None)
                    && let Some(text) = result.text
                {
                    options.push(text);
                }
                options.sort();
                options.dedup();
                dashboard.variables[index].options = options;
            }
        }
        let value = variable_overrides
            .get(&name)
            .cloned()
            .unwrap_or_else(|| dashboard.variables[index].value());
        resolved_values.insert(name, value);
    }
}

/// Formats a value according to the Grafana unit identifier.
pub fn format_unit_value(value: f64, unit: Option<&str>, decimals: Option<u32>) -> String {
    if !value.is_finite() {
        return "n/a".to_string();
    }
    let unit = unit.unwrap_or("");
    let fixed = |value: f64| match decimals {
        Some(digits) => {
            let digits = digits as usize;
            format!("{value:.digits$}")
        }
        None => format_value(value),
    };
    match unit {
        "percentunit" => format!("{}%", fixed(value * 100.0)),
        "percent" => format!("{}%", fixed(value)),
        "bytes" | "bytes(IEC)" => format_bytes(value.max(0.0).round() as u64),
        "decbytes" | "bytes(SI)" => decimal_bytes(value, decimals),
        "bits" => format!("{}b", fixed(value)),
        "bytes/s" | "Bps" | "binBps" => {
            format!("{}/s", format_bytes(value.max(0.0).round() as u64))
        }
        "decbytes/s" => format!("{}/s", decimal_bytes(value, decimals)),
        "bps" | "bits/s" => format!("{}b/s", fixed(value)),
        "s" => format!("{}s", fixed(value)),
        "ms" => format!("{}ms", fixed(value)),
        "µs" | "us" => format!("{}µs", fixed(value)),
        "ns" => format!("{}ns", fixed(value)),
        "m" => format!("{}m", fixed(value)),
        "h" => format!("{}h", fixed(value)),
        "d" => format!("{}d", fixed(value)),
        "dtdurations" | "dthms" | "dtdhms" => format_duration_seconds(value),
        "hertz" | "Hz" => format!("{}Hz", fixed(value)),
        "celsius" | "°C" => format!("{}°C", fixed(value)),
        "fahrenheit" | "°F" => format!("{}°F", fixed(value)),
        "kelvin" | "K" => format!("{}K", fixed(value)),
        "watt" | "W" => format!("{}W", fixed(value)),
        "kwatt" | "kW" => format!("{}kW", fixed(value)),
        "volt" | "V" => format!("{}V", fixed(value)),
        "amp" | "A" => format!("{}A", fixed(value)),
        "pressurebar" => format!("{} bar", fixed(value)),
        "pressurembar" => format!("{} mbar", fixed(value)),
        "pressurehpa" => format!("{} hPa", fixed(value)),
        "pressurepsi" => format!("{} psi", fixed(value)),
        "reqps" | "opm" => format!("{} req/s", fixed(value)),
        "short" | "none" | "" => fixed(value),
        other => {
            if let Some(suffix) = other.strip_prefix("suffix:") {
                format!("{}{suffix}", fixed(value))
            } else if let Some(prefix) = other.strip_prefix("prefix:") {
                format!("{prefix}{}", fixed(value))
            } else {
                format!("{} {other}", fixed(value))
            }
        }
    }
}

/// Reduces a time series values list using a Grafana reducer name.
pub fn reduce_values(values: &[f64], calc: &str) -> Option<f64> {
    let finite: Vec<f64> = values
        .iter()
        .copied()
        .filter(|value| value.is_finite())
        .collect();
    if finite.is_empty() {
        return None;
    }
    let calc = calc.trim().to_ascii_lowercase();
    let max = finite.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let min = finite.iter().copied().fold(f64::INFINITY, f64::min);
    let sum: f64 = finite.iter().sum();
    let mean = sum / finite.len() as f64;
    let result = match calc.as_str() {
        "first" => finite[0],
        "min" => min,
        "max" => max,
        "sum" | "total" => sum,
        "count" => finite.len() as f64,
        "range" => max - min,
        "diff" | "delta" => finite[finite.len() - 1] - finite[0],
        "mean" | "avg" | "average" | "current" => mean,
        "median" => {
            let mut sorted = finite.clone();
            sorted.sort_by(|a, b| a.total_cmp(b));
            let mid = sorted.len() / 2;
            if sorted.len().is_multiple_of(2) {
                (sorted[mid - 1] + sorted[mid]) / 2.0
            } else {
                sorted[mid]
            }
        }
        "variance" | "stddev" => {
            let variance = finite
                .iter()
                .map(|value| (value - mean).powi(2))
                .sum::<f64>()
                / finite.len() as f64;
            if calc == "stddev" {
                variance.sqrt()
            } else {
                variance
            }
        }
        _ => finite[finite.len() - 1],
    };
    Some(result)
}

pub fn panel_calc(panel: &DashboardPanel) -> &str {
    panel
        .styling
        .reduce_calc
        .as_deref()
        .filter(|calc| !calc.trim().is_empty())
        .unwrap_or("last")
}

pub fn series_calc_value(series: &PrometheusSeries, calc: &str) -> Option<f64> {
    let values: Vec<f64> = series.points.iter().map(|point| point.value).collect();
    reduce_values(&values, calc)
}

fn labels_suffix(labels: &BTreeMap<String, String>) -> String {
    if labels.is_empty() {
        return String::new();
    }
    let joined = labels
        .iter()
        .take(3)
        .map(|(key, value)| format!("{key}={value}"))
        .collect::<Vec<_>>()
        .join(", ");
    format!("{{{joined}}}")
}

fn label_title(labels: &BTreeMap<String, String>, metric: &str) -> String {
    for key in ["mountpoint", "mode", "name", "device", "instance"] {
        if let Some(value) = labels.get(key) {
            return truncate(value, 28);
        }
    }
    if labels.len() == 1
        && !labels.contains_key("cpu")
        && let Some(value) = labels.values().next()
    {
        return truncate(value, 28);
    }
    if !labels.is_empty() {
        let parts: Vec<String> = labels
            .iter()
            .take(2)
            .map(|(key, value)| format!("{key}={value}"))
            .collect();
        return parts.join(" ");
    }
    if !metric.is_empty() {
        return truncate(metric, 40);
    }
    "value".to_string()
}

fn raw_label_string(metric: &str, labels: &BTreeMap<String, String>) -> String {
    format!("{metric}{}", labels_suffix(labels))
}

/// Field settings effective for one series/sample after applying matching
/// Grafana field overrides.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ResolvedField {
    pub name: String,
    pub unit: Option<String>,
    pub decimals: Option<u32>,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub thresholds: Vec<Threshold>,
    pub threshold_mode: Option<String>,
    pub mappings: Vec<ValueMappingSpec>,
    pub color_mode: Option<String>,
    pub fixed_color: Option<String>,
}

impl ResolvedField {
    /// Formats a value: value mappings first, then unit/decimals.
    pub fn format(&self, value: f64) -> String {
        let formatted = format_unit_value(value, self.unit.as_deref(), self.decimals);
        apply_value_mappings(&self.mappings, value, &formatted).unwrap_or(formatted)
    }

    /// Grafana color name for a value (fixed color or threshold step).
    pub fn color(&self, value: f64) -> Option<String> {
        if self
            .color_mode
            .as_deref()
            .is_some_and(|mode| mode.eq_ignore_ascii_case("fixed"))
            && self.fixed_color.is_some()
        {
            return self.fixed_color.clone();
        }
        if let Some(color) = threshold_color(
            &self.thresholds,
            value,
            self.min,
            self.max,
            self.threshold_mode.as_deref(),
        ) {
            return Some(color);
        }
        self.fixed_color.clone()
    }
}

/// Resolves unit/decimals/thresholds/mappings/color for a field.
pub fn resolve_field(
    panel: &DashboardPanel,
    labels: &BTreeMap<String, String>,
    metric: &str,
    legend: Option<&str>,
) -> ResolvedField {
    let base_name = legend
        .map(str::trim)
        .filter(|legend| !legend.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| label_title(labels, metric));
    let mut candidates = vec![
        base_name.clone(),
        metric.to_string(),
        label_title(labels, metric),
        raw_label_string(metric, labels),
    ];
    if let Some(name) = &panel.styling.display_name {
        candidates.push(name.clone());
    }
    candidates.retain(|candidate| !candidate.trim().is_empty());
    let mut field = ResolvedField {
        name: panel
            .styling
            .display_name
            .clone()
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| base_name.clone()),
        unit: panel.unit.clone(),
        decimals: panel.decimals,
        min: panel.styling.min,
        max: panel.styling.max,
        thresholds: panel.thresholds.clone(),
        threshold_mode: panel.styling.threshold_mode.clone(),
        mappings: panel.styling.value_mapping_specs.clone(),
        color_mode: panel.styling.color_mode.clone(),
        fixed_color: panel.styling.fixed_color.clone(),
    };
    for over in &panel.styling.field_overrides {
        let matches = match over.matcher_id.as_str() {
            "byName" => over
                .matcher_options
                .iter()
                .filter_map(Value::as_str)
                .any(|pattern| candidates.iter().any(|candidate| candidate == pattern)),
            "byRegexp" => over
                .matcher_options
                .first()
                .and_then(Value::as_str)
                .and_then(|pattern| Regex::new(pattern).ok())
                .is_some_and(|regex| candidates.iter().any(|candidate| regex.is_match(candidate))),
            _ => false,
        };
        if !matches {
            continue;
        }
        if let Some(name) = over
            .display_name
            .clone()
            .filter(|name| !name.trim().is_empty())
        {
            field.name = name.clone();
            candidates.push(name);
        }
        if let Some(unit) = &over.unit {
            field.unit = Some(unit.clone());
        }
        if over.decimals.is_some() {
            field.decimals = over.decimals;
        }
        if over.min.is_some() {
            field.min = over.min;
        }
        if over.max.is_some() {
            field.max = over.max;
        }
        if !over.thresholds.is_empty() {
            field.thresholds = over.thresholds.clone();
        }
        if let Some(mode) = &over.threshold_mode {
            field.threshold_mode = Some(mode.clone());
        }
        field.mappings.extend(over.mappings.iter().cloned());
        if let Some(mode) = &over.color_mode {
            field.color_mode = Some(mode.clone());
        }
        if let Some(color) = &over.fixed_color {
            field.fixed_color = Some(color.clone());
        }
    }
    field
}

pub fn resolve_series_field(panel: &DashboardPanel, series: &PrometheusSeries) -> ResolvedField {
    resolve_field(
        panel,
        &series.labels,
        &series.metric,
        series.legend.as_deref(),
    )
}

pub fn resolve_sample_field(panel: &DashboardPanel, sample: &PrometheusSample) -> ResolvedField {
    resolve_field(
        panel,
        &sample.labels,
        &sample.metric,
        sample.legend.as_deref(),
    )
}

/// Evaluates Grafana value mappings (`value`, `range`, `regex`).
pub fn apply_value_mappings(
    mappings: &[ValueMappingSpec],
    value: f64,
    formatted: &str,
) -> Option<String> {
    for mapping in mappings {
        match mapping.mapping_type.as_str() {
            "value" => {
                if let Some(options) = mapping.options.as_object() {
                    for (key, mapped) in options {
                        let text = mapped
                            .get("text")
                            .and_then(Value::as_str)
                            .or_else(|| mapped.as_str());
                        let matched = match key.trim().parse::<f64>() {
                            Ok(number) => (number - value).abs() < f64::EPSILON,
                            Err(_) => key == formatted,
                        };
                        if matched && let Some(text) = text {
                            return Some(text.to_string());
                        }
                    }
                }
            }
            "range" => {
                let bound = |key: &str, default: f64| -> f64 {
                    match mapping.options.get(key) {
                        None | Some(Value::Null) => default,
                        Some(Value::Number(number)) => number.as_f64().unwrap_or(default),
                        Some(Value::String(text)) if text.trim().is_empty() => default,
                        Some(Value::String(text)) => text.trim().parse::<f64>().unwrap_or(default),
                        _ => default,
                    }
                };
                let from = bound("from", f64::NEG_INFINITY);
                let to = bound("to", f64::INFINITY);
                if value >= from
                    && value < to
                    && let Some(text) = mapping
                        .options
                        .get("result")
                        .and_then(|result| result.get("text"))
                        .and_then(Value::as_str)
                {
                    return Some(text.to_string());
                }
            }
            "regex" => {
                let pattern = mapping
                    .options
                    .get("pattern")
                    .and_then(Value::as_str)
                    .or_else(|| mapping.options.get("regex").and_then(Value::as_str));
                let text = mapping
                    .options
                    .get("result")
                    .and_then(|result| result.get("text"))
                    .and_then(Value::as_str);
                if let (Some(pattern), Some(text)) = (pattern, text)
                    && let Ok(regex) = Regex::new(pattern)
                {
                    if regex.is_match(formatted) {
                        return Some(regex.replace_all(formatted, text).to_string());
                    }
                    let raw = format_value(value);
                    if regex.is_match(&raw) {
                        return Some(regex.replace_all(&raw, text).to_string());
                    }
                }
            }
            _ => {}
        }
    }
    None
}

/// Grafana threshold color for a value (absolute or percentage steps).
pub fn threshold_color(
    thresholds: &[Threshold],
    value: f64,
    min: Option<f64>,
    max: Option<f64>,
    mode: Option<&str>,
) -> Option<String> {
    let percentage = mode.is_some_and(|mode| mode.eq_ignore_ascii_case("percentage"));
    let low = min.unwrap_or(0.0);
    let high = max.unwrap_or(100.0);
    let mut best: Option<(f64, Option<String>)> = None;
    for step in thresholds {
        let effective = match (percentage, step.value) {
            (true, Some(pct)) => low + (high - low) * pct / 100.0,
            (true, None) => f64::NEG_INFINITY,
            (false, Some(value)) => value,
            (false, None) => f64::NEG_INFINITY,
        };
        if value >= effective
            && best
                .as_ref()
                .is_none_or(|(current, _)| effective >= *current)
        {
            best = Some((effective, step.color.clone()));
        }
    }
    best.and_then(|(_, color)| color)
}

// ---------------------------------------------------------------------------
// Transformations
// ---------------------------------------------------------------------------

fn sample_display_name(sample: &PrometheusSample) -> String {
    sample
        .legend
        .clone()
        .filter(|legend| !legend.trim().is_empty())
        .unwrap_or_else(|| label_title(&sample.labels, &sample.metric))
}

fn series_display_name(series: &PrometheusSeries) -> String {
    series
        .legend
        .clone()
        .filter(|legend| !legend.trim().is_empty())
        .unwrap_or_else(|| label_title(&series.labels, &series.metric))
}

fn rename_result_fields(result: &mut QueryResult, rename: impl Fn(&str) -> String) {
    for sample in &mut result.samples {
        let current = sample_display_name(sample);
        let next = rename(&current);
        if next != current {
            sample.legend = Some(next);
        }
    }
    for series in &mut result.series {
        let current = series_display_name(series);
        let next = rename(&current);
        if next != current {
            series.legend = Some(next);
        }
    }
}

fn apply_transformations(panel: &DashboardPanel, result: &mut QueryResult) {
    for spec in &panel.styling.transformation_specs {
        let id = spec.id.trim().to_ascii_lowercase();
        let options = &spec.options;
        match id.as_str() {
            "renamebyregex" => {
                let Some(pattern) = options.get("regex").and_then(Value::as_str) else {
                    continue;
                };
                let Ok(regex) = Regex::new(pattern) else {
                    continue;
                };
                let replacement = options
                    .get("replacement")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                rename_result_fields(result, |name| {
                    regex.replace_all(name, replacement).to_string()
                });
            }
            "renamebyprefix" => {
                let prefix = options.get("prefix").and_then(Value::as_str).unwrap_or("");
                if prefix.is_empty() {
                    continue;
                }
                let replacement = options
                    .get("replaceWith")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                rename_result_fields(result, |name| match name.strip_prefix(prefix) {
                    Some(rest) => format!("{replacement}{rest}"),
                    None => name.to_string(),
                });
            }
            "organize" => {
                let renames = options.get("renameByName").and_then(Value::as_object);
                let excludes = options.get("excludeByName").and_then(Value::as_object);
                let excluded = |name: &str| -> bool {
                    excludes
                        .is_some_and(|map| map.get(name).and_then(Value::as_bool).unwrap_or(false))
                };
                result
                    .samples
                    .retain(|sample| !excluded(&sample_display_name(sample)));
                result
                    .series
                    .retain(|series| !excluded(&series_display_name(series)));
                if let Some(renames) = renames {
                    rename_result_fields(result, |name| {
                        renames
                            .get(name)
                            .and_then(Value::as_str)
                            .unwrap_or(name)
                            .to_string()
                    });
                }
            }
            "filterfieldsbyname" => {
                let matches_rule = |name: &str, rule: &Value| -> bool {
                    let listed = rule
                        .get("names")
                        .and_then(Value::as_array)
                        .is_some_and(|names| {
                            names
                                .iter()
                                .filter_map(Value::as_str)
                                .any(|listed| listed == name)
                        });
                    if listed {
                        return true;
                    }
                    rule.get("pattern")
                        .and_then(Value::as_str)
                        .filter(|pattern| !pattern.is_empty())
                        .and_then(|pattern| Regex::new(pattern).ok())
                        .is_some_and(|regex| regex.is_match(name))
                };
                let include = options.get("include").filter(|rule| !rule.is_null());
                let exclude = options.get("exclude").filter(|rule| !rule.is_null());
                let keep = |name: &str| -> bool {
                    let included = include.is_none_or(|rule| matches_rule(name, rule));
                    let excluded = exclude.is_some_and(|rule| matches_rule(name, rule));
                    included && !excluded
                };
                result
                    .samples
                    .retain(|sample| keep(&sample_display_name(sample)));
                result
                    .series
                    .retain(|series| keep(&series_display_name(series)));
            }
            "filterbyvalue" => {
                let include = options
                    .get("type")
                    .and_then(Value::as_str)
                    .is_none_or(|kind| kind.eq_ignore_ascii_case("include"));
                let operator = options.get("match").and_then(Value::as_str).unwrap_or("=");
                let target = options.get("value").and_then(Value::as_f64);
                let test = |value: f64| -> bool {
                    let matched = match operator {
                        "=" | "==" => target.is_some_and(|target| (value - target).abs() < 1e-9),
                        "!=" => target.is_some_and(|target| (value - target).abs() >= 1e-9),
                        ">" => target.is_some_and(|target| value > target),
                        "<" => target.is_some_and(|target| value < target),
                        ">=" => target.is_some_and(|target| value >= target),
                        "<=" => target.is_some_and(|target| value <= target),
                        _ => true,
                    };
                    if include { matched } else { !matched }
                };
                result
                    .series
                    .retain(|series| series_calc_value(series, "last").is_some_and(test));
                result.samples.retain(|sample| test(sample.value));
            }
            "sortby" => {
                let Some(first) = options
                    .get("sort")
                    .and_then(Value::as_array)
                    .and_then(|sort| sort.first())
                else {
                    continue;
                };
                let desc = first.get("desc").and_then(Value::as_bool).unwrap_or(false);
                let compare = |a: f64, b: f64| -> std::cmp::Ordering {
                    if desc {
                        b.total_cmp(&a)
                    } else {
                        a.total_cmp(&b)
                    }
                };
                result.series.sort_by(|left, right| {
                    compare(
                        series_calc_value(left, "last").unwrap_or(f64::MIN),
                        series_calc_value(right, "last").unwrap_or(f64::MIN),
                    )
                });
                result
                    .samples
                    .sort_by(|left, right| compare(left.value, right.value));
            }
            "reduce" => {
                let mode = options
                    .get("mode")
                    .and_then(Value::as_str)
                    .unwrap_or("reduceFields");
                let reducer = options
                    .get("reducers")
                    .and_then(Value::as_array)
                    .and_then(|reducers| reducers.first())
                    .and_then(Value::as_str)
                    .unwrap_or("last");
                let mut reduced: Vec<PrometheusSample> = Vec::new();
                let series_list = std::mem::take(&mut result.series);
                for series in series_list {
                    let name = series_display_name(&series);
                    if mode.eq_ignore_ascii_case("seriesToRows") {
                        for point in &series.points {
                            reduced.push(PrometheusSample {
                                metric: series.metric.clone(),
                                labels: series.labels.clone(),
                                timestamp: point.timestamp,
                                value: point.value,
                                legend: Some(name.clone()),
                            });
                        }
                    } else if let Some(value) = series_calc_value(&series, reducer) {
                        reduced.push(PrometheusSample {
                            metric: series.metric.clone(),
                            labels: series.labels.clone(),
                            timestamp: series
                                .points
                                .last()
                                .map(|point| point.timestamp)
                                .unwrap_or_else(Utc::now),
                            value,
                            legend: Some(name),
                        });
                    }
                }
                result.samples.extend(reduced);
            }
            "seriestorows" => {
                let mut rows: Vec<PrometheusSample> = Vec::new();
                let series_list = std::mem::take(&mut result.series);
                for series in series_list {
                    let name = series_display_name(&series);
                    for point in &series.points {
                        rows.push(PrometheusSample {
                            metric: series.metric.clone(),
                            labels: series.labels.clone(),
                            timestamp: point.timestamp,
                            value: point.value,
                            legend: Some(format!("{name} {}", point.timestamp.format("%H:%M:%S"))),
                        });
                    }
                }
                result.samples.extend(rows);
            }
            "limit" => {
                let limit = options
                    .get("limit")
                    .and_then(Value::as_u64)
                    .unwrap_or(u64::MAX) as usize;
                result.series.truncate(limit);
                result.samples.truncate(limit);
            }
            // The normalized result is already merged across targets and keeps
            // labels alongside each series, which is what these two produce.
            "merge" | "labelstofields" => {}
            _ => {}
        }
    }
}

// ---------------------------------------------------------------------------
// Terminal rendering
// ---------------------------------------------------------------------------

fn wrap_text(text: &str, width: usize) -> Vec<String> {
    let width = width.max(8);
    let mut lines = Vec::new();
    for raw_line in text.lines() {
        let mut current = String::new();
        for word in raw_line.split_whitespace() {
            if current.is_empty() {
                current = word.to_string();
            } else if current.chars().count() + 1 + word.chars().count() <= width {
                current.push(' ');
                current.push_str(word);
            } else {
                lines.push(std::mem::take(&mut current));
                current = word.to_string();
            }
        }
        lines.push(current);
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

fn latest_series_or_sample(result: &QueryResult) -> Option<f64> {
    if let Some(sample) = result.samples.first() {
        return Some(sample.value);
    }
    result
        .series
        .iter()
        .filter_map(|series| series.points.last().map(|point| point.value))
        .next()
}

struct RenderedValue {
    field: ResolvedField,
    value: f64,
}

fn reduced_values(panel: &DashboardPanel, data: &QueryResult) -> Vec<RenderedValue> {
    let calc = panel_calc(panel);
    let mut values = Vec::new();
    for series in &data.series {
        if let Some(value) = series_calc_value(series, calc) {
            values.push(RenderedValue {
                field: resolve_series_field(panel, series),
                value,
            });
        }
    }
    for sample in &data.samples {
        values.push(RenderedValue {
            field: resolve_sample_field(panel, sample),
            value: sample.value,
        });
    }
    values
}

/// Renders the body of a panel into plain terminal lines (no borders).
pub fn render_panel_body(
    panel: &DashboardPanel,
    result: &PanelResult,
    width: usize,
    height: usize,
    unicode: bool,
) -> Vec<String> {
    let width = width.max(4);
    let mut lines: Vec<String> = Vec::new();
    let push_limited = |lines: &mut Vec<String>, line: String| {
        if lines.len() < height.max(1) {
            lines.push(truncate(&line, width));
        }
    };
    match result.state {
        PanelState::Pending => {
            push_limited(&mut lines, "Not loaded yet".to_string());
            return lines;
        }
        PanelState::Loading => {
            push_limited(&mut lines, "Loading...".to_string());
            return lines;
        }
        PanelState::Error => {
            push_limited(
                &mut lines,
                format!(
                    "Error: {}",
                    result.error.as_deref().unwrap_or("query failed")
                ),
            );
            return lines;
        }
        PanelState::Skipped => {
            if panel.kind == PanelKind::Text {
                render_text_panel(panel, &mut lines, width, height);
            } else {
                push_limited(
                    &mut lines,
                    result
                        .error
                        .clone()
                        .unwrap_or_else(|| "Panel skipped".to_string()),
                );
            }
            return lines;
        }
        PanelState::Success => {}
    }

    if panel.kind == PanelKind::Text {
        render_text_panel(panel, &mut lines, width, height);
        return lines;
    }
    let Some(data) = &result.result else {
        push_limited(&mut lines, "No data".to_string());
        return lines;
    };
    if data.is_empty() {
        push_limited(&mut lines, "No data returned".to_string());
        return lines;
    }
    match panel.kind {
        PanelKind::Stat => {
            let text_mode = panel
                .styling
                .text_mode
                .as_deref()
                .unwrap_or("value_and_name");
            for item in reduced_values(panel, data).into_iter().take(height.max(1)) {
                let value = item.field.format(item.value);
                let name = item.field.name.clone();
                let line = match text_mode {
                    "value" => value,
                    "name" => name,
                    _ if name.is_empty() => value,
                    _ => format!("{name}: {value}"),
                };
                push_limited(&mut lines, line);
            }
        }
        PanelKind::Gauge => {
            let bar_width = width.saturating_sub(18).clamp(6, 30);
            for item in reduced_values(panel, data).into_iter().take(height.max(1)) {
                let max = item
                    .field
                    .max
                    .or_else(|| threshold_max(panel))
                    .unwrap_or(100.0);
                let min = item.field.min.unwrap_or(0.0);
                let percent = if max > min {
                    ((item.value - min) / (max - min)) * 100.0
                } else {
                    item.value
                };
                let bar = format_bar(percent, bar_width, unicode);
                let value = item.field.format(item.value);
                let line = if item.field.name.is_empty() {
                    format!("{bar} {value}")
                } else {
                    format!("{} {bar} {value}", truncate(&item.field.name, 12))
                };
                push_limited(&mut lines, line);
            }
        }
        PanelKind::TimeSeries | PanelKind::StateTimeline => {
            let chart_width = width.saturating_sub(2).clamp(8, 80);
            for series in &data.series {
                let values: Vec<f64> = series.points.iter().map(|p| p.value).collect();
                if values.is_empty() {
                    continue;
                }
                let field = resolve_series_field(panel, series);
                let current = values.last().copied().unwrap_or(0.0);
                let line = if panel.kind == PanelKind::StateTimeline {
                    state_timeline(&values)
                } else {
                    format_sparkline(&values, unicode)
                };
                let chart = tail_chars(&line, chart_width);
                push_limited(
                    &mut lines,
                    format!(
                        "{} {} {}",
                        truncate(&field.name, 22),
                        chart,
                        field.format(current)
                    ),
                );
            }
            for sample in data.samples.iter().take(height.max(1)) {
                let field = resolve_sample_field(panel, sample);
                push_limited(
                    &mut lines,
                    format!(
                        "{} {}",
                        truncate(&field.name, 22),
                        field.format(sample.value)
                    ),
                );
            }
        }
        PanelKind::BarChart => {
            let values = reduced_values(panel, data);
            let configured_max = panel.styling.max;
            let max = configured_max
                .unwrap_or_else(|| values.iter().map(|item| item.value).fold(0.0f64, f64::max));
            let bar_width = width.saturating_sub(30).clamp(4, 24);
            for item in values.into_iter().take(height.max(1)) {
                let ratio = if max > 0.0 {
                    (item.value / max) * 100.0
                } else {
                    0.0
                };
                let bar = format_bar(ratio, bar_width, unicode);
                push_limited(
                    &mut lines,
                    format!(
                        "{} {bar} {}",
                        truncate(&item.field.name, 14),
                        item.field.format(item.value)
                    ),
                );
            }
        }
        PanelKind::PieChart => {
            let values = reduced_values(panel, data);
            let total: f64 = values.iter().map(|item| item.value.max(0.0)).sum::<f64>();
            let bar_width = width.saturating_sub(30).clamp(4, 20);
            for item in values.into_iter().take(height.max(1)) {
                let share = if total > 0.0 {
                    (item.value.max(0.0) / total) * 100.0
                } else {
                    0.0
                };
                let bar = format_bar(share, bar_width, unicode);
                push_limited(
                    &mut lines,
                    format!(
                        "{} {bar} {:>5.1}% {}",
                        truncate(&item.field.name, 14),
                        share,
                        item.field.format(item.value)
                    ),
                );
            }
        }
        PanelKind::Histogram => {
            let has_buckets = data
                .series
                .iter()
                .any(|series| series.labels.contains_key("le"));
            if has_buckets {
                let calc = panel_calc(panel);
                let mut buckets: Vec<(f64, String, f64, ResolvedField)> = Vec::new();
                for series in &data.series {
                    let bound_text = series.labels.get("le").cloned().unwrap_or_default();
                    let bound = if bound_text.eq_ignore_ascii_case("+inf") {
                        f64::INFINITY
                    } else {
                        bound_text.parse::<f64>().unwrap_or(f64::INFINITY)
                    };
                    if let Some(value) = series_calc_value(series, calc) {
                        let field = resolve_series_field(panel, series);
                        buckets.push((bound, bound_text, value, field));
                    }
                }
                buckets.sort_by(|left, right| left.0.total_cmp(&right.0));
                let max = panel
                    .styling
                    .max
                    .unwrap_or_else(|| buckets.iter().map(|(_, _, v, _)| *v).fold(0.0, f64::max));
                let bar_width = width.saturating_sub(30).clamp(4, 24);
                for (_, label, value, field) in buckets.into_iter().take(height.max(1)) {
                    let ratio = if max > 0.0 {
                        (value / max) * 100.0
                    } else {
                        0.0
                    };
                    let bar = format_bar(ratio, bar_width, unicode);
                    push_limited(
                        &mut lines,
                        format!("≤{} {bar} {}", truncate(&label, 10), field.format(value)),
                    );
                }
            } else {
                let values = reduced_values(panel, data);
                let max = values.iter().map(|item| item.value).fold(0.0f64, f64::max);
                let bar_width = width.saturating_sub(30).clamp(4, 24);
                for item in values.into_iter().take(height.max(1)) {
                    let ratio = if max > 0.0 {
                        (item.value / max) * 100.0
                    } else {
                        0.0
                    };
                    let bar = format_bar(ratio, bar_width, unicode);
                    push_limited(
                        &mut lines,
                        format!(
                            "{} {bar} {}",
                            truncate(&item.field.name, 14),
                            item.field.format(item.value)
                        ),
                    );
                }
            }
        }
        PanelKind::Table => {
            push_limited(&mut lines, format!("{:<28} VALUE", "SERIES"));
            for sample in data.samples.iter().take(height.saturating_sub(1).max(1)) {
                let title = format!("{}{}", sample.metric, labels_suffix(&sample.labels));
                let field = resolve_sample_field(panel, sample);
                push_limited(
                    &mut lines,
                    format!(
                        "{:<28} {}",
                        truncate(&title, 28),
                        field.format(sample.value)
                    ),
                );
            }
            for series in data.series.iter().take(height.saturating_sub(1).max(1)) {
                if let Some(point) = series.points.last() {
                    let title = format!("{}{}", series.metric, labels_suffix(&series.labels));
                    let field = resolve_series_field(panel, series);
                    push_limited(
                        &mut lines,
                        format!("{:<28} {}", truncate(&title, 28), field.format(point.value)),
                    );
                }
            }
        }
        PanelKind::Heatmap => {
            const SHADES: [char; 5] = [' ', '░', '▒', '▓', '█'];
            const ASCII: [char; 5] = [' ', '.', ':', '+', '#'];
            let shades = if unicode { SHADES } else { ASCII };
            let mut series_values: Vec<(String, Vec<f64>)> = data
                .series
                .iter()
                .map(|series| {
                    (
                        resolve_series_field(panel, series).name,
                        series.points.iter().map(|p| p.value).collect(),
                    )
                })
                .collect();
            if series_values.is_empty() {
                series_values.push((
                    "value".to_string(),
                    data.samples.iter().map(|s| s.value).collect(),
                ));
            }
            let max = panel.styling.max.unwrap_or_else(|| {
                series_values
                    .iter()
                    .flat_map(|(_, values)| values.iter())
                    .copied()
                    .fold(0.0f64, f64::max)
            });
            for (title, values) in series_values.into_iter().take(height.max(1)) {
                let cells: String = values
                    .iter()
                    .rev()
                    .take(width.saturating_sub(10))
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .map(|value| {
                        let ratio = if max > 0.0 {
                            (value / max).clamp(0.0, 1.0)
                        } else {
                            0.0
                        };
                        shades[((ratio * 4.0).round() as usize).min(4)]
                    })
                    .collect();
                push_limited(&mut lines, format!("{} {cells}", truncate(&title, 8)));
            }
        }
        PanelKind::Logs => {
            let mut entries: Vec<String> = Vec::new();
            if let Some(text) = &data.text {
                entries.extend(text.lines().map(str::to_string));
            }
            for sample in &data.samples {
                entries.push(format!(
                    "{}{}",
                    sample.metric,
                    labels_suffix(&sample.labels)
                ));
            }
            for series in &data.series {
                if let Some(point) = series.points.last() {
                    let field = resolve_series_field(panel, series);
                    entries.push(format!(
                        "{}{} {}",
                        series.metric,
                        labels_suffix(&series.labels),
                        field.format(point.value)
                    ));
                }
            }
            if entries.is_empty() {
                push_limited(&mut lines, "No log lines returned".to_string());
            }
            for entry in entries.into_iter().take(height.max(1)) {
                push_limited(&mut lines, entry);
            }
        }
        PanelKind::Text => render_text_panel(panel, &mut lines, width, height),
        PanelKind::Unsupported => {
            for sample in data.samples.iter().take(height.max(1)) {
                let field = resolve_sample_field(panel, sample);
                push_limited(
                    &mut lines,
                    format!(
                        "{} = {}",
                        truncate(&field.name, 24),
                        field.format(sample.value)
                    ),
                );
            }
            for series in data.series.iter().take(height.max(1)) {
                if let Some(point) = series.points.last() {
                    let field = resolve_series_field(panel, series);
                    push_limited(
                        &mut lines,
                        format!(
                            "{} = {}",
                            truncate(&field.name, 24),
                            field.format(point.value)
                        ),
                    );
                }
            }
            if latest_series_or_sample(data).is_none() && data.text.is_none() {
                push_limited(&mut lines, "No reproducible visualization".to_string());
            }
        }
    }
    if lines.is_empty() {
        lines.push("No data returned".to_string());
    }
    lines
}

fn clean_markdown_line(line: &str) -> String {
    let mut text = line.trim_start().to_string();
    while text.starts_with('#') {
        text.remove(0);
    }
    let text = if line.trim_start().starts_with('#') {
        text.trim_start().to_string()
    } else {
        text
    };
    text.replace("**", "").replace('`', "")
}

fn render_text_panel(panel: &DashboardPanel, lines: &mut Vec<String>, width: usize, height: usize) {
    let text = panel
        .text
        .clone()
        .or_else(|| panel.description.clone())
        .unwrap_or_else(|| "(text panel)".to_string());
    let cleaned = text
        .lines()
        .map(clean_markdown_line)
        .collect::<Vec<_>>()
        .join("\n");
    for line in wrap_text(&cleaned, width).into_iter().take(height.max(1)) {
        lines.push(truncate(&line, width));
    }
}

fn threshold_max(panel: &DashboardPanel) -> Option<f64> {
    panel
        .thresholds
        .iter()
        .filter_map(|threshold| threshold.value)
        .filter(|value| *value > 0.0)
        .fold(None, |acc: Option<f64>, value| {
            Some(acc.map_or(value, |current| current.max(value)))
        })
}

fn tail_chars(text: &str, max: usize) -> String {
    let count = text.chars().count();
    if count <= max {
        return text.to_string();
    }
    text.chars().skip(count - max).collect()
}

fn state_timeline(values: &[f64]) -> String {
    values
        .iter()
        .map(|value| if *value > 0.0 { '█' } else { '·' })
        .collect()
}

/// Compact one-line summary for dashboard lists or status lines.
pub fn panel_summary(panel: &DashboardPanel, result: Option<&PanelResult>) -> String {
    match result {
        Some(result) if result.state == PanelState::Success => result
            .result
            .as_ref()
            .map(|data| {
                let values = reduced_values(panel, data);
                values
                    .first()
                    .map(|item| item.field.format(item.value))
                    .or_else(|| {
                        latest_series_or_sample(data).map(|value| {
                            format_unit_value(value, panel.unit.as_deref(), panel.decimals)
                        })
                    })
                    .unwrap_or_else(|| "ok".to_string())
            })
            .unwrap_or_else(|| "ok".to_string()),
        Some(result) if result.state == PanelState::Error => "error".to_string(),
        Some(result) => result.state.label().to_string(),
        None => "pending".to_string(),
    }
}

/// Generates a compact sparkline for arbitrary values (used by tests/help).
pub fn sparkline(values: &[f64], unicode: bool) -> String {
    format_sparkline(values, unicode)
}

/// Generates a scaled sparkline.
pub fn sparkline_scaled(values: &[f64], max: f64, unicode: bool) -> String {
    format_sparkline_scaled(values, max, unicode)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dashboard::model::{
        CompatibilityLevel, CompatibilityReport, DashboardPanel, DashboardSource,
        DashboardTimeRange, GridPos, PanelCompatibility, PanelStyling, PanelTarget,
    };
    use crate::datasources::config::DatasourceConfig;
    use crate::integrations::prometheus::{PrometheusSample, PrometheusSeries, SeriesPoint};

    fn panel(kind: PanelKind, unit: Option<&str>) -> DashboardPanel {
        DashboardPanel {
            id: "test-panel".into(),
            title: "Test Panel".into(),
            description: Some("Panel description".into()),
            kind,
            compatibility: PanelCompatibility {
                level: CompatibilityLevel::Supported,
                grafana_type: kind.to_grafana().into(),
                notes: vec![],
            },
            grid: GridPos {
                x: 0,
                y: 0,
                w: 12,
                h: 6,
            },
            unit: unit.map(str::to_string),
            decimals: None,
            datasource: Some("prom".into()),
            datasource_ref: None,
            targets: vec![PanelTarget {
                ref_id: "A".into(),
                expr: "up".into(),
                legend: None,
                instant: false,
                unit: None,
                hidden: false,
                datasource: None,
                range: None,
                step: None,
            }],
            thresholds: vec![],
            legends: vec![],
            value_mappings: vec![],
            transformations: vec![],
            unsupported: vec![],
            repeat: None,
            text: None,
            requires_configuration: false,
            styling: PanelStyling::default(),
        }
    }

    fn vector_result(values: &[f64]) -> QueryResult {
        QueryResult {
            kind: QueryResultKind::Vector,
            samples: values
                .iter()
                .enumerate()
                .map(|(index, value)| PrometheusSample {
                    metric: "node_cpu".into(),
                    labels: BTreeMap::from([("cpu".to_string(), index.to_string())]),
                    timestamp: Utc::now(),
                    value: *value,
                    legend: None,
                })
                .collect(),
            ..QueryResult::default()
        }
    }

    fn series_result(values: &[f64]) -> QueryResult {
        let now = Utc::now();
        QueryResult {
            kind: QueryResultKind::Matrix,
            series: vec![PrometheusSeries {
                metric: "node_cpu".into(),
                labels: BTreeMap::new(),
                points: values
                    .iter()
                    .enumerate()
                    .map(|(index, value)| SeriesPoint {
                        timestamp: now + chrono::Duration::seconds(index as i64 * 15),
                        value: *value,
                    })
                    .collect(),
                legend: None,
            }],
            ..QueryResult::default()
        }
    }

    fn success(result: QueryResult) -> PanelResult {
        PanelResult {
            panel_id: "test-panel".into(),
            panel_title: "Test Panel".into(),
            state: PanelState::Success,
            result: Some(result),
            ..PanelResult::default()
        }
    }

    #[test]
    fn resolves_grafana_variables() {
        let vars = BTreeMap::from([
            ("instance".to_string(), "host1".to_string()),
            ("mode".to_string(), "idle".to_string()),
        ]);
        assert_eq!(
            resolve_expression(
                "rate(node_cpu_seconds_total{instance=\"$instance\",mode=\"${mode}\"}[$__rate_interval])",
                &vars,
                "15s"
            ),
            "rate(node_cpu_seconds_total{instance=\"host1\",mode=\"idle\"}[60s])"
        );
        assert_eq!(
            resolve_expression("up{job=[[job]]}", &vars, "15s"),
            "up{job=[[job]]}"
        );
        assert_eq!(
            resolve_expression("up{job=[[instance]]}", &vars, "15s"),
            "up{job=host1}"
        );
        assert_eq!(
            resolve_expression("up{missing=\"$nope\"}", &vars, "15s"),
            "up{missing=\"$nope\"}"
        );

        let range = TimeRange {
            start: DateTime::from_timestamp(1_000_000, 0).unwrap(),
            end: DateTime::from_timestamp(1_003_600, 0).unwrap(),
            step: "30s".into(),
        };
        assert_eq!(
            resolve_expression_range(
                "rate(up[$__range]) + $__range_s + $__range_ms + $__from + $__to + $__interval + $__interval_ms",
                &vars,
                &range,
                Some("1m"),
            ),
            "rate(up[1h]) + 3600 + 3600000 + 1000000000 + 1003600000 + 1m + 60000"
        );
    }

    #[test]
    fn resolves_variable_format_modifiers() {
        let vars = BTreeMap::from([("env".to_string(), "(prod|staging)".to_string())]);
        assert_eq!(
            resolve_expression("up{env=~\"${env:pipe}\"}", &vars, "15s"),
            "up{env=~\"prod|staging\"}"
        );
        assert_eq!(
            resolve_expression("up{env=~\"${env:csv}\"}", &vars, "15s"),
            "up{env=~\"prod,staging\"}"
        );
        assert_eq!(
            resolve_expression("up{env=~\"${env:regex}\"}", &vars, "15s"),
            "up{env=~\"(prod|staging)\"}"
        );
    }

    #[test]
    fn formats_units() {
        assert_eq!(format_unit_value(0.5, Some("percentunit"), None), "50%");
        assert_eq!(format_unit_value(42.0, Some("percent"), None), "42%");
        assert_eq!(format_unit_value(2048.0, Some("bytes"), None), "2.00 KiB");
        assert_eq!(format_unit_value(1500.0, Some("decbytes"), None), "1.5 kB");
        assert_eq!(format_unit_value(12.5, Some("ms"), None), "12.5ms");
        assert_eq!(format_unit_value(3.0, Some("celsius"), None), "3°C");
        assert_eq!(format_unit_value(3.0, Some("celsius"), None), "3°C");
        assert_eq!(format_unit_value(3661.0, Some("dtdurations"), None), "1.0h");
        assert_eq!(
            format_unit_value(12.0, Some("suffix:req/s"), None),
            "12req/s"
        );
        assert_eq!(format_unit_value(f64::NAN, None, None), "n/a");
        assert_eq!(format_unit_value(1.234, Some("short"), Some(2)), "1.23");
    }

    #[test]
    fn applies_mappings_overrides_and_reductions() {
        let mappings = vec![
            ValueMappingSpec {
                mapping_type: "value".into(),
                options: serde_json::json!({"1": {"text": "up"}, "0": {"text": "down"}}),
                description: String::new(),
            },
            ValueMappingSpec {
                mapping_type: "range".into(),
                options: serde_json::json!({"from": 10, "to": null, "result": {"text": "high"}}),
                description: String::new(),
            },
            ValueMappingSpec {
                mapping_type: "regex".into(),
                options: serde_json::json!({"pattern": "^\\((\\d+)\\)$", "result": {"text": "group $1"}}),
                description: String::new(),
            },
        ];
        assert_eq!(apply_value_mappings(&mappings, 1.0, "1"), Some("up".into()));
        assert_eq!(
            apply_value_mappings(&mappings, 0.0, "0"),
            Some("down".into())
        );
        assert_eq!(
            apply_value_mappings(&mappings, 42.0, "42"),
            Some("high".into())
        );
        assert_eq!(
            apply_value_mappings(&mappings, 7.0, "(7)"),
            Some("group 7".into())
        );
        assert_eq!(apply_value_mappings(&mappings, 5.0, "5"), None);

        assert_eq!(reduce_values(&[1.0, 2.0, 3.0, 4.0], "last"), Some(4.0));
        assert_eq!(reduce_values(&[1.0, 2.0, 3.0, 4.0], "mean"), Some(2.5));
        assert_eq!(reduce_values(&[1.0, 2.0, 3.0, 4.0], "min"), Some(1.0));
        assert_eq!(reduce_values(&[1.0, 2.0, 3.0, 4.0], "max"), Some(4.0));
        assert_eq!(reduce_values(&[1.0, 2.0, 3.0, 4.0], "sum"), Some(10.0));
        assert_eq!(reduce_values(&[1.0, 2.0, 3.0, 4.0], "count"), Some(4.0));
        assert_eq!(reduce_values(&[1.0, 2.0, 3.0, 4.0], "range"), Some(3.0));
        assert_eq!(reduce_values(&[1.0, 2.0, 3.0, 4.0], "median"), Some(2.5));
        assert_eq!(reduce_values(&[1.0, 2.0, 3.0, 4.0], "first"), Some(1.0));

        let mut p = panel(PanelKind::Stat, Some("percent"));
        p.styling.reduce_calc = Some("mean".into());
        p.styling.display_name = Some("Usage".into());
        p.styling.field_overrides = vec![crate::dashboard::model::FieldOverride {
            matcher_id: "byName".into(),
            matcher_options: vec![serde_json::json!("Usage")],
            unit: Some("percentunit".into()),
            decimals: Some(1),
            ..Default::default()
        }];
        let field = resolve_field(&p, &BTreeMap::new(), "node_cpu", Some("Usage"));
        assert_eq!(field.name, "Usage");
        assert_eq!(field.unit.as_deref(), Some("percentunit"));
        assert_eq!(field.decimals, Some(1));
        assert_eq!(field.format(0.5), "50.0%");
        let lines = render_panel_body(&p, &success(series_result(&[2.0, 4.0])), 60, 4, true);
        assert!(lines[0].contains("Usage: 300.0%"));
    }

    #[test]
    fn thresholds_support_absolute_and_percentage_modes() {
        let thresholds = vec![
            Threshold {
                color: Some("green".into()),
                value: None,
            },
            Threshold {
                color: Some("red".into()),
                value: Some(80.0),
            },
        ];
        assert_eq!(
            threshold_color(&thresholds, 50.0, None, None, Some("absolute")),
            Some("green".into())
        );
        assert_eq!(
            threshold_color(&thresholds, 90.0, None, None, Some("absolute")),
            Some("red".into())
        );
        assert_eq!(
            threshold_color(&thresholds, 50.0, None, Some(100.0), Some("percentage")),
            Some("green".into())
        );
        assert_eq!(
            threshold_color(&thresholds, 90.0, None, Some(100.0), Some("percentage")),
            Some("red".into())
        );
    }

    #[test]
    fn applies_transformations() {
        let mut p = panel(PanelKind::Table, None);
        p.styling.transformation_specs = vec![
            crate::dashboard::model::TransformationSpec {
                id: "renameByRegex".into(),
                options: serde_json::json!({"regex": "node_(.*)", "replacement": "host-$1"}),
            },
            crate::dashboard::model::TransformationSpec {
                id: "organize".into(),
                options: serde_json::json!({"excludeByName": {"hidden": true}, "renameByName": {"host-cpu": "CPU"}}),
            },
            crate::dashboard::model::TransformationSpec {
                id: "filterByValue".into(),
                options: serde_json::json!({"type": "include", "match": ">", "value": 1.0}),
            },
            crate::dashboard::model::TransformationSpec {
                id: "sortBy".into(),
                options: serde_json::json!({"sort": [{"field": "Value", "desc": true}]}),
            },
        ];
        let mut data = QueryResult {
            kind: QueryResultKind::Vector,
            samples: vec![
                PrometheusSample {
                    metric: "node_cpu".into(),
                    labels: BTreeMap::new(),
                    timestamp: Utc::now(),
                    value: 5.0,
                    legend: None,
                },
                PrometheusSample {
                    metric: "hidden".into(),
                    labels: BTreeMap::new(),
                    timestamp: Utc::now(),
                    value: 2.0,
                    legend: None,
                },
                PrometheusSample {
                    metric: "node_mem".into(),
                    labels: BTreeMap::new(),
                    timestamp: Utc::now(),
                    value: 1.0,
                    legend: None,
                },
                PrometheusSample {
                    metric: "node_disk".into(),
                    labels: BTreeMap::new(),
                    timestamp: Utc::now(),
                    value: 3.0,
                    legend: None,
                },
            ],
            ..QueryResult::default()
        };
        apply_transformations(&p, &mut data);
        let names: Vec<String> = data.samples.iter().map(sample_display_name).collect();
        assert_eq!(names, vec!["CPU", "host-disk"]);
        assert_eq!(data.samples[0].value, 5.0);
        assert_eq!(data.samples[1].value, 3.0);
    }

    #[test]
    fn renders_stat_gauge_table_and_text_panels() {
        let stat = panel(PanelKind::Stat, Some("percent"));
        let lines = render_panel_body(&stat, &success(vector_result(&[42.0])), 60, 6, true);
        assert!(lines[0].contains("cpu=0"));
        assert!(lines[0].contains("42%"));

        let gauge = panel(PanelKind::Gauge, Some("percent"));
        let lines = render_panel_body(&gauge, &success(vector_result(&[50.0])), 60, 6, false);
        assert!(lines[0].contains('#'));
        assert!(lines[0].contains("50%"));

        let table = panel(PanelKind::Table, None);
        let lines = render_panel_body(&table, &success(vector_result(&[1.0, 2.0])), 60, 6, true);
        assert!(lines[0].contains("SERIES"));
        assert_eq!(lines.len(), 3);

        let mut text_panel = panel(PanelKind::Text, None);
        text_panel.text = Some("Hello dashboard text".into());
        let result = PanelResult {
            state: PanelState::Skipped,
            ..PanelResult::default()
        };
        let lines = render_panel_body(&text_panel, &result, 40, 6, true);
        assert_eq!(lines[0], "Hello dashboard text");
    }

    #[test]
    fn renders_piechart_and_histogram() {
        let pie = panel(PanelKind::PieChart, Some("percent"));
        let lines = render_panel_body(&pie, &success(vector_result(&[75.0, 25.0])), 60, 6, true);
        assert!(lines[0].contains("75.0%"));
        assert!(lines[1].contains("25.0%"));

        let histogram = panel(PanelKind::Histogram, None);
        let data = QueryResult {
            kind: QueryResultKind::Vector,
            samples: vec![
                PrometheusSample {
                    metric: "http_request_duration_seconds_bucket".into(),
                    labels: BTreeMap::from([("le".to_string(), "0.1".to_string())]),
                    timestamp: Utc::now(),
                    value: 10.0,
                    legend: None,
                },
                PrometheusSample {
                    metric: "http_request_duration_seconds_bucket".into(),
                    labels: BTreeMap::from([("le".to_string(), "+Inf".to_string())]),
                    timestamp: Utc::now(),
                    value: 20.0,
                    legend: None,
                },
            ],
            ..QueryResult::default()
        };
        let lines = render_panel_body(&histogram, &success(data), 60, 6, true);
        assert!(lines.len() >= 2);
    }

    #[test]
    fn renders_timeseries_barchart_heatmap_logs_and_states() {
        let ts = panel(PanelKind::TimeSeries, Some("percent"));
        let lines = render_panel_body(&ts, &success(series_result(&[1.0, 2.0, 3.0])), 60, 6, true);
        assert!(lines[0].contains('█'));
        assert!(lines[0].contains("3%"));

        let bar = panel(PanelKind::BarChart, None);
        let lines = render_panel_body(&bar, &success(vector_result(&[10.0, 5.0])), 60, 6, true);
        assert_eq!(lines.len(), 2);
        assert!(lines[0].contains('█'));

        let heatmap = panel(PanelKind::Heatmap, None);
        let lines = render_panel_body(
            &heatmap,
            &success(series_result(&[0.0, 5.0, 10.0])),
            60,
            6,
            true,
        );
        assert!(lines[0].contains('█'));

        let logs = panel(PanelKind::Logs, None);
        let lines = render_panel_body(&logs, &success(vector_result(&[1.0])), 60, 6, true);
        assert!(lines[0].contains("node_cpu"));

        let state = panel(PanelKind::StateTimeline, None);
        let lines = render_panel_body(
            &state,
            &success(series_result(&[0.0, 1.0, 2.0])),
            60,
            6,
            true,
        );
        assert!(lines[0].contains('█'));
        assert!(lines[0].contains('·'));
    }

    #[test]
    fn renders_states_and_errors() {
        let gauge = panel(PanelKind::Gauge, None);
        let pending = PanelResult::pending(&gauge);
        assert_eq!(
            render_panel_body(&gauge, &pending, 40, 4, true),
            vec!["Not loaded yet"]
        );
        let loading = PanelResult {
            state: PanelState::Loading,
            ..PanelResult::default()
        };
        assert_eq!(
            render_panel_body(&gauge, &loading, 40, 4, true),
            vec!["Loading..."]
        );
        let error = PanelResult::error(&gauge, "connection refused");
        assert!(render_panel_body(&gauge, &error, 40, 4, true)[0].contains("connection refused"));
        let empty = success(QueryResult::default());
        assert_eq!(
            render_panel_body(&gauge, &empty, 40, 4, true),
            vec!["No data returned"]
        );
    }

    #[test]
    fn panel_without_datasource_reports_configuration_error() {
        let registry = DatasourceRegistry::default();
        let mut p = panel(PanelKind::Stat, None);
        p.datasource = None;
        let mut dashboard = Dashboard {
            name: "d".into(),
            title: "D".into(),
            description: String::new(),
            uid: None,
            source: DashboardSource::Native,
            imported_at: Utc::now(),
            time_range: DashboardTimeRange::default(),
            refresh: None,
            variables: vec![],
            panels: vec![p.clone()],
            datasource_mappings: BTreeMap::new(),
            original: None,
        };
        let range = TimeRange {
            start: Utc::now() - chrono::Duration::hours(1),
            end: Utc::now(),
            step: "30s".into(),
        };
        let result = execute_panel(&registry, &dashboard, &p, &range, &BTreeMap::new(), None);
        assert_eq!(result.state, PanelState::Error);
        assert!(result.error.unwrap().contains("requires datasource"));

        // Unknown datasource is reported clearly as well.
        p.datasource = Some("missing".into());
        dashboard.panels = vec![p.clone()];
        let result = execute_panel(&registry, &dashboard, &p, &range, &BTreeMap::new(), None);
        assert!(result.error.unwrap().contains("not configured"));

        // Invalid PromQL is rejected before any network call.
        p.datasource = Some("prom".into());
        p.targets[0].expr = "sum(up".into();
        let registry = DatasourceRegistry::from_config(&[DatasourceConfig {
            name: "prom".into(),
            url: "http://127.0.0.1:1".into(),
            ..DatasourceConfig::default()
        }]);
        let result = execute_panel(&registry, &dashboard, &p, &range, &BTreeMap::new(), None);
        assert!(result.error.unwrap().contains("invalid query"));
    }

    #[test]
    fn report_helpers_do_not_panic() {
        let p = panel(PanelKind::Stat, None);
        assert_eq!(panel_summary(&p, None), "pending");
        let result = success(vector_result(&[7.0]));
        assert_eq!(panel_summary(&p, Some(&result)), "7");
        let report = CompatibilityReport::default();
        assert!(!report.has_issues());
        assert_eq!(sparkline(&[1.0, 2.0], true).chars().count(), 2);
        assert_eq!(sparkline_scaled(&[1.0], 2.0, true).chars().count(), 1);
    }

    #[test]
    fn thresholds_and_helpers() {
        let mut p = panel(PanelKind::Gauge, Some("percent"));
        p.thresholds = vec![
            Threshold {
                color: None,
                value: Some(50.0),
            },
            Threshold {
                color: None,
                value: Some(100.0),
            },
        ];
        assert_eq!(threshold_max(&p), Some(100.0));
        assert_eq!(tail_chars("abcdef", 3), "def");
        assert_eq!(wrap_text("one two three four", 8).len(), 3);
        let limits = crate::dashboard::model::GridPos {
            x: 99,
            y: 1,
            w: 0,
            h: 0,
        }
        .sanitized();
        assert_eq!(limits.x, 23);
        assert_eq!(limits.w, 1);
    }
}
