//! Datasource and exporter configuration types, validation, and secret
//! resolution (`*_env` references read from the process environment).

use std::collections::BTreeMap;
use std::env;
use std::fmt;
use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::config::HumanDuration;
use crate::integrations::prometheus::client::validate_http_url;

fn default_access() -> String {
    "proxy".to_string()
}

fn default_http_timeout() -> HumanDuration {
    HumanDuration(Duration::from_secs(10))
}

fn default_connect_timeout() -> HumanDuration {
    HumanDuration(Duration::from_secs(5))
}

fn default_scrape_interval() -> HumanDuration {
    HumanDuration(Duration::from_secs(15))
}

fn default_scrape_timeout() -> HumanDuration {
    HumanDuration(Duration::from_secs(5))
}

fn default_exporter_type() -> String {
    "prometheus-exporter".to_string()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DatasourceType {
    #[default]
    Prometheus,
}

impl DatasourceType {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "prometheus" | "prometheus-compatible" => Ok(DatasourceType::Prometheus),
            other => Err(format!(
                "unsupported datasource type `{other}` (supported: prometheus)"
            )),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            DatasourceType::Prometheus => "prometheus",
        }
    }
}

impl fmt::Display for DatasourceType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// TLS options. Verification is enabled by default; a custom CA file can be
/// provided, and insecure mode requires an explicit opt-in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct TlsConfig {
    pub ca_file: Option<PathBuf>,
    pub insecure_skip_verify: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AuthType {
    #[default]
    None,
    Basic,
    Bearer,
}

impl AuthType {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "none" | "" => Ok(AuthType::None),
            "basic" => Ok(AuthType::Basic),
            "bearer" => Ok(AuthType::Bearer),
            other => Err(format!(
                "unsupported auth type `{other}` (use none, basic or bearer)"
            )),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            AuthType::None => "none",
            AuthType::Basic => "basic",
            AuthType::Bearer => "bearer",
        }
    }
}

/// Authentication block for a datasource or exporter. Secrets should be given
/// through `*_env` references; inline values are accepted but always redacted.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct AuthConfig {
    #[serde(rename = "type")]
    pub auth_type: AuthType,
    pub username: Option<String>,
    pub username_env: Option<String>,
    pub password: Option<String>,
    pub password_env: Option<String>,
    pub token: Option<String>,
    pub token_env: Option<String>,
}

impl fmt::Debug for AuthConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AuthConfig")
            .field("auth_type", &self.auth_type)
            .field("username", &self.username)
            .field("username_env", &self.username_env)
            .field("password", &self.password.as_ref().map(|_| "[REDACTED]"))
            .field("password_env", &self.password_env)
            .field("token", &self.token.as_ref().map(|_| "[REDACTED]"))
            .field("token_env", &self.token_env)
            .finish()
    }
}

/// Resolved credentials kept in memory only. `Debug` never prints secrets.
#[derive(Clone, PartialEq, Eq, Default)]
pub enum AuthValue {
    #[default]
    None,
    Basic {
        username: String,
        password: String,
    },
    Bearer(String),
}

impl fmt::Debug for AuthValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AuthValue::None => f.write_str("None"),
            AuthValue::Basic { username, .. } => {
                write!(f, "Basic {{ username: {username:?}, password: *** }}")
            }
            AuthValue::Bearer(_) => f.write_str("Bearer(***)"),
        }
    }
}

/// Public, serializable description of the auth configuration (no secrets).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AuthSummary {
    #[serde(rename = "type")]
    pub auth_type: AuthType,
    pub username: Option<String>,
    pub secret_source: Option<String>,
}

impl AuthValue {
    pub fn is_none(&self) -> bool {
        matches!(self, AuthValue::None)
    }
}

