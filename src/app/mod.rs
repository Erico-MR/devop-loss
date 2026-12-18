//! Application state and keyboard handling, independent from terminal I/O.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Local, Utc};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use crate::collectors::docker::{ContainerLog, DockerCollector, DockerContainer, DockerSnapshot};
use crate::collectors::register_builtin_collectors;
use crate::collectors::system::{ProcessInfo, SystemCollector, SystemSnapshot};
use crate::config::{Config, Timezone};
use crate::core::{
    AppError, CollectionOutcome, CollectorContext, CollectorHealth, CollectorRegistry, HealthState,
};
use crate::metrics::HistoryStore;

pub const HISTORY_POINTS: usize = 120;
pub const HISTORY_SERIES: usize = 256;
pub const MAX_PROCESS_ROWS: usize = 2_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    Overview,
    System,
    Processes,
    Docker,
    Settings,
}

impl View {
    pub fn title(self) -> &'static str {
        match self {
            View::Overview => "Overview",
            View::System => "System",
            View::Processes => "Processes",
            View::Docker => "Docker",
            View::Settings => "Settings",
        }
    }

    pub fn key(self) -> char {
        match self {
            View::Overview => '1',
            View::System => '2',
            View::Processes => '4',
            View::Docker => '5',
            View::Settings => '0',
        }
    }

    pub fn panel_count(self) -> usize {
        match self {
            View::Overview => 7,
            View::System => 4,
            View::Processes => 1,
            View::Docker => 1,
            View::Settings => 1,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Overlay {
    Help,
    ProcessDetail,
    ContainerDetail,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessSortField {
    Cpu,
    Memory,
    Pid,
}

impl ProcessSortField {
    pub fn label(self) -> &'static str {
        match self {
            ProcessSortField::Cpu => "CPU",
            ProcessSortField::Memory => "MEMORY",
            ProcessSortField::Pid => "PID",
        }
    }

    pub fn next(self) -> Self {
        match self {
            ProcessSortField::Cpu => ProcessSortField::Memory,
            ProcessSortField::Memory => ProcessSortField::Pid,
            ProcessSortField::Pid => ProcessSortField::Cpu,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppAction {
    None,
    Quit,
    Refresh,
}

pub struct App {
    pub config: Config,
    pub config_path: Option<PathBuf>,
    pub used_defaults: bool,
    pub registry: CollectorRegistry,
    pub system_collector: Option<Arc<SystemCollector>>,
    pub docker_collector: Option<Arc<DockerCollector>>,
    pub view: View,
    pub overlay: Option<Overlay>,
    pub paused: bool,
    pub last_update: Option<DateTime<Utc>>,
    pub last_attempt: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
    pub snapshot: Option<SystemSnapshot>,
    pub processes: Vec<ProcessInfo>,
    pub health: Vec<CollectorHealth>,
    pub history: HistoryStore,
    pub selected_process: usize,
    pub process_sort: ProcessSortField,
    pub process_filter: String,
    pub filter_input: bool,
    pub filter_backup: String,
    pub docker_snapshot: Option<DockerSnapshot>,
    pub selected_container: usize,
    pub container_filter: String,
    pub container_filter_input: bool,
    pub container_filter_backup: String,
    pub container_logs: Vec<ContainerLog>,
    pub container_logs_error: Option<String>,
    pub container_logs_loading: bool,
    pub log_request: Option<String>,
    pub focus: usize,
    pub scroll: usize,
    pub status_message: Option<String>,
}

impl App {
    /// Builds the app from configuration, registering built-in collectors.
    pub fn new(
        config: Config,
        config_path: Option<PathBuf>,
        used_defaults: bool,
    ) -> Result<Self, AppError> {
        let builtins = register_builtin_collectors(&config)?;
        Ok(Self::with_integrations(
            config,
            config_path,
            used_defaults,
            builtins.registry,
            builtins.system,
            builtins.docker,
        ))
    }

    /// Builds the app with an explicit registry (used by tests).
    pub fn with_collectors(
        config: Config,
        config_path: Option<PathBuf>,
        used_defaults: bool,
        registry: CollectorRegistry,
        system_collector: Option<Arc<SystemCollector>>,
    ) -> Self {
        Self::with_integrations(
            config,
            config_path,
            used_defaults,
            registry,
            system_collector,
            None,
        )
    }

    /// Builds the app with explicit built-in collector handles.
    pub fn with_integrations(
        config: Config,
        config_path: Option<PathBuf>,
        used_defaults: bool,
        registry: CollectorRegistry,
        system_collector: Option<Arc<SystemCollector>>,
        docker_collector: Option<Arc<DockerCollector>>,
    ) -> Self {
        let mut health = Vec::new();
        for id in registry.ids() {
            health.push(CollectorHealth::starting(id));
        }
        Self {
            config,
            config_path,
            used_defaults,
            registry,
            system_collector,
            docker_collector,
            view: View::Overview,
            overlay: None,
            paused: false,
            last_update: None,
            last_attempt: None,
            last_error: None,
            snapshot: None,
            processes: Vec::new(),
            health,
            history: HistoryStore::new(HISTORY_POINTS, HISTORY_SERIES),
            selected_process: 0,
            process_sort: ProcessSortField::Cpu,
            process_filter: String::new(),
            filter_input: false,
            filter_backup: String::new(),
            docker_snapshot: None,
            selected_container: 0,
            container_filter: String::new(),
            container_filter_input: false,
            container_filter_backup: String::new(),
            container_logs: Vec::new(),
            container_logs_error: None,
            container_logs_loading: false,
            log_request: None,
            focus: 0,
            scroll: 0,
            status_message: None,
        }
    }

    pub fn refresh_interval(&self) -> Duration {
        self.config.app.refresh_interval.as_duration()
    }

    pub fn collector_context(&self) -> CollectorContext {
        CollectorContext {
            refresh_interval: self.refresh_interval(),
        }
    }

    /// Records collection outcomes and updates health, history, snapshot,
    /// processes and error state.
    pub fn record_outcomes(&mut self, outcomes: Vec<CollectionOutcome>) {
        let now = Utc::now();
        self.last_attempt = Some(now);
        let mut errors: Vec<String> = Vec::new();
        let mut had_success = false;

        for outcome in outcomes {
            let id = outcome.collector_id.clone();
            match outcome.result {
                Ok(samples) => {
                    had_success = true;
                    for sample in &samples {
                        self.history.record(sample);
                    }
                    if let Some(entry) = self.health.iter_mut().find(|h| h.id == id) {
                        entry.state = HealthState::Healthy;
                        entry.last_success = Some(now);
                        entry.last_error = None;
                        entry.samples_collected =
                            entry.samples_collected.saturating_add(samples.len() as u64);
                    } else {
                        self.health.push(CollectorHealth {
                            id,
                            state: HealthState::Healthy,
                            last_success: Some(now),
                            last_error: None,
                            message: None,
                            samples_collected: samples.len() as u64,
                        });
                    }
                }
                Err(err) => {
                    let message = err.to_string();
                    errors.push(message.clone());
                    if let Some(entry) = self.health.iter_mut().find(|h| h.id == id) {
                        if entry.state != HealthState::Unavailable {
                            entry.state = HealthState::Degraded;
                        }
                        entry.last_error = Some(message);
                    } else {
                        self.health.push(CollectorHealth {
                            id,
                            state: HealthState::Degraded,
                            last_success: None,
                            last_error: Some(message),
                            message: None,
                            samples_collected: 0,
                        });
                    }
                }
            }
        }

        if let Some(system) = &self.system_collector
            && let Some(snapshot) = system.latest_snapshot()
        {
            self.ingest_snapshot(snapshot, system.latest_processes());
        }
        if let Some(docker) = &self.docker_collector
            && let Some(snapshot) = docker.latest_snapshot()
        {
            self.ingest_docker_snapshot(snapshot);
        }

        if had_success {
            self.last_update = Some(now);
        }
        self.last_error = if errors.is_empty() {
            None
        } else {
            Some(errors.join("; "))
        };
        self.clamp_selection();
    }

    /// Stores a system snapshot and process list, applying the current sort.
    pub fn ingest_snapshot(&mut self, snapshot: SystemSnapshot, mut processes: Vec<ProcessInfo>) {
        cap_processes(&mut processes);
        self.processes = processes;
        self.sort_processes();
        self.snapshot = Some(snapshot);
        self.clamp_selection();
    }

    /// Stores a Docker snapshot and clamps the container selection.
    pub fn ingest_docker_snapshot(&mut self, snapshot: DockerSnapshot) {
        self.docker_snapshot = Some(snapshot);
        self.clamp_selection();
    }

    /// Returns containers matching the current filter, in snapshot order.
    pub fn filtered_containers(&self) -> Vec<&DockerContainer> {
        let terms: Vec<String> = self
            .container_filter
            .split_whitespace()
            .map(|term| term.to_ascii_lowercase())
            .collect();
        let Some(snapshot) = &self.docker_snapshot else {
            return Vec::new();
        };
        if terms.is_empty() {
            return snapshot.containers.iter().collect();
        }
        snapshot
            .containers
            .iter()
            .filter(|container| {
                let ports = container
                    .ports
                    .iter()
                    .map(|port| port.label())
                    .collect::<Vec<_>>()
                    .join(" ");
                let haystack = format!(
                    "{} {} {} {} {} {} {} {}",
                    container.id,
                    container.short_id,
                    container.name,
                    container.image,
                    container.state,
                    container.status,
                    container.health.as_deref().unwrap_or(""),
                    ports
                )
                .to_ascii_lowercase();
                terms.iter().all(|term| haystack.contains(term))
            })
            .collect()
    }

    pub fn selected_container(&self) -> Option<&DockerContainer> {
        let filtered = self.filtered_containers();
        filtered.get(self.selected_container).copied()
    }

    pub fn take_log_request(&mut self) -> Option<String> {
        self.log_request.take()
    }

    /// Applies an on-demand container log result (bounded to the last 200 lines).
    pub fn set_container_logs(&mut self, result: Result<Vec<ContainerLog>, String>) {
        self.container_logs_loading = false;
        match result {
            Ok(mut logs) => {
                if logs.len() > 200 {
                    logs = logs.split_off(logs.len() - 200);
                }
                self.container_logs = logs;
                self.container_logs_error = None;
            }
            Err(err) => {
                self.container_logs.clear();
                self.container_logs_error = Some(err);
            }
        }
    }

    fn request_container_logs(&mut self, container_id: String) {
        self.container_logs.clear();
        self.container_logs_error = None;
        self.container_logs_loading = true;
        self.log_request = Some(container_id);
    }

    /// Replaces health entries with authoritative collector health.
    pub fn set_health(&mut self, health: Vec<CollectorHealth>) {
        if !health.is_empty() {
            self.health = health;
        }
    }

    /// Records a collector start error so it stays visible in the UI.
    pub fn report_collector_error(&mut self, collector_id: &str, message: String) {
        if let Some(entry) = self.health.iter_mut().find(|h| h.id == collector_id) {
            entry.state = HealthState::Degraded;
            entry.last_error = Some(message.clone());
        }
        self.last_error = Some(message);
    }

    pub fn sort_processes(&mut self) {
        match self.process_sort {
            ProcessSortField::Cpu => self.processes.sort_by(|a, b| {
                b.cpu_usage_percent
                    .partial_cmp(&a.cpu_usage_percent)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then(a.pid.cmp(&b.pid))
            }),
            ProcessSortField::Memory => self
                .processes
                .sort_by(|a, b| b.memory_bytes.cmp(&a.memory_bytes).then(a.pid.cmp(&b.pid))),
            ProcessSortField::Pid => self.processes.sort_by_key(|p| p.pid),
        }
    }

    /// Returns processes matching the current filter, in sorted order.
    pub fn filtered_processes(&self) -> Vec<&ProcessInfo> {
        let terms: Vec<String> = self
            .process_filter
            .split_whitespace()
            .map(|term| term.to_ascii_lowercase())
            .collect();
        if terms.is_empty() {
            return self.processes.iter().collect();
        }
        self.processes
            .iter()
            .filter(|process| {
                let haystack = format!(
                    "{} {} {}",
                    process.pid,
                    process.name,
                    process.user.as_deref().unwrap_or("")
                )
                .to_ascii_lowercase();
                terms.iter().all(|term| haystack.contains(term))
            })
            .collect()
    }

    pub fn selected_process(&self) -> Option<&ProcessInfo> {
        let filtered = self.filtered_processes();
        filtered.get(self.selected_process).copied()
    }

    pub fn clamp_selection(&mut self) {
        let len = self.filtered_processes().len();
        if len == 0 {
            self.selected_process = 0;
        } else if self.selected_process >= len {
            self.selected_process = len - 1;
        }
        let container_len = self.filtered_containers().len();
        if container_len == 0 {
            self.selected_container = 0;
        } else if self.selected_container >= container_len {
            self.selected_container = container_len - 1;
        }
    }

    /// True when the last successful data is older than 3 refresh intervals
    /// while live updates are running.
    pub fn is_stale(&self, now: DateTime<Utc>) -> bool {
        if self.paused {
            return false;
        }
        let Some(last) = self.last_update else {
            return false;
        };
        let threshold = chrono::Duration::milliseconds(
            (self.refresh_interval().as_millis() as i64)
                .saturating_mul(3)
                .max(5_000),
        );
        now.signed_duration_since(last) > threshold
    }

    pub fn freshness_seconds(&self, now: DateTime<Utc>) -> Option<i64> {
        let last = self.last_update?;
        Some(now.signed_duration_since(last).num_seconds().max(0))
    }

    /// Formats an instant using the configured timezone.
    pub fn format_time(&self, instant: DateTime<Utc>, fmt: &str) -> String {
        match self.config.app.timezone {
            Timezone::Utc => instant.format(fmt).to_string(),
            Timezone::Local => instant.with_timezone(&Local).format(fmt).to_string(),
        }
    }

    pub fn switch_view(&mut self, view: View) {
        self.view = view;
        self.focus = 0;
        self.scroll = 0;
    }

    pub fn set_status(&mut self, message: impl Into<String>) {
        self.status_message = Some(message.into());
    }

    fn set_sort(&mut self, field: ProcessSortField) {
        self.process_sort = field;
        self.sort_processes();
        self.clamp_selection();
        self.set_status(format!("Processes sorted by {}", field.label()));
    }

    /// Handles a key event and returns the action the event loop must take.
    pub fn handle_key(&mut self, key: KeyEvent) -> AppAction {
        if key.kind == KeyEventKind::Release {
            return AppAction::None;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('C'))
        {
            return AppAction::Quit;
        }

        if let Some(overlay) = self.overlay {
            match key.code {
                KeyCode::Esc | KeyCode::Char('q') => self.overlay = None,
                KeyCode::Char('?') => self.overlay = None,
                KeyCode::Enter
                    if matches!(overlay, Overlay::ProcessDetail | Overlay::ContainerDetail) =>
                {
                    self.overlay = None
                }
                KeyCode::Up | KeyCode::Char('k') if overlay == Overlay::ContainerDetail => {
                    self.scroll = self.scroll.saturating_sub(1);
                }
                KeyCode::Down | KeyCode::Char('j') if overlay == Overlay::ContainerDetail => {
                    self.scroll = self.scroll.saturating_add(1);
                }
                KeyCode::PageUp if overlay == Overlay::ContainerDetail => {
                    self.scroll = self.scroll.saturating_sub(10);
                }
                KeyCode::PageDown if overlay == Overlay::ContainerDetail => {
                    self.scroll = self.scroll.saturating_add(10);
                }
                KeyCode::Char('r') if overlay == Overlay::ContainerDetail => {
                    if let Some(id) = self.selected_container().map(|c| c.id.clone()) {
                        self.request_container_logs(id);
                    }
                }
                _ => {}
            }
            return AppAction::None;
        }

        if self.container_filter_input {
            match key.code {
                KeyCode::Esc => {
                    self.container_filter = self.container_filter_backup.clone();
                    self.container_filter_input = false;
                    self.selected_container = 0;
                    self.clamp_selection();
                }
                KeyCode::Enter => {
                    self.container_filter_input = false;
                }
                KeyCode::Backspace => {
                    self.container_filter.pop();
                    self.selected_container = 0;
                    self.clamp_selection();
                }
                KeyCode::Char(ch)
                    if !key
                        .modifiers
                        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                        && self.container_filter.len() < 64 =>
                {
                    self.container_filter.push(ch);
                    self.selected_container = 0;
                    self.clamp_selection();
                }
                _ => {}
            }
            return AppAction::None;
        }

        if self.filter_input {
            match key.code {
                KeyCode::Esc => {
                    self.process_filter = self.filter_backup.clone();
                    self.filter_input = false;
                    self.selected_process = 0;
                    self.clamp_selection();
                }
                KeyCode::Enter => {
                    self.filter_input = false;
                }
                KeyCode::Backspace => {
                    self.process_filter.pop();
                    self.selected_process = 0;
                    self.clamp_selection();
                }
                KeyCode::Char(ch)
                    if !key
                        .modifiers
                        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                        && self.process_filter.len() < 64 =>
                {
                    self.process_filter.push(ch);
                    self.selected_process = 0;
                    self.clamp_selection();
                }
                _ => {}
            }
            return AppAction::None;
        }

        match key.code {
            KeyCode::Char('q') => return AppAction::Quit,
            KeyCode::Char('?') => {
                self.overlay = Some(Overlay::Help);
                return AppAction::None;
            }
            KeyCode::Char('p') => {
                self.paused = !self.paused;
                if self.paused {
                    self.set_status("Live updates paused (press p to resume)");
                } else {
                    self.set_status("Live updates resumed");
                }
                return AppAction::None;
            }
            KeyCode::Char('r') => {
                self.set_status("Refreshing...");
                return AppAction::Refresh;
            }
            KeyCode::Char('1') => self.switch_view(View::Overview),
            KeyCode::Char('2') => self.switch_view(View::System),
            KeyCode::Char('4') => self.switch_view(View::Processes),
            KeyCode::Char('5') => self.switch_view(View::Docker),
            KeyCode::Char('0') => self.switch_view(View::Settings),
            KeyCode::Char(_digit @ ('3' | '6' | '7' | '8' | '9')) => {
                self.set_status("That view is not available in this build (see README roadmap)");
            }
            KeyCode::Tab => {
                let count = self.view.panel_count();
                self.focus = (self.focus + 1) % count;
                self.scroll = 0;
            }
            KeyCode::BackTab => {
                let count = self.view.panel_count();
                self.focus = (self.focus + count - 1) % count;
                self.scroll = 0;
            }
            KeyCode::Esc => {
                if self.view == View::Processes && !self.process_filter.is_empty() {
                    self.process_filter.clear();
                    self.selected_process = 0;
                    self.clamp_selection();
                    self.set_status("Filter cleared");
                } else if self.view == View::Docker && !self.container_filter.is_empty() {
                    self.container_filter.clear();
                    self.selected_container = 0;
                    self.clamp_selection();
                    self.set_status("Filter cleared");
                } else if self.view != View::Overview {
                    self.switch_view(View::Overview);
                }
            }
            _ => self.handle_view_key(key),
        }
        AppAction::None
    }

    fn handle_view_key(&mut self, key: KeyEvent) {
        match self.view {
            View::Processes => match key.code {
                KeyCode::Char('c') => self.set_sort(ProcessSortField::Cpu),
                KeyCode::Char('m') => self.set_sort(ProcessSortField::Memory),
                KeyCode::Char('s') => {
                    let next = self.process_sort.next();
                    self.set_sort(next);
                }
                KeyCode::Char('/') => {
                    self.filter_backup = self.process_filter.clone();
                    self.filter_input = true;
                    self.set_status(
                        "Filter processes: type text or PID, Enter to apply, Esc to cancel",
                    );
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    self.selected_process = self.selected_process.saturating_sub(1);
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    let len = self.filtered_processes().len();
                    if self.selected_process + 1 < len {
                        self.selected_process += 1;
                    }
                }
                KeyCode::Home => self.selected_process = 0,
                KeyCode::End => {
                    let len = self.filtered_processes().len();
                    self.selected_process = len.saturating_sub(1);
                }
                KeyCode::PageUp => {
                    self.selected_process = self.selected_process.saturating_sub(10);
                }
                KeyCode::PageDown => {
                    let len = self.filtered_processes().len();
                    self.selected_process = (self.selected_process + 10).min(len.saturating_sub(1));
                }
                KeyCode::Enter if self.selected_process().is_some() => {
                    self.overlay = Some(Overlay::ProcessDetail);
                }
                _ => {}
            },
            View::Docker => match key.code {
                KeyCode::Char('/') => {
                    self.container_filter_backup = self.container_filter.clone();
                    self.container_filter_input = true;
                    self.set_status(
                        "Filter containers: type name, image, state or ID, Enter to apply, Esc to cancel",
                    );
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    self.selected_container = self.selected_container.saturating_sub(1);
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    let len = self.filtered_containers().len();
                    if self.selected_container + 1 < len {
                        self.selected_container += 1;
                    }
                }
                KeyCode::Home => self.selected_container = 0,
                KeyCode::End => {
                    let len = self.filtered_containers().len();
                    self.selected_container = len.saturating_sub(1);
                }
                KeyCode::PageUp => {
                    self.selected_container = self.selected_container.saturating_sub(10);
                }
                KeyCode::PageDown => {
                    let len = self.filtered_containers().len();
                    self.selected_container =
                        (self.selected_container + 10).min(len.saturating_sub(1));
                }
                KeyCode::Enter => {
                    let selected = self
                        .selected_container()
                        .map(|container| container.id.clone());
                    if let Some(id) = selected {
                        self.scroll = 0;
                        self.overlay = Some(Overlay::ContainerDetail);
                        self.request_container_logs(id);
                    }
                }
                _ => {}
            },
            View::System | View::Settings => match key.code {
                KeyCode::Up | KeyCode::Char('k') => {
                    self.scroll = self.scroll.saturating_sub(1);
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    self.scroll = self.scroll.saturating_add(1);
                }
                KeyCode::PageUp => {
                    self.scroll = self.scroll.saturating_sub(10);
                }
                KeyCode::PageDown => {
                    self.scroll = self.scroll.saturating_add(10);
                }
                KeyCode::Home => self.scroll = 0,
                _ => {}
            },
            View::Overview => {}
        }
    }
}

fn cap_processes(processes: &mut Vec<ProcessInfo>) {
    if processes.len() > MAX_PROCESS_ROWS {
        processes.sort_by(|a, b| {
            b.cpu_usage_percent
                .partial_cmp(&a.cpu_usage_percent)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        processes.truncate(MAX_PROCESS_ROWS);
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::collectors::system::{CpuInfo, HostInfo, LoadAverage, MemoryInfo, ProcessSummary};
    use crate::core::CollectorRegistry;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn test_app() -> App {
        App::with_collectors(
            Config::default(),
            None,
            true,
            CollectorRegistry::new(),
            None,
        )
    }

    fn test_snapshot() -> SystemSnapshot {
        SystemSnapshot {
            timestamp: Utc::now(),
            host: HostInfo {
                hostname: "host".into(),
                os_name: Some("TestOS".into()),
                os_version: Some("1".into()),
                long_os_version: Some("TestOS 1".into()),
                kernel_version: Some("6".into()),
                cpu_arch: Some("x86_64".into()),
                uptime_seconds: 10,
                logical_cpus: 1,
            },
            cpu: CpuInfo {
                usage_percent: 1.0,
                per_core_percent: vec![1.0],
                core_count: 1,
            },
            memory: MemoryInfo {
                total_bytes: 100,
                used_bytes: 50,
                available_bytes: 50,
                usage_percent: 50.0,
                swap_total_bytes: 0,
                swap_used_bytes: 0,
                swap_usage_percent: 0.0,
            },
            disks: vec![],
            networks: vec![],
            load_average: Some(LoadAverage {
                one: 0.1,
                five: 0.2,
                fifteen: 0.3,
            }),
            process_summary: ProcessSummary {
                total: 3,
                running: 1,
            },
        }
    }

    fn process(pid: u32, name: &str, cpu: f64, memory: u64) -> ProcessInfo {
        ProcessInfo {
            pid,
            name: name.into(),
            user: Some("user".into()),
            cpu_usage_percent: cpu,
            memory_bytes: memory,
            memory_percent: 1.0,
            threads: Some(2),
            status: "Run".into(),
            run_time_seconds: 10,
        }
    }

    #[test]
    fn switches_views_with_number_keys() {
        let mut app = test_app();
        assert_eq!(app.view, View::Overview);
        app.handle_key(key(KeyCode::Char('2')));
        assert_eq!(app.view, View::System);
        app.handle_key(key(KeyCode::Char('4')));
        assert_eq!(app.view, View::Processes);
        app.handle_key(key(KeyCode::Char('5')));
        assert_eq!(app.view, View::Docker);
        app.handle_key(key(KeyCode::Char('0')));
        assert_eq!(app.view, View::Settings);
        app.handle_key(key(KeyCode::Char('1')));
        assert_eq!(app.view, View::Overview);
        app.handle_key(key(KeyCode::Char('3')));
        assert_eq!(app.view, View::Overview);
        assert!(
            app.status_message
                .as_deref()
                .unwrap()
                .contains("not available")
        );
    }

    #[test]
    fn tab_and_shift_tab_cycle_focus() {
        let mut app = test_app();
        app.handle_key(key(KeyCode::Tab));
        assert_eq!(app.focus, 1);
        app.handle_key(key(KeyCode::Tab));
        assert_eq!(app.focus, 2);
        app.handle_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT));
        assert_eq!(app.focus, 1);
        for _ in 0..7 {
            app.handle_key(key(KeyCode::Tab));
        }
        assert_eq!(app.focus, 1);
    }

    #[test]
    fn pause_resume_and_refresh() {
        let mut app = test_app();
        assert_eq!(app.handle_key(key(KeyCode::Char('p'))), AppAction::None);
        assert!(app.paused);
        assert!(app.status_message.as_deref().unwrap().contains("paused"));
        app.handle_key(key(KeyCode::Char('p')));
        assert!(!app.paused);
        assert_eq!(app.handle_key(key(KeyCode::Char('r'))), AppAction::Refresh);
        assert_eq!(app.handle_key(key(KeyCode::Char('q'))), AppAction::Quit);
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)),
            AppAction::Quit
        );
    }

    #[test]
    fn help_overlay_opens_and_closes() {
        let mut app = test_app();
        app.handle_key(key(KeyCode::Char('?')));
        assert_eq!(app.overlay, Some(Overlay::Help));
        // Other keys are ignored while the overlay is open.
        app.handle_key(key(KeyCode::Char('2')));
        assert_eq!(app.view, View::Overview);
        app.handle_key(key(KeyCode::Esc));
        assert_eq!(app.overlay, None);
    }

    #[test]
    fn esc_returns_to_overview() {
        let mut app = test_app();
        app.handle_key(key(KeyCode::Char('2')));
        app.handle_key(key(KeyCode::Esc));
        assert_eq!(app.view, View::Overview);
    }

    #[test]
    fn ingests_snapshot_and_sorts_processes() {
        let mut app = test_app();
        app.ingest_snapshot(
            test_snapshot(),
            vec![
                process(10, "small", 1.0, 500),
                process(20, "big", 50.0, 100),
                process(30, "mid", 5.0, 900),
            ],
        );
        assert_eq!(app.snapshot.as_ref().unwrap().host.hostname, "host");
        assert_eq!(app.processes[0].pid, 20);
        app.handle_key(key(KeyCode::Char('2')));
        app.handle_key(key(KeyCode::Char('4')));
        app.handle_key(key(KeyCode::Char('m')));
        assert_eq!(app.process_sort, ProcessSortField::Memory);
        assert_eq!(app.processes[0].pid, 30);
        app.handle_key(key(KeyCode::Char('s')));
        assert_eq!(app.process_sort, ProcessSortField::Pid);
        assert_eq!(app.processes[0].pid, 10);
        app.handle_key(key(KeyCode::Char('s')));
        assert_eq!(app.process_sort, ProcessSortField::Cpu);
    }

    #[test]
    fn process_filter_and_selection() {
        let mut app = test_app();
        app.ingest_snapshot(
            test_snapshot(),
            vec![process(10, "alpha", 2.0, 10), process(20, "beta", 1.0, 20)],
        );
        app.handle_key(key(KeyCode::Char('4')));
        app.handle_key(key(KeyCode::Char('/')));
        assert!(app.filter_input);
        for ch in "bet".chars() {
            app.handle_key(key(KeyCode::Char(ch)));
        }
        let filtered = app.filtered_processes();
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].pid, 20);
        app.handle_key(key(KeyCode::Enter));
        assert!(!app.filter_input);
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.overlay, Some(Overlay::ProcessDetail));
        app.handle_key(key(KeyCode::Esc));
        assert_eq!(app.overlay, None);
        // Escape clears the active filter before leaving the view.
        app.handle_key(key(KeyCode::Esc));
        assert!(app.process_filter.is_empty());
        assert_eq!(app.view, View::Processes);
    }

    #[test]
    fn filter_cancel_restores_previous_filter() {
        let mut app = test_app();
        app.process_filter = "alpha".into();
        app.handle_key(key(KeyCode::Char('4')));
        app.handle_key(key(KeyCode::Char('/')));
        app.handle_key(key(KeyCode::Char('x')));
        assert_eq!(app.process_filter, "alphax");
        app.handle_key(key(KeyCode::Esc));
        assert_eq!(app.process_filter, "alpha");
        assert!(!app.filter_input);
    }

    #[test]
    fn process_selection_is_clamped() {
        let mut app = test_app();
        app.ingest_snapshot(test_snapshot(), vec![process(1, "a", 1.0, 1)]);
        app.handle_key(key(KeyCode::Char('4')));
        app.handle_key(key(KeyCode::Down));
        assert_eq!(app.selected_process, 0);
        app.handle_key(key(KeyCode::End));
        assert_eq!(app.selected_process, 0);
    }

    #[test]
    fn missing_collector_produces_clear_error_state() {
        let mut app = test_app();
        app.record_outcomes(vec![CollectionOutcome {
            collector_id: "system".into(),
            result: Err(AppError::collector("system", "boom")),
        }]);
        assert!(app.last_error.as_deref().unwrap().contains("boom"));
        assert_eq!(app.health[0].state, HealthState::Degraded);
        assert!(app.last_update.is_none());
    }

    #[test]
    fn failure_keeps_unavailable_state() {
        let mut app = test_app();
        app.health = vec![CollectorHealth::unavailable("docker", "planned")];
        app.record_outcomes(vec![CollectionOutcome {
            collector_id: "docker".into(),
            result: Err(AppError::not_available("planned")),
        }]);
        assert_eq!(app.health[0].state, HealthState::Unavailable);
    }

    #[test]
    fn stale_detection_respects_pause() {
        let mut app = test_app();
        app.ingest_snapshot(test_snapshot(), vec![]);
        let old = Utc::now() - chrono::Duration::seconds(60);
        app.last_update = Some(old);
        assert!(app.is_stale(Utc::now()));
        app.paused = true;
        assert!(!app.is_stale(Utc::now()));
        app.paused = false;
        app.last_update = Some(Utc::now());
        assert!(!app.is_stale(Utc::now()));
    }

    #[test]
    fn history_records_samples_with_bounded_size() {
        use crate::metrics::MetricSample;
        let mut app = test_app();
        let now = Utc::now();
        for i in 0..HISTORY_POINTS + 20 {
            let sample = MetricSample::gauge(
                "system.cpu.usage",
                (i % 100) as f64,
                now + chrono::Duration::milliseconds(i as i64),
                "system",
            );
            app.record_outcomes(vec![CollectionOutcome {
                collector_id: "system".into(),
                result: Ok(vec![sample]),
            }]);
        }
        let entry = app.history.get("system.cpu.usage").unwrap();
        assert!(entry.buffer.len() <= HISTORY_POINTS);
        assert_eq!(entry.buffer.len(), HISTORY_POINTS);
        assert!(app.health[0].samples_collected as usize >= HISTORY_POINTS);
    }

    #[test]
    fn refresh_interval_helper_matches_config() {
        let mut app = test_app();
        app.config.app.refresh_interval = crate::config::HumanDuration(Duration::from_millis(500));
        assert_eq!(app.refresh_interval(), Duration::from_millis(500));
        assert_eq!(
            app.collector_context().refresh_interval,
            Duration::from_millis(500)
        );
    }
}
