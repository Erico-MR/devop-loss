//! Configuration loading, validation, environment overrides and redaction.

use std::collections::BTreeMap;
use std::env;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::de::{self, Deserializer};
use serde::ser::Serializer;
use serde::{Deserialize, Serialize};

use crate::core::error::{AppError, is_sensitive_key, redact_text};
use crate::datasources::config::{DatasourceConfig, ExporterConfig};

/// Human-readable duration such as `2s`, `500ms`, `15m`, `7d`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HumanDuration(pub Duration);

impl HumanDuration {
    pub fn parse(input: &str) -> Result<Self, String> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return Err("duration is empty".to_string());
        }
        let split = trimmed
            .find(|c: char| !c.is_ascii_digit() && c != '.')
            .unwrap_or(trimmed.len());
        let (number, unit) = trimmed.split_at(split);
        if number.is_empty() {
            return Err(format!("invalid duration `{input}`: missing number"));
        }
        let value: f64 = number
            .parse()
            .map_err(|_| format!("invalid duration `{input}`: invalid number"))?;
        if !value.is_finite() || value < 0.0 {
            return Err(format!(
                "invalid duration `{input}`: value must be non-negative"
            ));
        }
        let multiplier_ms: f64 = match unit.trim() {
            "ms" => 1.0,
            "s" | "sec" | "secs" => 1_000.0,
            "m" | "min" | "mins" => 60_000.0,
            "h" | "hr" | "hrs" => 3_600_000.0,
            "d" | "day" | "days" => 86_400_000.0,
            "" => {
                return Err(format!(
                    "invalid duration `{input}`: missing unit (use ms, s, m, h or d)"
                ));
            }
            other => {
                return Err(format!(
                    "invalid duration `{input}`: unknown unit `{other}` (use ms, s, m, h or d)"
                ));
            }
        };
        let millis = (value * multiplier_ms).round();
        if millis > u64::MAX as f64 {
            return Err(format!("invalid duration `{input}`: value is too large"));
        }
        Ok(Self(Duration::from_millis(millis as u64)))
    }

    pub fn as_duration(self) -> Duration {
        self.0
    }

    pub fn as_millis(self) -> u128 {
        self.0.as_millis()
    }
}

impl fmt::Display for HumanDuration {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let ms = self.0.as_millis();
        if ms == 0 {
            return write!(f, "0s");
        }
        if ms.is_multiple_of(86_400_000) {
            write!(f, "{}d", ms / 86_400_000)
        } else if ms.is_multiple_of(3_600_000) {
            write!(f, "{}h", ms / 3_600_000)
        } else if ms.is_multiple_of(60_000) {
            write!(f, "{}m", ms / 60_000)
        } else if ms.is_multiple_of(1_000) {
            write!(f, "{}s", ms / 1_000)
        } else {
            write!(f, "{ms}ms")
        }
    }
}

