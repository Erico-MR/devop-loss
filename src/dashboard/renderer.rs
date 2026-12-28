//! Plain-text dashboard rendering used by non-interactive CLI commands.
//! Layout follows the Grafana grid order (top-to-bottom, left-to-right).

use crate::dashboard::model::{Dashboard, DashboardPanel};
use crate::dashboard::panel::{PanelResult, PanelState, panel_summary, render_panel_body};
use crate::format::truncate;

/// Renders one panel as a box-less section for `dashboard show` / `panel`.
pub fn render_panel_section(
    panel: &DashboardPanel,
    result: Option<&PanelResult>,
    width: usize,
    unicode: bool,
) -> String {
    let mut out = String::new();
    let header = format!(
        "{} [{}] ({}){}",
        panel.title,
        panel.kind.label(),
        panel
            .datasource
            .as_deref()
            .unwrap_or(panel.datasource_ref.as_deref().unwrap_or("unresolved")),
        if panel.requires_configuration {
            " — requires configuration"
        } else {
            ""
        }
    );
    out.push_str(&truncate(&header, width));
    out.push('\n');
    match result {
        Some(result) => {
            let body_width = width.saturating_sub(2).max(8);
            let lines = render_panel_body(panel, result, body_width, 12, unicode);
            for line in lines {
                out.push_str("  ");
                out.push_str(&line);
                out.push('\n');
            }
            if !result.warnings.is_empty() {
                out.push_str(&format!("  warning: {}\n", result.warnings.join("; ")));
            }
        }
        None => {
            if let Some(expr) = panel.primary_expr() {
                out.push_str(&format!(
                    "  expr: {}\n",
                    truncate(expr, width.saturating_sub(8))
                ));
            }
            out.push_str("  (not executed)\n");
        }
    }
    out
}

/// Renders a complete dashboard as plain text.
pub fn render_dashboard_text(
    dashboard: &Dashboard,
    results: &[PanelResult],
    width: usize,
    unicode: bool,
) -> String {
    let mut out = String::new();
    out.push_str(&format!("{} ({})\n", dashboard.title, dashboard.name));
    if !dashboard.description.is_empty() {
        out.push_str(&format!("{}\n", dashboard.description));
    }
    out.push_str(&format!(
        "Time range: {} → {} · Refresh: {} · Source: {}\n",
        dashboard.time_range.from,
        dashboard.time_range.to,
        dashboard.refresh.as_deref().unwrap_or("manual"),
        match dashboard.source {
            crate::dashboard::model::DashboardSource::Grafana => "grafana",
            crate::dashboard::model::DashboardSource::Native => "native",
        }
    ));
    if !dashboard.variables.is_empty() {
        let vars: Vec<String> = dashboard
            .variables
            .iter()
            .map(|variable| format!("${}={}", variable.name, variable.value()))
            .collect();
        out.push_str(&format!("Variables: {}\n", vars.join("  ")));
    }
    let compatibility = dashboard.compatibility();
    out.push_str(&format!(
        "Panels: {} (supported {} · partial {} · unsupported {})\n",
        compatibility.total_panels,
        compatibility.imported.len(),
        compatibility.partial.len(),
        compatibility.unsupported.len()
    ));
    out.push('\n');
    for panel in dashboard.ordered_panels() {
        let result = results.iter().find(|r| r.panel_id == panel.id);
        out.push_str(&render_panel_section(panel, result, width, unicode));
        out.push('\n');
    }
    out
}

