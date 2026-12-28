//! Datasource configuration, registry and Grafana reference resolution.

pub mod config;
pub mod connection;
pub mod registry;
pub mod resolver;

pub use config::{
    AuthConfig, AuthSummary, AuthType, AuthValue, DatasourceConfig, DatasourceType, ExporterConfig,
    TlsConfig,
};
pub use registry::{DatasourceRegistry, DatasourceSummary, ResolvedDatasource};
pub use resolver::{DatasourceResolver, Resolution};
