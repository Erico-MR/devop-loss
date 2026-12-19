//! Prometheus-compatible HTTP API integration.

pub mod api;
pub mod client;
pub mod models;
pub mod query;

pub use api::{HealthInfo, PrometheusApi};
pub use client::{HttpOptions, PrometheusClient};
pub use models::{
    BuildInfo, MetricMetadata, PrometheusSample, PrometheusSeries, QueryResult, QueryResultKind,
    RuleGroupInfo, RuleInfo, SeriesPoint, TargetInfo,
};
pub use query::{TimeRange, parse_step, parse_time};
