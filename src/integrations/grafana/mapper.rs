//! Grafana visualization type mapping and compatibility matrix.

use serde::Serialize;

use crate::dashboard::model::{CompatibilityLevel, PanelKind};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PanelMapping {
    pub kind: PanelKind,
    pub level: CompatibilityLevel,
    pub notes: Vec<String>,
}

/// Compatibility matrix shown by `dashboard inspect` and the docs.
pub const COMPATIBILITY_MATRIX: &[(&str, &str, &str)] = &[
    ("stat", "stat", "supported"),
    ("gauge", "gauge", "supported"),
    (
        "bargauge",
        "gauge",
        "partial: rendered as horizontal gauge bars",
    ),
    (
        "radialbar",
        "gauge",
        "partial: rendered as horizontal gauge bars",
    ),
    ("timeseries", "time_series", "supported"),
    (
        "graph",
        "time_series",
        "partial: legacy graph mapped to time series",
    ),
    (
        "trend",
        "time_series",
        "partial: trend mapped to time series",
    ),
    (
        "candlestick",
        "time_series",
        "partial: rendered as time series lines",
    ),
    ("barchart", "bar_chart", "supported"),
    ("xychart", "bar_chart", "partial: rendered as bar chart"),
    ("piechart", "pie_chart", "supported"),
    (
        "singlestat",
        "stat",
        "partial: legacy single stat rendered as a stat tile",
    ),
    (
        "histogram",
        "histogram",
        "partial: buckets rendered as bars",
    ),
    ("table", "table", "supported"),
    (
        "table-old",
        "table",
        "partial: legacy table rendered as a terminal table",
    ),
    (
        "heatmap",
        "heatmap",
        "partial: rendered as terminal heat strips",
    ),
    ("logs", "logs", "partial: log stream summary"),
    ("text", "text", "supported"),
    ("state-timeline", "state_timeline", "supported"),
    (
        "status-history",
        "state_timeline",
        "partial: rendered as state timeline",
    ),
    (
        "nodeGraph",
        "unsupported",
        "unsupported: values are listed instead",
    ),
    (
        "sankey",
        "unsupported",
        "unsupported: values are listed instead",
    ),
    (
        "geomap",
        "unsupported",
        "unsupported: values are listed instead",
    ),
    (
        "canvas",
        "unsupported",
        "unsupported: values are listed instead",
    ),
];

/// Maps one Grafana panel type to the native visualization kind.
pub fn map_panel_type(raw: &str) -> PanelMapping {
    let normalized = raw.trim().to_ascii_lowercase();
    let (kind, level, note): (PanelKind, CompatibilityLevel, Option<String>) =
        match normalized.as_str() {
            "stat" => (PanelKind::Stat, CompatibilityLevel::Supported, None),
            "gauge" => (PanelKind::Gauge, CompatibilityLevel::Supported, None),
            "bargauge" => (
                PanelKind::Gauge,
                CompatibilityLevel::Partial,
                Some("bargauge is rendered as horizontal gauge bars".to_string()),
            ),
            "radialbar" => (
                PanelKind::Gauge,
                CompatibilityLevel::Partial,
                Some("radialbar is rendered as horizontal gauge bars".to_string()),
            ),
            "timeseries" => (PanelKind::TimeSeries, CompatibilityLevel::Supported, None),
            "graph" => (
                PanelKind::TimeSeries,
                CompatibilityLevel::Partial,
                Some("legacy graph is mapped to time series".to_string()),
            ),
            "trend" => (
                PanelKind::TimeSeries,
                CompatibilityLevel::Partial,
                Some("trend is mapped to time series".to_string()),
            ),
            "candlestick" => (
                PanelKind::TimeSeries,
                CompatibilityLevel::Partial,
                Some("candlestick is rendered as time series lines".to_string()),
            ),
            "barchart" => (PanelKind::BarChart, CompatibilityLevel::Supported, None),
            "xychart" => (
                PanelKind::BarChart,
                CompatibilityLevel::Partial,
                Some("xychart is rendered as a bar chart".to_string()),
            ),
            "piechart" => (PanelKind::PieChart, CompatibilityLevel::Supported, None),
            "singlestat" => (
                PanelKind::Stat,
                CompatibilityLevel::Partial,
                Some("legacy singlestat is rendered as a stat tile".to_string()),
            ),
            "histogram" => (
                PanelKind::Histogram,
                CompatibilityLevel::Partial,
                Some("histogram buckets are rendered as bars".to_string()),
            ),
            "table" => (PanelKind::Table, CompatibilityLevel::Supported, None),
            "table-old" => (
                PanelKind::Table,
                CompatibilityLevel::Partial,
                Some("legacy table is rendered as a terminal table".to_string()),
            ),
            "heatmap" => (
                PanelKind::Heatmap,
                CompatibilityLevel::Partial,
                Some("heatmap is rendered as terminal heat strips".to_string()),
            ),
            "logs" => (
                PanelKind::Logs,
                CompatibilityLevel::Partial,
                Some("logs are rendered as a stream summary".to_string()),
            ),
            "text" => (PanelKind::Text, CompatibilityLevel::Supported, None),
            "state-timeline" => (
                PanelKind::StateTimeline,
                CompatibilityLevel::Supported,
                None,
            ),
            "status-history" => (
                PanelKind::StateTimeline,
                CompatibilityLevel::Partial,
                Some("status history is rendered as a state timeline".to_string()),
            ),
            "row" => (
                PanelKind::Text,
                CompatibilityLevel::Partial,
                Some("row container mapped to a text panel".to_string()),
            ),
            "" => (
                PanelKind::Unsupported,
                CompatibilityLevel::Unsupported,
                Some("panel has no visualization type".to_string()),
            ),
            _ => (
                PanelKind::Unsupported,
                CompatibilityLevel::Unsupported,
                Some(format!(
                    "unsupported visualization `{}`: values are listed instead",
                    raw.trim()
                )),
            ),
        };
    PanelMapping {
        kind,
        level,
        notes: note.into_iter().collect(),
    }
}

