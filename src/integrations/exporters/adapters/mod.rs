//! Extensible exporter adapter registry.
//!
//! An adapter describes one exporter family (identity, metric prefixes, labels,
//! default interval, health check and optional dashboard template). New
//! exporters are added by registering another adapter: the scraper and the
//! metrics engine do not need to change.

use serde::Serialize;

/// Static description of an exporter adapter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ExporterAdapterInfo {
    pub id: &'static str,
    pub display_name: &'static str,
    pub description: &'static str,
    pub default_port: Option<u16>,
    pub default_scrape_interval: &'static str,
    pub metrics_endpoint: &'static str,
    pub supported_metrics: &'static [&'static str],
    pub labels: &'static [&'static str],
    pub health_check: &'static str,
    pub dashboard_template: Option<&'static str>,
}

/// Contract implemented by every exporter adapter.
pub trait ExporterAdapter: Send + Sync {
    fn info(&self) -> ExporterAdapterInfo;

    /// True when a Prometheus metric family name belongs to this exporter.
    fn matches(&self, metric_family: &str) -> bool;

    /// Alternative configuration type names (for example `node-exporter`).
    fn aliases(&self) -> &'static [&'static str];
}

struct StandardAdapter {
    info: ExporterAdapterInfo,
    prefixes: &'static [&'static str],
    aliases: &'static [&'static str],
}

impl ExporterAdapter for StandardAdapter {
    fn info(&self) -> ExporterAdapterInfo {
        let mut info = self.info.clone();
        info.supported_metrics = self.info.supported_metrics;
        info
    }

    fn matches(&self, metric_family: &str) -> bool {
        self.prefixes
            .iter()
            .any(|prefix| metric_family.starts_with(prefix))
    }

    fn aliases(&self) -> &'static [&'static str] {
        self.aliases
    }
}

macro_rules! adapter {
    ($id:literal, $name:literal, $description:literal, $port:expr, $interval:literal, $endpoint:literal, $health:literal, $template:expr, $metrics:expr, $labels:expr, $prefixes:expr, $aliases:expr $(,)?) => {
        StandardAdapter {
            info: ExporterAdapterInfo {
                id: $id,
                display_name: $name,
                description: $description,
                default_port: $port,
                default_scrape_interval: $interval,
                metrics_endpoint: $endpoint,
                supported_metrics: $metrics,
                labels: $labels,
                health_check: $health,
                dashboard_template: $template,
            },
            prefixes: $prefixes,
            aliases: $aliases,
        }
    };
}

/// Registry of exporter adapters, in detection priority order.
pub struct AdapterRegistry {
    adapters: Vec<Box<dyn ExporterAdapter>>,
}

impl std::fmt::Debug for AdapterRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AdapterRegistry")
            .field("adapters", &self.ids())
            .finish()
    }
}

impl Default for AdapterRegistry {
    fn default() -> Self {
        Self::with_builtins()
    }
}

impl AdapterRegistry {
    /// Registry containing the standard adapters plus the generic `custom`
    /// fallback.
    pub fn with_builtins() -> Self {
        let mut registry = Self {
            adapters: Vec::new(),
        };
        registry.register_builtin_adapters();
        registry
    }