impl AuthConfig {
    fn pick_sensitive(
        inline: &Option<String>,
        env_key: &Option<String>,
        get_env: &dyn Fn(&str) -> Option<String>,
    ) -> Result<Option<String>, String> {
        if let Some(key) = env_key.as_deref().map(str::trim).filter(|k| !k.is_empty()) {
            let value = get_env(key)
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
                .ok_or_else(|| format!("environment variable `{key}` is not set or is empty"))?;
            return Ok(Some(value));
        }
        Ok(inline
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_string))
    }

    /// Resolves credentials from environment variables first, then inline
    /// values. Errors never contain secret values.
    pub fn resolve(&self, get_env: &dyn Fn(&str) -> Option<String>) -> Result<AuthValue, String> {
        match self.auth_type {
            AuthType::None => Ok(AuthValue::None),
            AuthType::Basic => {
                let username = match self
                    .username_env
                    .as_deref()
                    .map(str::trim)
                    .filter(|k| !k.is_empty())
                {
                    Some(key) => get_env(key)
                        .map(|v| v.trim().to_string())
                        .filter(|v| !v.is_empty())
                        .ok_or_else(|| {
                            format!("environment variable `{key}` is not set or is empty")
                        })?,
                    None => self
                        .username
                        .as_deref()
                        .map(str::trim)
                        .filter(|v| !v.is_empty())
                        .map(str::to_string)
                        .ok_or_else(|| "basic authentication requires a username".to_string())?,
                };
                let password = Self::pick_sensitive(&self.password, &self.password_env, get_env)?
                    .ok_or_else(|| {
                    "basic authentication requires a password or password_env".to_string()
                })?;
                Ok(AuthValue::Basic { username, password })
            }
            AuthType::Bearer => {
                let token = Self::pick_sensitive(&self.token, &self.token_env, get_env)?
                    .ok_or_else(|| {
                        "bearer authentication requires a token or token_env".to_string()
                    })?;
                Ok(AuthValue::Bearer(token))
            }
        }
    }

    pub fn summary(&self) -> AuthSummary {
        let secret_source = match self.auth_type {
            AuthType::None => None,
            AuthType::Basic => match (&self.password_env, &self.password) {
                (Some(key), _) if !key.trim().is_empty() => Some(format!("env:{key}")),
                (None, Some(_)) => Some("config (redacted)".to_string()),
                _ => None,
            },
            AuthType::Bearer => match (&self.token_env, &self.token) {
                (Some(key), _) if !key.trim().is_empty() => Some(format!("env:{key}")),
                (None, Some(_)) => Some("config (redacted)".to_string()),
                _ => None,
            },
        };
        let username = self
            .username_env
            .as_deref()
            .filter(|k| !k.trim().is_empty())
            .map(|key| format!("env:{key}"))
            .or_else(|| self.username.clone());
        AuthSummary {
            auth_type: self.auth_type,
            username,
            secret_source,
        }
    }
}

/// A Prometheus-compatible datasource definition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DatasourceConfig {
    pub name: String,
    #[serde(rename = "type")]
    pub ds_type: DatasourceType,
    pub url: String,
    pub enabled: bool,
    pub is_default: bool,
    pub access: String,
    pub timeout: HumanDuration,
    pub connect_timeout: HumanDuration,
    pub auth: Option<AuthConfig>,
    pub headers: BTreeMap<String, String>,
    pub tls: TlsConfig,
}

impl Default for DatasourceConfig {
    fn default() -> Self {
        Self {
            name: String::new(),
            ds_type: DatasourceType::Prometheus,
            url: String::new(),
            enabled: true,
            is_default: false,
            access: default_access(),
            timeout: default_http_timeout(),
            connect_timeout: default_connect_timeout(),
            auth: None,
            headers: BTreeMap::new(),
            tls: TlsConfig::default(),
        }
    }
}

