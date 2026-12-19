//! Dashboard export: native JSON and Grafana-compatible JSON.
//!
//! When a dashboard was imported from Grafana, the original document is
//! preserved and exported with the current title/description. Native dashboards
//! are converted to a Grafana dashboard subset; this is not full Grafana
//! compatibility.

use serde_json::{Value, json};

use crate::dashboard::model::{Dashboard, PanelKind};
use crate::integrations::IntegrationError;
use crate::integrations::grafana::mapper::grafana_type_for;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    /// Native devop-loss dashboard JSON (includes preserved original).
    Json,
    /// Grafana-compatible dashboard JSON subset.
    Grafana,
}

impl ExportFormat {
    pub fn parse(raw: &str) -> Result<Self, IntegrationError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "json" | "native" => Ok(ExportFormat::Json),
            "grafana" | "grafana-json" => Ok(ExportFormat::Grafana),
            other => Err(IntegrationError::config(format!(
                "unsupported export format `{other}` (use json or grafana)"
            ))),
        }
    }
}

pub fn export_dashboard_json(dashboard: &Dashboard) -> Result<String, IntegrationError> {
    serde_json::to_string_pretty(dashboard)
        .map_err(|err| IntegrationError::parse(format!("cannot serialize dashboard: {err}")))
}

fn synthesize_grafana(dashboard: &Dashboard) -> Value {
    let panels: Vec<Value> = dashboard
        .ordered_panels()
        .into_iter()
        .enumerate()
        .map(|(index, panel)| {
            let datasource = panel.datasource.as_ref().map(|name| {
                json!({
                    "type": "prometheus",
                    "uid": name
                })
            });
            let targets: Vec<Value> = panel
                .targets
                .iter()
                .filter(|target| !target.expr.trim().is_empty())
                .map(|target| {
                    json!({
                        "refId": target.ref_id,
                        "expr": target.expr,
                        "legendFormat": target.legend,
                        "instant": target.instant,
                        "hide": target.hidden,
                        "datasource": datasource
                    })
                })
                .collect();
            let steps: Vec<Value> = panel
                .thresholds
                .iter()
                .map(|threshold| {
                    json!({
                        "color": threshold.color,
                        "value": threshold.value
                    })
                })
                .collect();
            let transformations: Vec<Value> = panel
                .transformations
                .iter()
                .map(|id| json!({"id": id, "options": {}}))
                .collect();
            let mut value = json!({
                "id": index + 1,
                "type": grafana_type_for(panel.kind),
                "title": panel.title,
                "description": panel.description,
                "gridPos": {
                    "x": panel.grid.x,
                    "y": panel.grid.y,
                    "w": panel.grid.w,
                    "h": panel.grid.h
                },
                "datasource": datasource,
                "targets": targets,
                "fieldConfig": {
                    "defaults": {
                        "unit": panel.unit,
                        "decimals": panel.decimals,
                        "thresholds": {
                            "mode": "absolute",
                            "steps": steps
                        }
                    },
                    "overrides": []
                },
                "transformations": transformations
            });
            if let Some(text) = &panel.text {
                value["options"] = json!({"mode": "markdown", "content": text});
            }
            if let Some(repeat) = &panel.repeat {
                value["repeat"] = json!(repeat);
            }
            if panel.kind == PanelKind::Unsupported {
                value["type"] = json!("text");
                value["options"] = json!({
                    "mode": "markdown",
                    "content": format!(
                        "Unsupported Grafana visualization `{}` imported by devop-loss.",
                        panel.compatibility.grafana_type
                    )
                });
            }
            value
        })
        .collect();

    let variables: Vec<Value> = dashboard
        .variables
        .iter()
        .map(|variable| {
            json!({
                "name": variable.name,
                "label": variable.label,
                "type": variable.kind,
                "query": variable.query,
                "current": {"text": variable.current, "value": variable.current},
                "options": variable.options.iter().map(|value| json!({"text": value, "value": value})).collect::<Vec<_>>(),
                "multi": variable.multi,
                "includeAll": variable.include_all,
                "datasource": variable.datasource.as_ref().map(|name| json!({"type": "prometheus", "uid": name}))
            })
        })
        .collect();

    json!({
        "title": dashboard.title,
        "description": dashboard.description,
        "uid": dashboard.uid,
        "schemaVersion": 39,
        "version": 1,
        "refresh": dashboard.refresh,
        "time": {
            "from": dashboard.time_range.from,
            "to": dashboard.time_range.to
        },
        "templating": {"list": variables},
        "panels": panels,
        "__devop_loss_note": "Generated by devop-loss: only the supported subset of Grafana dashboard features is emitted."
    })
}

