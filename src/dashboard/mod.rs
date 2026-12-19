//! Normalized dashboard model, panel execution and terminal rendering.

pub mod model;
pub mod panel;
pub mod renderer;

pub use model::{
    CompatibilityLevel, CompatibilityReport, Dashboard, DashboardPanel, DashboardRangePreset,
    DashboardSource, DashboardStore, DashboardTimeRange, DashboardVariable, GridPos, PanelKind,
    PanelRef, PanelTarget, Threshold, slugify, unique_id, validate_promql_basic,
};
pub use panel::{
    PanelResult, PanelState, execute_dashboard, execute_panel, render_panel_body,
    resolve_expression,
};
pub use renderer::{
    panel_overview, render_dashboard_text, render_panel_detail, render_panel_section,
};
