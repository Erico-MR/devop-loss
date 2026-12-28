//! Normalized dashboard model shared by the CLI, the TUI and exporters.
//! Grafana-specific structures stay in `integrations::grafana`; only the raw
//! original document and plain datasource labels are preserved here.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::core::AppError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct GridPos {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

impl GridPos {
    pub fn sanitized(&self) -> Self {
        Self {
            x: self.x.min(23),
            y: self.y.min(10_000),
            w: self.w.clamp(1, 24),
            h: self.h.clamp(1, 100),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PanelKind {
    Stat,
    Gauge,
    TimeSeries,
    BarChart,
    PieChart,
    Histogram,
    Table,
    Heatmap,
    Logs,
    Text,
    StateTimeline,
    #[default]
    Unsupported,
}

impl PanelKind {
    /// Maps a Grafana visualization type to a native representation.
    pub fn from_grafana(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "stat" => Some(PanelKind::Stat),
            "gauge" | "bargauge" | "radialbar" => Some(PanelKind::Gauge),
            "timeseries" | "graph" | "trend" | "candlestick" => Some(PanelKind::TimeSeries),
            "barchart" | "xychart" => Some(PanelKind::BarChart),
            "piechart" => Some(PanelKind::PieChart),
            "histogram" => Some(PanelKind::Histogram),
            "table" => Some(PanelKind::Table),
            "heatmap" => Some(PanelKind::Heatmap),
            "logs" => Some(PanelKind::Logs),
            "text" | "row" => Some(PanelKind::Text),
            "state-timeline" | "status-history" | "state-timeline-v2" => {
                Some(PanelKind::StateTimeline)
            }
            _ => None,
        }
    }

    pub fn to_grafana(self) -> &'static str {
        match self {
            PanelKind::Stat => "stat",
            PanelKind::Gauge => "gauge",
            PanelKind::TimeSeries => "timeseries",
            PanelKind::BarChart => "barchart",
            PanelKind::PieChart => "piechart",
            PanelKind::Histogram => "histogram",
            PanelKind::Table => "table",
            PanelKind::Heatmap => "heatmap",
            PanelKind::Logs => "logs",
            PanelKind::Text => "text",
            PanelKind::StateTimeline => "state-timeline",
            PanelKind::Unsupported => "unsupported",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            PanelKind::Stat => "stat",
            PanelKind::Gauge => "gauge",
            PanelKind::TimeSeries => "time_series",
            PanelKind::BarChart => "bar_chart",
            PanelKind::PieChart => "pie_chart",
            PanelKind::Histogram => "histogram",
            PanelKind::Table => "table",
            PanelKind::Heatmap => "heatmap",
            PanelKind::Logs => "logs",
            PanelKind::Text => "text",
            PanelKind::StateTimeline => "state_timeline",
            PanelKind::Unsupported => "unsupported",
        }
    }

    pub fn needs_query(self) -> bool {
        !matches!(self, PanelKind::Text | PanelKind::Unsupported)
    }

    pub fn prefers_range(self) -> bool {
        matches!(
            self,
            PanelKind::TimeSeries
                | PanelKind::BarChart
                | PanelKind::Heatmap
                | PanelKind::Histogram
                | PanelKind::StateTimeline
                | PanelKind::Logs
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CompatibilityLevel {
    Supported,
    Partial,
    #[default]
    Unsupported,
}

impl CompatibilityLevel {
    pub fn label(self) -> &'static str {
        match self {
            CompatibilityLevel::Supported => "supported",
            CompatibilityLevel::Partial => "partial",
            CompatibilityLevel::Unsupported => "unsupported",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PanelCompatibility {
    pub level: CompatibilityLevel,
    pub grafana_type: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Threshold {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<f64>,
}

/// Structured value mapping (Grafana `fieldConfig.defaults.mappings`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ValueMappingSpec {
    #[serde(rename = "type")]
    pub mapping_type: String,
    pub options: Value,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub description: String,
}

/// Structured field override (Grafana `fieldConfig.overrides`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct FieldOverride {
    pub matcher_id: String,
    pub matcher_options: Vec<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decimals: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub thresholds: Vec<Threshold>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub threshold_mode: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub mappings: Vec<ValueMappingSpec>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color_mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fixed_color: Option<String>,
}

/// Structured transformation (Grafana `transformations`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct TransformationSpec {
    pub id: String,
    pub options: Value,
}

/// Visual parameters extracted from Grafana `fieldConfig` and `options`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct PanelStyling {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color_mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fixed_color: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub threshold_mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reduce_calc: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub legend_mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub orientation: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub value_mapping_specs: Vec<ValueMappingSpec>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub field_overrides: Vec<FieldOverride>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub transformation_specs: Vec<TransformationSpec>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PanelTarget {
    pub ref_id: String,
    pub expr: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub legend: Option<String>,
    pub instant: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    pub hidden: bool,
    /// Resolved devop-loss datasource for this target (mixed targets allowed).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub datasource: Option<String>,
    /// Explicit range flag from Grafana (`range: true/false`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub range: Option<bool>,
    /// Query step/interval override (`interval: "1m"`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DashboardPanel {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub kind: PanelKind,
    pub compatibility: PanelCompatibility,
    pub grid: GridPos,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decimals: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub datasource: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub datasource_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub targets: Vec<PanelTarget>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub thresholds: Vec<Threshold>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub legends: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub value_mappings: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub transformations: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unsupported: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repeat: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default)]
    pub requires_configuration: bool,
    #[serde(flatten)]
    pub styling: PanelStyling,
}

impl DashboardPanel {
    pub fn visible_targets(&self) -> Vec<&PanelTarget> {
        self.targets
            .iter()
            .filter(|target| !target.hidden && !target.expr.trim().is_empty())
            .collect()
    }