/// Alias kept for callers that want the mapping with notes included.
pub fn map_panel_type_detailed(raw: &str) -> PanelMapping {
    map_panel_type(raw)
}

/// Grafana type used when exporting a native panel outside a preserved
/// original document.
pub fn grafana_type_for(kind: PanelKind) -> &'static str {
    kind.to_grafana()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_supported_and_partial_visualizations() {
        let ts = map_panel_type("timeseries");
        assert_eq!(ts.kind, PanelKind::TimeSeries);
        assert_eq!(ts.level, CompatibilityLevel::Supported);

        let gauge = map_panel_type("bargauge");
        assert_eq!(gauge.kind, PanelKind::Gauge);
        assert_eq!(gauge.level, CompatibilityLevel::Partial);
        assert!(!gauge.notes.is_empty());

        assert_eq!(map_panel_type("stat").kind, PanelKind::Stat);
        assert_eq!(map_panel_type("gauge").kind, PanelKind::Gauge);
        assert_eq!(map_panel_type("radialbar").kind, PanelKind::Gauge);
        assert_eq!(map_panel_type("barchart").kind, PanelKind::BarChart);
        assert_eq!(map_panel_type("piechart").kind, PanelKind::PieChart);
        assert_eq!(
            map_panel_type("piechart").level,
            CompatibilityLevel::Supported
        );
        assert_eq!(map_panel_type("histogram").kind, PanelKind::Histogram);
        assert_eq!(map_panel_type("table").kind, PanelKind::Table);
        assert_eq!(map_panel_type("heatmap").kind, PanelKind::Heatmap);
        assert_eq!(map_panel_type("logs").kind, PanelKind::Logs);
        assert_eq!(map_panel_type("text").kind, PanelKind::Text);
        assert_eq!(
            map_panel_type("state-timeline").kind,
            PanelKind::StateTimeline
        );
    }

    #[test]
    fn reports_unsupported_visualizations_without_discarding_them() {
        let node = map_panel_type_detailed("nodeGraph");
        assert_eq!(node.kind, PanelKind::Unsupported);
        assert_eq!(node.level, CompatibilityLevel::Unsupported);
        assert!(node.notes[0].contains("nodeGraph"));

        let unknown = map_panel_type_detailed("custom-chart");
        assert_eq!(unknown.level, CompatibilityLevel::Unsupported);
        assert!(unknown.notes[0].contains("custom-chart"));

        let empty = map_panel_type("");
        assert_eq!(empty.level, CompatibilityLevel::Unsupported);
    }

    #[test]
    fn compatibility_matrix_covers_every_mapped_kind() {
        for (grafana_type, _, _) in COMPATIBILITY_MATRIX {
            let mapping = map_panel_type(grafana_type);
            assert!(
                mapping.kind != PanelKind::Unsupported
                    || mapping.level == CompatibilityLevel::Unsupported,
                "{grafana_type}"
            );
        }
        assert_eq!(grafana_type_for(PanelKind::TimeSeries), "timeseries");
    }
}
