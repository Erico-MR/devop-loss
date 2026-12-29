//! Grafana dashboard JSON structures (raw, permissive deserialization).
//! These types are only used by the Grafana integration; the core dashboard
//! model never depends on them.

use serde::de::Deserializer;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Reference to a Grafana datasource. Accepts both the legacy string form
/// (`"datasource": "Prometheus"`) and the object form
/// (`{"type": "prometheus", "uid": "abc"}`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Default)]
pub struct GrafanaDatasourceRef {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub ds_type: Option<String>,
    #[serde(rename = "isDefault", default, skip_serializing_if = "is_false")]
    pub is_default: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn de_opt_u32<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<u32>, D::Error> {
    let value = Option::<Value>::deserialize(deserializer)?;
    Ok(match value {
        Some(Value::Number(number)) => number.as_u64().map(|n| n as u32),
        Some(Value::String(text)) => text.trim().parse::<u32>().ok(),
        _ => None,
    })
}

impl GrafanaDatasourceRef {
    pub fn is_empty(&self) -> bool {
        self.uid.as_deref().is_none_or(|v| v.trim().is_empty())
            && self.name.as_deref().is_none_or(|v| v.trim().is_empty())
    }

    /// Human label used in reports: UID first, then name.
    pub fn label(&self) -> String {
        self.uid
            .as_deref()
            .filter(|v| !v.trim().is_empty())
            .or(self.name.as_deref().filter(|v| !v.trim().is_empty()))
            .unwrap_or("unknown")
            .to_string()
    }

    pub fn from_value(value: &Value) -> Self {
        match value {
            Value::String(text) if !text.trim().is_empty() => Self {
                name: Some(text.trim().to_string()),
                ..Self::default()
            },
            Value::Object(map) => {
                let get = |key: &str| {
                    map.get(key)
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|v| !v.is_empty())
                        .map(str::to_string)
                };
                Self {
                    uid: get("uid"),
                    name: get("name"),
                    ds_type: get("type"),
                    is_default: map
                        .get("isDefault")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                }
            }
            _ => Self::default(),
        }
    }
}

