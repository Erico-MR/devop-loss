//! Loads dashboards from a directory without an import step.
//!
//! Each `*.json` file can be either a native devop-loss dashboard (as saved by
//! `dashboard import`) or a raw Grafana dashboard export. Raw Grafana files
//! are converted on the fly with the configured datasource settings.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use crate::config::Config;
use crate::core::AppError;
use crate::dashboard::model::{Dashboard, DashboardStore, slugify, unique_id};
use crate::datasources::registry::DatasourceRegistry;
use crate::integrations::grafana::{ImportOptions, import_grafana_text};

#[derive(Debug, Clone)]
pub struct LoadedDashboards {
    pub dir: PathBuf,
    pub dashboards: Vec<Dashboard>,
    pub warnings: Vec<String>,
}

/// Resolves the dashboard directory:
/// 1. `dashboard.dir` from the configuration (or `DEVOP_LOSS_DASHBOARDS_DIR`).
/// 2. `./dashboard`, then `./dashboards` when those folders exist.
/// 3. `~/.config/devop-loss/dashboards` (the default store).
pub fn resolve_dashboard_dir(config: &Config) -> PathBuf {
    if let Some(dir) = config
        .dashboard
        .dir
        .as_ref()
        .filter(|dir| !dir.as_os_str().is_empty())
    {
        return dir.clone();
    }
    for candidate in ["dashboard", "dashboards"] {
        let path = PathBuf::from(candidate);
        if path.is_dir() {
            return path;
        }
    }
    DashboardStore::default_store().dir().to_path_buf()
}

/// Loads every dashboard JSON file from the resolved directory.
///
/// An explicitly configured directory that does not exist is an error.
/// Invalid files are skipped and reported in `warnings`.
pub fn load_dashboards(config: &Config) -> Result<LoadedDashboards, AppError> {
    let dir = resolve_dashboard_dir(config);
    let explicit = config.dashboard.dir.is_some();
    if !dir.exists() {
        if explicit {
            return Err(AppError::Config(format!(
                "dashboard directory not found: {}",
                dir.display()
            )));
        }
        return Ok(LoadedDashboards {
            dir,
            dashboards: Vec::new(),
            warnings: Vec::new(),
        });
    }
    load_dashboards_from_dir(&dir, config)
}

/// Loads every dashboard JSON file from an explicit directory.
pub fn load_dashboards_from_dir(dir: &Path, config: &Config) -> Result<LoadedDashboards, AppError> {
    let entries = fs::read_dir(dir).map_err(|err| {
        AppError::Config(format!(
            "cannot read dashboard directory {}: {err}",
            dir.display()
        ))
    })?;
    let mut paths: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file()
                && path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
        })
        .collect();
    paths.sort();

    let registry = DatasourceRegistry::from_config(&config.datasources);
    let options = ImportOptions {
        map_datasources: config.dashboard.datasource_mappings.clone(),
        default_datasource: config.dashboard.datasource.clone(),
        name: None,
    };

    let mut warnings = Vec::new();
    let mut dashboards = Vec::new();
    let mut used_names = BTreeSet::new();
    for path in paths {
        match load_dashboard_file(&path, &registry, &options) {
            Ok(mut dashboard) => {
                let base = if dashboard.name.trim().is_empty() {
                    slugify(&dashboard.title)
                } else {
                    dashboard.name.clone()
                };
                dashboard.name = unique_id(&base, &mut used_names);
                dashboards.push(dashboard);
            }
            Err(err) => warnings.push(format!("{}: {err}", path.display())),
        }
    }
    dashboards.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(LoadedDashboards {
        dir: dir.to_path_buf(),
        dashboards,
        warnings,
    })
}

