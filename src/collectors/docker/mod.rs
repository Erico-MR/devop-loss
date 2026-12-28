//! Docker Engine API collector (containers, resource usage, health, logs).
//!
//! Access is read-only: only HTTP GET requests are issued. The collector talks
//! to the Docker daemon through the configured socket (default
//! `/var/run/docker.sock`), `DOCKER_HOST`, a Windows named pipe or a tcp://
//! endpoint. All blocking I/O runs inside `spawn_blocking`.

pub mod client;

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::env;
use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use self::client::{ClientError, ClientErrorKind, DockerEndpoint, encode_path_segment, get};
use crate::config::DockerConfig;
use crate::core::{
    AppError, Collector, CollectorContext, CollectorDescriptor, CollectorHealth, HealthState,
};
use crate::metrics::MetricSample;

pub const COLLECTOR_ID: &str = "docker";
const CAPABILITIES: &[&str] = &[
    "containers",
    "cpu",
    "memory",
    "network",
    "block_io",
    "restarts",
    "health",
    "logs",
];
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_LOG_TAIL: usize = 1_000;
const MAX_LOG_LINES: usize = 500;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PortMapping {
    pub private_port: u16,
    pub public_port: Option<u16>,
    pub port_type: String,
    pub ip: Option<String>,
}