    fn register_builtin_adapters(&mut self) {
        self.register(Box::new(adapter!(
            "node-exporter",
            "Node Exporter",
            "Host CPU, memory, filesystem, network and load metrics",
            Some(9100),
            "15s",
            "/metrics",
            "GET /metrics returns node_* families",
            Some("node-exporter"),
            &[
                "node_cpu_seconds_total",
                "node_memory_MemAvailable_bytes",
                "node_filesystem_avail_bytes",
                "node_network_receive_bytes_total",
                "node_load1",
            ],
            &["job", "instance", "cpu", "mode", "mountpoint", "device"],
            &["node_", "process_"],
            &["node", "node_exporter"],
        )));
        self.register(Box::new(adapter!(
            "cadvisor",
            "cAdvisor",
            "Container resource usage (CPU, memory, network, filesystem)",
            Some(8080),
            "15s",
            "/metrics",
            "GET /metrics returns container_* families",
            Some("cadvisor"),
            &[
                "container_cpu_usage_seconds_total",
                "container_memory_working_set_bytes",
                "container_network_receive_bytes_total",
                "container_fs_usage_bytes",
            ],
            &["job", "instance", "container", "name", "namespace", "pod"],
            &["container_"],
            &["cadvisor"],
        )));
        self.register(Box::new(adapter!(
            "blackbox-exporter",
            "Blackbox Exporter",
            "Endpoint probing (HTTP, TCP, ICMP, DNS)",
            Some(9115),
            "15s",
            "/metrics",
            "GET /metrics returns probe_* families",
            Some("blackbox"),
            &[
                "probe_success",
                "probe_duration_seconds",
                "probe_http_status_code"
            ],
            &["job", "instance", "target", "module"],
            &["probe_"],
            &["blackbox", "blackbox_exporter"],
        )));
        self.register(Box::new(adapter!(
            "postgres-exporter",
            "PostgreSQL Exporter",
            "PostgreSQL server metrics",
            Some(9187),
            "30s",
            "/metrics",
            "GET /metrics returns pg_* families",
            Some("postgres"),
            &["pg_up", "pg_stat_activity_count", "pg_database_size_bytes"],
            &["job", "instance", "datname", "server"],
            &["pg_"],
            &["postgres", "postgres_exporter", "postgresql"],
        )));
        self.register(Box::new(adapter!(
            "mysql-exporter",
            "MySQL Exporter",
            "MySQL server metrics",
            Some(9104),
            "30s",
            "/metrics",
            "GET /metrics returns mysql_* families",
            Some("mysql"),
            &[
                "mysql_up",
                "mysql_global_status_threads_connected",
                "mysql_global_variables_uptime"
            ],
            &["job", "instance"],
            &["mysql_"],
            &["mysql", "mysqld-exporter", "mysqld_exporter"],
        )));
        self.register(Box::new(adapter!(
            "redis-exporter",
            "Redis Exporter",
            "Redis server metrics",
            Some(9121),
            "30s",
            "/metrics",
            "GET /metrics returns redis_* families",
            Some("redis"),
            &[
                "redis_up",
                "redis_connected_clients",
                "redis_memory_used_bytes"
            ],
            &["job", "instance"],
            &["redis_"],
            &["redis", "redis_exporter"],
        )));
        self.register(Box::new(adapter!(
            "nginx-exporter",
            "NGINX Prometheus Exporter",
            "NGINX connection and request metrics",
            Some(9113),
            "30s",
            "/metrics",
            "GET /metrics returns nginx_* families",
            Some("nginx"),
            &[
                "nginx_up",
                "nginx_connections_active",
                "nginx_http_requests_total"
            ],
            &["job", "instance"],
            &["nginx_"],
            &["nginx", "nginx_exporter"],
        )));
        self.register(Box::new(adapter!(
            "haproxy-exporter",
            "HAProxy Exporter",
            "HAProxy frontend, backend and server metrics",
            Some(9101),
            "30s",
            "/metrics",
            "GET /metrics returns haproxy_* families",
            Some("haproxy"),
            &[
                "haproxy_up",
                "haproxy_frontend_http_requests_total",
                "haproxy_backend_up"
            ],
            &["job", "instance", "proxy", "frontend", "backend", "server"],
            &["haproxy_"],
            &["haproxy", "haproxy_exporter"],
        )));
        self.register(Box::new(adapter!(
            "docker-exporter",
            "Docker Exporter",
            "Docker daemon and container metrics exported to Prometheus",
            None,
            "15s",
            "/metrics",
            "GET /metrics returns docker_* or engine_daemon_* families",
            Some("docker"),
            &[
                "docker_up",
                "docker_containers_running",
                "engine_daemon_container_states_containers"
            ],
            &["job", "instance", "container", "name", "image"],
            &["docker_", "engine_daemon_"],
            &["docker", "docker_exporter"],
        )));
        self.register(Box::new(adapter!(
            "kubernetes",
            "Kubernetes Metrics",
            "Kubernetes API, node, pod and workload metrics",
            None,
            "30s",
            "/metrics",
            "GET /metrics returns kube_* families",
            Some("kubernetes"),
            &[
                "kube_pod_status_phase",
                "kube_node_status_condition",
                "kube_deployment_status_replicas"
            ],
            &["job", "instance", "namespace", "pod", "node", "container"],
            &["kube_"],
            &["kubernetes", "k8s", "kube-state-metrics"],
        )));
        self.register(Box::new(adapter!(
            "custom",
            "Custom Exporter",
            "Any Prometheus-compatible /metrics endpoint",
            None,
            "15s",
            "/metrics",
            "GET /metrics returns valid Prometheus text exposition",
            None,
            &["any valid Prometheus metric family"],
            &["any label defined by the exporter"],
            &[],
            &["prometheus-exporter", "exporter", "custom"],
        )));
    }

    pub fn register(&mut self, adapter: Box<dyn ExporterAdapter>) {
        let id = adapter.info().id;
        if let Some(existing) = self.adapters.iter_mut().find(|a| a.info().id == id) {
            *existing = adapter;
        } else {
            self.adapters.push(adapter);
        }
    }

