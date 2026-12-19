//! Exporter registry: configuration lookup, direct/Prometheus mode split and
//! duplicate-target detection.

use std::collections::BTreeMap;
use std::fmt;
use std::time::Duration;

use serde::Serialize;

use crate::core::error::redact_text;
use crate::datasources::config::{AuthSummary, ExporterConfig};
use crate::datasources::registry::DatasourceRegistry;
use crate::integrations::IntegrationError;
use crate::integrations::exporters::adapters::{AdapterRegistry, ExporterAdapterInfo};
use crate::integrations::exporters::scraper::{ScrapeOutcome, scrape_endpoint};

/// How an exporter gets its metrics: scraped directly by devop-loss or
/// already collected by a Prometheus datasource.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ExporterMode {
    Direct,
    Prometheus,
    Disabled,
}

impl ExporterMode {
    pub fn label(self) -> &'static str {
        match self {
            ExporterMode::Direct => "direct",
            ExporterMode::Prometheus => "prometheus",
            ExporterMode::Disabled => "disabled",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ExporterSummary {
    pub name: String,
    #[serde(rename = "type")]
    pub exporter_type: String,
    pub url: String,
    pub enabled: bool,
    pub mode: ExporterMode,
    pub managed_by_datasource: Option<String>,
    pub scrape_interval: String,
    pub scrape_timeout: String,
    pub adapter: Option<ExporterAdapterInfo>,
    pub auth: Option<AuthSummary>,
    pub credential_error: Option<String>,
}

#[derive(Clone)]
struct ResolvedExporter {
    config: ExporterConfig,
    auth_summary: Option<AuthSummary>,
    credential_error: Option<String>,
}

impl fmt::Debug for ResolvedExporter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResolvedExporter")
            .field("name", &self.config.name)
            .field("url", &self.config.url)
            .finish()
    }
}

impl ResolvedExporter {
    fn mode(&self) -> ExporterMode {
        if !self.config.enabled {
            ExporterMode::Disabled
        } else if self.config.managed_by_datasource.is_some() {
            ExporterMode::Prometheus
        } else {
            ExporterMode::Direct
        }
    }
}

pub struct ExporterRegistry {
    exporters: Vec<ResolvedExporter>,
    adapters: AdapterRegistry,
}

impl fmt::Debug for ExporterRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExporterRegistry")
            .field("exporters", &self.names())
            .finish()
    }
}

impl Default for ExporterRegistry {
    fn default() -> Self {
        Self::from_config(&[], &DatasourceRegistry::default())
    }
}

impl ExporterRegistry {
    pub fn from_config(exporters: &[ExporterConfig], datasources: &DatasourceRegistry) -> Self {
        let resolved = exporters
            .iter()
            .map(|config| {
                let credential_error = match config.auth.as_ref() {
                    Some(auth) => {
                        crate::datasources::config::resolve_auth_from_env(Some(auth)).err()
                    }
                    None => None,
                };
                if let Some(datasource) = &config.managed_by_datasource
                    && !datasources.get(datasource).is_some_and(|ds| ds.enabled)
                {
                    // Reported at scrape time through the generic error path.
                }
                ResolvedExporter {
                    auth_summary: config.auth.as_ref().map(|auth| auth.summary()),
                    credential_error,
                    config: config.clone(),
                }
            })
            .collect();
        Self {
            exporters: resolved,
            adapters: AdapterRegistry::with_builtins(),
        }
    }

    pub fn adapters(&self) -> &AdapterRegistry {
        &self.adapters
    }

    pub fn names(&self) -> Vec<String> {
        self.exporters
            .iter()
            .map(|e| e.config.name.clone())
            .collect()
    }

    pub fn is_empty(&self) -> bool {
        self.exporters.is_empty()
    }

    pub fn len(&self) -> usize {
        self.exporters.len()
    }

    fn find(&self, name: &str) -> Option<&ResolvedExporter> {
        let name = name.trim();
        self.exporters
            .iter()
            .find(|exporter| exporter.config.name.trim() == name)
    }

    pub fn summary(&self, name: &str) -> Option<ExporterSummary> {
        let exporter = self.find(name)?;
        Some(self.summarize(exporter))
    }

    fn summarize(&self, exporter: &ResolvedExporter) -> ExporterSummary {
        let declared = self
            .adapters
            .get(&exporter.config.exporter_type)
            .or_else(|| {
                let trimmed = exporter.config.exporter_type.trim().to_ascii_lowercase();
                (trimmed == "prometheus-exporter" || trimmed == "auto")
                    .then(|| self.adapters.get("custom"))
                    .flatten()
            })
            .map(|adapter| adapter.info());
        ExporterSummary {
            name: exporter.config.name.clone(),
            exporter_type: exporter.config.exporter_type.clone(),
            url: exporter.config.url.clone(),
            enabled: exporter.config.enabled,
            mode: exporter.mode(),
            managed_by_datasource: exporter.config.managed_by_datasource.clone(),
            scrape_interval: exporter.config.scrape_interval.to_string(),
            scrape_timeout: exporter.config.scrape_timeout.to_string(),
            adapter: declared,
            auth: exporter.auth_summary.clone(),
            credential_error: exporter.credential_error.clone(),
        }
    }

    pub fn list(&self) -> Vec<ExporterSummary> {
        self.exporters.iter().map(|e| self.summarize(e)).collect()
    }

    /// Endpoints configured more than once (normalized URL), reported by
    /// `exporter list`/`inspect` to prevent duplicate scrapes.
    pub fn duplicate_targets(&self) -> BTreeMap<String, Vec<String>> {
        let mut by_url: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for exporter in &self.exporters {
            let normalized = exporter
                .config
                .url
                .trim()
                .trim_end_matches('/')
                .to_ascii_lowercase();
            by_url
                .entry(normalized)
                .or_default()
                .push(exporter.config.name.clone());
        }
        by_url.retain(|_, names| names.len() > 1);
        by_url
    }