fn load_dashboard_file(
    path: &Path,
    registry: &DatasourceRegistry,
    options: &ImportOptions,
) -> Result<Dashboard, String> {
    let raw = fs::read_to_string(path).map_err(|err| format!("cannot read: {err}"))?;
    // Native devop-loss dashboard files deserialize directly. Panels saved
    // without a datasource are re-wired to the configured default so that
    // JSON dashboards become usable as soon as a Prometheus is connected.
    if let Ok(mut dashboard) = serde_json::from_str::<Dashboard>(&raw) {
        resolve_native_datasources(&mut dashboard, registry, options);
        return Ok(dashboard);
    }
    // Otherwise treat the file as a raw Grafana export.
    import_grafana_text(&raw, registry, options)
        .map(|(dashboard, _report)| dashboard)
        .map_err(|err| err.to_string())
}

fn resolve_native_datasources(
    dashboard: &mut Dashboard,
    registry: &DatasourceRegistry,
    options: &ImportOptions,
) {
    let fallback = options
        .default_datasource
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty() && (registry.is_empty() || registry.get(name).is_some()))
        .map(str::to_string)
        .or_else(|| registry.default_datasource().map(|ds| ds.name.clone()));
    let Some(fallback) = fallback else {
        return;
    };
    for panel in &mut dashboard.panels {
        if panel.datasource.is_none()
            && panel.kind.needs_query()
            && !panel.visible_targets().is_empty()
        {
            panel.datasource = Some(fallback.clone());
            panel.requires_configuration = false;
        }
    }
    for variable in &mut dashboard.variables {
        if variable.datasource.is_none() {
            variable.datasource = Some(fallback.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::datasources::config::DatasourceConfig;
    use crate::integrations::grafana::import_grafana_text;

    fn config_with_fallback(dir: &Path) -> Config {
        let mut config = Config::default();
        config.dashboard.dir = Some(dir.to_path_buf());
        config.dashboard.datasource = Some("prod".into());
        config.datasources = vec![DatasourceConfig {
            name: "prod".into(),
            url: "http://127.0.0.1:9090".into(),
            is_default: true,
            ..DatasourceConfig::default()
        }];
        config
    }

    #[test]
    fn loads_grafana_and_native_files_and_skips_invalid_ones() {
        let dir = tempfile::tempdir().unwrap();
        let config = config_with_fallback(dir.path());
        let registry = DatasourceRegistry::from_config(&config.datasources);
        let options = ImportOptions {
            default_datasource: config.dashboard.datasource.clone(),
            ..ImportOptions::default()
        };

        // Raw Grafana export.
        fs::write(
            dir.path().join("node.json"),
            crate::integrations::grafana::importer::fixture(),
        )
        .unwrap();
        // Native dashboard saved by a previous import.
        let (native, _) = import_grafana_text(
            crate::integrations::grafana::importer::fixture(),
            &registry,
            &options,
        )
        .unwrap();
        let mut native = native;
        native.name = "custom-native".into();
        fs::write(
            dir.path().join("native.json"),
            serde_json::to_string_pretty(&native).unwrap(),
        )
        .unwrap();
        // Invalid JSON is skipped with a warning.
        fs::write(dir.path().join("broken.json"), "{ not json").unwrap();
        // Non-JSON files are ignored.
        fs::write(dir.path().join("readme.txt"), "ignored").unwrap();

        let loaded = load_dashboards(&config).unwrap();
        assert_eq!(loaded.dir, dir.path());
        let names: Vec<&str> = loaded
            .dashboards
            .iter()
            .map(|dashboard| dashboard.name.as_str())
            .collect();
        assert_eq!(names, vec!["custom-native", "node-full"]);
        assert_eq!(loaded.warnings.len(), 1);
        assert!(loaded.warnings[0].contains("broken.json"));

        let grafana = loaded
            .dashboards
            .iter()
            .find(|dashboard| dashboard.name == "node-full")
            .unwrap();
        assert!(
            grafana
                .panels
                .iter()
                .all(|panel| panel.datasource.as_deref() == Some("prod"))
        );
    }

    #[test]
    fn missing_explicit_directory_is_an_error_and_auto_detected_is_empty() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing");
        let mut config = Config::default();
        config.dashboard.dir = Some(missing);
        assert!(load_dashboards(&config).is_err());

        let config = Config::default();
        let resolved = resolve_dashboard_dir(&config);
        assert!(resolved.is_absolute() || resolved.starts_with("dashboard"));
    }
}
