//! Generates safe, reusable `devop-loss` CLI commands from dashboard panels.

use std::collections::BTreeMap;

use crate::core::error::redact_text;
use crate::dashboard::model::{Dashboard, DashboardPanel};
use crate::dashboard::panel::resolve_expression;

/// Quotes a value for POSIX shells using single quotes.
pub fn shell_quote(raw: &str) -> String {
    format!("'{}'", raw.replace('\'', "'\\''"))
}

fn sanitize_comment(raw: &str) -> String {
    redact_text(raw)
        .replace(['\r', '\n'], " ")
        .chars()
        .take(120)
        .collect()
}

/// Datasource name used for a panel: the resolved datasource or the panel's
/// original reference as a placeholder comment target.
fn panel_datasource(panel: &DashboardPanel) -> Option<String> {
    panel.datasource.clone()
}

/// Builds the `devop-loss query` command for one panel target.
pub fn query_command(datasource: &str, expr: &str) -> String {
    format!(
        "devop-loss query --datasource {} --expr {}",
        shell_quote(datasource),
        shell_quote(expr)
    )
}

pub fn panel_command(dashboard: &str, panel: &DashboardPanel) -> String {
    format!(
        "devop-loss dashboard panel {} {}",
        shell_quote(dashboard),
        shell_quote(&panel.id)
    )
}

/// One generated command with the panel it belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GeneratedCommand {
    pub panel_id: String,
    pub panel_title: String,
    pub datasource: Option<String>,
    pub expr: Option<String>,
    pub command: String,
}

impl GeneratedCommand {
    /// True when the command executes a Prometheus query.
    pub fn is_query(&self) -> bool {
        self.expr.is_some()
    }
}

/// Generates one command per visible query plus panels without queries so
/// every imported panel is reachable.
pub fn generate_commands(dashboard: &Dashboard) -> Vec<GeneratedCommand> {
    let variables: BTreeMap<String, String> = BTreeMap::new();
    let default_values = dashboard.variable_values(&variables);
    let mut commands = Vec::new();
    for panel in dashboard.ordered_panels() {
        let datasource = panel_datasource(panel);
        let targets = panel.visible_targets();
        if targets.is_empty() || !panel.kind.needs_query() {
            commands.push(GeneratedCommand {
                panel_id: panel.id.clone(),
                panel_title: panel.title.clone(),
                datasource: None,
                expr: None,
                command: panel_command(&dashboard.name, panel),
            });
            continue;
        }
        for target in targets {
            let expr = resolve_expression(&target.expr, &default_values, "5m");
            let Some(ds) = datasource.as_deref() else {
                // Unresolved datasource: still emit an inspect command.
                commands.push(GeneratedCommand {
                    panel_id: panel.id.clone(),
                    panel_title: panel.title.clone(),
                    datasource: None,
                    expr: None,
                    command: panel_command(&dashboard.name, panel),
                });
                continue;
            };
            commands.push(GeneratedCommand {
                panel_id: panel.id.clone(),
                panel_title: panel.title.clone(),
                datasource: Some(ds.to_string()),
                expr: Some(expr.clone()),
                command: query_command(ds, &expr),
            });
        }
    }
    commands
}