    pub fn primary_expr(&self) -> Option<&str> {
        self.visible_targets()
            .first()
            .map(|target| target.expr.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DashboardVariable {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub query: String,
    #[serde(default)]
    pub current: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<String>,
    #[serde(default)]
    pub multi: bool,
    #[serde(default)]
    pub include_all: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub datasource: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub datasource_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub depends_on: Vec<String>,
}

impl DashboardVariable {
    /// Current value used for variable substitution (`All` becomes `.*`).
    pub fn value(&self) -> String {
        if self.current.is_empty() {
            if self.include_all {
                return ".*".to_string();
            }
            return self
                .options
                .first()
                .cloned()
                .unwrap_or_else(|| ".*".to_string());
        }
        let values: Vec<String> = self
            .current
            .iter()
            .map(|value| {
                if value == "$__all" || value.eq_ignore_ascii_case("all") {
                    ".*".to_string()
                } else {
                    value.clone()
                }
            })
            .collect();
        if values.len() == 1 {
            values[0].clone()
        } else {
            format!("({})", values.join("|"))
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DashboardTimeRange {
    pub from: String,
    pub to: String,
}

impl Default for DashboardTimeRange {
    fn default() -> Self {
        Self {
            from: "now-1h".to_string(),
            to: "now".to_string(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DashboardSource {
    #[default]
    Native,
    Grafana,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PanelRef {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// Compatibility summary computed from a normalized dashboard.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompatibilityReport {
    pub total_panels: usize,
    pub imported: Vec<PanelRef>,
    pub partial: Vec<PanelRef>,
    pub unsupported: Vec<PanelRef>,
    pub unsupported_visualizations: Vec<String>,
    pub unsupported_transformations: Vec<String>,
    pub missing_datasources: Vec<String>,
    pub invalid_queries: Vec<PanelRef>,
    pub unresolved_references: Vec<String>,
}

impl CompatibilityReport {
    pub fn from_dashboard(dashboard: &Dashboard) -> Self {
        let mut report = Self {
            total_panels: dashboard.panels.len(),
            ..Self::default()
        };
        let mut transforms = BTreeSet::new();
        let mut missing = BTreeSet::new();
        for panel in &dashboard.panels {
            let reference = PanelRef {
                id: panel.id.clone(),
                title: panel.title.clone(),
                detail: None,
            };
            match panel.compatibility.level {
                CompatibilityLevel::Supported => report.imported.push(reference.clone()),
                CompatibilityLevel::Partial => report.partial.push(PanelRef {
                    detail: (!panel.compatibility.notes.is_empty())
                        .then(|| panel.compatibility.notes.join("; ")),
                    ..reference.clone()
                }),
                CompatibilityLevel::Unsupported => {
                    report.unsupported.push(reference.clone());
                    report
                        .unsupported_visualizations
                        .push(panel.compatibility.grafana_type.clone());
                }
            }
            for transformation in &panel.transformations {
                if !is_supported_transformation(transformation) {
                    transforms.insert(transformation.clone());
                }
            }
            if panel.requires_configuration {
                let label = panel
                    .datasource_ref
                    .clone()
                    .unwrap_or_else(|| "unresolved".to_string());
                missing.insert(label.clone());
                report.unresolved_references.push(format!(
                    "panel `{}` ({}) requires a datasource mapping for `{label}`",
                    panel.id, panel.title
                ));
            }
            for target in panel.visible_targets() {
                let displayed = apply_variables_preview(&target.expr);
                if let Err(reason) = validate_promql_basic(&displayed) {
                    report.invalid_queries.push(PanelRef {
                        detail: Some(format!("{}: {reason}", target.ref_id)),
                        ..reference.clone()
                    });
                }
            }
            for unsupported in &panel.unsupported {
                report
                    .unresolved_references
                    .push(format!("panel `{}`: {unsupported}", panel.id));
            }
        }
        report.unsupported_transformations = transforms.into_iter().collect();
        report.missing_datasources = missing.into_iter().collect();
        report
    }

    pub fn has_issues(&self) -> bool {
        !self.partial.is_empty()
            || !self.unsupported.is_empty()
            || !self.unsupported_transformations.is_empty()
            || !self.missing_datasources.is_empty()
            || !self.invalid_queries.is_empty()
            || !self.unresolved_references.is_empty()
    }
}

/// Transformations understood by the importer (names are kept as metadata).
pub fn is_supported_transformation(name: &str) -> bool {
    matches!(
        name.trim().to_ascii_lowercase().as_str(),
        "merge"
            | "labelstofields"
            | "organize"
            | "sortby"
            | "filterbyvalue"
            | "renamebyregex"
            | "renamebyprefix"
            | "filterfieldsbyname"
            | "reduce"
            | "seriestorows"
            | "limit"
    )
}

fn apply_variables_preview(expr: &str) -> String {
    // Replace Grafana variable references with a neutral identifier so that
    // structural validation only checks PromQL syntax shape.
    let chars: Vec<char> = expr.chars().collect();
    let mut out = String::with_capacity(expr.len());
    let mut index = 0usize;
    while index < chars.len() {
        if chars[index] == '$' {
            let mut end = index + 1;
            if end < chars.len() && chars[end] == '{' {
                end += 1;
                while end < chars.len() && chars[end] != '}' {
                    end += 1;
                }
                if end < chars.len() {
                    end += 1;
                }
            } else {
                while end < chars.len() && (chars[end].is_ascii_alphanumeric() || chars[end] == '_')
                {
                    end += 1;
                }
            }
            if end > index + 1 {
                out.push_str("var_value");
                index = end;
                continue;
            }
        }
        out.push(chars[index]);
        index += 1;
    }
    out
}

/// Basic structural PromQL validation (empty expressions, unbalanced brackets
/// or unterminated strings). Full syntax validation is done by Prometheus.
pub fn validate_promql_basic(expr: &str) -> Result<(), String> {
    let trimmed = expr.trim();
    if trimmed.is_empty() {
        return Err("expression is empty".to_string());
    }
    let mut stack: Vec<char> = Vec::new();
    let mut in_string: Option<char> = None;
    let mut escaped = false;
    for ch in trimmed.chars() {
        if let Some(quote) = in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' && quote != '`' {
                escaped = true;
            } else if ch == quote {
                in_string = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' | '`' => in_string = Some(ch),
            '(' | '[' | '{' => stack.push(ch),
            ')' => {
                if stack.pop() != Some('(') {
                    return Err("unbalanced `)`".to_string());
                }
            }
            ']' => {
                if stack.pop() != Some('[') {
                    return Err("unbalanced `]`".to_string());
                }
            }
            '}' => match stack.pop() {
                Some('{') => {}
                _ => return Err("unbalanced `}`".to_string()),
            },
            _ => {}
        }
    }
    if in_string.is_some() {
        return Err("unterminated string literal".to_string());
    }
    if !stack.is_empty() {
        return Err("unclosed bracket or parenthesis".to_string());
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Dashboard {
    pub name: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uid: Option<String>,
    #[serde(default)]
    pub source: DashboardSource,
    pub imported_at: DateTime<Utc>,
    #[serde(default)]
    pub time_range: DashboardTimeRange,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub variables: Vec<DashboardVariable>,
    pub panels: Vec<DashboardPanel>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub datasource_mappings: BTreeMap<String, String>,
    /// Original Grafana dashboard document, preserved for round-trip export.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original: Option<Value>,
}

impl Dashboard {
    pub fn panel(&self, key: &str) -> Option<&DashboardPanel> {
        let key = key.trim();
        let slug = slugify(key);
        self.panels.iter().find(|panel| {
            panel.id.eq_ignore_ascii_case(key)
                || panel.id == slug
                || panel.title.eq_ignore_ascii_case(key)
                || slugify(&panel.title) == slug
        })
    }

    /// Panels ordered like the Grafana grid (top-to-bottom, left-to-right).
    pub fn ordered_panels(&self) -> Vec<&DashboardPanel> {
        let mut panels: Vec<&DashboardPanel> = self.panels.iter().collect();
        panels.sort_by_key(|panel| {
            let grid = panel.grid.sanitized();
            (grid.y, grid.x, grid.w, panel.id.clone())
        });
        panels
    }

    pub fn compatibility(&self) -> CompatibilityReport {
        CompatibilityReport::from_dashboard(self)
    }

    pub fn variable(&self, name: &str) -> Option<&DashboardVariable> {
        self.variables.iter().find(|v| v.name == name)
    }

    /// Variable values with optional overrides applied.
    pub fn variable_values(
        &self,
        overrides: &BTreeMap<String, String>,
    ) -> BTreeMap<String, String> {
        let mut values = BTreeMap::new();
        for variable in &self.variables {
            let value = overrides
                .get(&variable.name)
                .cloned()
                .unwrap_or_else(|| variable.value());
            values.insert(variable.name.clone(), value);
        }
        values
    }
}

fn fold_slug_char(ch: char) -> Option<char> {
    if ch.is_ascii_alphanumeric() {
        return Some(ch.to_ascii_lowercase());
    }
    let lower = ch.to_lowercase().next().unwrap_or(ch);
    Some(match lower {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' => 'a',
        'æ' => 'a',
        'ç' => 'c',
        'è' | 'é' | 'ê' | 'ë' => 'e',
        'ì' | 'í' | 'î' | 'ï' => 'i',
        'ñ' => 'n',
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' => 'o',
        'œ' => 'o',
        'ù' | 'ú' | 'û' | 'ü' => 'u',
        'ý' | 'ÿ' => 'y',
        _ => return None,
    })
}

/// Converts a title into a CLI-friendly slug (`CPU Usage` -> `cpu-usage`).
pub fn slugify(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut last_dash = false;
    for ch in raw.trim().chars() {
        if let Some(ch) = fold_slug_char(ch) {
            out.push(ch);
            last_dash = false;
        } else if !last_dash && !out.is_empty() {
            out.push('-');
            last_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        "dashboard".to_string()
    } else {
        out
    }
}

/// Returns `base` when unused, otherwise `base-2`, `base-3`, ...
pub fn unique_id(base: &str, used: &mut BTreeSet<String>) -> String {
    let base = if base.trim().is_empty() {
        "panel".to_string()
    } else {
        base.to_string()
    };
    if used.insert(base.clone()) {
        return base;
    }
    let mut counter = 2usize;
    loop {
        let candidate = format!("{base}-{counter}");
        if used.insert(candidate.clone()) {
            return candidate;
        }
        counter += 1;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DashboardRangePreset {
    M15,
    #[default]
    H1,
    H6,
    H24,
}

impl DashboardRangePreset {
    pub fn lookback(self) -> &'static str {
        match self {
            DashboardRangePreset::M15 => "15m",
            DashboardRangePreset::H1 => "1h",
            DashboardRangePreset::H6 => "6h",
            DashboardRangePreset::H24 => "24h",
        }
    }

    pub fn next(self) -> Self {
        match self {
            DashboardRangePreset::M15 => DashboardRangePreset::H1,
            DashboardRangePreset::H1 => DashboardRangePreset::H6,
            DashboardRangePreset::H6 => DashboardRangePreset::H24,
            DashboardRangePreset::H24 => DashboardRangePreset::M15,
        }
    }
}

/// File-backed store: one JSON document per dashboard.
pub struct DashboardStore {
    dir: PathBuf,
}

impl std::fmt::Debug for DashboardStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DashboardStore")
            .field("dir", &self.dir)
            .finish()
    }
}

impl DashboardStore {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    /// Default directory: `$DEVOP_LOSS_DASHBOARDS_DIR` or
    /// `<home>/.config/devop-loss/dashboards`.
    pub fn default_store() -> Self {
        if let Some(dir) = std::env::var_os("DEVOP_LOSS_DASHBOARDS_DIR")
            .map(PathBuf::from)
            .filter(|path| !path.as_os_str().is_empty())
        {
            return Self::new(dir);
        }
        let base = crate::config::home_dir()
            .join(".config")
            .join("devop-loss")
            .join("dashboards");
        Self::new(base)
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn path_for(&self, name: &str) -> PathBuf {
        self.dir.join(format!("{}.json", slugify(name)))
    }

    pub fn list(&self) -> Result<Vec<Dashboard>, AppError> {
        if !self.dir.exists() {
            return Ok(Vec::new());
        }
        let entries = fs::read_dir(&self.dir).map_err(|err| {
            AppError::Other(format!(
                "cannot read dashboards directory {}: {err}",
                self.dir.display()
            ))
        })?;
        let mut dashboards = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
                continue;
            }
            let raw = fs::read_to_string(&path)
                .map_err(|err| AppError::Other(format!("cannot read {}: {err}", path.display())))?;
            let dashboard: Dashboard = serde_json::from_str(&raw).map_err(|err| {
                AppError::Other(format!("invalid dashboard file {}: {err}", path.display()))
            })?;
            dashboards.push(dashboard);
        }
        dashboards.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(dashboards)
    }

    pub fn get(&self, name: &str) -> Result<Option<Dashboard>, AppError> {
        let path = self.path_for(name);
        if !path.exists() {
            return Ok(None);
        }
        let raw = fs::read_to_string(&path)
            .map_err(|err| AppError::Other(format!("cannot read {}: {err}", path.display())))?;
        let dashboard: Dashboard = serde_json::from_str(&raw).map_err(|err| {
            AppError::Other(format!("invalid dashboard file {}: {err}", path.display()))
        })?;
        Ok(Some(dashboard))
    }

    /// Returns an existing dashboard matching `name` (slug) or its title.
    pub fn find(&self, name: &str) -> Result<Option<Dashboard>, AppError> {
        if let Some(dashboard) = self.get(name)? {
            return Ok(Some(dashboard));
        }
        let slug = slugify(name);
        Ok(self
            .list()?
            .into_iter()
            .find(|d| d.name == slug || slugify(&d.title) == slug))
    }

    pub fn save(&self, dashboard: &Dashboard) -> Result<PathBuf, AppError> {
        fs::create_dir_all(&self.dir).map_err(|err| {
            AppError::Other(format!(
                "cannot create dashboards directory {}: {err}",
                self.dir.display()
            ))
        })?;
        let path = self.path_for(&dashboard.name);
        let json = serde_json::to_string_pretty(dashboard)
            .map_err(|err| AppError::Other(format!("cannot serialize dashboard: {err}")))?;
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, json)
            .map_err(|err| AppError::Other(format!("cannot write {}: {err}", tmp.display())))?;
        fs::rename(&tmp, &path).map_err(|err| {
            let _ = fs::remove_file(&tmp);
            AppError::Other(format!("cannot replace {}: {err}", path.display()))
        })?;
        Ok(path)
    }

    pub fn delete(&self, name: &str) -> Result<bool, AppError> {
        let path = self.path_for(name);
        if !path.exists() {
            return Ok(false);
        }
        fs::remove_file(&path)
            .map_err(|err| AppError::Other(format!("cannot remove {}: {err}", path.display())))?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_dashboard() -> Dashboard {
        Dashboard {
            name: "node".into(),
            title: "Node Exporter".into(),
            description: "Host metrics".into(),
            uid: Some("node-uid".into()),
            source: DashboardSource::Grafana,
            imported_at: Utc::now(),
            time_range: DashboardTimeRange::default(),
            refresh: Some("30s".into()),
            variables: vec![DashboardVariable {
                name: "instance".into(),
                label: Some("Instance".into()),
                kind: "query".into(),
                query: "label_values(up, instance)".into(),
                current: vec!["host1".into()],
                options: vec!["host1".into(), "host2".into()],
                multi: false,
                include_all: false,
                datasource: Some("prom".into()),
                datasource_ref: None,
                depends_on: vec![],
            }],
            panels: vec![
                DashboardPanel {
                    id: "memory-usage".into(),
                    title: "Memory Usage".into(),
                    description: None,
                    kind: PanelKind::Gauge,
                    compatibility: PanelCompatibility {
                        level: CompatibilityLevel::Supported,
                        grafana_type: "gauge".into(),
                        notes: vec![],
                    },
                    grid: GridPos { x: 12, y: 0, w: 12, h: 8 },
                    unit: Some("percent".into()),
                    decimals: Some(1),
                    datasource: Some("prom".into()),
                    datasource_ref: None,
                    targets: vec![PanelTarget {
                        ref_id: "A".into(),
                        expr: "100 - node_memory_MemAvailable_bytes / node_memory_MemTotal_bytes * 100".into(),
                        legend: None,
                        instant: false,
                        unit: None,
                        hidden: false,
                        datasource: None,
                        range: None,
                        step: None,
                    }],
                    thresholds: vec![Threshold { color: Some("red".into()), value: Some(80.0) }],
                    legends: vec![],
                    value_mappings: vec![],
                    transformations: vec![],
                    unsupported: vec![],
                    repeat: None,
                    text: None,
                    requires_configuration: false,
                    styling: PanelStyling::default(),
                },
                DashboardPanel {
                    id: "cpu-usage".into(),
                    title: "CPU Usage".into(),
                    description: Some("CPU busy".into()),
                    kind: PanelKind::TimeSeries,
                    compatibility: PanelCompatibility {
                        level: CompatibilityLevel::Supported,
                        grafana_type: "timeseries".into(),
                        notes: vec![],
                    },
                    grid: GridPos { x: 0, y: 0, w: 12, h: 8 },
                    unit: Some("percent".into()),
                    decimals: None,
                    datasource: Some("prom".into()),
                    datasource_ref: None,
                    targets: vec![PanelTarget {
                        ref_id: "A".into(),
                        expr: "100 - avg(rate(node_cpu_seconds_total{mode=\"idle\"}[5m])) * 100".into(),
                        legend: Some("{{cpu}}".into()),
                        instant: false,
                        unit: None,
                        hidden: false,
                        datasource: None,
                        range: None,
                        step: None,
                    }],
                    thresholds: vec![],
                    legends: vec!["{{cpu}}".into()],
                    value_mappings: vec![],
                    transformations: vec![],
                    unsupported: vec![],
                    repeat: None,
                    text: None,
                    requires_configuration: false,
                    styling: PanelStyling::default(),
                },
            ],
            datasource_mappings: BTreeMap::new(),
            original: None,
        }
    }

    #[test]
    fn slugs_and_unique_ids() {
        assert_eq!(slugify("CPU Usage (%)"), "cpu-usage");
        assert_eq!(slugify("Mémoire utilisée"), "memoire-utilisee");
        assert_eq!(slugify("  --- "), "dashboard");
        let mut used = BTreeSet::new();
        assert_eq!(unique_id("cpu-usage", &mut used), "cpu-usage");
        assert_eq!(unique_id("cpu-usage", &mut used), "cpu-usage-2");
        assert_eq!(unique_id("", &mut used), "panel");
    }

    #[test]
    fn finds_panels_by_slug_title_and_orders_by_grid() {
        let dashboard = sample_dashboard();
        assert_eq!(dashboard.panel("cpu-usage").unwrap().title, "CPU Usage");
        assert_eq!(dashboard.panel("CPU Usage").unwrap().id, "cpu-usage");
        assert!(dashboard.panel("missing").is_none());
        let ordered: Vec<&str> = dashboard
            .ordered_panels()
            .iter()
            .map(|p| p.id.as_str())
            .collect();
        assert_eq!(ordered, vec!["cpu-usage", "memory-usage"]);
    }

    #[test]
    fn variable_value_handles_all_and_multiple() {
        let mut variable = sample_dashboard().variables.remove(0);
        assert_eq!(variable.value(), "host1");
        variable.current = vec!["$__all".into()];
        assert_eq!(variable.value(), ".*");
        variable.current = vec!["a".into(), "b".into()];
        assert_eq!(variable.value(), "(a|b)");
        variable.current.clear();
        variable.options.clear();
        variable.include_all = false;
        assert_eq!(variable.value(), ".*");
    }

    #[test]
    fn validates_promql_shape() {
        assert!(validate_promql_basic("up").is_ok());
        assert!(validate_promql_basic("rate(node_cpu_seconds_total{mode=\"idle\"}[5m])").is_ok());
        assert!(validate_promql_basic("metric{a=\"(\"}").is_ok());
        assert!(validate_promql_basic("").is_err());
        assert!(validate_promql_basic("sum(up").is_err());
        assert!(validate_promql_basic("up}").is_err());
        assert!(validate_promql_basic("label=\"unterminated").is_err());
    }

    #[test]
    fn compatibility_report_lists_issues() {
        let mut dashboard = sample_dashboard();
        dashboard.panels.push(DashboardPanel {
            id: "heat".into(),
            title: "Heat".into(),
            description: None,
            kind: PanelKind::Unsupported,
            compatibility: PanelCompatibility {
                level: CompatibilityLevel::Unsupported,
                grafana_type: "nodeGraph".into(),
                notes: vec![],
            },
            grid: GridPos::default(),
            unit: None,
            decimals: None,
            datasource: None,
            datasource_ref: Some("missing-ds".into()),
            targets: vec![],
            thresholds: vec![],
            legends: vec![],
            value_mappings: vec![],
            transformations: vec!["groupBy".into()],
            unsupported: vec![],
            repeat: None,
            text: None,
            requires_configuration: true,
            styling: PanelStyling::default(),
        });
        dashboard.panels[0].targets.push(PanelTarget {
            ref_id: "B".into(),
            expr: "sum(".into(),
            legend: None,
            instant: false,
            unit: None,
            hidden: false,
            datasource: None,
            range: None,
            step: None,
        });
        let report = dashboard.compatibility();
        assert_eq!(report.total_panels, 3);
        assert_eq!(report.imported.len(), 2);
        assert_eq!(report.unsupported.len(), 1);
        assert_eq!(report.unsupported_visualizations, vec!["nodeGraph"]);
        assert_eq!(report.unsupported_transformations, vec!["groupBy"]);
        assert_eq!(report.missing_datasources, vec!["missing-ds"]);
        assert_eq!(report.invalid_queries.len(), 1);
        assert!(report.has_issues());
    }

    #[test]
    fn store_saves_lists_finds_and_deletes() {
        let dir = tempfile::tempdir().unwrap();
        let store = DashboardStore::new(dir.path().join("dashboards"));
        assert!(store.list().unwrap().is_empty());
        let dashboard = sample_dashboard();
        let path = store.save(&dashboard).unwrap();
        assert!(path.exists());
        assert_eq!(store.get("node").unwrap().unwrap().title, "Node Exporter");
        assert_eq!(store.find("Node Exporter").unwrap().unwrap().name, "node");
        assert_eq!(store.list().unwrap().len(), 1);
        assert!(store.delete("node").unwrap());
        assert!(!store.delete("node").unwrap());
        assert!(store.find("node").unwrap().is_none());
    }

    #[test]
    fn range_presets_cycle() {
        assert_eq!(DashboardRangePreset::M15.next(), DashboardRangePreset::H1);
        assert_eq!(DashboardRangePreset::H24.next(), DashboardRangePreset::M15);
        assert_eq!(DashboardRangePreset::H6.lookback(), "6h");
    }
}
