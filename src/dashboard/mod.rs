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
    DashboardSource, DashboardStore, DashboardTimeRange, DashboardVariable, FieldOverride, GridPos,
    PanelCompatibility, PanelKind, PanelRef, PanelStyling, PanelTarget, Threshold,
    TransformationSpec, ValueMappingSpec, is_supported_transformation, slugify, unique_id,
    validate_promql_basic,
};
pub use panel::{
    PanelResult, PanelState, ResolvedField, apply_value_mappings, execute_dashboard, execute_panel,
    format_unit_value, panel_calc, populate_query_variables, reduce_values, render_panel_body,
    resolve_expression, resolve_expression_range, resolve_field, resolve_sample_field,
    resolve_series_field, series_calc_value, threshold_color,
};
pub use renderer::{
    panel_overview, render_dashboard_text, render_panel_detail, render_panel_section,
};