    pub fn ids(&self) -> Vec<&'static str> {
        self.adapters.iter().map(|a| a.info().id).collect()
    }

    pub fn len(&self) -> usize {
        self.adapters.len()
    }

    pub fn is_empty(&self) -> bool {
        self.adapters.is_empty()
    }

    pub fn list(&self) -> Vec<ExporterAdapterInfo> {
        self.adapters.iter().map(|adapter| adapter.info()).collect()
    }

    pub fn get(&self, id: &str) -> Option<&dyn ExporterAdapter> {
        let id = id.trim().to_ascii_lowercase();
        self.adapters
            .iter()
            .find(|adapter| {
                adapter.info().id.eq_ignore_ascii_case(&id)
                    || adapter.aliases().iter().any(|alias| *alias == id)
            })
            .map(|adapter| adapter.as_ref())
    }

    /// Selects an explicit adapter by its id/alias, otherwise detects one from
    /// the scraped metric families; the `custom` adapter is the fallback.
    pub fn detect(&self, requested_type: &str, families: &[String]) -> &dyn ExporterAdapter {
        let requested = requested_type.trim().to_ascii_lowercase();
        let is_auto =
            requested.is_empty() || requested == "prometheus-exporter" || requested == "auto";
        if !is_auto && let Some(adapter) = self.get(&requested) {
            return adapter;
        }
        for adapter in &self.adapters {
            if adapter.info().id == "custom" {
                continue;
            }
            if families.iter().any(|family| adapter.matches(family)) {
                return adapter.as_ref();
            }
        }
        self.get("custom")
            .or_else(|| self.adapters.last().map(|a| a.as_ref()))
            .expect("adapter registry is never empty")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_registry_exposes_standard_exporters() {
        let registry = AdapterRegistry::with_builtins();
        for id in [
            "node-exporter",
            "cadvisor",
            "blackbox-exporter",
            "postgres-exporter",
            "mysql-exporter",
            "redis-exporter",
            "nginx-exporter",
            "haproxy-exporter",
            "docker-exporter",
            "kubernetes",
            "custom",
        ] {
            let adapter = registry.get(id).unwrap_or_else(|| panic!("missing {id}"));
            assert_eq!(adapter.info().id, id);
            assert!(!adapter.info().supported_metrics.is_empty());
        }
        assert!(registry.get("node").is_some());
        assert!(registry.list().len() >= 11);
    }

    #[test]
    fn detects_adapters_from_metric_families() {
        let registry = AdapterRegistry::with_builtins();
        let families = vec!["node_cpu_seconds_total".to_string(), "up".to_string()];
        assert_eq!(
            registry.detect("prometheus-exporter", &families).info().id,
            "node-exporter"
        );
        let families = vec!["container_cpu_usage_seconds_total".to_string()];
        assert_eq!(registry.detect("auto", &families).info().id, "cadvisor");
        let families = vec!["redis_up".to_string()];
        assert_eq!(
            registry.detect("auto", &families).info().id,
            "redis-exporter"
        );
        // Explicit type wins, aliases are accepted.
        let families = vec!["redis_up".to_string()];
        assert_eq!(
            registry.detect("node-exporter", &families).info().id,
            "node-exporter"
        );
        assert_eq!(
            registry.detect("rediss", &families).info().id,
            "redis-exporter"
        );
        // Unknown families fall back to custom.
        let families = vec!["my_custom_metric".to_string()];
        assert_eq!(registry.detect("auto", &families).info().id, "custom");
    }

    #[test]
    fn supports_registering_custom_adapters() {
        struct MyAdapter;
        impl ExporterAdapter for MyAdapter {
            fn info(&self) -> ExporterAdapterInfo {
                ExporterAdapterInfo {
                    id: "my-exporter",
                    display_name: "My Exporter",
                    description: "test",
                    default_port: Some(9999),
                    default_scrape_interval: "10s",
                    metrics_endpoint: "/metrics",
                    supported_metrics: &["my_metric_total"],
                    labels: &["instance"],
                    health_check: "GET /metrics",
                    dashboard_template: None,
                }
            }
            fn matches(&self, metric_family: &str) -> bool {
                metric_family.starts_with("my_")
            }
            fn aliases(&self) -> &'static [&'static str] {
                &["my"]
            }
        }
        let mut registry = AdapterRegistry::with_builtins();
        registry.register(Box::new(MyAdapter));
        let families = vec!["my_metric_total".to_string()];
        assert_eq!(registry.detect("auto", &families).info().id, "my-exporter");
    }
}