/// Exports a dashboard in the requested format. The output never contains
/// datasource credentials: only datasource names and PromQL expressions.
pub fn export_dashboard(
    dashboard: &Dashboard,
    format: ExportFormat,
) -> Result<String, IntegrationError> {
    match format {
        ExportFormat::Json => export_dashboard_json(dashboard),
        ExportFormat::Grafana => {
            let value = match &dashboard.original {
                Some(original) => {
                    let mut updated = original.clone();
                    if let Some(object) = updated.as_object_mut() {
                        object.insert("title".to_string(), Value::String(dashboard.title.clone()));
                        if !dashboard.description.is_empty() {
                            object.insert(
                                "description".to_string(),
                                Value::String(dashboard.description.clone()),
                            );
                        }
                        if let Some(uid) = &dashboard.uid {
                            object.insert("uid".to_string(), Value::String(uid.clone()));
                        }
                    }
                    updated
                }
                None => synthesize_grafana(dashboard),
            };
            serde_json::to_string_pretty(&value).map_err(|err| {
                IntegrationError::parse(format!("cannot serialize dashboard: {err}"))
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::datasources::config::DatasourceConfig;
    use crate::datasources::registry::DatasourceRegistry;
    use crate::integrations::grafana::importer::{ImportOptions, fixture, import_grafana_text};

    fn registry() -> DatasourceRegistry {
        DatasourceRegistry::from_config(&[DatasourceConfig {
            name: "prometheus-prod".into(),
            url: "http://127.0.0.1:9090".into(),
            is_default: true,
            ..DatasourceConfig::default()
        }])
    }

    fn imported() -> Dashboard {
        let mut options = ImportOptions::default();
        options
            .map_datasources
            .insert("grafana-prom".into(), "prometheus-prod".into());
        import_grafana_text(fixture(), &registry(), &options)
            .unwrap()
            .0
    }

    #[test]
    fn parses_formats() {
        assert_eq!(ExportFormat::parse("json").unwrap(), ExportFormat::Json);
        assert_eq!(
            ExportFormat::parse("grafana").unwrap(),
            ExportFormat::Grafana
        );
        assert!(ExportFormat::parse("yaml").is_err());
    }

    #[test]
    fn native_json_roundtrip_preserves_dashboard() {
        let dashboard = imported();
        let json = export_dashboard(&dashboard, ExportFormat::Json).unwrap();
        let reparsed: Dashboard = serde_json::from_str(&json).unwrap();
        assert_eq!(reparsed, dashboard);
        assert!(json.contains("\"original\""));
    }

    #[test]
    fn grafana_export_preserves_original_metadata() {
        let dashboard = imported();
        let exported = export_dashboard(&dashboard, ExportFormat::Grafana).unwrap();
        let value: Value = serde_json::from_str(&exported).unwrap();
        assert_eq!(value["title"], "Node Exporter Full");
        assert_eq!(value["uid"], "node-full");
        assert_eq!(value["refresh"], "30s");
        assert_eq!(value["time"]["from"], "now-1h");
        let panels = value["panels"].as_array().unwrap();
        assert_eq!(panels.len(), 5); // original panels kept untouched
        let reparsed =
            crate::integrations::grafana::parser::parse_dashboard_str(&exported).unwrap();
        assert_eq!(reparsed.title(), "Node Exporter Full");
    }

    #[test]
    fn synthesizes_grafana_json_for_native_dashboard() {
        let mut dashboard = imported();
        dashboard.original = None;
        dashboard.title = "Native View".into();
        let exported = export_dashboard(&dashboard, ExportFormat::Grafana).unwrap();
        let value: Value = serde_json::from_str(&exported).unwrap();
        assert_eq!(value["title"], "Native View");
        assert!(
            value["__devop_loss_note"]
                .as_str()
                .unwrap()
                .contains("subset")
        );
        let panels = value["panels"].as_array().unwrap();
        assert_eq!(panels.len(), dashboard.panels.len());
        assert!(panels.iter().any(|p| p["title"] == "CPU Usage"));
        assert!(panels.iter().all(|p| p["type"].is_string()));
        // Output contains no credentials, only datasource names.
        assert!(!exported.contains("password"));
        assert!(!exported.contains("token"));

        // Re-importing the synthesized document works.
        let parsed = crate::integrations::grafana::parser::parse_dashboard_str(&exported).unwrap();
        assert_eq!(parsed.panels.len(), dashboard.panels.len());
    }
}