impl DatasourceConfig {
    pub fn validate(&self) -> Vec<String> {
        let mut messages = Vec::new();
        if self.name.trim().is_empty() {
            messages.push("name must not be empty".into());
        } else if self.name.chars().any(char::is_whitespace) {
            messages.push("name must not contain whitespace".into());
        }
        if let Err(err) = validate_http_url(&self.url) {
            messages.push(format!("url: {err}"));
        }
        if self.access.trim() != "proxy" && self.access.trim() != "direct" {
            messages.push(format!(
                "access `{}` is not supported (use proxy or direct)",
                self.access
            ));
        }
        let timeout_ms = self.timeout.as_millis();
        if !(100..=300_000).contains(&timeout_ms) {
            messages.push(format!(
                "timeout must be between 100ms and 5m (got {})",
                self.timeout
            ));
        }
        let connect_ms = self.connect_timeout.as_millis();
        if !(100..=300_000).contains(&connect_ms) {
            messages.push(format!(
                "connect_timeout must be between 100ms and 5m (got {})",
                self.connect_timeout
            ));
        }
        if connect_ms > timeout_ms {
            messages.push("connect_timeout must not exceed timeout".into());
        }
        if let Some(auth) = &self.auth {
            match auth.auth_type {
                AuthType::None => {}
                AuthType::Basic => {
                    let has_user = auth
                        .username
                        .as_deref()
                        .is_some_and(|v| !v.trim().is_empty())
                        || auth
                            .username_env
                            .as_deref()
                            .is_some_and(|v| !v.trim().is_empty());
                    if !has_user {
                        messages.push(
                            "auth.username or auth.username_env is required for basic auth".into(),
                        );
                    }
                    let has_password = auth
                        .password
                        .as_deref()
                        .is_some_and(|v| !v.trim().is_empty())
                        || auth
                            .password_env
                            .as_deref()
                            .is_some_and(|v| !v.trim().is_empty());
                    if !has_password {
                        messages.push(
                            "auth.password or auth.password_env is required for basic auth".into(),
                        );
                    }
                }
                AuthType::Bearer => {
                    let has_token = auth.token.as_deref().is_some_and(|v| !v.trim().is_empty())
                        || auth
                            .token_env
                            .as_deref()
                            .is_some_and(|v| !v.trim().is_empty());
                    if !has_token {
                        messages.push(
                            "auth.token or auth.token_env is required for bearer auth".into(),
                        );
                    }
                }
            }
        }
        if let Some(path) = &self.tls.ca_file
            && path.as_os_str().is_empty()
        {
            messages.push("tls.ca_file must not be empty".into());
        }
        messages.extend(validate_headers(&self.headers));
        messages
    }
}

fn validate_headers(headers: &BTreeMap<String, String>) -> Vec<String> {
    let mut messages = Vec::new();
    for (key, value) in headers {
        let valid_name = !key.is_empty()
            && key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'));
        if !valid_name {
            messages.push(format!("header `{key}` has an invalid name"));
        }
        if value.contains('\n') || value.contains('\r') {
            messages.push(format!("header `{key}` value must be a single line"));
        }
    }
    messages
}

/// An exporter endpoint scraped directly (or managed through Prometheus).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ExporterConfig {
    pub name: String,
    #[serde(rename = "type")]
    pub exporter_type: String,
    pub url: String,
    pub enabled: bool,
    pub scrape_interval: HumanDuration,
    pub scrape_timeout: HumanDuration,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub managed_by_datasource: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auth: Option<AuthConfig>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "is_default_tls")]
    pub tls: TlsConfig,
}

fn is_default_tls(tls: &TlsConfig) -> bool {
    tls == &TlsConfig::default()
}

impl Default for ExporterConfig {
    fn default() -> Self {
        Self {
            name: String::new(),
            exporter_type: default_exporter_type(),
            url: String::new(),
            enabled: true,
            scrape_interval: default_scrape_interval(),
            scrape_timeout: default_scrape_timeout(),
            managed_by_datasource: None,
            auth: None,
            headers: BTreeMap::new(),
            tls: TlsConfig::default(),
        }
    }
}