    /// Scrapes one exporter directly. Exporters managed by a Prometheus
    /// datasource are refused unless `direct` is true.
    pub fn scrape(
        &self,
        name: &str,
        direct: bool,
        datasources: &DatasourceRegistry,
    ) -> Result<ScrapeOutcome, IntegrationError> {
        let exporter = self
            .find(name)
            .ok_or_else(|| IntegrationError::not_found(format!("exporter `{name}` not found")))?;
        if !exporter.config.enabled {
            return Err(IntegrationError::config(format!(
                "exporter `{name}` is disabled"
            )));
        }
        if let Some(datasource) = &exporter.config.managed_by_datasource
            && !datasource.trim().is_empty()
            && !direct
        {
            if !datasources.has_enabled(datasource) {
                return Err(IntegrationError::config(format!(
                    "exporter `{name}` is managed by datasource `{datasource}` which is not enabled; add/enable the datasource or pass --direct"
                )));
            }
            return Err(IntegrationError::config(format!(
                "exporter `{name}` is managed by datasource `{datasource}`; query it through the datasource instead of scraping it twice (pass --direct to scrape anyway)"
            )));
        }
        if let Some(err) = &exporter.credential_error {
            return Err(IntegrationError::config(redact_text(&format!(
                "cannot resolve credentials for exporter `{name}`: {err}"
            ))));
        }
        Ok(scrape_endpoint(&exporter.config, &self.adapters))
    }

    /// Interval used to schedule direct scrapes for one exporter.
    pub fn scrape_interval(&self, name: &str) -> Option<Duration> {
        self.find(name)
            .map(|exporter| exporter.config.scrape_interval.as_duration())
    }

    pub fn summary_interval(&self, summary: &ExporterSummary) -> Duration {
        self.find(&summary.name)
            .map(|exporter| exporter.config.scrape_interval.as_duration())
            .unwrap_or_else(|| Duration::from_secs(15))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::datasources::config::DatasourceConfig;

    fn datasource_registry() -> DatasourceRegistry {
        DatasourceRegistry::from_config(&[DatasourceConfig {
            name: "prom".into(),
            url: "http://127.0.0.1:9090".into(),
            ..DatasourceConfig::default()
        }])
    }

    fn exporters() -> Vec<ExporterConfig> {
        vec![
            ExporterConfig {
                name: "node".into(),
                exporter_type: "node-exporter".into(),
                url: "http://127.0.0.1:9100/metrics".into(),
                ..ExporterConfig::default()
            },
            ExporterConfig {
                name: "redis".into(),
                exporter_type: "prometheus-exporter".into(),
                url: "http://127.0.0.1:9121/metrics".into(),
                managed_by_datasource: Some("prom".into()),
                ..ExporterConfig::default()
            },
            ExporterConfig {
                name: "node-copy".into(),
                exporter_type: "prometheus-exporter".into(),
                url: "http://127.0.0.1:9100/metrics/".into(),
                ..ExporterConfig::default()
            },
        ]
    }

    #[test]
    fn lists_exporters_and_modes() {
        let registry = ExporterRegistry::from_config(&exporters(), &datasource_registry());
        let list = registry.list();
        assert_eq!(list.len(), 3);
        assert_eq!(list[0].mode, ExporterMode::Direct);
        assert_eq!(list[0].adapter.as_ref().unwrap().id, "node-exporter");
        assert_eq!(list[1].mode, ExporterMode::Prometheus);
        assert_eq!(list[1].adapter.as_ref().unwrap().id, "custom");
        assert_eq!(registry.summary("node").unwrap().scrape_interval, "15s");
    }

    #[test]
    fn refuses_duplicate_scrape_when_managed_by_prometheus() {
        let datasources = datasource_registry();
        let registry = ExporterRegistry::from_config(&exporters(), &datasources);
        let err = registry.scrape("redis", false, &datasources).unwrap_err();
        assert!(err.to_string().contains("managed by datasource `prom`"));
        assert!(err.to_string().contains("--direct"));
        let err = registry.scrape("missing", false, &datasources).unwrap_err();
        assert!(err.to_string().contains("not found"));
    }

    #[test]
    fn detects_duplicate_targets() {
        let registry = ExporterRegistry::from_config(&exporters(), &datasource_registry());
        let duplicates = registry.duplicate_targets();
        assert_eq!(duplicates.len(), 1);
        let names = duplicates.values().next().unwrap();
        assert_eq!(names, &vec!["node".to_string(), "node-copy".to_string()]);
    }

    #[test]
    fn reports_missing_secret_env_for_exporter() {
        let configs = vec![ExporterConfig {
            name: "secure".into(),
            url: "http://127.0.0.1:9100/metrics".into(),
            auth: Some(crate::datasources::config::AuthConfig {
                auth_type: crate::datasources::config::AuthType::Bearer,
                token_env: Some("DEVOP_LOSS_TEST_EXPORTER_TOKEN".into()),
                ..crate::datasources::config::AuthConfig::default()
            }),
            ..ExporterConfig::default()
        }];
        let datasources = DatasourceRegistry::default();
        let registry = ExporterRegistry::from_config(&configs, &datasources);
        let summary = registry.summary("secure").unwrap();
        assert!(summary.credential_error.is_some());
        let err = registry.scrape("secure", false, &datasources).unwrap_err();
        assert!(err.to_string().contains("DEVOP_LOSS_TEST_EXPORTER_TOKEN"));
    }
}