/// One-line summary of every panel for `dashboard list` or TUI headers.
pub fn panel_overview(dashboard: &Dashboard, results: &[PanelResult]) -> String {
    dashboard
        .ordered_panels()
        .into_iter()
        .map(|panel| {
            let result = results.iter().find(|r| r.panel_id == panel.id);
            let value = panel_summary(panel, result);
            format!("{}={}", panel.id, value)
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Text used by `dashboard panel --inspect` / TUI detail overlay.
pub fn render_panel_detail(panel: &DashboardPanel, result: Option<&PanelResult>) -> Vec<String> {
    let mut lines = Vec::new();
    lines.push(format!("Panel: {} ({})", panel.title, panel.id));
    lines.push(format!(
        "Grafana type: {} · Native kind: {} · Compatibility: {}",
        panel.compatibility.grafana_type,
        panel.kind.label(),
        panel.compatibility.level.label()
    ));
    if let Some(description) = &panel.description {
        lines.push(format!("Description: {description}"));
    }
    lines.push(format!(
        "Grid: x={} y={} w={} h={}",
        panel.grid.x, panel.grid.y, panel.grid.w, panel.grid.h
    ));
    lines.push(format!(
        "Datasource: {}",
        panel
            .datasource
            .as_deref()
            .unwrap_or(panel.datasource_ref.as_deref().unwrap_or("unresolved"))
    ));
    if let Some(unit) = &panel.unit {
        lines.push(format!("Unit: {unit}"));
    }
    if let Some(repeat) = &panel.repeat {
        lines.push(format!("Repeat: ${repeat}"));
    }
    for target in &panel.targets {
        lines.push(format!(
            "Query {}: {}{}",
            target.ref_id,
            target.expr,
            if target.hidden { " (hidden)" } else { "" }
        ));
        if let Some(legend) = &target.legend {
            lines.push(format!("  legend: {legend}"));
        }
    }
    for threshold in &panel.thresholds {
        lines.push(format!(
            "Threshold: {} {}",
            threshold
                .value
                .map(|v| v.to_string())
                .unwrap_or_else(|| "-".into()),
            threshold.color.as_deref().unwrap_or("")
        ));
    }
    for mapping in &panel.value_mappings {
        lines.push(format!("Value mapping: {mapping}"));
    }
    for transformation in &panel.transformations {
        lines.push(format!("Transformation: {transformation}"));
    }
    for note in &panel.compatibility.notes {
        lines.push(format!("Note: {note}"));
    }
    for unsupported in &panel.unsupported {
        lines.push(format!("Unsupported: {unsupported}"));
    }
    if let Some(result) = result {
        lines.push(format!(
            "Result: {} · datasource {} · {} ms",
            result.state.label(),
            result.datasource.as_deref().unwrap_or("-"),
            result.duration_ms
        ));
        if let Some(error) = &result.error {
            lines.push(format!("Error: {error}"));
        }
        if let Some(data) = &result.result {
            lines.push(format!(
                "Data: {} sample(s), {} series, result type {}",
                data.samples.len(),
                data.series.len(),
                data.kind.label()
            ));
        }
    } else {
        lines.push(format!("Result: {}", PanelState::Pending.label()));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dashboard::model::{
        DashboardPanel, DashboardSource, DashboardTimeRange, GridPos, PanelCompatibility,
        PanelKind, PanelTarget,
    };
    use crate::dashboard::panel::PanelResult;
    use crate::integrations::prometheus::QueryResult;
    use chrono::Utc;

    fn dashboard() -> Dashboard {
        Dashboard {
            name: "node".into(),
            title: "Node".into(),
            description: "desc".into(),
            uid: None,
            source: DashboardSource::Grafana,
            imported_at: Utc::now(),
            time_range: DashboardTimeRange::default(),
            refresh: Some("30s".into()),
            variables: vec![],
            panels: vec![DashboardPanel {
                id: "cpu".into(),
                title: "CPU".into(),
                description: None,
                kind: PanelKind::Stat,
                compatibility: PanelCompatibility {
                    level: crate::dashboard::model::CompatibilityLevel::Supported,
                    grafana_type: "stat".into(),
                    notes: vec![],
                },
                grid: GridPos::default(),
                unit: Some("percent".into()),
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
                styling: crate::dashboard::model::PanelStyling::default(),
            }],
            datasource_mappings: Default::default(),
            original: None,
        }
    }

    #[test]
    fn renders_dashboard_and_panel_details() {
        let dashboard = dashboard();
        let text = render_dashboard_text(&dashboard, &[], 80, true);
        assert!(text.contains("Node (node)"));
        assert!(text.contains("Time range: now-1h"));
        assert!(!text.contains("exec:"));
        assert!(text.contains("expr: up"));
        let panel = &dashboard.panels[0];
        let details = render_panel_detail(panel, None).join("\n");
        assert!(details.contains("Query A: up"));
        assert!(details.contains("Result: pending"));

        let result = PanelResult {
            panel_id: "cpu".into(),
            panel_title: "CPU".into(),
            state: PanelState::Success,
            result: Some(QueryResult::default()),
            ..PanelResult::default()
        };
        let text = render_dashboard_text(&dashboard, std::slice::from_ref(&result), 80, true);
        assert!(text.contains("No data returned"));
        let details = render_panel_detail(panel, Some(&result)).join("\n");
        assert!(!details.contains("1 sample"));
        assert!(details.contains("0 sample(s)"));
        assert!(panel_overview(&dashboard, &[result]).contains("cpu="));
    }
}
