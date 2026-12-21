//! Panel execution and terminal rendering shared by the CLI and the TUI.
//! Prometheus execution is delegated to `integrations::prometheus`; this
//! module only turns normalized results into terminal-friendly text.

use std::collections::BTreeMap;
use std::time::Instant;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::dashboard::model::{Dashboard, DashboardPanel, PanelKind, validate_promql_basic};
use crate::datasources::registry::DatasourceRegistry;
use crate::format::{
    format_bar, format_bytes, format_sparkline, format_sparkline_scaled, format_value, truncate,
};
use crate::integrations::prometheus::{QueryResult, QueryResultKind, TimeRange};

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

/// Replaces Grafana variables in a PromQL expression. Unknown variables are
/// left untouched so Prometheus reports them as errors.
pub fn resolve_expression(expr: &str, variables: &BTreeMap<String, String>, step: &str) -> String {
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
                    let replacement = substitute_variable(name, format, variables, step);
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
                    let replacement = substitute_variable(&name, None, variables, step);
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
            let replacement = substitute_variable(name.trim(), None, variables, step);
            out.push_str(&replacement);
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
) -> String {
    match name {
        "__rate_interval" | "__interval" => step.to_string(),
        "__range" => step.to_string(),
        "__from" | "__to" => step.to_string(),
        _ => match variables.get(name) {
            Some(value) => value.clone(),
            None => match format {
                Some(format) => format!("${{{name}:{format}}}"),
                None => format!("${name}"),
            },
        },
    }
}

/// Executes one panel target set against the resolved datasource.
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
    let datasource_name = datasource_override
        .map(str::to_string)
        .or_else(|| panel.datasource.clone());
    let Some(datasource_name) = datasource_name else {
        result.state = PanelState::Error;
        result.error = Some("panel requires datasource configuration".to_string());
        result.executed_at = Some(Utc::now());
        return result;
    };
    let Some(datasource) = registry.get(&datasource_name) else {
        result.state = PanelState::Error;
        result.datasource = Some(datasource_name.clone());
        result.error = Some(format!("datasource `{datasource_name}` is not configured"));
        result.executed_at = Some(Utc::now());
        return result;
    };
    let api = match datasource.api() {
        Ok(api) => api,
        Err(err) => {
            result.state = PanelState::Error;
            result.error = Some(err.to_string());
            result.executed_at = Some(Utc::now());
            return result;
        }
    };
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
    let started = Instant::now();
    let mut combined = QueryResult::default();
    let mut warnings: Vec<String> = Vec::new();
    for target in targets {
        let expr = resolve_expression(&target.expr, variables, &range.step);
        if let Err(reason) = validate_promql_basic(&expr) {
            result.state = PanelState::Error;
            result.error = Some(format!("invalid query ({}): {reason}", target.ref_id));
            result.executed_at = Some(Utc::now());
            result.duration_ms = started.elapsed().as_millis();
            return result;
        }
        let use_range = panel.kind.prefers_range() && !target.instant;
        let outcome = if use_range {
            api.query_range(&expr, range.start, range.end, &range.step, None)
        } else {
            api.query(&expr, Some(range.end), None)
        };
        match outcome {
            Ok(partial) => {
                warnings.extend(partial.warnings.iter().cloned());
                merge_result(&mut combined, partial, &expr);
            }
            Err(err) => {
                result.state = PanelState::Error;
                result.error = Some(format!("{}: {err}", target.ref_id));
                result.duration_ms = started.elapsed().as_millis();
                result.executed_at = Some(Utc::now());
                return result;
            }
        }
    }
    result.state = PanelState::Success;
    result.result = Some(combined);
    result.warnings = warnings;
    result.duration_ms = started.elapsed().as_millis();
    result.executed_at = Some(Utc::now());
    result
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
                    crate::integrations::prometheus::PrometheusSample {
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
                    crate::integrations::prometheus::PrometheusSeries {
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
    let variables = dashboard.variable_values(variable_overrides);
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
        "bytes" | "decbytes" => format_bytes(value.max(0.0).round() as u64),
        "s" => format!("{}s", fixed(value)),
        "ms" => format!("{}ms", fixed(value)),
        "short" | "none" | "" => fixed(value),
        other => format!("{} {other}", fixed(value)),
    }
}

