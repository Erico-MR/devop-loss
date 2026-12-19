//! Runtime datasource registry: resolved credentials, lookup, default
//! selection and HTTP option building.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;

use crate::datasources::config::{
    AuthSummary, AuthValue, DatasourceConfig, DatasourceType, TlsConfig, resolve_auth_from_env,
};
use crate::integrations::IntegrationError;
use crate::integrations::prometheus::client::validate_http_url;
use crate::integrations::prometheus::{HttpOptions, PrometheusApi};

/// A datasource with resolved runtime settings. Secrets are never printed.
#[derive(Clone)]
pub struct ResolvedDatasource {
    pub name: String,
    pub ds_type: DatasourceType,
    pub url: String,
    pub is_default: bool,
    pub enabled: bool,
    pub access: String,
    pub timeout: Duration,
    pub connect_timeout: Duration,
    auth: AuthValue,
    auth_summary: Option<AuthSummary>,
    auth_error: Option<String>,
    headers: Vec<(String, String)>,
    tls: TlsConfig,
}

impl fmt::Debug for ResolvedDatasource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResolvedDatasource")
            .field("name", &self.name)
            .field("type", &self.ds_type)
            .field("url", &self.url)
            .field("enabled", &self.enabled)
            .field("auth", &self.auth)
            .finish()
    }
}

/// Serializable public view used by `datasource list` and `inspect`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DatasourceSummary {
    pub name: String,
    #[serde(rename = "type")]
    pub ds_type: DatasourceType,
    pub url: String,
    pub enabled: bool,
    pub is_default: bool,
    pub access: String,
    pub timeout: String,
    pub connect_timeout: String,
    pub auth: Option<AuthSummary>,
    pub headers: Vec<String>,
    pub tls_ca_file: Option<String>,
    pub tls_insecure_skip_verify: bool,
    pub credential_error: Option<String>,
}

impl ResolvedDatasource {
    pub fn from_config(config: &DatasourceConfig) -> Self {
        let (auth, auth_error) = match resolve_auth_from_env(config.auth.as_ref()) {
            Ok(auth) => (auth, None),
            Err(err) => (AuthValue::None, Some(err)),
        };
        let auth_summary = config.auth.as_ref().map(|auth| auth.summary());
        Self {
            name: config.name.trim().to_string(),
            ds_type: config.ds_type,
            url: config.url.trim().to_string(),
            is_default: config.is_default,
            enabled: config.enabled,
            access: config.access.trim().to_string(),
            timeout: config.timeout.as_duration(),
            connect_timeout: config.connect_timeout.as_duration(),
            auth,
            auth_summary,
            auth_error,
            headers: config
                .headers
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
            tls: config.tls.clone(),
        }
    }

    pub fn summary(&self) -> DatasourceSummary {
        DatasourceSummary {
            name: self.name.clone(),
            ds_type: self.ds_type,
            url: self.url.clone(),
            enabled: self.enabled,
            is_default: self.is_default,
            access: self.access.clone(),
            timeout: format_duration(self.timeout),
            connect_timeout: format_duration(self.connect_timeout),
            auth: self.auth_summary.clone(),
            headers: self.headers.iter().map(|(key, _)| key.clone()).collect(),
            tls_ca_file: self.tls.ca_file.as_ref().map(|p| p.display().to_string()),
            tls_insecure_skip_verify: self.tls.insecure_skip_verify,
            credential_error: self.auth_error.clone(),
        }
    }

    pub fn has_credential_error(&self) -> bool {
        self.auth_error.is_some()
    }

    pub fn http_options(&self) -> Result<HttpOptions, IntegrationError> {
        if !self.enabled {
            return Err(IntegrationError::config(format!(
                "datasource `{}` is disabled",
                self.name
            )));
        }
        if let Some(err) = &self.auth_error {
            return Err(IntegrationError::config(format!(
                "cannot resolve credentials for datasource `{}`: {err}",
                self.name
            )));
        }
        let base_url = validate_http_url(&self.url)?;
        Ok(HttpOptions {
            base_url,
            timeout: self.timeout,
            connect_timeout: self.connect_timeout,
            auth: self.auth.clone(),
            headers: self.headers.clone(),
            tls: self.tls.clone(),
        })
    }

    pub fn api(&self) -> Result<PrometheusApi, IntegrationError> {
        PrometheusApi::new(&self.http_options()?)
    }
}

fn format_duration(duration: Duration) -> String {
    let ms = duration.as_millis();
    if ms.is_multiple_of(1000) {
        format!("{}s", ms / 1000)
    } else {
        format!("{ms}ms")
    }
}

/// All configured datasources, in configuration order.
#[derive(Debug, Clone, Default)]
pub struct DatasourceRegistry {
    datasources: Vec<ResolvedDatasource>,
}

impl DatasourceRegistry {
    pub fn from_config(configs: &[DatasourceConfig]) -> Self {
        Self {
            datasources: configs
                .iter()
                .map(ResolvedDatasource::from_config)
                .collect(),
        }
    }

    pub fn from_shared(registry: &Arc<Self>) -> Self {
        registry.as_ref().clone()
    }

    pub fn datasources(&self) -> &[ResolvedDatasource] {
        &self.datasources
    }

    pub fn is_empty(&self) -> bool {
        self.datasources.is_empty()
    }

    pub fn len(&self) -> usize {
        self.datasources.len()
    }

    pub fn get(&self, name: &str) -> Option<&ResolvedDatasource> {
        let name = name.trim();
        self.datasources.iter().find(|ds| ds.name == name)
    }