/// Builds a POSIX shell script containing the generated commands. No secrets
/// are embedded: only datasource names and expressions.
pub fn generate_script(dashboard: &Dashboard) -> String {
    let commands = generate_commands(dashboard);
    let mut out = String::new();
    out.push_str("#!/usr/bin/env sh\n");
    out.push_str("set -eu\n\n");
    out.push_str(&format!(
        "# devop-loss commands generated for dashboard: {}\n",
        sanitize_comment(&dashboard.title)
    ));
    out.push_str("# No credentials are embedded. Configure datasources and secrets separately.\n");
    if commands.is_empty() {
        out.push_str("# This dashboard has no panels.\n");
        return out;
    }
    for item in &commands {
        out.push('\n');
        out.push_str(&format!(
            "# Panel: {} ({})\n",
            sanitize_comment(&item.panel_title),
            sanitize_comment(&item.panel_id)
        ));
        out.push_str(&item.command);
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dashboard::model::{
        CompatibilityLevel, DashboardPanel, DashboardSource, DashboardTimeRange, GridPos,
        PanelCompatibility, PanelKind, PanelTarget,
    };
    use crate::datasources::config::DatasourceConfig;
    use crate::datasources::registry::DatasourceRegistry;
    use crate::integrations::grafana::importer::{ImportOptions, fixture, import_grafana_text};
    use chrono::Utc;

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
        let (dashboard, _) = import_grafana_text(fixture(), &registry(), &options).unwrap();
        dashboard
    }

    #[test]
    fn shell_quotes_values_safely() {
        assert_eq!(shell_quote("up"), "'up'");
        assert_eq!(shell_quote("a'b"), "'a'\\''b'");
        assert_eq!(
            shell_quote("100 - avg(rate(x{mode=\"idle\"}[5m])) * 100"),
            "'100 - avg(rate(x{mode=\"idle\"}[5m])) * 100'"
        );
        assert_eq!(
            shell_quote("$(rm -rf /) `id` ; echo"),
            "'$(rm -rf /) `id` ; echo'"
        );
    }

    #[test]
    fn generates_query_commands_and_panel_commands() {
        let dashboard = imported();
        let commands = generate_commands(&dashboard);
        assert!(commands.iter().any(|c| {
            c.command
                .contains("devop-loss query --datasource 'prometheus-prod' --expr")
        }));
        assert!(
            commands
                .iter()
                .any(|c| c.command.contains("rate(node_cpu_seconds_total"))
        );
        // Memory panel is unresolved -> falls back to panel command.
        assert!(commands.iter().any(|c| c.panel_id == "memory-usage"
            && c.command == "devop-loss dashboard panel 'node-full' 'memory-usage'"));
        // Text panel is reachable through panel command.
        assert!(commands.iter().any(|c| c.panel_id == "notes"
            && c.command == "devop-loss dashboard panel 'node-full' 'notes'"));
        assert!(commands.iter().all(|c| !c.command.contains("super-secret")));
    }

    #[test]
    fn generated_script_is_safe_and_contains_no_secrets() {
        let dashboard = imported();
        let script = generate_script(&dashboard);
        assert!(script.starts_with("#!/usr/bin/env sh\nset -eu\n"));
        assert!(script.contains("# Panel: CPU Usage (cpu-usage)"));
        assert!(script.contains("devop-loss query --datasource 'prometheus-prod'"));
        assert!(!script.contains("token"));
        assert!(!script.contains("password"));
        // Every non-comment, non-empty line is a command.
        for line in script.lines() {
            if !line.is_empty() && !line.starts_with('#') && line != "set -eu" {
                assert!(line.starts_with("devop-loss "), "{line}");
            }
        }
    }

    #[test]
    fn expressions_substitute_variables_and_builtins() {
        let dashboard = Dashboard {
            name: "simple".into(),
            title: "Simple".into(),
            description: String::new(),
            uid: None,
            source: DashboardSource::Native,
            imported_at: Utc::now(),
            time_range: DashboardTimeRange::default(),
            refresh: None,
            variables: vec![],
            panels: vec![DashboardPanel {
                id: "rate".into(),
                title: "Rate".into(),
                description: None,
                kind: PanelKind::TimeSeries,
                compatibility: PanelCompatibility {
                    level: CompatibilityLevel::Supported,
                    grafana_type: "timeseries".into(),
                    notes: vec![],
                },
                grid: GridPos::default(),
                unit: None,
                decimals: None,
                datasource: Some("prom".into()),
                datasource_ref: None,
                targets: vec![PanelTarget {
                    ref_id: "A".into(),
                    expr: "rate(node_cpu_seconds_total[$__rate_interval])".into(),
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
                styling: crate::dashboard::model::PanelStyling::default(),
            }],
            datasource_mappings: BTreeMap::new(),
            original: None,
        };
        let commands = generate_commands(&dashboard);
        assert_eq!(commands.len(), 1);
        assert!(
            commands[0]
                .command
                .contains("rate(node_cpu_seconds_total[315s])")
        );
    }
}