impl PortMapping {
    pub fn label(&self) -> String {
        match self.public_port {
            Some(public) => format!(
                "{}:{}->{}/{}",
                self.ip
                    .as_deref()
                    .filter(|ip| !ip.is_empty())
                    .unwrap_or("0.0.0.0"),
                public,
                self.private_port,
                self.port_type
            ),
            None => format!("{}/{}", self.private_port, self.port_type),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MountInfo {
    pub source: String,
    pub destination: String,
    pub mount_type: String,
    pub read_write: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DockerContainer {
    pub id: String,
    pub short_id: String,
    pub name: String,
    pub image: String,
    pub state: String,
    pub status: String,
    pub health: Option<String>,
    pub restart_count: u64,
    pub created_unix: i64,
    pub started_at: Option<String>,
    pub cpu_percent: f64,
    pub memory_used_bytes: u64,
    pub memory_limit_bytes: u64,
    pub memory_percent: f64,
    pub network_rx_bytes: u64,
    pub network_tx_bytes: u64,
    pub block_read_bytes: u64,
    pub block_write_bytes: u64,
    pub pids: Option<u64>,
    pub ports: Vec<PortMapping>,
    pub mounts: Vec<MountInfo>,
    pub networks: Vec<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct DockerSummary {
    pub total: usize,
    pub running: usize,
    pub paused: usize,
    pub stopped: usize,
    pub restarting: usize,
    pub unhealthy: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DockerSnapshot {
    pub timestamp: DateTime<Utc>,
    pub endpoint: String,
    pub daemon_version: Option<String>,
    pub api_version: Option<String>,
    pub summary: DockerSummary,
    pub containers: Vec<DockerContainer>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ContainerLog {
    pub stream: String,
    pub message: String,
}

/// Accepts JSON `null` as the default value for arrays and maps.
fn null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

#[derive(Debug, Deserialize, Default)]
struct ApiPort {
    #[serde(rename = "IP", default)]
    ip: Option<String>,
    #[serde(rename = "PrivatePort", default)]
    private_port: u16,
    #[serde(rename = "PublicPort", default)]
    public_port: Option<u16>,
    #[serde(rename = "Type", default)]
    port_type: String,
}

#[derive(Debug, Deserialize)]
struct ApiContainerSummary {
    #[serde(rename = "Id")]
    id: String,
    #[serde(rename = "Names", default, deserialize_with = "null_default")]
    names: Vec<String>,
    #[serde(rename = "Image", default)]
    image: String,
    #[serde(rename = "State", default)]
    state: String,
    #[serde(rename = "Status", default)]
    status: String,
    #[serde(rename = "Created", default)]
    created: i64,
    #[serde(rename = "Ports", default, deserialize_with = "null_default")]
    ports: Vec<ApiPort>,
}

#[derive(Debug, Deserialize, Default)]
struct ApiHealth {
    #[serde(rename = "Status", default)]
    status: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
struct ApiContainerState {
    #[serde(rename = "StartedAt", default)]
    started_at: Option<String>,
    #[serde(rename = "Health", default)]
    health: Option<ApiHealth>,
}

#[derive(Debug, Deserialize, Default)]
struct ApiMount {
    #[serde(rename = "Source", default)]
    source: String,
    #[serde(rename = "Destination", default)]
    destination: String,
    #[serde(rename = "Type", default)]
    mount_type: String,
    #[serde(rename = "RW", default)]
    read_write: bool,
}

#[derive(Debug, Deserialize, Default)]
struct ApiNetworkSettings {
    #[serde(rename = "Networks", default, deserialize_with = "null_default")]
    networks: BTreeMap<String, Value>,
}

#[derive(Debug, Deserialize, Default)]
struct ApiConfig {
    #[serde(rename = "Image", default)]
    image: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
struct ApiInspect {
    #[serde(rename = "RestartCount", default)]
    restart_count: u64,
    #[serde(rename = "State", default)]
    state: Option<ApiContainerState>,
    #[serde(rename = "Mounts", default, deserialize_with = "null_default")]
    mounts: Vec<ApiMount>,
    #[serde(rename = "NetworkSettings", default)]
    network_settings: Option<ApiNetworkSettings>,
    #[serde(rename = "Config", default)]
    config: Option<ApiConfig>,
}

#[derive(Debug, Deserialize, Default)]
struct ApiCpuUsage {
    #[serde(default)]
    total_usage: u64,
    #[serde(default, deserialize_with = "null_default")]
    percpu_usage: Vec<u64>,
}

#[derive(Debug, Deserialize, Default)]
struct ApiCpuStats {
    #[serde(default)]
    cpu_usage: ApiCpuUsage,
    #[serde(default)]
    system_cpu_usage: Option<u64>,
    #[serde(default)]
    online_cpus: Option<u64>,
}

#[derive(Debug, Deserialize, Default)]
struct ApiMemoryStats {
    #[serde(default)]
    usage: u64,
    #[serde(default)]
    limit: u64,
    #[serde(default, deserialize_with = "null_default")]
    stats: BTreeMap<String, Value>,
}

#[derive(Debug, Deserialize, Default)]
struct ApiNetworkStats {
    #[serde(default)]
    rx_bytes: u64,
    #[serde(default)]
    tx_bytes: u64,
}

#[derive(Debug, Deserialize, Default)]
struct ApiBlkioEntry {
    #[serde(default)]
    op: String,
    #[serde(default)]
    value: u64,
}

#[derive(Debug, Deserialize, Default)]
struct ApiBlkioStats {
    #[serde(default, deserialize_with = "null_default")]
    io_service_bytes_recursive: Vec<ApiBlkioEntry>,
}

#[derive(Debug, Deserialize, Default)]
struct ApiPidsStats {
    #[serde(default)]
    current: Option<u64>,
}

#[derive(Debug, Deserialize, Default)]
struct ApiStats {
    #[serde(default)]
    cpu_stats: ApiCpuStats,
    #[serde(default)]
    precpu_stats: ApiCpuStats,
    #[serde(default)]
    memory_stats: ApiMemoryStats,
    #[serde(default, deserialize_with = "null_default")]
    networks: BTreeMap<String, ApiNetworkStats>,
    #[serde(default)]
    blkio_stats: ApiBlkioStats,
    #[serde(default)]
    pids_stats: ApiPidsStats,
}

fn short_id(id: &str) -> &str {
    &id[..id.len().min(12)]
}

fn stat_u64(stats: &BTreeMap<String, Value>, key: &str) -> Option<u64> {
    stats.get(key).and_then(Value::as_u64)
}

fn compute_cpu_percent(stats: &ApiStats) -> f64 {
    let cpu_delta = stats
        .cpu_stats
        .cpu_usage
        .total_usage
        .saturating_sub(stats.precpu_stats.cpu_usage.total_usage) as f64;
    let system_delta = stats
        .cpu_stats
        .system_cpu_usage
        .unwrap_or(0)
        .saturating_sub(stats.precpu_stats.system_cpu_usage.unwrap_or(0))
        as f64;
    let online_cpus = stats
        .cpu_stats
        .online_cpus
        .or_else(|| {
            let cores = stats.cpu_stats.cpu_usage.percpu_usage.len() as u64;
            (cores > 0).then_some(cores)
        })
        .unwrap_or(1)
        .max(1) as f64;
    if system_delta > 0.0 && cpu_delta > 0.0 {
        ((cpu_delta / system_delta) * online_cpus * 100.0).clamp(0.0, 100.0 * online_cpus)
    } else {
        0.0
    }
}

fn memory_used_bytes(stats: &ApiStats) -> u64 {
    let usage = stats.memory_stats.usage;
    let cache = stat_u64(&stats.memory_stats.stats, "total_inactive_file")
        .or_else(|| stat_u64(&stats.memory_stats.stats, "inactive_file"));
    match cache {
        Some(cache) if cache > 0 && usage > cache => usage - cache,
        _ => usage,
    }
}

fn build_container(
    summary: &ApiContainerSummary,
    inspect: &ApiInspect,
    stats: Option<&ApiStats>,
) -> DockerContainer {
    let id = summary.id.clone();
    let short = short_id(&id).to_string();
    let name = summary
        .names
        .first()
        .map(|name| name.trim_start_matches('/').to_string())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| short.clone());
    let image = inspect
        .config
        .as_ref()
        .and_then(|config| config.image.clone())
        .filter(|image| !image.is_empty())
        .unwrap_or_else(|| summary.image.clone());
    let health = inspect
        .state
        .as_ref()
        .and_then(|state| state.health.as_ref())
        .and_then(|health| health.status.clone())
        .filter(|status| !status.is_empty());
    let started_at = inspect
        .state
        .as_ref()
        .and_then(|state| state.started_at.clone())
        .filter(|value| !value.is_empty() && !value.starts_with("0001-01-01"));
    let mounts = inspect
        .mounts
        .iter()
        .map(|mount| MountInfo {
            source: mount.source.clone(),
            destination: mount.destination.clone(),
            mount_type: mount.mount_type.clone(),
            read_write: mount.read_write,
        })
        .collect();
    let networks = inspect
        .network_settings
        .as_ref()
        .map(|settings| settings.networks.keys().cloned().collect())
        .unwrap_or_default();
    let ports = summary
        .ports
        .iter()
        .map(|port| PortMapping {
            private_port: port.private_port,
            public_port: port.public_port,
            port_type: port.port_type.clone(),
            ip: port.ip.clone(),
        })
        .collect();

    let (
        cpu_percent,
        memory_used,
        memory_limit,
        network_rx,
        network_tx,
        block_read,
        block_write,
        pids,
    ) = match stats {
        Some(stats) => {
            let memory_used = memory_used_bytes(stats);
            let memory_limit = stats.memory_stats.limit;
            let (network_rx, network_tx) =
                stats.networks.values().fold((0u64, 0u64), |(rx, tx), net| {
                    (
                        rx.saturating_add(net.rx_bytes),
                        tx.saturating_add(net.tx_bytes),
                    )
                });
            let (block_read, block_write) = stats
                .blkio_stats
                .io_service_bytes_recursive
                .iter()
                .fold((0u64, 0u64), |(read, write), entry| {
                    if entry.op.eq_ignore_ascii_case("read") {
                        (read.saturating_add(entry.value), write)
                    } else if entry.op.eq_ignore_ascii_case("write") {
                        (read, write.saturating_add(entry.value))
                    } else {
                        (read, write)
                    }
                });
            (
                compute_cpu_percent(stats),
                memory_used,
                memory_limit,
                network_rx,
                network_tx,
                block_read,
                block_write,
                stats.pids_stats.current,
            )
        }
        None => (0.0, 0, 0, 0, 0, 0, 0, None),
    };
    let memory_percent = if memory_limit > 0 {
        ((memory_used as f64 / memory_limit as f64) * 100.0).clamp(0.0, 100.0)
    } else {
        0.0
    };

    DockerContainer {
        short_id: short,
        name,
        image,
        state: summary.state.clone(),
        status: summary.status.clone(),
        health,
        restart_count: inspect.restart_count,
        created_unix: summary.created,
        started_at,
        cpu_percent,
        memory_used_bytes: memory_used,
        memory_limit_bytes: memory_limit,
        memory_percent,
        network_rx_bytes: network_rx,
        network_tx_bytes: network_tx,
        block_read_bytes: block_read,
        block_write_bytes: block_write,
        pids,
        ports,
        mounts,
        networks,
        id,
    }
}

fn summarize(containers: &[DockerContainer]) -> DockerSummary {
    let mut summary = DockerSummary {
        total: containers.len(),
        ..DockerSummary::default()
    };
    for container in containers {
        match container.state.as_str() {
            "running" => summary.running += 1,
            "paused" => summary.paused += 1,
            "restarting" => summary.restarting += 1,
            _ => summary.stopped += 1,
        }
        if container.health.as_deref() == Some("unhealthy") {
            summary.unhealthy += 1;
        }
    }
    summary
}

fn compare_containers(a: &DockerContainer, b: &DockerContainer) -> Ordering {
    fn rank(state: &str) -> u8 {
        match state {
            "running" => 0,
            "restarting" => 1,
            "paused" => 2,
            _ => 3,
        }
    }
    rank(&a.state)
        .cmp(&rank(&b.state))
        .then_with(|| {
            a.name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase())
        })
        .then_with(|| a.id.cmp(&b.id))
}

/// Upper bound on concurrent Docker API requests. Inspect and one-shot stats
/// requests for every container run in parallel: on a host with many
/// containers this turns a multi-second sequential scan into roughly one
/// stats sampling window (~1s), keeping the Docker daemon load short.
const MAX_FETCH_WORKERS: usize = 32;

fn fetch_container(
    endpoint: &DockerEndpoint,
    summary: &ApiContainerSummary,
    timeout: Duration,
) -> DockerContainer {
    let inspect_path = format!("/containers/{}/json", encode_path_segment(&summary.id));
    let inspect = get(endpoint, &inspect_path, timeout)
        .ok()
        .and_then(|response| response.json::<ApiInspect>(&inspect_path).ok())
        .unwrap_or_default();
    let stats = if summary.state == "running" {
        let path = format!(
            "/containers/{}/stats?stream=false",
            encode_path_segment(&summary.id)
        );
        get(endpoint, &path, timeout)
            .ok()
            .and_then(|response| response.json::<ApiStats>(&path).ok())
    } else {
        None
    };
    build_container(summary, &inspect, stats.as_ref())
}

fn fetch_snapshot(
    endpoint: &DockerEndpoint,
    timeout: Duration,
    daemon_version: Option<String>,
    api_version: Option<String>,
) -> Result<DockerSnapshot, ClientError> {
    let list_response = get(endpoint, "/containers/json?all=1", timeout)?;
    let summaries: Vec<ApiContainerSummary> = list_response.json("/containers/json?all=1")?;
    let collected: Mutex<Vec<(usize, DockerContainer)>> =
        Mutex::new(Vec::with_capacity(summaries.len()));
    if !summaries.is_empty() {
        let next = std::sync::atomic::AtomicUsize::new(0);
        let worker_count = summaries.len().clamp(1, MAX_FETCH_WORKERS);
        std::thread::scope(|scope| {
            for _ in 0..worker_count {
                let collected = &collected;
                let next = &next;
                let summaries = &summaries;
                scope.spawn(move || {
                    loop {
                        let index = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if index >= summaries.len() {
                            break;
                        }
                        let container = fetch_container(endpoint, &summaries[index], timeout);
                        if let Ok(mut guard) = collected.lock() {
                            guard.push((index, container));
                        }
                    }
                });
            }
        });
    }
    let mut items = collected.into_inner().unwrap_or_default();
    items.sort_by_key(|(index, _)| *index);
    let mut containers: Vec<DockerContainer> =
        items.into_iter().map(|(_, container)| container).collect();
    containers.sort_by(compare_containers);
    let summary = summarize(&containers);
    Ok(DockerSnapshot {
        timestamp: Utc::now(),
        endpoint: endpoint.label(),
        daemon_version,
        api_version,
        summary,
        containers,
    })
}

fn describe_endpoint_error(endpoint: &DockerEndpoint, err: &ClientError) -> String {
    let label = endpoint.label();
    match err.kind {
        ClientErrorKind::PermissionDenied => format!(
            "permission denied while accessing Docker at {label} ({}). Grant socket access: add the user to the docker group, or pass the socket group to the container with --group-add.",
            err.detail
        ),
        ClientErrorKind::NotFound => format!(
            "Docker daemon not found at {label} ({}). Is Docker running and is the socket mounted? Mount /var/run/docker.sock, or set collectors.docker.socket / DOCKER_HOST.",
            err.detail
        ),
        ClientErrorKind::Timeout => {
            format!(
                "timed out contacting Docker daemon at {label}: {}",
                err.detail
            )
        }
        ClientErrorKind::ConnectionFailed => format!(
            "cannot connect to Docker daemon at {label}: {}. Is Docker running? Check collectors.docker.socket or DOCKER_HOST.",
            err.detail
        ),
        ClientErrorKind::Protocol => {
            format!(
                "invalid response from Docker daemon at {label}: {}",
                err.detail
            )
        }
        ClientErrorKind::Api => err.detail.clone(),
    }
}

/// Decodes Docker container logs. Non-TTY containers use an 8-byte multiplexed
/// frame header; TTY containers return raw text. Both are supported.
pub fn decode_log_stream(body: &[u8]) -> Vec<ContainerLog> {
    if let Some(frames) = decode_multiplexed_logs(body) {
        return frames;
    }
    let text = String::from_utf8_lossy(body);
    text.lines()
        .map(|line| ContainerLog {
            stream: "stdout".into(),
            message: line.trim_end_matches('\r').to_string(),
        })
        .collect()
}

fn decode_multiplexed_logs(body: &[u8]) -> Option<Vec<ContainerLog>> {
    if body.len() < 8 {
        return None;
    }
    let mut offset = 0usize;
    let mut out = Vec::new();
    let mut saw_frame = false;
    while offset < body.len() {
        if body.len() - offset < 8 {
            return None;
        }
        let stream_type = body[offset];
        if !(stream_type == 1 || stream_type == 2)
            || body[offset + 1] != 0
            || body[offset + 2] != 0
            || body[offset + 3] != 0
        {
            return None;
        }
        let size = u32::from_be_bytes([
            body[offset + 4],
            body[offset + 5],
            body[offset + 6],
            body[offset + 7],
        ]) as usize;
        offset += 8;
        if size > body.len() - offset {
            return None;
        }
        saw_frame = true;
        let payload = &body[offset..offset + size];
        offset += size;
        let stream = if stream_type == 2 { "stderr" } else { "stdout" };
        let text = String::from_utf8_lossy(payload);
        for line in text.lines() {
            out.push(ContainerLog {
                stream: stream.to_string(),
                message: line.trim_end_matches('\r').to_string(),
            });
        }
    }
    saw_frame.then_some(out)
}

#[derive(Default)]
struct DockerState {
    daemon_version: Option<String>,
    api_version: Option<String>,
    snapshot: Option<DockerSnapshot>,
}

pub struct DockerCollector {
    endpoint: DockerEndpoint,
    timeout: Duration,
    state: Mutex<DockerState>,
    health: Mutex<CollectorHealth>,
}

impl DockerCollector {
    pub fn new(config: &DockerConfig) -> Result<Self, AppError> {
        let endpoint =
            DockerEndpoint::parse(&config.socket, env::var("DOCKER_HOST").ok().as_deref())
                .map_err(|msg| AppError::Config(format!("collectors.docker.socket: {msg}")))?;
        Ok(Self::with_endpoint(endpoint, config.timeout.as_duration()))
    }

    pub fn with_endpoint(endpoint: DockerEndpoint, timeout: Duration) -> Self {
        Self {
            endpoint,
            timeout: if timeout.is_zero() {
                DEFAULT_TIMEOUT
            } else {
                timeout
            },
            state: Mutex::new(DockerState::default()),
            health: Mutex::new(CollectorHealth::starting(COLLECTOR_ID)),
        }
    }

    pub fn endpoint_label(&self) -> String {
        self.endpoint.label()
    }

    /// Returns the most recent successful snapshot, if any.
    pub fn latest_snapshot(&self) -> Option<DockerSnapshot> {
        self.state
            .lock()
            .ok()
            .and_then(|state| state.snapshot.clone())
    }

    /// Fetches recent container logs on demand (never during periodic polling).
    pub async fn fetch_logs(
        &self,
        container: &str,
        tail: usize,
    ) -> Result<Vec<ContainerLog>, AppError> {
        let container = container.trim().to_string();
        if container.is_empty() {
            return Err(AppError::collector(
                COLLECTOR_ID,
                "container name or ID must not be empty",
            ));
        }
        let endpoint = self.endpoint.clone();
        let timeout = self.timeout;
        let tail = tail.clamp(1, MAX_LOG_TAIL);
        let joined = tokio::task::spawn_blocking(move || {
            let path = format!(
                "/containers/{}/logs?stdout=true&stderr=true&tail={tail}&timestamps=false",
                encode_path_segment(&container)
            );
            let response = get(&endpoint, &path, timeout)
                .map_err(|err| describe_endpoint_error(&endpoint, &err))?;
            Ok::<Vec<ContainerLog>, String>(decode_log_stream(&response.body))
        })
        .await;
        match joined {
            Ok(Ok(mut logs)) => {
                if logs.len() > MAX_LOG_LINES {
                    logs = logs.split_off(logs.len() - MAX_LOG_LINES);
                }
                Ok(logs)
            }
            Ok(Err(message)) => Err(AppError::collector(
                COLLECTOR_ID,
                crate::core::error::redact_text(&message),
            )),
            Err(join_err) => Err(AppError::collector(
                COLLECTOR_ID,
                format!("Docker logs task failed: {join_err}"),
            )),
        }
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
            let unavailable =
                health.last_success.is_none() || health.state == HealthState::Unavailable;
            health.state = if unavailable {
                HealthState::Unavailable
            } else {
                HealthState::Degraded
            };
            health.last_error = Some(message.to_string());
            if unavailable {
                health.message = Some(message.to_string());
            }
        }
    }
}

#[async_trait]
impl Collector for DockerCollector {
    fn descriptor(&self) -> CollectorDescriptor {
        CollectorDescriptor {
            id: COLLECTOR_ID,
            display_name: "Docker",
            description: "Docker Engine API monitoring: containers, CPU, memory, network/block I/O, restarts, health and logs (read-only)",
            capabilities: CAPABILITIES,
        }
    }

    async fn start(&self, _ctx: CollectorContext) -> Result<(), AppError> {
        let endpoint = self.endpoint.clone();
        let timeout = self.timeout;
        let joined = tokio::task::spawn_blocking(
            move || -> Result<(Option<String>, Option<String>), String> {
                let response = get(&endpoint, "/version", timeout)
                    .map_err(|err| describe_endpoint_error(&endpoint, &err))?;
                let value = response
                    .json::<Value>("/version")
                    .map_err(|err| describe_endpoint_error(&endpoint, &err))?;
                let version = value
                    .get("Version")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let api_version = value
                    .get("ApiVersion")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                Ok((version, api_version))
            },
        )
        .await;
        match joined {
            Ok(Ok((version, api_version))) => {
                if let Ok(mut state) = self.state.lock() {
                    state.daemon_version = version;
                    state.api_version = api_version;
                }
                if let Ok(mut health) = self.health.lock() {
                    health.state = HealthState::Starting;
                    health.message = None;
                    health.last_error = None;
                }
            }
            Ok(Err(message)) => {
                let message = crate::core::error::redact_text(&message);
                if let Ok(mut health) = self.health.lock() {
                    health.state = HealthState::Unavailable;
                    health.message = Some(message);
                    health.last_error = None;
                }
            }
            Err(join_err) => {
                let message = format!("Docker start task failed: {join_err}");
                if let Ok(mut health) = self.health.lock() {
                    health.state = HealthState::Unavailable;
                    health.message = Some(message);
                }
            }
        }
        Ok(())
    }

    async fn collect(&self) -> Result<Vec<MetricSample>, AppError> {
        let endpoint = self.endpoint.clone();
        let timeout = self.timeout;
        let (version, api_version) = self
            .state
            .lock()
            .map(|state| (state.daemon_version.clone(), state.api_version.clone()))
            .unwrap_or((None, None));
        let joined = tokio::task::spawn_blocking(move || {
            fetch_snapshot(&endpoint, timeout, version, api_version)
        })
        .await;
        match joined {
            Ok(Ok(snapshot)) => {
                let samples = snapshot_to_metrics(&snapshot, COLLECTOR_ID);
                if let Ok(mut state) = self.state.lock() {
                    state.snapshot = Some(snapshot);
                }
                self.record_success(samples.len());
                Ok(samples)
            }
            Ok(Err(err)) => {
                let message =
                    crate::core::error::redact_text(&describe_endpoint_error(&self.endpoint, &err));
                self.record_failure(&message);
                Err(AppError::collector(COLLECTOR_ID, message))
            }
            Err(join_err) => {
                let message = format!("Docker collection task failed: {join_err}");
                self.record_failure(&message);
                Err(AppError::collector(COLLECTOR_ID, message))
            }
        }
    }

    async fn health(&self) -> CollectorHealth {
        self.health
            .lock()
            .map(|health| health.clone())
            .unwrap_or_else(|_| CollectorHealth::starting(COLLECTOR_ID))
    }

    async fn stop(&self) -> Result<(), AppError> {
        if let Ok(mut health) = self.health.lock() {
            health.state = HealthState::Stopped;
        }
        Ok(())
    }
}

/// Converts a Docker snapshot into normalized metric samples.
pub fn snapshot_to_metrics(snapshot: &DockerSnapshot, source: &str) -> Vec<MetricSample> {
    let ts = snapshot.timestamp;
    let mut out = Vec::new();
    let mut push = |sample: MetricSample| {
        if sample.is_finite() {
            out.push(sample);
        }
    };
    let summary = snapshot.summary;
    push(
        MetricSample::gauge("docker.containers.total", summary.total as f64, ts, source)
            .with_unit("count"),
    );
    for (name, value) in [
        ("docker.containers.running", summary.running),
        ("docker.containers.paused", summary.paused),
        ("docker.containers.stopped", summary.stopped),
        ("docker.containers.restarting", summary.restarting),
        ("docker.containers.unhealthy", summary.unhealthy),
    ] {
        push(MetricSample::gauge(name, value as f64, ts, source).with_unit("count"));
    }
    for container in &snapshot.containers {
        let labeled = |sample: MetricSample| {
            sample
                .with_label("name", container.name.clone())
                .with_label("image", container.image.clone())
                .with_label("state", container.state.clone())
        };
        push(labeled(
            MetricSample::gauge(
                "docker.container.cpu.usage",
                container.cpu_percent,
                ts,
                source,
            )
            .with_unit("%"),
        ));
        push(labeled(
            MetricSample::gauge(
                "docker.container.memory.used_bytes",
                container.memory_used_bytes as f64,
                ts,
                source,
            )
            .with_unit("bytes"),
        ));
        push(labeled(
            MetricSample::gauge(
                "docker.container.memory.limit_bytes",
                container.memory_limit_bytes as f64,
                ts,
                source,
            )
            .with_unit("bytes"),
        ));
        push(labeled(
            MetricSample::gauge(
                "docker.container.memory.usage",
                container.memory_percent,
                ts,
                source,
            )
            .with_unit("%"),
        ));
        push(labeled(
            MetricSample::counter(
                "docker.container.network.received_bytes_total",
                container.network_rx_bytes as f64,
                ts,
                source,
            )
            .with_unit("bytes"),
        ));
        push(labeled(
            MetricSample::counter(
                "docker.container.network.transmitted_bytes_total",
                container.network_tx_bytes as f64,
                ts,
                source,
            )
            .with_unit("bytes"),
        ));
        push(labeled(
            MetricSample::counter(
                "docker.container.block.read_bytes_total",
                container.block_read_bytes as f64,
                ts,
                source,
            )
            .with_unit("bytes"),
        ));
        push(labeled(
            MetricSample::counter(
                "docker.container.block.written_bytes_total",
                container.block_write_bytes as f64,
                ts,
                source,
            )
            .with_unit("bytes"),
        ));
        push(labeled(
            MetricSample::gauge(
                "docker.container.restarts",
                container.restart_count as f64,
                ts,
                source,
            )
            .with_unit("count"),
        ));
        if let Some(pids) = container.pids {
            push(labeled(
                MetricSample::gauge("docker.container.pids", pids as f64, ts, source)
                    .with_unit("count"),
            ));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_snapshot() -> DockerSnapshot {
        let ts = Utc::now();
        DockerSnapshot {
            timestamp: ts,
            endpoint: "unix:///var/run/docker.sock".into(),
            daemon_version: Some("27.0.1".into()),
            api_version: Some("1.46".into()),
            summary: DockerSummary {
                total: 2,
                running: 1,
                paused: 0,
                stopped: 1,
                restarting: 0,
                unhealthy: 1,
            },
            containers: vec![DockerContainer {
                id: "abcdef1234567890".into(),
                short_id: "abcdef123456".into(),
                name: "web".into(),
                image: "nginx:latest".into(),
                state: "running".into(),
                status: "Up 2 minutes (unhealthy)".into(),
                health: Some("unhealthy".into()),
                restart_count: 3,
                created_unix: 1_700_000_000,
                started_at: Some("2026-01-01T00:00:00Z".into()),
                cpu_percent: 12.5,
                memory_used_bytes: 1_000,
                memory_limit_bytes: 4_000,
                memory_percent: 25.0,
                network_rx_bytes: 100,
                network_tx_bytes: 200,
                block_read_bytes: 300,
                block_write_bytes: 400,
                pids: Some(7),
                ports: vec![PortMapping {
                    private_port: 80,
                    public_port: Some(8080),
                    port_type: "tcp".into(),
                    ip: Some("0.0.0.0".into()),
                }],
                mounts: vec![],
                networks: vec!["bridge".into()],
            }],
        }
    }

    #[test]
    fn maps_snapshot_to_metrics() {
        let metrics = snapshot_to_metrics(&sample_snapshot(), COLLECTOR_ID);
        let find = |name: &str| metrics.iter().find(|m| m.name == name).unwrap();
        assert_eq!(find("docker.containers.total").value, 2.0);
        assert_eq!(find("docker.containers.running").value, 1.0);
        assert_eq!(find("docker.containers.stopped").value, 1.0);
        assert_eq!(find("docker.containers.unhealthy").value, 1.0);
        assert_eq!(find("docker.container.cpu.usage").value, 12.5);
        assert_eq!(
            find("docker.container.cpu.usage")
                .labels
                .get("name")
                .map(String::as_str),
            Some("web")
        );
        assert_eq!(find("docker.container.restarts").value, 3.0);
        assert_eq!(find("docker.container.pids").value, 7.0);
        assert!(metrics.iter().all(|m| m.is_finite()));
        assert!(metrics.iter().all(|m| m.source == COLLECTOR_ID));
    }

    #[test]
    fn builds_container_from_api_fixtures() {
        let summary: ApiContainerSummary = serde_json::from_value(serde_json::json!({
            "Id": "0123456789abcdef0123",
            "Names": ["/web"],
            "Image": "nginx:latest",
            "State": "running",
            "Status": "Up 2 minutes (healthy)",
            "Created": 1700000000,
            "Ports": [{"IP": "0.0.0.0", "PrivatePort": 80, "PublicPort": 8080, "Type": "tcp"}]
        }))
        .unwrap();
        let inspect: ApiInspect = serde_json::from_value(serde_json::json!({
            "RestartCount": 2,
            "State": {"StartedAt": "2026-01-01T00:00:00Z", "Health": {"Status": "healthy"}},
            "Mounts": [{"Source": "/data", "Destination": "/var/www", "Type": "bind", "RW": false}],
            "NetworkSettings": {"Networks": {"bridge": {}}},
            "Config": {"Image": "nginx:1.27"}
        }))
        .unwrap();
        let stats: ApiStats = serde_json::from_value(serde_json::json!({
            "cpu_stats": {"cpu_usage": {"total_usage": 300}, "system_cpu_usage": 1000, "online_cpus": 2},
            "precpu_stats": {"cpu_usage": {"total_usage": 100}, "system_cpu_usage": 0},
            "memory_stats": {"usage": 1000, "limit": 4000, "stats": {"total_inactive_file": 200}},
            "networks": {"eth0": {"rx_bytes": 10, "tx_bytes": 20}, "eth1": {"rx_bytes": 5, "tx_bytes": 6}},
            "blkio_stats": {"io_service_bytes_recursive": [
                {"op": "read", "value": 100}, {"op": "write", "value": 50}, {"op": "Read", "value": 25}
            ]},
            "pids_stats": {"current": 4}
        }))
        .unwrap();
        let container = build_container(&summary, &inspect, Some(&stats));
        assert_eq!(container.name, "web");
        assert_eq!(container.image, "nginx:1.27");
        assert_eq!(container.health.as_deref(), Some("healthy"));
        assert_eq!(container.restart_count, 2);
        assert!((container.cpu_percent - 40.0).abs() < 1e-9);
        assert_eq!(container.memory_used_bytes, 800);
        assert_eq!(container.memory_percent, 20.0);
        assert_eq!(container.network_rx_bytes, 15);
        assert_eq!(container.network_tx_bytes, 26);
        assert_eq!(container.block_read_bytes, 125);
        assert_eq!(container.block_write_bytes, 50);
        assert_eq!(container.pids, Some(4));
        assert_eq!(container.ports[0].label(), "0.0.0.0:8080->80/tcp");
        assert_eq!(container.mounts[0].destination, "/var/www");
        assert!(!container.mounts[0].read_write);
        assert_eq!(container.networks, vec!["bridge".to_string()]);
    }

    #[test]
    fn computes_memory_with_cgroup_v2_inactive_file() {
        let stats: ApiStats = serde_json::from_value(serde_json::json!({
            "memory_stats": {"usage": 500, "limit": 1000, "stats": {"inactive_file": 100}}
        }))
        .unwrap();
        assert_eq!(memory_used_bytes(&stats), 400);
        let tiny: ApiStats = serde_json::from_value(serde_json::json!({
            "memory_stats": {"usage": 50, "limit": 1000, "stats": {"inactive_file": 100}}
        }))
        .unwrap();
        assert_eq!(memory_used_bytes(&tiny), 50);
    }

    #[test]
    fn decodes_multiplexed_and_raw_logs() {
        let mut framed = Vec::new();
        framed.extend_from_slice(&[1, 0, 0, 0, 0, 0, 0, 6]);
        framed.extend_from_slice(b"hello\n");
        framed.extend_from_slice(&[2, 0, 0, 0, 0, 0, 0, 6]);
        framed.extend_from_slice(b"oops!\n");
        let logs = decode_log_stream(&framed);
        assert_eq!(logs.len(), 2);
        assert_eq!(logs[0].stream, "stdout");
        assert_eq!(logs[0].message, "hello");
        assert_eq!(logs[1].stream, "stderr");
        assert_eq!(logs[1].message, "oops!");

        let raw = decode_log_stream(b"line one\r\nline two\n");
        assert_eq!(raw.len(), 2);
        assert_eq!(raw[0].message, "line one");
        assert_eq!(raw[1].stream, "stdout");
    }

    #[test]
    fn endpoint_errors_include_actionable_hints() {
        let endpoint = DockerEndpoint::Unix("/var/run/docker.sock".into());
        let denied = describe_endpoint_error(
            &endpoint,
            &ClientError::new(ClientErrorKind::PermissionDenied, "denied"),
        );
        assert!(denied.contains("permission denied"));
        assert!(denied.contains("--group-add"));
        let missing = describe_endpoint_error(
            &endpoint,
            &ClientError::new(ClientErrorKind::NotFound, "no such file"),
        );
        assert!(missing.contains("not found"));
        assert!(missing.contains("/var/run/docker.sock"));
    }

    #[test]
    fn summarizes_and_sorts_containers() {
        let mut snapshot = sample_snapshot();
        let mut second = snapshot.containers[0].clone();
        second.id = "ffff".into();
        second.short_id = "ffff".into();
        second.name = "alpha".into();
        second.state = "exited".into();
        second.health = None;
        snapshot.containers.push(second);
        snapshot.containers.sort_by(compare_containers);
        assert_eq!(snapshot.containers[0].name, "web");
        assert_eq!(snapshot.containers[1].name, "alpha");
        let summary = summarize(&snapshot.containers);
        assert_eq!(summary.total, 2);
        assert_eq!(summary.running, 1);
        assert_eq!(summary.stopped, 1);
    }
}