    pub fn names(&self) -> Vec<String> {
        self.datasources.iter().map(|ds| ds.name.clone()).collect()
    }

    pub fn default_datasource(&self) -> Option<&ResolvedDatasource> {
        let enabled = || self.datasources.iter().filter(|ds| ds.enabled);
        if let Some(ds) = enabled().find(|ds| ds.is_default) {
            return Some(ds);
        }
        let candidates: Vec<&ResolvedDatasource> = enabled().collect();
        if candidates.len() == 1 {
            candidates.into_iter().next()
        } else {
            None
        }
    }

    /// Resolves an explicit name or the default datasource.
    pub fn resolve(
        &self,
        requested: Option<&str>,
    ) -> Result<&ResolvedDatasource, IntegrationError> {
        if let Some(name) = requested.map(str::trim).filter(|name| !name.is_empty()) {
            return self.get(name).ok_or_else(|| {
                IntegrationError::not_found(format!(
                    "datasource `{name}` not found (configured: {})",
                    if self.datasources.is_empty() {
                        "none".to_string()
                    } else {
                        self.names().join(", ")
                    }
                ))
            });
        }
        if let Some(ds) = self
            .datasources
            .iter()
            .find(|ds| ds.enabled && ds.is_default)
        {
            return Ok(ds);
        }
        let enabled: Vec<&ResolvedDatasource> =
            self.datasources.iter().filter(|ds| ds.enabled).collect();
        match enabled.len() {
            0 => Err(IntegrationError::not_found(
                "no datasource is configured; add one with `devop-loss datasource add`",
            )),
            1 => Ok(enabled[0]),
            _ => Err(IntegrationError::config(format!(
                "no default datasource is set; pass --datasource <name> or run `devop-loss datasource set-default <name>` (configured: {})",
                self.names().join(", ")
            ))),
        }
    }

    /// Raw exporter settings, keyed by name, for exporter managed-by checks.
    pub fn has_enabled(&self, name: &str) -> bool {
        self.get(name).is_some_and(|ds| ds.enabled)
    }
}

/// Builds a lookup map from datasource configuration (for diagnostics).
pub fn datasource_index(registry: &DatasourceRegistry) -> BTreeMap<String, usize> {
    registry
        .datasources
        .iter()
        .enumerate()
        .map(|(index, ds)| (ds.name.clone(), index))
        .collect()
}

/// Public options used by tests to avoid touching the real environment when a
/// registry is built from explicit auth values.
pub fn build_http_options(
    url: &str,
    auth: AuthValue,
    headers: Vec<(String, String)>,
    tls: TlsConfig,
    timeout: Duration,
) -> Result<HttpOptions, IntegrationError> {
    Ok(HttpOptions {
        base_url: validate_http_url(url)?,
        timeout,
        connect_timeout: Duration::from_secs(5).min(timeout),
        auth,
        headers,
        tls,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::HumanDuration;
    use crate::datasources::config::{AuthConfig, AuthType};

    fn config(name: &str, is_default: bool) -> DatasourceConfig {
        DatasourceConfig {
            name: name.into(),
            url: "http://127.0.0.1:9090".into(),
            is_default,
            timeout: HumanDuration(Duration::from_secs(10)),
            connect_timeout: HumanDuration(Duration::from_secs(5)),
            ..DatasourceConfig::default()
        }
    }

    #[test]
    fn resolves_default_and_named_datasources() {
        let mut prod = config("prod", false);
        prod.headers.insert("X-Tenant".into(), "blue".into());
        let registry = DatasourceRegistry::from_config(&[config("staging", false), prod]);
        assert!(registry.resolve(None).is_err());
        let resolved = registry.resolve(Some("prod")).unwrap();
        assert_eq!(resolved.name, "prod");
        assert_eq!(resolved.summary().headers, vec!["X-Tenant".to_string()]);
        let err = registry.resolve(Some("missing")).unwrap_err();
        assert!(err.to_string().contains("prod") && err.to_string().contains("staging"));

        let registry = DatasourceRegistry::from_config(&[config("single", false)]);
        assert_eq!(registry.resolve(None).unwrap().name, "single");

        let registry =
            DatasourceRegistry::from_config(&[config("prod", false), config("default", true)]);
        assert_eq!(registry.resolve(None).unwrap().name, "default");
    }

    #[test]
    fn missing_secret_env_is_reported_without_leaking() {
        let mut ds = config("secure", true);
        ds.auth = Some(AuthConfig {
            auth_type: AuthType::Bearer,
            token_env: Some("DEVOP_LOSS_TEST_MISSING_TOKEN_VAR".into()),
            ..AuthConfig::default()
        });
        let registry = DatasourceRegistry::from_config(&[ds]);
        let resolved = registry.get("secure").unwrap();
        assert!(resolved.has_credential_error());
        let err = resolved.http_options().unwrap_err();
        assert!(
            err.to_string()
                .contains("DEVOP_LOSS_TEST_MISSING_TOKEN_VAR")
        );
        let summary = resolved.summary();
        assert!(summary.credential_error.is_some());
        assert_eq!(summary.auth.unwrap().auth_type, AuthType::Bearer);
    }

    #[test]
    fn disabled_datasources_are_not_used() {
        let mut ds = config("off", true);
        ds.enabled = false;
        let registry = DatasourceRegistry::from_config(&[ds]);
        assert!(registry.resolve(None).is_err());
        let err = registry.get("off").unwrap().http_options().unwrap_err();
        assert!(err.to_string().contains("disabled"));
    }
}
