//! Built-in collectors and registration.

pub mod docker;
pub mod system;

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde::Serialize;

use crate::collectors::docker::DockerCollector;
use crate::collectors::system::SystemCollector;
use crate::config::Config;
use crate::core::{
    AppError, Collector, CollectorContext, CollectorDescriptor, CollectorHealth, CollectorRegistry,
    HealthState,
};
use crate::metrics::MetricSample;

pub const SYSTEM_ID: &str = system::COLLECTOR_ID;

/// Collector that is declared in configuration but not available in this build.
/// It never crashes startup; it reports `Unavailable` with a clear message.
pub struct UnavailableCollector {
    id: &'static str,
    display_name: &'static str,
    description: &'static str,
    message: String,
    health: Mutex<CollectorHealth>,
}

impl UnavailableCollector {
    pub fn new(
        id: &'static str,
        display_name: &'static str,
        description: &'static str,
        message: impl Into<String>,
    ) -> Self {
        let message = message.into();
        Self {
            id,
            display_name,
            description,
            health: Mutex::new(CollectorHealth::unavailable(id, message.clone())),
            message,
        }
    }
}

#[async_trait]
impl Collector for UnavailableCollector {
    fn descriptor(&self) -> CollectorDescriptor {
        CollectorDescriptor {
            id: self.id,
            display_name: self.display_name,
            description: self.description,
            capabilities: &[],
        }
    }

    async fn start(&self, _ctx: CollectorContext) -> Result<(), AppError> {
        if let Ok(mut health) = self.health.lock() {
            *health = CollectorHealth::unavailable(self.id, self.message.clone());
        }
        Ok(())
    }

    async fn collect(&self) -> Result<Vec<MetricSample>, AppError> {
        Err(AppError::not_available(self.message.clone()))
    }

    async fn health(&self) -> CollectorHealth {
        self.health
            .lock()
            .map(|h| h.clone())
            .unwrap_or_else(|_| CollectorHealth::unavailable(self.id, "health lock poisoned"))
    }

    async fn stop(&self) -> Result<(), AppError> {
        if let Ok(mut health) = self.health.lock() {
            health.state = HealthState::Stopped;
        }
        Ok(())
    }
}

pub struct BuiltinCollectors {
    pub registry: CollectorRegistry,
    pub system: Option<Arc<SystemCollector>>,
    pub docker: Option<Arc<DockerCollector>>,
}

/// Registers collectors for the enabled integrations. Missing optional
/// integrations never prevent startup.
pub fn register_builtin_collectors(config: &Config) -> Result<BuiltinCollectors, AppError> {
    let mut registry = CollectorRegistry::new();
    let mut system = None;
    let mut docker = None;

    if config.collectors.system.enabled {
        let collector = Arc::new(SystemCollector::new()?);
        system = Some(collector.clone());
        registry.register(collector);
    }

    if config.collectors.docker.enabled {
        match DockerCollector::new(&config.collectors.docker) {
            Ok(collector) => {
                let collector = Arc::new(collector);
                docker = Some(collector.clone());
                registry.register(collector);
            }
            Err(err) => registry.register(Arc::new(UnavailableCollector::new(
                "docker",
                "Docker",
                "Docker Engine API monitoring",
                err.to_string(),
            ))),
        }
    }
    if config.collectors.kubernetes.enabled {
        registry.register(Arc::new(UnavailableCollector::new(
            "kubernetes",
            "Kubernetes",
            "Kubernetes API monitoring",
            "Kubernetes collector is not available in this build (planned Phase 4).",
        )));
    }
    if config.collectors.prometheus.enabled {
        registry.register(Arc::new(UnavailableCollector::new(
            "prometheus",
            "Prometheus",
            "Prometheus scraping and querying",
            "Prometheus collector is not available in this build (planned Phase 2).",
        )));
    }

    Ok(BuiltinCollectors {
        registry,
        system,
        docker,
    })
}

/// Static catalog of collectors for `devop-loss collectors list`.
#[derive(Debug, Clone, Serialize)]
pub struct CollectorCatalogEntry {
    pub id: &'static str,
    pub name: &'static str,
    pub enabled: bool,
    pub available: bool,
    pub phase: &'static str,
    pub description: &'static str,
}

pub struct CatalogCollector {
    pub entry: CollectorCatalogEntry,
    pub capabilities: &'static [&'static str],
}

pub fn collector_catalog(config: &Config) -> Vec<CatalogCollector> {
    let system = CatalogCollector {
        entry: CollectorCatalogEntry {
            id: "system",
            name: "System",
            enabled: config.collectors.system.enabled,
            available: true,
            phase: "Phase 1",
            description: "Native CPU, memory, filesystem, disk I/O, network and process metrics",
        },
        capabilities: &[
            "cpu",
            "memory",
            "swap",
            "filesystem",
            "disk_io",
            "network",
            "load_average",
            "uptime",
            "processes",
        ],
    };
    let prometheus = CatalogCollector {
        entry: CollectorCatalogEntry {
            id: "prometheus",
            name: "Prometheus",
            enabled: config.collectors.prometheus.enabled,
            available: false,
            phase: "Phase 2",
            description: "Scrape Prometheus-compatible endpoints and query external Prometheus",
        },
        capabilities: &[],
    };
    let docker = CatalogCollector {
        entry: CollectorCatalogEntry {
            id: "docker",
            name: "Docker",
            enabled: config.collectors.docker.enabled,
            available: true,
            phase: "Phase 4",
            description: "Docker Engine API monitoring (containers, CPU/memory, network/block I/O, restarts, health, logs; read-only)",
        },
        capabilities: &[
            "containers",
            "cpu",
            "memory",
            "network",
            "block_io",
            "restarts",
            "health",
            "logs",
        ],
    };
    let kubernetes = CatalogCollector {
        entry: CollectorCatalogEntry {
            id: "kubernetes",
            name: "Kubernetes",
            enabled: config.collectors.kubernetes.enabled,
            available: false,
            phase: "Phase 4",
            description: "Kubernetes API monitoring (nodes, pods, workloads, events)",
        },
        capabilities: &[],
    };
    vec![system, prometheus, docker, kubernetes]
}
