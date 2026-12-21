//! Normalized dashboard model, panel execution and terminal rendering.

pub mod loader;
pub mod model;
pub mod panel;
pub mod renderer;

pub use loader::{
    LoadedDashboards, load_dashboards, load_dashboards_from_dir, resolve_dashboard_dir,
};
pub use model::{
    CompatibilityLevel, CompatibilityReport, Dashboard, DashboardPanel, DashboardRangePreset,
    DashboardSource, DashboardStore, DashboardTimeRange, DashboardVariable, GridPos,
    PanelCompatibility, PanelKind, PanelRef, PanelTarget, Threshold, slugify, unique_id,
    validate_promql_basic,
};
pub use panel::{
    PanelResult, PanelState, execute_dashboard, execute_panel, format_unit_value,
    render_panel_body, resolve_expression,
};
pub use renderer::{
    panel_overview, render_dashboard_text, render_panel_detail, render_panel_section,
};
