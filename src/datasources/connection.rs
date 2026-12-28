//! Persistent record of the last successful Prometheus connection test.
//!
//! The state file is informational (shown by `datasource list` and inspected by
//! the CLI) and is written every time a live health check succeeds or fails.
//! Dashboards always verify connectivity live before running: this file never
//! grants access on its own.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::config::default_config_path;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ConnectionInfo {
    pub url: String,
    pub connected: bool,
    pub checked_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connected_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ConnectionState {
    #[serde(default)]
    pub connections: BTreeMap<String, ConnectionInfo>,
}

/// State file located next to the configuration file in use.
pub fn state_path_for_config(config_path: Option<&Path>) -> PathBuf {
    let config_path = config_path
        .map(Path::to_path_buf)
        .unwrap_or_else(default_config_path);
    match config_path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join("connections.json"),
        _ => PathBuf::from("connections.json"),
    }
}

pub fn load_state(path: &Path) -> ConnectionState {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str::<ConnectionState>(&raw).ok())
        .unwrap_or_default()
}

fn save_state(path: &Path, state: &ConnectionState) {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(raw) = serde_json::to_string_pretty(state) {
        let _ = std::fs::write(path, raw);
    }
}

fn update<F: FnOnce(&mut ConnectionState)>(config_path: Option<&Path>, update: F) {
    let path = state_path_for_config(config_path);
    let mut state = load_state(&path);
    update(&mut state);
    save_state(&path, &state);
}

pub fn mark_connected(
    config_path: Option<&Path>,
    name: &str,
    url: &str,
    version: Option<&str>,
    latency_ms: u64,
) {
    let now = Utc::now();
    update(config_path, |state| {
        let previous_connected_at = state
            .connections
            .get(name)
            .filter(|info| info.url == url && info.connected)
            .and_then(|info| info.connected_at);
        state.connections.insert(
            name.to_string(),
            ConnectionInfo {
                url: url.to_string(),
                connected: true,
                checked_at: now,
                connected_at: Some(previous_connected_at.unwrap_or(now)),
                version: version.map(str::to_string),
                latency_ms: Some(latency_ms),
                last_error: None,
            },
        );
    });
}

pub fn mark_disconnected(config_path: Option<&Path>, name: &str, url: &str, error: &str) {
    let now = Utc::now();
    update(config_path, |state| {
        state.connections.insert(
            name.to_string(),
            ConnectionInfo {
                url: url.to_string(),
                connected: false,
                checked_at: now,
                connected_at: None,
                version: None,
                latency_ms: None,
                last_error: Some(error.to_string()),
            },
        );
    });
}

pub fn forget(config_path: Option<&Path>, name: &str) {
    update(config_path, |state| {
        state.connections.remove(name);
    });
}

pub fn is_connected(config_path: Option<&Path>, name: &str, url: &str) -> bool {
    let path = state_path_for_config(config_path);
    let state = load_state(&path);
    state
        .connections
        .get(name)
        .is_some_and(|info| info.connected && info.url == url)
}