impl<'de> Deserialize<'de> for GrafanaDatasourceRef {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        Ok(Self::from_value(&value))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct GrafanaGridPos {
    #[serde(default)]
    pub x: u32,
    #[serde(default)]
    pub y: u32,
    #[serde(default)]
    pub w: u32,
    #[serde(default)]
    pub h: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct GrafanaThresholdStep {
    #[serde(default)]
    pub color: Option<String>,
    #[serde(default)]
    pub value: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct GrafanaThresholds {
    #[serde(default)]
    pub mode: String,
    #[serde(default)]
    pub steps: Vec<GrafanaThresholdStep>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct GrafanaFieldColor {
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(rename = "fixedColor", default)]
    pub fixed_color: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct GrafanaFieldDefaults {
    #[serde(default)]
    pub unit: Option<String>,
    #[serde(default)]
    pub decimals: Option<u32>,
    #[serde(default)]
    pub min: Option<f64>,
    #[serde(default)]
    pub max: Option<f64>,
    #[serde(rename = "displayName", default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub color: Option<GrafanaFieldColor>,
    #[serde(default)]
    pub thresholds: Option<GrafanaThresholds>,
    #[serde(default)]
    pub mappings: Vec<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct GrafanaFieldConfig {
    #[serde(default)]
    pub defaults: GrafanaFieldDefaults,
    #[serde(default)]
    pub overrides: Vec<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct GrafanaTransformation {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub options: Value,
    #[serde(default)]
    pub disabled: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct GrafanaTarget {
    #[serde(rename = "refId", default)]
    pub ref_id: String,
    #[serde(default)]
    pub expr: Option<String>,
    #[serde(rename = "legendFormat", default)]
    pub legend_format: Option<String>,
    #[serde(default)]
    pub instant: bool,
    #[serde(default)]
    pub range: Option<bool>,
    #[serde(default)]
    pub hide: bool,
    #[serde(default)]
    pub datasource: Option<GrafanaDatasourceRef>,
    #[serde(default)]
    pub interval: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct GrafanaPanel {
    #[serde(default)]
    pub id: Option<i64>,
    #[serde(rename = "type", default)]
    pub panel_type: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(rename = "gridPos", default)]
    pub grid_pos: Option<GrafanaGridPos>,
    #[serde(default)]
    pub datasource: Option<GrafanaDatasourceRef>,
    #[serde(default)]
    pub targets: Vec<GrafanaTarget>,
    #[serde(rename = "fieldConfig", default)]
    pub field_config: GrafanaFieldConfig,
    #[serde(default)]
    pub options: Value,
    #[serde(default)]
    pub transformations: Vec<GrafanaTransformation>,
    #[serde(default)]
    pub repeat: Option<String>,
    #[serde(default)]
    pub collapsed: bool,
    #[serde(default)]
    pub panels: Vec<GrafanaPanel>,
    /// Legacy width out of 12 columns (pre-gridPos dashboards).
    #[serde(default, deserialize_with = "de_opt_u32")]
    pub span: Option<u32>,
    /// Legacy panel height, for example `200px` or a number of pixels.
    #[serde(default)]
    pub height: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct GrafanaVariableOption {
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub value: Value,
    #[serde(default)]
    pub selected: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct GrafanaVariable {
    #[serde(default)]
    pub name: String,
    #[serde(rename = "type", default)]
    pub var_type: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub query: Value,
    #[serde(default)]
    pub current: Value,
    #[serde(default)]
    pub options: Vec<GrafanaVariableOption>,
    #[serde(default)]
    pub multi: bool,
    #[serde(rename = "includeAll", default)]
    pub include_all: bool,
    #[serde(default)]
    pub hide: u8,
    #[serde(default)]
    pub datasource: Option<GrafanaDatasourceRef>,
}

impl GrafanaVariable {
    /// Textual query: string form, `{"query": "..."}` form, or a comma-joined
    /// list for custom variables.
    pub fn query_text(&self) -> String {
        match &self.query {
            Value::String(text) => text.clone(),
            Value::Object(map) => match map.get("query") {
                Some(Value::String(text)) => text.clone(),
                Some(Value::Array(items)) => items
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(","),
                Some(other) => other.to_string(),
                None => String::new(),
            },
            Value::Array(items) => items
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(","),
            _ => String::new(),
        }
    }

    /// Current values, accepting the standard `{"value": ...}` shape.
    pub fn current_values(&self) -> Vec<String> {
        let value = match &self.current {
            Value::Object(map) => map.get("value").cloned().unwrap_or(Value::Null),
            other => other.clone(),
        };
        match value {
            Value::String(text) if !text.is_empty() => vec![text],
            Value::Array(items) => items
                .into_iter()
                .filter_map(|item| match item {
                    Value::String(text) if !text.is_empty() => Some(text),
                    Value::Number(number) => Some(number.to_string()),
                    Value::Bool(flag) => Some(flag.to_string()),
                    _ => None,
                })
                .collect(),
            Value::Number(number) => vec![number.to_string()],
            Value::Bool(flag) => vec![flag.to_string()],
            _ => Vec::new(),
        }
    }

    pub fn option_values(&self) -> Vec<String> {
        self.options
            .iter()
            .filter_map(|option| match &option.value {
                Value::String(text) if !text.is_empty() => Some(text.clone()),
                Value::Number(number) => Some(number.to_string()),
                Value::Bool(flag) => Some(flag.to_string()),
                _ => option.text.clone().filter(|text| !text.is_empty()),
            })
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct GrafanaTime {
    #[serde(default)]
    pub from: Option<String>,
    #[serde(default)]
    pub to: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct GrafanaTemplating {
    #[serde(default)]
    pub list: Vec<GrafanaVariable>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct GrafanaDashboardDoc {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub uid: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub timezone: Option<String>,
    #[serde(rename = "schemaVersion", default)]
    pub schema_version: Option<u32>,
    #[serde(default)]
    pub version: Option<u32>,
    #[serde(default)]
    pub refresh: Value,
    #[serde(default)]
    pub time: Option<GrafanaTime>,
    #[serde(default)]
    pub templating: Option<GrafanaTemplating>,
    #[serde(default)]
    pub panels: Vec<GrafanaPanel>,
    /// Legacy Grafana layout (schema < 14): rows contain the panels.
    #[serde(default)]
    pub rows: Vec<GrafanaRow>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct GrafanaRow {
    #[serde(default)]
    pub panels: Vec<GrafanaPanel>,
}

impl GrafanaDashboardDoc {
    /// Refresh as a duration string; `false`/`null`/empty mean no auto-refresh.
    pub fn refresh_string(&self) -> Option<String> {
        match &self.refresh {
            Value::String(text) if !text.trim().is_empty() && text != "false" => {
                Some(text.trim().to_string())
            }
            _ => None,
        }
    }
}

/// Data structure used by `serde_json` deserialization errors in tests.
pub fn parse_doc(value: &Value) -> Result<GrafanaDashboardDoc, String> {
    serde_json::from_value::<GrafanaDashboardDoc>(value.clone()).map_err(|err| err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn datasource_ref_accepts_string_and_object_forms() {
        let legacy: GrafanaDatasourceRef =
            serde_json::from_value(serde_json::json!("Prometheus")).unwrap();
        assert_eq!(legacy.name.as_deref(), Some("Prometheus"));
        assert!(legacy.uid.is_none());

        let modern: GrafanaDatasourceRef = serde_json::from_value(
            serde_json::json!({"type": "prometheus", "uid": "grafana-prom"}),
        )
        .unwrap();
        assert_eq!(modern.uid.as_deref(), Some("grafana-prom"));
        assert_eq!(modern.ds_type.as_deref(), Some("prometheus"));
        assert_eq!(modern.label(), "grafana-prom");

        let empty: GrafanaDatasourceRef = serde_json::from_value(Value::Null).unwrap();
        assert!(empty.is_empty());
        assert_eq!(empty.label(), "unknown");

        let templating: GrafanaDatasourceRef =
            serde_json::from_value(serde_json::json!({"-- Grafana --": ""})).unwrap();
        assert!(templating.is_empty());
    }

    #[test]
    fn variable_helpers_extract_queries_and_values() {
        let variable: GrafanaVariable = serde_json::from_value(serde_json::json!({
            "name": "instance",
            "type": "query",
            "query": {"query": "label_values(up, instance)", "refId": "StandardVariableQuery"},
            "current": {"text": ["host1", "host2"], "value": ["host1", "host2"]},
            "options": [{"text": "host1", "value": "host1", "selected": true}],
            "multi": true,
            "includeAll": false
        }))
        .unwrap();
        assert_eq!(variable.query_text(), "label_values(up, instance)");
        assert_eq!(variable.current_values(), vec!["host1", "host2"]);
        assert_eq!(variable.option_values(), vec!["host1"]);

        let custom: GrafanaVariable = serde_json::from_value(serde_json::json!({
            "name": "env", "type": "custom", "query": "prod,staging", "current": {"value": "prod"}
        }))
        .unwrap();
        assert_eq!(custom.query_text(), "prod,staging");
        assert_eq!(custom.current_values(), vec!["prod"]);
    }

    #[test]
    fn parses_dashboard_document_with_panels() {
        let doc: GrafanaDashboardDoc = serde_json::from_value(serde_json::json!({
            "title": "Node Exporter",
            "uid": "node",
            "refresh": "30s",
            "time": {"from": "now-6h", "to": "now"},
            "templating": {"list": [{"name": "instance", "type": "query"}]},
            "panels": [{"id": 1, "type": "timeseries", "title": "CPU", "gridPos": {"x": 0, "y": 0, "w": 12, "h": 8}}]
        }))
        .unwrap();
        assert_eq!(doc.title.as_deref(), Some("Node Exporter"));
        assert_eq!(doc.refresh_string().as_deref(), Some("30s"));
        assert_eq!(doc.panels.len(), 1);
        assert_eq!(doc.panels[0].grid_pos.as_ref().unwrap().w, 12);

        let no_refresh: GrafanaDashboardDoc =
            serde_json::from_value(serde_json::json!({"refresh": false})).unwrap();
        assert!(no_refresh.refresh_string().is_none());
    }
}
