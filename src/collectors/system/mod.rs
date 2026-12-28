//! Native system collector for CPU, memory, filesystems, disk I/O, network,
//! load average, uptime and processes.
//!
//! Platform notes:
//! - CPU, memory, swap, filesystems, network and processes are available on
//!   Linux, macOS and Windows through `sysinfo`.
//! - Disk I/O counters come from `Disk::usage()` and depend on OS support.
//! - Load average is not supported on Windows; it is reported as `None` and the
//!   corresponding metrics are omitted instead of pretending they exist.
//! - Per-process thread counts are reported only when the OS exposes tasks
//!   (`Process::tasks()`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sysinfo::{
    CpuRefreshKind, Disks, MINIMUM_CPU_UPDATE_INTERVAL, Networks, ProcessRefreshKind,
    ProcessesToUpdate, System, Users,
};

use crate::core::{
    AppError, Collector, CollectorContext, CollectorDescriptor, CollectorHealth, HealthState,
};
use crate::metrics::MetricSample;

pub const COLLECTOR_ID: &str = "system";

const CAPABILITIES: &[&str] = &[
    "cpu",
    "per_core_cpu",
    "memory",
    "swap",
    "filesystem",
    "disk_io",
    "network",
    "load_average",
    "uptime",
    "processes",
];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HostInfo {
    pub hostname: String,
    pub os_name: Option<String>,
    pub os_version: Option<String>,
    pub long_os_version: Option<String>,
    pub kernel_version: Option<String>,
    pub cpu_arch: Option<String>,
    pub uptime_seconds: u64,
    pub logical_cpus: usize,
    /// True when devop-loss runs inside a container (Docker, Podman, Kubernetes).
    /// The other fields are then scoped to the container namespaces, not the host.
    #[serde(default)]
    pub in_container: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CpuInfo {
    pub usage_percent: f64,
    pub per_core_percent: Vec<f64>,
    pub core_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MemoryInfo {
    pub total_bytes: u64,
    pub used_bytes: u64,
    pub available_bytes: u64,
    pub usage_percent: f64,
    pub swap_total_bytes: u64,
    pub swap_used_bytes: u64,
    pub swap_usage_percent: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DiskInfo {
    pub name: String,
    pub mount_point: String,
    pub file_system: String,
    pub total_bytes: u64,
    pub available_bytes: u64,
    pub used_bytes: u64,
    pub usage_percent: f64,
    pub read_bytes_per_second: f64,
    pub write_bytes_per_second: f64,
    pub total_read_bytes: u64,
    pub total_written_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct NetworkInfo {
    pub interface: String,
    pub received_bytes_per_second: f64,
    pub transmitted_bytes_per_second: f64,
    pub total_received_bytes: u64,
    pub total_transmitted_bytes: u64,
    pub total_packets_received: u64,
    pub total_packets_transmitted: u64,
    pub total_errors_on_received: u64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct LoadAverage {
    pub one: f64,
    pub five: f64,
    pub fifteen: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ProcessInfo {
    pub pid: u32,
    pub name: String,
    pub user: Option<String>,
    pub cpu_usage_percent: f64,
    pub memory_bytes: u64,
    pub memory_percent: f64,
    pub threads: Option<usize>,
    pub status: String,
    pub run_time_seconds: u64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProcessSummary {
    pub total: usize,
    pub running: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SystemSnapshot {
    pub timestamp: DateTime<Utc>,
    pub host: HostInfo,
    pub cpu: CpuInfo,
    pub memory: MemoryInfo,
    pub disks: Vec<DiskInfo>,
    pub networks: Vec<NetworkInfo>,
    pub load_average: Option<LoadAverage>,
    pub process_summary: ProcessSummary,
}

struct HostStatic {
    hostname: String,
    os_name: Option<String>,
    os_version: Option<String>,
    long_os_version: Option<String>,
    kernel_version: Option<String>,
    cpu_arch: Option<String>,
    in_container: bool,
}

impl HostStatic {
    fn detect() -> Self {
        Self {
            hostname: System::host_name().unwrap_or_else(|_| "unknown".to_string()),
            os_name: System::name().ok(),
            os_version: System::os_version().ok(),
            long_os_version: System::long_os_version().ok(),
            kernel_version: System::kernel_version().ok(),
            cpu_arch: Some(System::cpu_arch()),
            in_container: detect_in_container(),
        }
    }
}

/// Detects whether the current process runs inside a container.
fn detect_in_container() -> bool {
    if std::path::Path::new("/.dockerenv").exists()
        || std::path::Path::new("/run/.containerenv").exists()
    {
        return true;
    }
    if std::env::var_os("container").is_some_and(|value| !value.is_empty()) {
        return true;
    }
    std::fs::read_to_string("/proc/1/cgroup")
        .map(|text| cgroup_indicates_container(&text))
        .unwrap_or(false)
}

/// Checks cgroup paths for container runtimes.
fn cgroup_indicates_container(text: &str) -> bool {
    const MARKERS: &[&str] = &[
        "docker",
        "kubepods",
        "containerd",
        "lxc",
        "podman",
        "libpod",
        "crio",
    ];
    let lower = text.to_ascii_lowercase();
    MARKERS.iter().any(|marker| lower.contains(marker))
}

struct SystemState {
    sys: System,
    disks: Disks,
    networks: Networks,
    users: Users,
    host: HostStatic,
    last_cpu_refresh: Option<Instant>,
    last_rate_at: Option<Instant>,
    prev_disk_totals: HashMap<String, (u64, u64)>,
    prev_net_totals: HashMap<String, (u64, u64)>,
    snapshot: Option<SystemSnapshot>,
    processes: Vec<ProcessInfo>,
}

impl SystemState {
    fn new() -> Result<Self, AppError> {
        let mut sys = System::new().map_err(|err| {
            AppError::collector(COLLECTOR_ID, format!("cannot initialize system: {err}"))
        })?;
        sys.refresh_cpu_list(CpuRefreshKind::everything());
        sys.refresh_cpu_usage();
        let disks = Disks::new_with_refreshed_list().map_err(|err| {
            AppError::collector(COLLECTOR_ID, format!("cannot list filesystems: {err}"))
        })?;
        let networks = Networks::new_with_refreshed_list().map_err(|err| {
            AppError::collector(
                COLLECTOR_ID,
                format!("cannot list network interfaces: {err}"),
            )
        })?;
        let users = Users::new_with_refreshed_list().map_err(|err| {
            AppError::collector(COLLECTOR_ID, format!("cannot list users: {err}"))
        })?;
        Ok(Self {
            sys,
            disks,
            networks,
            users,
            host: HostStatic::detect(),
            last_cpu_refresh: Some(Instant::now()),
            last_rate_at: None,
            prev_disk_totals: HashMap::new(),
            prev_net_totals: HashMap::new(),
            snapshot: None,
            processes: Vec::new(),
        })
    }

    fn collect_snapshot(&mut self) -> Result<SystemSnapshot, String> {
        // CPU usage needs at least MINIMUM_CPU_UPDATE_INTERVAL between refreshes.
        if let Some(last) = self.last_cpu_refresh {
            let elapsed = last.elapsed();
            if elapsed < MINIMUM_CPU_UPDATE_INTERVAL {
                std::thread::sleep(MINIMUM_CPU_UPDATE_INTERVAL - elapsed);
            }
        }
        self.sys.refresh_cpu_usage();
        self.last_cpu_refresh = Some(Instant::now());
        self.sys.refresh_memory();
        self.sys.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            ProcessRefreshKind::nothing()
                .with_cpu()
                .with_memory()
                .with_tasks(),
        );
        self.disks.refresh(true);
        self.networks.refresh(true);

        let now_instant = Instant::now();
        let elapsed_secs = self
            .last_rate_at
            .map(|at| now_instant.duration_since(at).as_secs_f64())
            .filter(|secs| *secs > 0.0);
        self.last_rate_at = Some(now_instant);
        let timestamp = Utc::now();

        let per_core_percent: Vec<f64> = self
            .sys
            .cpus()
            .iter()
            .map(|cpu| sanitize_percent(cpu.usage() as f64))
            .collect();
        let cpu_usage = sanitize_percent(self.sys.global_cpu_usage() as f64);
        let cpu = CpuInfo {
            usage_percent: cpu_usage,
            core_count: per_core_percent.len(),
            per_core_percent,
        };

        let total_memory = self.sys.total_memory();
        let used_memory = self.sys.used_memory();
        let available_memory = self.sys.available_memory();
        let swap_total = self.sys.total_swap();
        let swap_used = self.sys.used_swap();
        let memory = MemoryInfo {
            total_bytes: total_memory,
            used_bytes: used_memory,
            available_bytes: available_memory,
            usage_percent: ratio_percent(used_memory, total_memory),
            swap_total_bytes: swap_total,
            swap_used_bytes: swap_used,
            swap_usage_percent: ratio_percent(swap_used, swap_total),
        };

        let mut disks = Vec::new();
        for disk in &self.disks {
            let total = disk.total_space();
            if total == 0 {
                continue;
            }
            let mount = disk.mount_point().to_string_lossy().into_owned();
            let name = disk.name().to_string_lossy().into_owned();
            let file_system = disk.file_system().to_string_lossy().into_owned();
            let available = disk.available_space();
            let used = total.saturating_sub(available);
            let usage = disk.usage();
            let totals = (usage.total_read_bytes, usage.total_written_bytes);
            let (read_bps, write_bps) =
                match (self.prev_disk_totals.get(&mount).copied(), elapsed_secs) {
                    (Some((prev_r, prev_w)), Some(secs)) => {
                        let d_read = totals.0.saturating_sub(prev_r) as f64;
                        let d_write = totals.1.saturating_sub(prev_w) as f64;
                        (d_read / secs, d_write / secs)
                    }
                    _ => (0.0, 0.0),
                };
            self.prev_disk_totals.insert(mount.clone(), totals);
            disks.push(DiskInfo {
                name,
                mount_point: mount,
                file_system,
                total_bytes: total,
                available_bytes: available,
                used_bytes: used,
                usage_percent: ratio_percent(used, total),
                read_bytes_per_second: read_bps,
                write_bytes_per_second: write_bps,
                total_read_bytes: totals.0,
                total_written_bytes: totals.1,
            });
        }
        disks.sort_by(|a, b| a.mount_point.cmp(&b.mount_point));

        let mut networks = Vec::new();
        for (interface, data) in self.networks.iter() {
            let interface = interface.to_string_lossy().into_owned();
            let totals = (data.total_received(), data.total_transmitted());
            let (rx_bps, tx_bps) =
                match (self.prev_net_totals.get(&interface).copied(), elapsed_secs) {
                    (Some((prev_rx, prev_tx)), Some(secs)) => {
                        let d_rx = totals.0.saturating_sub(prev_rx) as f64;
                        let d_tx = totals.1.saturating_sub(prev_tx) as f64;
                        (d_rx / secs, d_tx / secs)
                    }
                    _ => (0.0, 0.0),
                };
            self.prev_net_totals.insert(interface.clone(), totals);
            networks.push(NetworkInfo {
                interface,
                received_bytes_per_second: rx_bps,
                transmitted_bytes_per_second: tx_bps,
                total_received_bytes: totals.0,
                total_transmitted_bytes: totals.1,
                total_packets_received: data.total_packets_received(),
                total_packets_transmitted: data.total_packets_transmitted(),
                total_errors_on_received: data.total_errors_on_received(),
            });
        }
        networks.sort_by(|a, b| a.interface.cmp(&b.interface));

        let load_average = System::load_average().ok().map(|load| LoadAverage {
            one: load.one,
            five: load.five,
            fifteen: load.fifteen,
        });

        let mut processes = Vec::with_capacity(self.sys.processes().len());
        let mut running = 0usize;
        for (pid, process) in self.sys.processes() {
            let is_running = process.status() == sysinfo::ProcessStatus::Run;
            if is_running {
                running += 1;
            }
            let name = process.name().to_string_lossy().into_owned();
            let user = process
                .user_id()
                .and_then(|uid| self.users.get_user_by_id(uid))
                .map(|user| user.name().to_string());
            let memory_bytes = process.memory();
            processes.push(ProcessInfo {
                pid: pid.as_u32(),
                name,
                user,
                cpu_usage_percent: sanitize_percent(process.cpu_usage() as f64),
                memory_bytes,
                memory_percent: ratio_percent(memory_bytes, total_memory),
                threads: process.tasks().map(|tasks| tasks.len()),
                status: format!("{:?}", process.status()),
                run_time_seconds: process.run_time(),
            });
        }
        let process_summary = ProcessSummary {
            total: processes.len(),
            running,
        };

        let snapshot = SystemSnapshot {
            timestamp,
            host: HostInfo {
                hostname: self.host.hostname.clone(),
                os_name: self.host.os_name.clone(),
                os_version: self.host.os_version.clone(),
                long_os_version: self.host.long_os_version.clone(),
                kernel_version: self.host.kernel_version.clone(),
                cpu_arch: self.host.cpu_arch.clone(),
                uptime_seconds: System::uptime().unwrap_or(0),
                logical_cpus: cpu.core_count,
                in_container: self.host.in_container,
            },
            cpu,
            memory,
            disks,
            networks,
            load_average,
            process_summary,
        };

        self.processes = processes;
        self.snapshot = Some(snapshot.clone());
        Ok(snapshot)
    }
}

fn sanitize_percent(value: f64) -> f64 {
    if value.is_finite() {
        value.clamp(0.0, 100.0 * 4.0)
    } else {
        0.0
    }
}

fn ratio_percent(part: u64, total: u64) -> f64 {
    if total == 0 {
        0.0
    } else {
        (part as f64 / total as f64 * 100.0).clamp(0.0, 100.0)
    }
}

pub struct SystemCollector {
    state: Arc<Mutex<SystemState>>,
    health: Mutex<CollectorHealth>,
}

impl SystemCollector {
    pub fn new() -> Result<Self, AppError> {
        let state = SystemState::new()?;
        Ok(Self {
            state: Arc::new(Mutex::new(state)),
            health: Mutex::new(CollectorHealth::starting(COLLECTOR_ID)),
        })
    }

    /// Returns the most recent snapshot, if collection succeeded at least once.
    pub fn latest_snapshot(&self) -> Option<SystemSnapshot> {
        self.state
            .lock()
            .ok()
            .and_then(|state| state.snapshot.clone())
    }

    /// Returns the process list from the most recent collection.
    pub fn latest_processes(&self) -> Vec<ProcessInfo> {
        self.state
            .lock()
            .map(|state| state.processes.clone())
            .unwrap_or_default()
    }

    fn record_success(&self, sample_count: usize) {
        if let Ok(mut health) = self.health.lock() {
            health.state = HealthState::Healthy;
            health.last_success = Some(Utc::now());
            health.last_error = None;
            health.message = None;
            health.samples_collected = health.samples_collected.saturating_add(sample_count as u64);
        }
    }

    fn record_failure(&self, message: &str) {
        if let Ok(mut health) = self.health.lock() {
            health.state = HealthState::Degraded;
            health.last_error = Some(message.to_string());
        }
    }
}

#[async_trait]
impl Collector for SystemCollector {
    fn descriptor(&self) -> CollectorDescriptor {
        CollectorDescriptor {
            id: COLLECTOR_ID,
            display_name: "System",
            description: "Native host metrics: CPU, memory, swap, filesystems, disk I/O, network, load average, uptime and processes",
            capabilities: CAPABILITIES,
        }
    }

    async fn start(&self, _ctx: CollectorContext) -> Result<(), AppError> {
        // State is initialized in `new`; refresh once so the first collection
        // has a CPU baseline.
        let state = self.state.clone();
        let result = tokio::task::spawn_blocking(move || {
            let mut guard = state
                .lock()
                .map_err(|_| "collector state lock poisoned".to_string())?;
            guard.sys.refresh_cpu_usage();
            guard.last_cpu_refresh = Some(Instant::now());
            Ok::<(), String>(())
        })
        .await
        .map_err(|err| AppError::collector(COLLECTOR_ID, format!("start task failed: {err}")))?;

        match result {
            Ok(()) => {
                if let Ok(mut health) = self.health.lock() {
                    health.state = HealthState::Starting;
                }
                Ok(())
            }
            Err(message) => {
                self.record_failure(&message);
                Err(AppError::collector(COLLECTOR_ID, message))
            }
        }
    }

    async fn collect(&self) -> Result<Vec<MetricSample>, AppError> {
        let state = self.state.clone();
        let joined = tokio::task::spawn_blocking(move || {
            let mut guard = state
                .lock()
                .map_err(|_| "collector state lock poisoned".to_string())?;
            guard.collect_snapshot()
        })
        .await;

        match joined {
            Ok(Ok(snapshot)) => {
                let samples = snapshot_to_metrics(&snapshot, COLLECTOR_ID);
                self.record_success(samples.len());
                Ok(samples)
            }
            Ok(Err(message)) => {
                let redacted = crate::core::error::redact_text(&message);
                self.record_failure(&redacted);
                Err(AppError::collector(COLLECTOR_ID, redacted))
            }
            Err(join_err) => {
                let message = format!("collection task failed: {join_err}");
                self.record_failure(&message);
                Err(AppError::collector(COLLECTOR_ID, message))
            }
        }
    }

    async fn health(&self) -> CollectorHealth {
        self.health
            .lock()
            .map(|h| h.clone())
            .unwrap_or_else(|_| CollectorHealth::starting(COLLECTOR_ID))
    }

    async fn stop(&self) -> Result<(), AppError> {
        if let Ok(mut health) = self.health.lock() {
            health.state = HealthState::Stopped;
        }
        Ok(())
    }
}

/// Converts a system snapshot into normalized metric samples.
///
/// Pure function so metric naming and labels are testable without touching the
/// host.
pub fn snapshot_to_metrics(snapshot: &SystemSnapshot, source: &str) -> Vec<MetricSample> {
    let ts = snapshot.timestamp;
    let mut out = Vec::new();
    let mut push = |sample: MetricSample| {
        if sample.is_finite() {
            out.push(sample);
        }
    };

    push(
        MetricSample::gauge("system.cpu.usage", snapshot.cpu.usage_percent, ts, source)
            .with_unit("%"),
    );
    push(
        MetricSample::gauge(
            "system.cpu.count",
            snapshot.cpu.core_count as f64,
            ts,
            source,
        )
        .with_unit("count"),
    );
    for (index, usage) in snapshot.cpu.per_core_percent.iter().enumerate() {
        push(
            MetricSample::gauge("system.cpu.core.usage", *usage, ts, source)
                .with_label("core", index.to_string())
                .with_unit("%"),
        );
    }

    let mem = &snapshot.memory;
    push(MetricSample::gauge("system.memory.usage", mem.usage_percent, ts, source).with_unit("%"));
    push(
        MetricSample::gauge(
            "system.memory.used_bytes",
            mem.used_bytes as f64,
            ts,
            source,
        )
        .with_unit("bytes"),
    );
    push(
        MetricSample::gauge(
            "system.memory.total_bytes",
            mem.total_bytes as f64,
            ts,
            source,
        )
        .with_unit("bytes"),
    );
    push(
        MetricSample::gauge(
            "system.memory.available_bytes",
            mem.available_bytes as f64,
            ts,
            source,
        )
        .with_unit("bytes"),
    );
    push(
        MetricSample::gauge("system.swap.usage", mem.swap_usage_percent, ts, source).with_unit("%"),
    );
    push(
        MetricSample::gauge(
            "system.swap.used_bytes",
            mem.swap_used_bytes as f64,
            ts,
            source,
        )
        .with_unit("bytes"),
    );
    push(
        MetricSample::gauge(
            "system.swap.total_bytes",
            mem.swap_total_bytes as f64,
            ts,
            source,
        )
        .with_unit("bytes"),
    );

    for disk in &snapshot.disks {
        let base_labels = |mut sample: MetricSample| {
            sample = sample
                .with_label("mount", disk.mount_point.clone())
                .with_label("device", disk.name.clone())
                .with_label("fstype", disk.file_system.clone());
            sample
        };
        push(base_labels(
            MetricSample::gauge("system.filesystem.usage", disk.usage_percent, ts, source)
                .with_unit("%"),
        ));
        push(base_labels(
            MetricSample::gauge(
                "system.filesystem.used_bytes",
                disk.used_bytes as f64,
                ts,
                source,
            )
            .with_unit("bytes"),
        ));
        push(base_labels(
            MetricSample::gauge(
                "system.filesystem.total_bytes",
                disk.total_bytes as f64,
                ts,
                source,
            )
            .with_unit("bytes"),
        ));
        push(base_labels(
            MetricSample::gauge(
                "system.filesystem.available_bytes",
                disk.available_bytes as f64,
                ts,
                source,
            )
            .with_unit("bytes"),
        ));
        push(base_labels(
            MetricSample::gauge(
                "system.disk.read_bytes_per_second",
                disk.read_bytes_per_second,
                ts,
                source,
            )
            .with_unit("bytes/s"),
        ));
        push(base_labels(
            MetricSample::gauge(
                "system.disk.write_bytes_per_second",
                disk.write_bytes_per_second,
                ts,
                source,
            )
            .with_unit("bytes/s"),
        ));
        push(base_labels(
            MetricSample::counter(
                "system.disk.read_bytes_total",
                disk.total_read_bytes as f64,
                ts,
                source,
            )
            .with_unit("bytes"),
        ));
        push(base_labels(
            MetricSample::counter(
                "system.disk.written_bytes_total",
                disk.total_written_bytes as f64,
                ts,
                source,
            )
            .with_unit("bytes"),
        ));
    }

    for network in &snapshot.networks {
        push(
            MetricSample::gauge(
                "system.network.receive_bytes_per_second",
                network.received_bytes_per_second,
                ts,
                source,
            )
            .with_label("interface", network.interface.clone())
            .with_unit("bytes/s"),
        );
        push(
            MetricSample::gauge(
                "system.network.transmit_bytes_per_second",
                network.transmitted_bytes_per_second,
                ts,
                source,
            )
            .with_label("interface", network.interface.clone())
            .with_unit("bytes/s"),
        );
        push(
            MetricSample::counter(
                "system.network.received_bytes_total",
                network.total_received_bytes as f64,
                ts,
                source,
            )
            .with_label("interface", network.interface.clone())
            .with_unit("bytes"),
        );
        push(
            MetricSample::counter(
                "system.network.transmitted_bytes_total",
                network.total_transmitted_bytes as f64,
                ts,
                source,
            )
            .with_label("interface", network.interface.clone())
            .with_unit("bytes"),
        );
        push(
            MetricSample::counter(
                "system.network.packets_received_total",
                network.total_packets_received as f64,
                ts,
                source,
            )
            .with_label("interface", network.interface.clone())
            .with_unit("packets"),
        );
        push(
            MetricSample::counter(
                "system.network.packets_transmitted_total",
                network.total_packets_transmitted as f64,
                ts,
                source,
            )
            .with_label("interface", network.interface.clone())
            .with_unit("packets"),
        );
        push(
            MetricSample::counter(
                "system.network.errors_received_total",
                network.total_errors_on_received as f64,
                ts,
                source,
            )
            .with_label("interface", network.interface.clone())
            .with_unit("errors"),
        );
    }

    if let Some(load) = snapshot.load_average {
        push(MetricSample::gauge("system.load.1", load.one, ts, source));
        push(MetricSample::gauge("system.load.5", load.five, ts, source));
        push(MetricSample::gauge(
            "system.load.15",
            load.fifteen,
            ts,
            source,
        ));
    }

    push(
        MetricSample::gauge(
            "system.uptime_seconds",
            snapshot.host.uptime_seconds as f64,
            ts,
            source,
        )
        .with_unit("seconds"),
    );
    push(
        MetricSample::gauge(
            "system.processes.total",
            snapshot.process_summary.total as f64,
            ts,
            source,
        )
        .with_unit("count"),
    );
    push(
        MetricSample::gauge(
            "system.processes.running",
            snapshot.process_summary.running as f64,
            ts,
            source,
        )
        .with_unit("count"),
    );

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn sample_snapshot() -> SystemSnapshot {
        let ts = Utc::now();
        SystemSnapshot {
            timestamp: ts,
            host: HostInfo {
                hostname: "test-host".into(),
                os_name: Some("TestOS".into()),
                os_version: Some("1.0".into()),
                long_os_version: Some("TestOS 1.0".into()),
                kernel_version: Some("6.0".into()),
                cpu_arch: Some("x86_64".into()),
                uptime_seconds: 3600,
                logical_cpus: 2,
                in_container: false,
            },
            cpu: CpuInfo {
                usage_percent: 42.5,
                per_core_percent: vec![10.0, 75.0],
                core_count: 2,
            },
            memory: MemoryInfo {
                total_bytes: 1000,
                used_bytes: 400,
                available_bytes: 600,
                usage_percent: 40.0,
                swap_total_bytes: 200,
                swap_used_bytes: 50,
                swap_usage_percent: 25.0,
            },
            disks: vec![DiskInfo {
                name: "sda1".into(),
                mount_point: "/".into(),
                file_system: "ext4".into(),
                total_bytes: 1000,
                available_bytes: 250,
                used_bytes: 750,
                usage_percent: 75.0,
                read_bytes_per_second: 12.0,
                write_bytes_per_second: 34.0,
                total_read_bytes: 100,
                total_written_bytes: 200,
            }],
            networks: vec![NetworkInfo {
                interface: "eth0".into(),
                received_bytes_per_second: 5.0,
                transmitted_bytes_per_second: 6.0,
                total_received_bytes: 500,
                total_transmitted_bytes: 600,
                total_packets_received: 10,
                total_packets_transmitted: 20,
                total_errors_on_received: 0,
            }],
            load_average: Some(LoadAverage {
                one: 1.5,
                five: 1.0,
                fifteen: 0.5,
            }),
            process_summary: ProcessSummary {
                total: 120,
                running: 3,
            },
        }
    }

    #[test]
    fn detects_container_cgroups() {
        assert!(cgroup_indicates_container("0::/docker/abcdef\n"));
        assert!(cgroup_indicates_container(
            "12:pids:/kubepods/besteffort/pod1\n"
        ));
        assert!(cgroup_indicates_container(
            "0::/system.slice/containerd.service\n"
        ));
        assert!(!cgroup_indicates_container("0::/init.scope\n"));
        assert!(!cgroup_indicates_container(""));
    }

    #[test]
    fn maps_snapshot_to_metrics() {
        let snapshot = sample_snapshot();
        let metrics = snapshot_to_metrics(&snapshot, COLLECTOR_ID);
        let find = |name: &str| metrics.iter().find(|m| m.name == name).unwrap();

        assert_eq!(find("system.cpu.usage").value, 42.5);
        assert_eq!(find("system.cpu.usage").unit.as_deref(), Some("%"));
        assert_eq!(find("system.cpu.count").value, 2.0);
        let cores: Vec<_> = metrics
            .iter()
            .filter(|m| m.name == "system.cpu.core.usage")
            .collect();
        assert_eq!(cores.len(), 2);
        assert_eq!(cores[1].labels.get("core").map(String::as_str), Some("1"));
        assert_eq!(find("system.memory.usage").value, 40.0);
        assert_eq!(find("system.swap.usage").value, 25.0);
        assert_eq!(find("system.filesystem.usage").value, 75.0);
        assert_eq!(
            find("system.filesystem.usage")
                .labels
                .get("mount")
                .map(String::as_str),
            Some("/")
        );
        assert_eq!(find("system.disk.read_bytes_per_second").value, 12.0);
        assert_eq!(find("system.network.receive_bytes_per_second").value, 5.0);
        assert_eq!(
            find("system.network.receive_bytes_per_second")
                .labels
                .get("interface")
                .map(String::as_str),
            Some("eth0")
        );
        assert_eq!(find("system.load.1").value, 1.5);
        assert_eq!(find("system.uptime_seconds").value, 3600.0);
        assert_eq!(find("system.processes.total").value, 120.0);
        assert_eq!(find("system.processes.running").value, 3.0);
        assert!(metrics.iter().all(|m| m.is_finite()));
        assert!(metrics.iter().all(|m| m.source == COLLECTOR_ID));
    }

    #[test]
    fn omits_load_average_when_unavailable() {
        let mut snapshot = sample_snapshot();
        snapshot.load_average = None;
        let metrics = snapshot_to_metrics(&snapshot, COLLECTOR_ID);
        assert!(!metrics.iter().any(|m| m.name.starts_with("system.load.")));
    }

    #[tokio::test]
    async fn collects_real_system_metrics_with_bounded_health() {
        let collector = SystemCollector::new().unwrap();
        collector.start(CollectorContext::default()).await.unwrap();
        let first = collector.collect().await.unwrap();
        assert!(first.iter().any(|m| m.name == "system.cpu.usage"));
        assert!(first.iter().any(|m| m.name == "system.memory.usage"));
        assert!(first.iter().any(|m| m.name == "system.processes.total"));
        assert!(first.iter().all(|m| m.is_finite()));
        let cpu = first
            .iter()
            .find(|m| m.name == "system.cpu.usage")
            .unwrap()
            .value;
        assert!(
            (0.0..=100.0).contains(&cpu),
            "cpu usage out of range: {cpu}"
        );

        let snapshot = collector.latest_snapshot().expect("snapshot stored");
        assert!(!snapshot.host.hostname.is_empty());
        assert!(snapshot.process_summary.total > 0);
        assert!(!collector.latest_processes().is_empty());

        tokio::time::sleep(Duration::from_millis(250)).await;
        let second = collector.collect().await.unwrap();
        assert_eq!(second.len(), first.len());

        let health = collector.health().await;
        assert_eq!(health.state, HealthState::Healthy);
        assert!(health.last_success.is_some());
        assert_eq!(health.last_error, None);
        assert!(health.samples_collected as usize >= first.len() + second.len());

        collector.stop().await.unwrap();
        assert_eq!(collector.health().await.state, HealthState::Stopped);
    }
}