impl ExporterConfig {
    pub fn validate(&self) -> Vec<String> {
        let mut messages = Vec::new();
        if self.name.trim().is_empty() {
            messages.push("name must not be empty".into());
        } else if self.name.chars().any(char::is_whitespace) {
            messages.push("name must not contain whitespace".into());
        }
        let kind = self.exporter_type.trim();
        if kind.is_empty() {
            messages.push("type must not be empty".into());
        } else if !kind
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            messages.push(format!("invalid exporter type `{kind}`"));
        }
        if let Err(err) = validate_http_url(&self.url) {
            messages.push(format!("url: {err}"));
        }
        let interval_ms = self.scrape_interval.as_millis();
        if !(1_000..=86_400_000).contains(&interval_ms) {
            messages.push(format!(
                "scrape_interval must be between 1s and 1d (got {})",
                self.scrape_interval
            ));
        }
        let timeout_ms = self.scrape_timeout.as_millis();
        if !(100..=86_400_000).contains(&timeout_ms) {
            messages.push(format!(
                "scrape_timeout must be between 100ms and 1d (got {})",
                self.scrape_timeout
            ));
        }
        if timeout_ms > interval_ms {
            messages.push("scrape_timeout must not exceed scrape_interval".into());
        }
        if let Some(datasource) = &self.managed_by_datasource
            && datasource.trim().is_empty()
        {
            messages.push("managed_by_datasource must not be empty when set".into());
        }
        if let Some(auth) = &self.auth
            && auth.auth_type == AuthType::None
            && (auth.token.is_some() || auth.password.is_some())
        {
            messages.push("auth values are set but auth.type is none".into());
        }
        messages.extend(validate_headers(&self.headers));
        messages
    }
}

/// Resolves an auth block using the process environment.
pub fn resolve_auth(
    auth: Option<&AuthConfig>,
    get_env: &dyn Fn(&str) -> Option<String>,
) -> Result<AuthValue, String> {
    match auth {
        Some(auth) => auth.resolve(get_env),
        None => Ok(AuthValue::None),
    }
}