fn labels_suffix(labels: &BTreeMap<String, String>) -> String {
    if labels.is_empty() {
        return String::new();
    }
    let joined = labels
        .iter()
        .take(3)
        .map(|(k, v)| format!("{k}={v}"))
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
            .map(|(k, v)| format!("{k}={v}"))
            .collect();
        return parts.join(" ");
    }
    if !metric.is_empty() {
        return truncate(metric, 40);
    }
    "value".to_string()
}

fn latest_sample(result: &QueryResult) -> Option<f64> {
    if let Some(sample) = result.samples.first() {
        return Some(sample.value);
    }
    result
        .series
        .iter()
        .filter_map(|series| series.points.last().map(|point| point.value))
        .next()
}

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
    let unit = panel.unit.as_deref();
    match panel.kind {
        PanelKind::Stat => {
            for sample in data.samples.iter().take(height.max(1)) {
                let title = label_title(&sample.labels, &sample.metric);
                let value = format_unit_value(sample.value, unit, panel.decimals);
                let line = if sample.labels.is_empty() {
                    value
                } else {
                    format!("{title}: {value}")
                };
                push_limited(&mut lines, line);
            }
            for series in data.series.iter().take(height.max(1)) {
                if let Some(point) = series.points.last() {
                    let title = label_title(&series.labels, &series.metric);
                    let value = format_unit_value(point.value, unit, panel.decimals);
                    let line = if series.labels.is_empty() {
                        value
                    } else {
                        format!("{title}: {value}")
                    };
                    push_limited(&mut lines, line);
                }
            }
        }
        PanelKind::Gauge => {
            let bar_width = width.saturating_sub(18).clamp(6, 30);
            for sample in data.samples.iter().take(height.max(1)) {
                let title = label_title(&sample.labels, &sample.metric);
                let max = threshold_max(panel).unwrap_or(100.0);
                let percent = if max > 0.0 {
                    (sample.value / max) * 100.0
                } else {
                    sample.value
                };
                let bar = format_bar(percent, bar_width, unicode);
                let value = format_unit_value(sample.value, unit, panel.decimals);
                let line = if sample.labels.is_empty() {
                    format!("{bar} {value}")
                } else {
                    format!("{} {bar} {value}", truncate(&title, 12))
                };
                push_limited(&mut lines, line);
            }
            for series in data.series.iter().take(height.max(1)) {
                if let Some(point) = series.points.last() {
                    let title = label_title(&series.labels, &series.metric);
                    let max = threshold_max(panel).unwrap_or(100.0);
                    let percent = if max > 0.0 {
                        (point.value / max) * 100.0
                    } else {
                        point.value
                    };
                    let bar = format_bar(percent, bar_width, unicode);
                    let value = format_unit_value(point.value, unit, panel.decimals);
                    let line = if series.labels.is_empty() {
                        format!("{bar} {value}")
                    } else {
                        format!("{} {bar} {value}", truncate(&title, 12))
                    };
                    push_limited(&mut lines, line);
                }
            }
        }
        PanelKind::TimeSeries | PanelKind::StateTimeline => {
            let chart_width = width.saturating_sub(2).clamp(8, 80);
            for series in &data.series {
                let values: Vec<f64> = series.points.iter().map(|p| p.value).collect();
                if values.is_empty() {
                    continue;
                }
                let title = label_title(&series.labels, &series.metric);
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
                        truncate(&title, 22),
                        chart,
                        format_unit_value(current, unit, panel.decimals)
                    ),
                );
            }
            // Range queries can produce instant-like samples for some backends.
            for sample in data.samples.iter().take(height.max(1)) {
                let title = label_title(&sample.labels, &sample.metric);
                push_limited(
                    &mut lines,
                    format!(
                        "{} {}",
                        truncate(&title, 22),
                        format_unit_value(sample.value, unit, panel.decimals)
                    ),
                );
            }
        }
        PanelKind::BarChart => {
            let mut values: Vec<(String, f64)> = Vec::new();
            for sample in &data.samples {
                values.push((label_title(&sample.labels, &sample.metric), sample.value));
            }
            for series in &data.series {
                if let Some(point) = series.points.last() {
                    values.push((label_title(&series.labels, &series.metric), point.value));
                }
            }
            let max = values.iter().map(|(_, v)| *v).fold(0.0f64, f64::max);
            let bar_width = width.saturating_sub(30).clamp(4, 24);
            for (title, value) in values.into_iter().take(height.max(1)) {
                let ratio = if max > 0.0 {
                    (value / max) * 100.0
                } else {
                    0.0
                };
                let bar = format_bar(ratio, bar_width, unicode);
                push_limited(
                    &mut lines,
                    format!(
                        "{} {bar} {}",
                        truncate(&title, 14),
                        format_unit_value(value, unit, panel.decimals)
                    ),
                );
            }
        }
        PanelKind::Table => {
            push_limited(&mut lines, format!("{:<28} VALUE", "SERIES"));
            for sample in data.samples.iter().take(height.saturating_sub(1).max(1)) {
                let title = format!("{}{}", sample.metric, labels_suffix(&sample.labels));
                push_limited(
                    &mut lines,
                    format!(
                        "{:<28} {}",
                        truncate(&title, 28),
                        format_unit_value(sample.value, unit, panel.decimals)
                    ),
                );
            }
            for series in data.series.iter().take(height.saturating_sub(1).max(1)) {
                if let Some(point) = series.points.last() {
                    let title = format!("{}{}", series.metric, labels_suffix(&series.labels));
                    push_limited(
                        &mut lines,
                        format!(
                            "{:<28} {}",
                            truncate(&title, 28),
                            format_unit_value(point.value, unit, panel.decimals)
                        ),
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
                .map(|s| {
                    (
                        label_title(&s.labels, &s.metric),
                        s.points.iter().map(|p| p.value).collect(),
                    )
                })
                .collect();
            if series_values.is_empty() {
                series_values.push((
                    "value".to_string(),
                    data.samples.iter().map(|s| s.value).collect(),
                ));
            }
            let max = series_values
                .iter()
                .flat_map(|(_, values)| values.iter())
                .copied()
                .fold(0.0f64, f64::max);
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
                    entries.push(format!(
                        "{}{} {}",
                        series.metric,
                        labels_suffix(&series.labels),
                        format_value(point.value)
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
                let title = label_title(&sample.labels, &sample.metric);
                push_limited(
                    &mut lines,
                    format!(
                        "{} = {}",
                        truncate(&title, 24),
                        format_unit_value(sample.value, unit, panel.decimals)
                    ),
                );
            }
            for series in data.series.iter().take(height.max(1)) {
                if let Some(point) = series.points.last() {
                    let title = label_title(&series.labels, &series.metric);
                    push_limited(
                        &mut lines,
                        format!(
                            "{} = {}",
                            truncate(&title, 24),
                            format_unit_value(point.value, unit, panel.decimals)
                        ),
                    );
                }
            }
            if latest_sample(data).is_none() && data.text.is_none() {
                push_limited(&mut lines, "No reproducible visualization".to_string());
            }
        }
    }
    if lines.is_empty() {
        lines.push("No data returned".to_string());
    }
    lines
}

fn render_text_panel(panel: &DashboardPanel, lines: &mut Vec<String>, width: usize, height: usize) {
    let text = panel
        .text
        .clone()
        .or_else(|| panel.description.clone())
        .unwrap_or_else(|| "(text panel)".to_string());
    for line in wrap_text(&text, width).into_iter().take(height.max(1)) {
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
            .and_then(latest_sample)
            .map(|value| format_unit_value(value, panel.unit.as_deref(), panel.decimals))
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
        DashboardTimeRange, GridPos, PanelCompatibility, PanelTarget, Threshold,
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
            }],
            thresholds: vec![],
            legends: vec![],
            value_mappings: vec![],
            transformations: vec![],
            unsupported: vec![],
            repeat: None,
            text: None,
            requires_configuration: false,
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
            "rate(node_cpu_seconds_total{instance=\"host1\",mode=\"idle\"}[15s])"
        );
        assert_eq!(
            resolve_expression("up{job=[[job]]}", &vars, "15s"),
            "up{job=$job}"
        );
        assert_eq!(
            resolve_expression("up{missing=\"$nope\"}", &vars, "15s"),
            "up{missing=\"$nope\"}"
        );
    }

    #[test]
    fn formats_units() {
        assert_eq!(format_unit_value(0.5, Some("percentunit"), None), "50%");
        assert_eq!(format_unit_value(42.0, Some("percent"), None), "42%");
        assert_eq!(format_unit_value(2048.0, Some("bytes"), None), "2.00 KiB");
        assert_eq!(format_unit_value(12.5, Some("ms"), None), "12.5ms");
        assert_eq!(format_unit_value(3.0, Some("celsius"), None), "3 celsius");
        assert_eq!(format_unit_value(f64::NAN, None, None), "n/a");
        assert_eq!(format_unit_value(1.234, Some("short"), Some(2)), "1.23");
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