impl Serialize for HumanDuration {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for HumanDuration {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        HumanDuration::parse(&raw).map_err(de::Error::custom)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    #[default]
    Dark,
    Light,
}

impl Theme {
    pub fn parse(value: &str) -> Result<Self, String> {
        match value.trim().to_ascii_lowercase().as_str() {
            "dark" => Ok(Theme::Dark),
            "light" => Ok(Theme::Light),
            other => Err(format!("unknown theme `{other}` (use dark or light)")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Timezone {
    #[default]
    Local,
    Utc,
}

impl Timezone {
    pub fn parse(value: &str) -> Result<Self, String> {
        match value.trim().to_ascii_lowercase().as_str() {
            "local" => Ok(Timezone::Local),
            "utc" => Ok(Timezone::Utc),
            other => Err(format!("unknown timezone `{other}` (use local or utc)")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum MetricsMode {
    #[default]
    Live,
    History,
    External,
}

impl MetricsMode {
    pub fn parse(value: &str) -> Result<Self, String> {
        match value.trim().to_ascii_lowercase().as_str() {
            "live" => Ok(MetricsMode::Live),
            "history" => Ok(MetricsMode::History),
            "external" => Ok(MetricsMode::External),
            other => Err(format!(
                "unknown metrics mode `{other}` (use live, history or external)"
            )),
        }
    }
}

fn default_refresh_interval() -> HumanDuration {
    HumanDuration(Duration::from_secs(2))
}

fn default_retention() -> HumanDuration {
    HumanDuration(Duration::from_secs(7 * 86_400))
}

fn default_docker_timeout() -> HumanDuration {
    HumanDuration(Duration::from_secs(5))
}

pub const DEFAULT_DOCKER_SOCKET: &str = "/var/run/docker.sock";

fn default_scrape_interval() -> HumanDuration {
    HumanDuration(Duration::from_secs(15))
}

fn default_evaluation_interval() -> HumanDuration {
    HumanDuration(Duration::from_secs(15))
}

fn default_max_buffer_size() -> usize {
    10_000
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub app: AppConfig,
    pub metrics: MetricsConfig,
    pub collectors: CollectorsConfig,
    pub logs: LogsConfig,
    pub alerts: AlertsConfig,
    pub dashboard: DashboardConfig,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub datasources: Vec<DatasourceConfig>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exporters: Vec<ExporterConfig>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AppConfig {
    pub refresh_interval: HumanDuration,
    pub theme: Theme,
    pub unicode: bool,
    pub timezone: Timezone,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            refresh_interval: default_refresh_interval(),
            theme: Theme::Dark,
            unicode: true,
            timezone: Timezone::Local,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MetricsConfig {
    pub enabled: bool,
    pub mode: MetricsMode,
    pub retention: HumanDuration,
}

impl Default for MetricsConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            mode: MetricsMode::Live,
            retention: default_retention(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CollectorsConfig {
    pub system: ToggleConfig,
    pub docker: DockerConfig,
    pub kubernetes: ToggleConfig,
    pub prometheus: PrometheusConfig,
}

impl Default for CollectorsConfig {
    fn default() -> Self {
        Self {
            system: ToggleConfig::enabled(),
            docker: DockerConfig::default(),
            kubernetes: ToggleConfig::default(),
            prometheus: PrometheusConfig::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DockerConfig {
    pub enabled: bool,
    pub socket: String,
    pub timeout: HumanDuration,
}

impl Default for DockerConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            socket: DEFAULT_DOCKER_SOCKET.to_string(),
            timeout: default_docker_timeout(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct ToggleConfig {
    pub enabled: bool,
}

impl ToggleConfig {
    pub fn enabled() -> Self {
        Self { enabled: true }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PrometheusConfig {
    pub enabled: bool,
    pub scrape_interval: HumanDuration,
    pub endpoints: Vec<PrometheusEndpoint>,
}

impl Default for PrometheusConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            scrape_interval: default_scrape_interval(),
            endpoints: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrometheusEndpoint {
    pub name: String,
    pub url: String,
}

/// Dashboard files loaded at startup. A single `devop-loss` run reads every
/// `*.json` file in `dir` (raw Grafana exports or native devop-loss
/// dashboards) and opens the dashboard view when at least one is loaded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DashboardConfig {
    /// Directory containing dashboard JSON files. Relative paths use the
    /// current working directory. When unset, `./dashboard` or `./dashboards`
    /// is used if present, then `~/.config/devop-loss/dashboards`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dir: Option<PathBuf>,
    /// Open the dashboard view directly on startup when dashboards are loaded.
    pub auto_open: bool,
    /// Datasource used for Grafana panels that have no explicit mapping.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub datasource: Option<String>,
    /// Grafana datasource UID or name -> devop-loss datasource name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub datasource_mappings: BTreeMap<String, String>,
}

impl Default for DashboardConfig {
    fn default() -> Self {
        Self {
            dir: None,
            auto_open: true,
            datasource: None,
            datasource_mappings: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LogsConfig {
    pub enabled: bool,
    pub max_buffer_size: usize,
}

impl Default for LogsConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            max_buffer_size: default_max_buffer_size(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AlertsConfig {
    pub enabled: bool,
    pub evaluation_interval: HumanDuration,
}

impl Default for AlertsConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            evaluation_interval: default_evaluation_interval(),
        }
    }
}

impl Config {
    /// Returns the default configuration YAML document, with a short header.
    pub fn default_yaml() -> String {
        let defaults = Config::default();
        let body = serde_yaml::to_string(&defaults).unwrap_or_default();
        format!(
            "# devop-loss configuration\n# Generated with `devop-loss config init`.\n# Secrets are never shown by `devop-loss config show`.\n{body}"
        )
    }

    /// Loads and parses a YAML configuration file.
    pub fn load_file(path: &Path) -> Result<Self, AppError> {
        let raw = fs::read_to_string(path)
            .map_err(|err| AppError::Config(format!("cannot read {}: {err}", path.display())))?;
        serde_yaml::from_str::<Config>(&raw).map_err(|err| {
            AppError::Config(format!(
                "invalid YAML in {}: {}",
                path.display(),
                redact_text(&err.to_string())
            ))
        })
    }

    /// Resolves the configuration path and loads the effective configuration.
    ///
    /// Missing default file means "use built-in defaults". A missing explicit
    /// file (`--config` or `DEVOP_LOSS_CONFIG`) is an error.
    pub fn load_effective(explicit: Option<PathBuf>) -> Result<LoadedConfig, AppError> {
        let env_path = env::var_os("DEVOP_LOSS_CONFIG").map(PathBuf::from);
        let requested = explicit.or(env_path);
        let explicit_path = requested.is_some();
        let path = requested.unwrap_or_else(default_config_path);

        let (mut config, used_defaults) = if path.exists() {
            (Config::load_file(&path)?, false)
        } else if explicit_path {
            return Err(AppError::Config(format!(
                "configuration file not found: {}",
                path.display()
            )));
        } else {
            (Self::default(), true)
        };

        apply_env_overrides(&mut config, |key| env::var(key).ok())?;
        config
            .validate()
            .map_err(|err| AppError::Config(err.to_string()))?;
        Ok(LoadedConfig {
            config,
            path: Some(path),
            used_defaults,
            explicit: explicit_path,
        })
    }

    pub fn validate(&self) -> Result<(), ConfigError> {
        let mut messages = Vec::new();

        let refresh_ms = self.app.refresh_interval.as_millis();
        if !(250..=60_000).contains(&refresh_ms) {
            messages.push(format!(
                "app.refresh_interval must be between 250ms and 60s (got {})",
                self.app.refresh_interval
            ));
        }

        let retention_ms = self.metrics.retention.as_millis();
        if !(60_000..=365 * 86_400_000).contains(&retention_ms) {
            messages.push(format!(
                "metrics.retention must be between 1m and 365d (got {})",
                self.metrics.retention
            ));
        }

        if self.logs.max_buffer_size == 0 || self.logs.max_buffer_size > 1_000_000 {
            messages.push(format!(
                "logs.max_buffer_size must be between 1 and 1000000 (got {})",
                self.logs.max_buffer_size
            ));
        }

        if self.alerts.evaluation_interval.as_millis() < 1_000 {
            messages.push(format!(
                "alerts.evaluation_interval must be at least 1s (got {})",
                self.alerts.evaluation_interval
            ));
        }

        let docker = &self.collectors.docker;
        let socket = docker.socket.trim();
        if socket.is_empty() {
            messages.push("collectors.docker.socket must not be empty".into());
        } else if socket.chars().any(char::is_whitespace) {
            messages.push("collectors.docker.socket must not contain whitespace".into());
        } else if socket.starts_with("https://") {
            messages.push(
                "collectors.docker.socket: HTTPS/TLS Docker endpoints are not supported by this build (use a local unix socket, named pipe or tcp:// endpoint)".into(),
            );
        } else {
            let allowed = socket.starts_with('/')
                || socket.starts_with("unix://")
                || socket.starts_with("tcp://")
                || socket.starts_with("http://")
                || socket.starts_with("npipe://")
                || socket.starts_with("//./pipe/")
                || socket.starts_with("\\\\.\\pipe\\");
            if !allowed {
                messages.push(format!(
                    "collectors.docker.socket must be a unix socket path, unix://, npipe://, //./pipe/..., tcp://host:port or http://host:port (got `{socket}`)"
                ));
            } else if socket.starts_with("tcp://") || socket.starts_with("http://") {
                let host = socket.split_once("://").map(|(_, rest)| rest).unwrap_or("");
                if host.trim_end_matches('/').is_empty() || host.trim_end_matches('/').contains('/')
                {
                    messages.push(format!(
                        "collectors.docker.socket has an invalid TCP endpoint `{socket}` (expected tcp://host:port)"
                    ));
                }
            }
        }
        let docker_timeout_ms = docker.timeout.as_millis();
        if !(500..=60_000).contains(&docker_timeout_ms) {
            messages.push(format!(
                "collectors.docker.timeout must be between 500ms and 60s (got {})",
                docker.timeout
            ));
        }

        let prom = &self.collectors.prometheus;
        if prom.scrape_interval.as_millis() < 1_000 {
            messages.push(format!(
                "collectors.prometheus.scrape_interval must be at least 1s (got {})",
                prom.scrape_interval
            ));
        }
        let mut seen_names = std::collections::BTreeSet::new();
        for endpoint in &prom.endpoints {
            if endpoint.name.trim().is_empty() {
                messages.push("collectors.prometheus.endpoints[].name must not be empty".into());
            } else if !seen_names.insert(endpoint.name.clone()) {
                messages.push(format!(
                    "collectors.prometheus.endpoints contains duplicate name `{}`",
                    endpoint.name
                ));
            }
            let url = endpoint.url.trim();
            if !(url.starts_with("http://") || url.starts_with("https://")) {
                messages.push(format!(
                    "collectors.prometheus endpoint `{}` url must start with http:// or https://",
                    endpoint.name
                ));
            }
            if url.chars().any(char::is_whitespace) {
                messages.push(format!(
                    "collectors.prometheus endpoint `{}` url must not contain whitespace",
                    endpoint.name
                ));
            }
        }

        let mut datasource_names = std::collections::BTreeSet::new();
        let mut default_count = 0usize;
        for (index, datasource) in self.datasources.iter().enumerate() {
            let label = if datasource.name.trim().is_empty() {
                format!("datasources[{index}]")
            } else {
                format!("datasources.`{}`", datasource.name.trim())
            };
            for message in datasource.validate() {
                messages.push(format!("{label}: {message}"));
            }
            if datasource.is_default {
                default_count += 1;
                if !datasource.enabled {
                    messages.push(format!("{label}: the default datasource must be enabled"));
                }
            }
            let name = datasource.name.trim();
            if !name.is_empty() && !datasource_names.insert(name.to_string()) {
                messages.push(format!("{label}: duplicate datasource name"));
            }
        }
        if default_count > 1 {
            messages.push("datasources: only one datasource can be is_default".into());
        }

        if self
            .dashboard
            .dir
            .as_ref()
            .is_some_and(|dir| dir.as_os_str().is_empty())
        {
            messages.push("dashboard.dir must not be empty".into());
        }
        if let Some(target) = self
            .dashboard
            .datasource
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            && !datasource_names.contains(target)
        {
            messages.push(format!(
                "dashboard.datasource `{target}` is not a configured datasource"
            ));
        }
        for (source, target) in &self.dashboard.datasource_mappings {
            if source.trim().is_empty() || target.trim().is_empty() {
                messages.push(
                    "dashboard.datasource_mappings entries must use non-empty source and target names"
                        .into(),
                );
            } else if !datasource_names.contains(target.trim()) {
                messages.push(format!(
                    "dashboard.datasource_mappings target `{}` is not a configured datasource",
                    target.trim()
                ));
            }
        }

        let mut exporter_names = std::collections::BTreeSet::new();
        for (index, exporter) in self.exporters.iter().enumerate() {
            let label = if exporter.name.trim().is_empty() {
                format!("exporters[{index}]")
            } else {
                format!("exporters.`{}`", exporter.name.trim())
            };
            for message in exporter.validate() {
                messages.push(format!("{label}: {message}"));
            }
            let name = exporter.name.trim();
            if !name.is_empty() && !exporter_names.insert(name.to_string()) {
                messages.push(format!("{label}: duplicate exporter name"));
            }
            if let Some(datasource) = exporter
                .managed_by_datasource
                .as_deref()
                .map(str::trim)
                .filter(|name| !name.is_empty())
                && !datasource_names.contains(datasource)
            {
                messages.push(format!(
                    "{label}: managed_by_datasource `{datasource}` is not a configured datasource"
                ));
            }
        }

        if messages.is_empty() {
            Ok(())
        } else {
            Err(ConfigError { messages })
        }
    }

    /// Non-fatal notes about configuration options that this build cannot honor.
    pub fn warnings(&self) -> Vec<String> {
        let mut warnings = Vec::new();
        if self.metrics.mode != MetricsMode::Live {
            warnings.push(format!(
                "metrics.mode `{}` is not available in this build; live mode is used (planned Phase 2)",
                match self.metrics.mode {
                    MetricsMode::Live => "live",
                    MetricsMode::History => "history",
                    MetricsMode::External => "external",
                }
            ));
        }
        if self.collectors.kubernetes.enabled {
            warnings.push(
                "collectors.kubernetes is enabled but the Kubernetes collector is not available in this build (planned Phase 4); it reports UNAVAILABLE".into(),
            );
        }
        if self.collectors.prometheus.enabled {
            warnings.push(
                "collectors.prometheus is enabled but the Prometheus collector is not available in this build (planned Phase 2); it reports UNAVAILABLE".into(),
            );
        }
        if self.logs.enabled {
            warnings.push("logs explorer is not available in this build (planned Phase 3)".into());
        }
        if self.alerts.enabled {
            warnings.push("alert engine is not available in this build (planned Phase 3)".into());
        }
        warnings
    }

    /// Serializes the configuration to YAML with secret-looking values redacted.
    pub fn to_redacted_yaml(&self) -> Result<String, AppError> {
        let mut value = serde_yaml::to_value(self)
            .map_err(|err| AppError::Other(format!("cannot serialize configuration: {err}")))?;
        redact_yaml_value(&mut value);
        serde_yaml::to_string(&value)
            .map_err(|err| AppError::Other(format!("cannot serialize configuration: {err}")))
    }

    /// Serializes the configuration to JSON with secret-looking values redacted.
    pub fn to_redacted_json(&self) -> Result<String, AppError> {
        let mut value = serde_json::to_value(self)
            .map_err(|err| AppError::Other(format!("cannot serialize configuration: {err}")))?;
        redact_json_value(&mut value);
        serde_json::to_string_pretty(&value)
            .map_err(|err| AppError::Other(format!("cannot serialize configuration: {err}")))
    }
}

#[derive(Debug, Clone)]
pub struct LoadedConfig {
    pub config: Config,
    pub path: Option<PathBuf>,
    pub used_defaults: bool,
    pub explicit: bool,
}

/// Home directory, preferring `HOME` then `USERPROFILE` so overrides and
/// isolated test homes also work on Windows.
pub fn home_dir() -> PathBuf {
    env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .or_else(|| env::var_os("USERPROFILE").filter(|value| !value.is_empty()))
        .map(PathBuf::from)
        .or_else(dirs::home_dir)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Default configuration path: `~/.config/devop-loss/config.yaml`.
pub fn default_config_path() -> PathBuf {
    home_dir()
        .join(".config")
        .join("devop-loss")
        .join("config.yaml")
}

/// Resolves the configuration path from an explicit CLI argument, then
/// `DEVOP_LOSS_CONFIG`, then the default path.
pub fn resolve_config_path(explicit: Option<PathBuf>) -> PathBuf {
    explicit
        .or_else(|| env::var_os("DEVOP_LOSS_CONFIG").map(PathBuf::from))
        .unwrap_or_else(default_config_path)
}

/// Validates and atomically writes the configuration to `path`, creating
/// parent directories when needed. On Unix the file is written with mode 0600.
pub fn save_config(config: &Config, path: &Path) -> Result<(), AppError> {
    config
        .validate()
        .map_err(|err| AppError::Config(err.to_string()))?;
    let yaml = serde_yaml::to_string(config)
        .map_err(|err| AppError::Config(format!("cannot serialize configuration: {err}")))?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|err| {
            AppError::Config(format!("cannot create {}: {err}", parent.display()))
        })?;
    }
    let tmp_path = path.with_extension("yaml.tmp");
    fs::write(&tmp_path, yaml)
        .map_err(|err| AppError::Config(format!("cannot write {}: {err}", tmp_path.display())))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o600));
    }
    fs::rename(&tmp_path, path).map_err(|err| {
        let _ = fs::remove_file(&tmp_path);
        AppError::Config(format!("cannot replace {}: {err}", path.display()))
    })?;
    Ok(())
}

/// Writes the default configuration file. Returns `Ok(true)` when written and
/// `Ok(false)` when the file already exists and `force` is false.
pub fn init_config(path: &Path, force: bool) -> Result<bool, AppError> {
    if path.exists() && !force {
        return Err(AppError::Config(format!(
            "configuration file already exists: {} (use --force to overwrite)",
            path.display()
        )));
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|err| {
            AppError::Config(format!("cannot create {}: {err}", parent.display()))
        })?;
    }
    fs::write(path, Config::default_yaml())
        .map_err(|err| AppError::Config(format!("cannot write {}: {err}", path.display())))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    }
    Ok(true)
}

/// Applies documented environment-variable overrides on top of a config.
pub fn apply_env_overrides<F>(config: &mut Config, get: F) -> Result<(), AppError>
where
    F: Fn(&str) -> Option<String>,
{
    let value = |key: &str| -> Option<String> {
        get(key)
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    };
    let bool_value = |key: &str, raw: &str| -> Result<bool, AppError> {
        parse_bool(raw).map_err(|err| AppError::Config(format!("{key}: {err}")))
    };

    if let Some(raw) = value("DEVOP_LOSS_REFRESH_INTERVAL") {
        config.app.refresh_interval = HumanDuration::parse(&raw)
            .map_err(|err| AppError::Config(format!("DEVOP_LOSS_REFRESH_INTERVAL: {err}")))?;
    }
    if let Some(raw) = value("DEVOP_LOSS_THEME") {
        config.app.theme = Theme::parse(&raw)
            .map_err(|err| AppError::Config(format!("DEVOP_LOSS_THEME: {err}")))?;
    }
    if let Some(raw) = value("DEVOP_LOSS_TIMEZONE") {
        config.app.timezone = Timezone::parse(&raw)
            .map_err(|err| AppError::Config(format!("DEVOP_LOSS_TIMEZONE: {err}")))?;
    }
    if let Some(raw) = value("DEVOP_LOSS_UNICODE") {
        config.app.unicode = bool_value("DEVOP_LOSS_UNICODE", &raw)?;
    }
    if let Some(raw) = value("DEVOP_LOSS_METRICS_ENABLED") {
        config.metrics.enabled = bool_value("DEVOP_LOSS_METRICS_ENABLED", &raw)?;
    }
    if let Some(raw) = value("DEVOP_LOSS_METRICS_MODE") {
        config.metrics.mode = MetricsMode::parse(&raw)
            .map_err(|err| AppError::Config(format!("DEVOP_LOSS_METRICS_MODE: {err}")))?;
    }
    if let Some(raw) = value("DEVOP_LOSS_METRICS_RETENTION") {
        config.metrics.retention = HumanDuration::parse(&raw)
            .map_err(|err| AppError::Config(format!("DEVOP_LOSS_METRICS_RETENTION: {err}")))?;
    }
    if let Some(raw) = value("DEVOP_LOSS_SYSTEM_ENABLED") {
        config.collectors.system.enabled = bool_value("DEVOP_LOSS_SYSTEM_ENABLED", &raw)?;
    }
    if let Some(raw) = value("DEVOP_LOSS_DOCKER_ENABLED") {
        config.collectors.docker.enabled = bool_value("DEVOP_LOSS_DOCKER_ENABLED", &raw)?;
    }
    if let Some(raw) = value("DEVOP_LOSS_DOCKER_SOCKET") {
        config.collectors.docker.socket = raw;
    }
    if let Some(raw) = value("DEVOP_LOSS_DOCKER_TIMEOUT") {
        config.collectors.docker.timeout = HumanDuration::parse(&raw)
            .map_err(|err| AppError::Config(format!("DEVOP_LOSS_DOCKER_TIMEOUT: {err}")))?;
    }
    if let Some(raw) = value("DEVOP_LOSS_KUBERNETES_ENABLED") {
        config.collectors.kubernetes.enabled = bool_value("DEVOP_LOSS_KUBERNETES_ENABLED", &raw)?;
    }
    if let Some(raw) = value("DEVOP_LOSS_PROMETHEUS_ENABLED") {
        config.collectors.prometheus.enabled = bool_value("DEVOP_LOSS_PROMETHEUS_ENABLED", &raw)?;
    }
    if let Some(raw) = value("DEVOP_LOSS_LOGS_ENABLED") {
        config.logs.enabled = bool_value("DEVOP_LOSS_LOGS_ENABLED", &raw)?;
    }
    if let Some(raw) = value("DEVOP_LOSS_ALERTS_ENABLED") {
        config.alerts.enabled = bool_value("DEVOP_LOSS_ALERTS_ENABLED", &raw)?;
    }
    if let Some(raw) = value("DEVOP_LOSS_DASHBOARDS_DIR") {
        config.dashboard.dir = Some(PathBuf::from(raw));
    }
    Ok(())
}

fn parse_bool(raw: &str) -> Result<bool, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => Ok(true),
        "false" | "0" | "no" | "off" => Ok(false),
        other => Err(format!("invalid boolean `{other}` (use true or false)")),
    }
}

fn redact_yaml_value(value: &mut serde_yaml::Value) {
    match value {
        serde_yaml::Value::Mapping(map) => {
            for (key, child) in map.iter_mut() {
                let key_str = key.as_str().unwrap_or("").to_ascii_lowercase();
                if is_sensitive_key(&key_str) {
                    *child = serde_yaml::Value::String("[REDACTED]".into());
                } else {
                    redact_yaml_value(child);
                }
            }
        }
        serde_yaml::Value::Sequence(seq) => {
            for item in seq {
                redact_yaml_value(item);
            }
        }
        _ => {}
    }
}

fn redact_json_value(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Object(map) => {
            for (key, child) in map.iter_mut() {
                let key_lower = key.to_ascii_lowercase();
                if is_sensitive_key(&key_lower) {
                    *child = serde_json::Value::String("[REDACTED]".into());
                } else {
                    redact_json_value(child);
                }
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                redact_json_value(item);
            }
        }
        _ => {}
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError {
    pub messages: Vec<String>,
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid configuration: {}", self.messages.join("; "))
    }
}

impl std::error::Error for ConfigError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_durations() {
        assert_eq!(
            HumanDuration::parse("2s").unwrap().as_duration(),
            Duration::from_secs(2)
        );
        assert_eq!(
            HumanDuration::parse("500ms").unwrap().as_duration(),
            Duration::from_millis(500)
        );
        assert_eq!(
            HumanDuration::parse("15m").unwrap().as_duration(),
            Duration::from_secs(900)
        );
        assert_eq!(
            HumanDuration::parse("7d").unwrap().as_duration(),
            Duration::from_secs(604_800)
        );
        assert_eq!(HumanDuration::parse("1.5s").unwrap().to_string(), "1500ms");
        assert_eq!(HumanDuration::parse("120s").unwrap().to_string(), "2m");
        assert_eq!(HumanDuration::parse("86400s").unwrap().to_string(), "1d");
    }

    #[test]
    fn rejects_bad_durations() {
        for raw in ["", "10", "s", "-5s", "5x", "abc"] {
            assert!(HumanDuration::parse(raw).is_err(), "should reject {raw:?}");
        }
    }

    #[test]
    fn default_config_is_valid() {
        let config = Config::default();
        assert!(config.validate().is_ok());
        assert!(config.collectors.system.enabled);
        assert!(config.collectors.docker.enabled);
        assert_eq!(config.collectors.docker.socket, DEFAULT_DOCKER_SOCKET);
        assert_eq!(config.collectors.docker.timeout.to_string(), "5s");
    }

    #[test]
    fn yaml_roundtrip() {
        let config = Config::default();
        let yaml = serde_yaml::to_string(&config).unwrap();
        let parsed: Config = serde_yaml::from_str(&yaml).unwrap();
        assert_eq!(parsed, config);
        assert!(yaml.contains("refresh_interval: 2s"));
        assert!(yaml.contains("retention: 7d"));
    }

    #[test]
    fn partial_yaml_uses_defaults() {
        let yaml = "app:\n  refresh_interval: 5s\ncollectors:\n  system:\n    enabled: true\n";
        let config: Config = serde_yaml::from_str(yaml).unwrap();
        assert_eq!(config.app.refresh_interval.to_string(), "5s");
        assert_eq!(config.app.theme, Theme::Dark);
        assert!(config.logs.enabled);
        assert_eq!(config.logs.max_buffer_size, 10_000);
    }

    #[test]
    fn unknown_fields_are_rejected() {
        let yaml = "app:\n  refresh_intervall: 5s\n";
        let err = serde_yaml::from_str::<Config>(yaml)
            .unwrap_err()
            .to_string();
        assert!(err.contains("unknown field"), "{err}");
    }

    #[test]
    fn validates_bounds_and_endpoints() {
        let mut config = Config::default();
        config.app.refresh_interval = HumanDuration(Duration::from_millis(100));
        config.logs.max_buffer_size = 0;
        config.alerts.evaluation_interval = HumanDuration(Duration::from_millis(100));
        config.collectors.prometheus.endpoints = vec![
            PrometheusEndpoint {
                name: "node".into(),
                url: "ftp://localhost:9100/metrics".into(),
            },
            PrometheusEndpoint {
                name: "node".into(),
                url: "http://localhost:9100/metrics".into(),
            },
        ];
        let err = config.validate().unwrap_err();
        let text = err.to_string();
        assert!(text.contains("app.refresh_interval"));
        assert!(text.contains("logs.max_buffer_size"));
        assert!(text.contains("alerts.evaluation_interval"));
        assert!(text.contains("must start with http"));
        assert!(text.contains("duplicate name"));
    }

    #[test]
    fn warnings_cover_unavailable_features() {
        let mut config = Config::default();
        config.collectors.prometheus.enabled = true;
        config.metrics.mode = MetricsMode::History;
        let warnings = config.warnings().join(" ");
        assert!(warnings.contains("Prometheus collector"));
        assert!(warnings.contains("metrics.mode"));
        assert!(!warnings.contains("collectors.docker"));
    }

    #[test]
    fn validates_docker_socket_and_timeout() {
        let mut config = Config::default();
        config.collectors.docker.socket = "https://docker.example:2376".into();
        config.collectors.docker.timeout = HumanDuration(Duration::from_millis(100));
        let text = config.validate().unwrap_err().to_string();
        assert!(text.contains("collectors.docker.socket"));
        assert!(text.contains("collectors.docker.timeout"));

        config.collectors.docker.socket = "tcp://127.0.0.1:2375".into();
        config.collectors.docker.timeout = HumanDuration(Duration::from_secs(5));
        assert!(config.validate().is_ok());

        config.collectors.docker.socket = " ".into();
        assert!(config.validate().is_err());
    }

    #[test]
    fn dashboard_config_parses_validates_and_overrides() {
        let yaml = "dashboard:\n  dir: ./dashboard\n  auto_open: false\n  datasource: prom\ndatasources:\n  - name: prom\n    url: http://localhost:9090\n";
        let config: Config = serde_yaml::from_str(yaml).unwrap();
        assert_eq!(
            config.dashboard.dir.as_deref(),
            Some(std::path::Path::new("./dashboard"))
        );
        assert!(!config.dashboard.auto_open);
        assert_eq!(config.dashboard.datasource.as_deref(), Some("prom"));
        assert!(config.validate().is_ok());

        let mut config = Config::default();
        assert!(config.dashboard.auto_open);
        config.dashboard.datasource = Some("missing".into());
        let err = config.validate().unwrap_err().to_string();
        assert!(err.contains("dashboard.datasource"), "{err}");

        let mut config = Config::default();
        config
            .dashboard
            .datasource_mappings
            .insert("grafana-prom".into(), "missing".into());
        let err = config.validate().unwrap_err().to_string();
        assert!(err.contains("datasource_mappings"), "{err}");

        let mut config = Config::default();
        apply_env_overrides(&mut config, |key| {
            (key == "DEVOP_LOSS_DASHBOARDS_DIR").then(|| "./dashboards".to_string())
        })
        .unwrap();
        assert_eq!(
            config.dashboard.dir.as_deref(),
            Some(std::path::Path::new("./dashboards"))
        );
    }

    #[test]
    fn env_overrides_apply() {
        let mut config = Config::default();
        let vars = [
            ("DEVOP_LOSS_REFRESH_INTERVAL", "5s"),
            ("DEVOP_LOSS_THEME", "light"),
            ("DEVOP_LOSS_METRICS_MODE", "history"),
            ("DEVOP_LOSS_DOCKER_ENABLED", "false"),
            ("DEVOP_LOSS_DOCKER_SOCKET", "tcp://127.0.0.1:2375"),
            ("DEVOP_LOSS_DOCKER_TIMEOUT", "3s"),
            ("DEVOP_LOSS_SYSTEM_ENABLED", "false"),
        ];
        apply_env_overrides(&mut config, |key| {
            vars.iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| v.to_string())
        })
        .unwrap();
        assert_eq!(config.app.refresh_interval.to_string(), "5s");
        assert_eq!(config.app.theme, Theme::Light);
        assert_eq!(config.metrics.mode, MetricsMode::History);
        assert!(!config.collectors.docker.enabled);
        assert_eq!(config.collectors.docker.socket, "tcp://127.0.0.1:2375");
        assert_eq!(config.collectors.docker.timeout.to_string(), "3s");
        assert!(!config.collectors.system.enabled);
    }

    #[test]
    fn invalid_env_overrides_are_errors() {
        let mut config = Config::default();
        let err = apply_env_overrides(&mut config, |key| {
            (key == "DEVOP_LOSS_REFRESH_INTERVAL").then(|| "fast".to_string())
        })
        .unwrap_err();
        assert!(err.to_string().contains("DEVOP_LOSS_REFRESH_INTERVAL"));

        let err = apply_env_overrides(&mut config, |key| {
            (key == "DEVOP_LOSS_DOCKER_ENABLED").then(|| "maybe".to_string())
        })
        .unwrap_err();
        assert!(err.to_string().contains("invalid boolean"));

        apply_env_overrides(&mut config, |key| {
            (key == "DEVOP_LOSS_REFRESH_INTERVAL").then(|| "0s".to_string())
        })
        .unwrap();
        assert!(config.validate().is_err());
    }

    #[test]
    fn redaction_hides_secret_values() {
        let mut value = serde_json::json!({
            "app": {"theme": "dark"},
            "collectors": {
                "prometheus": {
                    "endpoints": [{
                        "name": "node",
                        "url": "https://example.com/metrics",
                        "auth": {"password": "hunter2", "token": "tok-123"}
                    }]
                }
            }
        });
        redact_json_value(&mut value);
        let text = value.to_string();
        assert!(!text.contains("hunter2"));
        assert!(!text.contains("tok-123"));
        assert!(text.contains("[REDACTED]"));
        assert!(text.contains("https://example.com/metrics"));
        assert!(text.contains("dark"));
    }

    #[test]
    fn redacted_yaml_of_config_is_valid_yaml() {
        let mut config = Config::default();
        config.app.theme = Theme::Light;
        let yaml = config.to_redacted_yaml().unwrap();
        let parsed: Config = serde_yaml::from_str(&yaml).unwrap();
        assert_eq!(parsed, config);
        let json = config.to_redacted_json().unwrap();
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(value["app"]["theme"], "light");
    }

    #[test]
    fn init_and_load_temp_config() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested/config.yaml");
        assert!(init_config(&path, false).unwrap());
        assert!(init_config(&path, false).is_err());
        assert!(init_config(&path, true).unwrap());

        let config = Config::load_file(&path).unwrap();
        assert!(config.collectors.system.enabled);
        assert!(config.validate().is_ok());
    }
}