/// Resolves an auth block using real environment variables.
pub fn resolve_auth_from_env(auth: Option<&AuthConfig>) -> Result<AuthValue, String> {
    resolve_auth(auth, &|key| env::var(key).ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_of(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: BTreeMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |key: &str| map.get(key).cloned()
    }

    #[test]
    fn auth_env_resolution_prefers_environment() {
        let auth = AuthConfig {
            auth_type: AuthType::Bearer,
            token: Some("inline-secret".into()),
            token_env: Some("PROMETHEUS_TOKEN".into()),
            ..AuthConfig::default()
        };
        let value = auth
            .resolve(&env_of(&[("PROMETHEUS_TOKEN", "from-env")]))
            .unwrap();
        assert_eq!(value, AuthValue::Bearer("from-env".into()));
        assert!(!format!("{value:?}").contains("from-env"));

        let err = auth.resolve(&env_of(&[])).unwrap_err();
        assert!(err.contains("PROMETHEUS_TOKEN"));
        assert!(!err.contains("inline-secret"));
    }

    #[test]
    fn auth_summary_never_exposes_secrets() {
        let auth = AuthConfig {
            auth_type: AuthType::Basic,
            username: Some("alice".into()),
            password: Some("hunter2".into()),
            ..AuthConfig::default()
        };
        let summary = serde_json::to_string(&auth.summary()).unwrap();
        assert!(!summary.contains("hunter2"));
        assert!(summary.contains("alice"));
        assert!(summary.contains("config (redacted)"));

        let auth = AuthConfig {
            auth_type: AuthType::Bearer,
            token_env: Some("TOKEN_VAR".into()),
            ..AuthConfig::default()
        };
        assert_eq!(
            auth.summary().secret_source.as_deref(),
            Some("env:TOKEN_VAR")
        );
        assert!(format!("{auth:?}").contains("token_env"));
    }

    #[test]
    fn validates_datasource_config() {
        let valid = DatasourceConfig {
            name: "prometheus-prod".into(),
            url: "https://prometheus.example.com".into(),
            is_default: true,
            auth: Some(AuthConfig {
                auth_type: AuthType::Bearer,
                token_env: Some("PROMETHEUS_TOKEN".into()),
                ..AuthConfig::default()
            }),
            ..DatasourceConfig::default()
        };
        assert!(valid.validate().is_empty());

        let invalid = DatasourceConfig {
            name: "bad name".into(),
            url: "ftp://example.com".into(),
            timeout: HumanDuration(Duration::from_millis(10)),
            connect_timeout: HumanDuration(Duration::from_secs(20)),
            auth: Some(AuthConfig {
                auth_type: AuthType::Basic,
                ..AuthConfig::default()
            }),
            ..DatasourceConfig::default()
        };
        let text = invalid.validate().join("; ");
        assert!(text.contains("whitespace"));
        assert!(text.contains("url"));
        assert!(text.contains("timeout"));
        assert!(text.contains("connect_timeout"));
        assert!(text.contains("username"));
        assert!(text.contains("password"));
    }

    #[test]
    fn validates_exporter_config() {
        let config = ExporterConfig {
            name: "redis-exporter".into(),
            url: "http://redis-exporter:9121/metrics".into(),
            scrape_interval: HumanDuration(Duration::from_secs(30)),
            scrape_timeout: HumanDuration(Duration::from_secs(5)),
            ..ExporterConfig::default()
        };
        assert!(config.validate().is_empty());

        let bad = ExporterConfig {
            name: "".into(),
            exporter_type: "bad type!".into(),
            url: "notaurl".into(),
            scrape_interval: HumanDuration(Duration::from_millis(500)),
            scrape_timeout: HumanDuration(Duration::from_secs(5)),
            managed_by_datasource: Some(" ".into()),
            ..ExporterConfig::default()
        };
        let text = bad.validate().join("; ");
        assert!(text.contains("name"));
        assert!(text.contains("invalid exporter type"));
        assert!(text.contains("url"));
        assert!(text.contains("scrape_interval"));
        assert!(text.contains("scrape_timeout must not exceed"));
        assert!(text.contains("managed_by_datasource"));
    }

    #[test]
    fn yaml_roundtrip_matches_spec_examples() {
        let yaml = r#"
datasources:
  - name: production-prometheus
    type: prometheus
    url: http://prometheus:9090
    enabled: true
  - name: prometheus-prod
    type: prometheus
    url: https://prometheus.example.com
    is_default: true
    access: proxy
    auth:
      type: bearer
      token_env: PROMETHEUS_TOKEN
exporters:
  - name: node-exporter-production
    type: prometheus-exporter
    url: http://192.168.1.10:9100/metrics
    enabled: true
    scrape_interval: 15s
  - name: redis-exporter
    type: prometheus-exporter
    url: http://redis-exporter:9121/metrics
    enabled: true
    scrape_interval: 30s
"#;
        #[derive(Deserialize)]
        struct Wrapper {
            datasources: Vec<DatasourceConfig>,
            exporters: Vec<ExporterConfig>,
        }
        let parsed: Wrapper = serde_yaml::from_str(yaml).unwrap();
        assert_eq!(parsed.datasources.len(), 2);
        assert_eq!(parsed.datasources[1].ds_type, DatasourceType::Prometheus);
        assert_eq!(
            parsed.datasources[1]
                .auth
                .as_ref()
                .and_then(|a| a.token_env.as_deref()),
            Some("PROMETHEUS_TOKEN")
        );
        assert_eq!(parsed.exporters[1].scrape_interval.to_string(), "30s");
        let roundtrip = serde_yaml::to_string(&parsed.datasources).unwrap();
        let reparsed: Vec<DatasourceConfig> = serde_yaml::from_str(&roundtrip).unwrap();
        assert_eq!(reparsed, parsed.datasources);
    }
}
