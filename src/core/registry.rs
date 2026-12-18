//! Registration-based collector registry with fault isolation.

use std::sync::Arc;

use crate::core::collector::{Collector, CollectorContext, CollectorHealth};
use crate::core::error::{AppError, redact_text};
use crate::metrics::MetricSample;

pub struct CollectionOutcome {
    pub collector_id: String,
    pub result: Result<Vec<MetricSample>, AppError>,
}

#[derive(Default)]
pub struct CollectorRegistry {
    collectors: Vec<Arc<dyn Collector>>,
}

impl CollectorRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a collector. Duplicate ids are ignored (first registration wins).
    pub fn register(&mut self, collector: Arc<dyn Collector>) {
        if self.get(collector.id()).is_none() {
            self.collectors.push(collector);
        }
    }

    pub fn get(&self, id: &str) -> Option<Arc<dyn Collector>> {
        self.collectors.iter().find(|c| c.id() == id).cloned()
    }

    pub fn collectors(&self) -> &[Arc<dyn Collector>] {
        &self.collectors
    }

    pub fn ids(&self) -> Vec<&'static str> {
        self.collectors.iter().map(|c| c.id()).collect()
    }

    pub fn is_empty(&self) -> bool {
        self.collectors.is_empty()
    }

    pub fn len(&self) -> usize {
        self.collectors.len()
    }

    /// Starts every collector. A failing collector does not prevent the others
    /// from starting.
    pub async fn start_all(&self, ctx: CollectorContext) -> Vec<(String, Result<(), AppError>)> {
        let mut results = Vec::with_capacity(self.collectors.len());
        for collector in &self.collectors {
            let id = collector.id().to_string();
            let result = collector
                .start(ctx.clone())
                .await
                .map_err(|err| AppError::collector(id.clone(), format!("start failed: {err}")));
            results.push((id, result));
        }
        results
    }

    /// Collects from every collector independently. Errors stay attached to the
    /// failing collector; other collectors are still collected.
    pub async fn collect_all(&self) -> Vec<CollectionOutcome> {
        let mut outcomes = Vec::with_capacity(self.collectors.len());
        for collector in &self.collectors {
            let id = collector.id().to_string();
            let result = collector
                .collect()
                .await
                .map_err(|err| AppError::collector(id.clone(), err.to_string()));
            outcomes.push(CollectionOutcome {
                collector_id: id,
                result,
            });
        }
        outcomes
    }

    pub async fn health_all(&self) -> Vec<CollectorHealth> {
        let mut health = Vec::with_capacity(self.collectors.len());
        for collector in &self.collectors {
            let mut entry = collector.health().await;
            if let Some(err) = &entry.last_error {
                entry.last_error = Some(redact_text(err));
            }
            health.push(entry);
        }
        health
    }

    pub async fn stop_all(&self) -> Vec<(String, Result<(), AppError>)> {
        let mut results = Vec::with_capacity(self.collectors.len());
        for collector in &self.collectors {
            let id = collector.id().to_string();
            let result = collector.stop().await;
            results.push((id, result));
        }
        results
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use std::time::Duration;

    use async_trait::async_trait;
    use chrono::Utc;

    use super::*;
    use crate::core::collector::{CollectorDescriptor, HealthState};
    use crate::metrics::{MetricSample, MetricType};

    struct FakeCollector {
        id: &'static str,
        fail_start: bool,
        fail_collect: bool,
        starts: AtomicUsize,
        stops: Arc<AtomicUsize>,
    }

    impl FakeCollector {
        fn new(id: &'static str, fail_start: bool, fail_collect: bool) -> Self {
            Self {
                id,
                fail_start,
                fail_collect,
                starts: AtomicUsize::new(0),
                stops: Arc::new(AtomicUsize::new(0)),
            }
        }
    }

    #[async_trait]
    impl Collector for FakeCollector {
        fn descriptor(&self) -> CollectorDescriptor {
            CollectorDescriptor {
                id: self.id,
                display_name: "Fake",
                description: "Test collector",
                capabilities: &["test"],
            }
        }

        async fn start(&self, _ctx: CollectorContext) -> Result<(), AppError> {
            self.starts.fetch_add(1, Ordering::SeqCst);
            if self.fail_start {
                Err(AppError::Other("boom".into()))
            } else {
                Ok(())
            }
        }

        async fn collect(&self) -> Result<Vec<MetricSample>, AppError> {
            if self.fail_collect {
                Err(AppError::Other(
                    "token=secret-value collection failed".into(),
                ))
            } else {
                Ok(vec![MetricSample::new(
                    "fake.metric",
                    1.0,
                    Utc::now(),
                    self.id,
                    MetricType::Gauge,
                )])
            }
        }

        async fn health(&self) -> CollectorHealth {
            CollectorHealth::new(self.id, HealthState::Healthy)
        }

        async fn stop(&self) -> Result<(), AppError> {
            self.stops.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    #[test]
    fn registry_registers_and_deduplicates() {
        let mut registry = CollectorRegistry::new();
        registry.register(Arc::new(FakeCollector::new("a", false, false)));
        registry.register(Arc::new(FakeCollector::new("a", false, false)));
        registry.register(Arc::new(FakeCollector::new("b", false, false)));
        assert_eq!(registry.len(), 2);
        assert_eq!(registry.ids(), vec!["a", "b"]);
        assert!(registry.get("a").is_some());
        assert!(registry.get("missing").is_none());
    }

    #[tokio::test]
    async fn start_failure_is_isolated() {
        let mut registry = CollectorRegistry::new();
        registry.register(Arc::new(FakeCollector::new("bad", true, false)));
        registry.register(Arc::new(FakeCollector::new("good", false, false)));
        let ctx = CollectorContext {
            refresh_interval: Duration::from_secs(1),
        };
        let results = registry.start_all(ctx).await;
        assert_eq!(results.len(), 2);
        assert!(results[0].1.is_err());
        assert!(results[1].1.is_ok());
    }

    #[tokio::test]
    async fn collect_failure_is_isolated_and_redacted() {
        let mut registry = CollectorRegistry::new();
        registry.register(Arc::new(FakeCollector::new("bad", false, true)));
        registry.register(Arc::new(FakeCollector::new("good", false, false)));
        let outcomes = registry.collect_all().await;
        assert_eq!(outcomes.len(), 2);
        let bad = outcomes[0].result.as_ref().unwrap_err().to_string();
        assert!(bad.contains("collector `bad` failed"));
        assert!(!bad.contains("secret-value"));
        assert!(bad.contains("token=***"));
        assert_eq!(outcomes[1].result.as_ref().unwrap().len(), 1);
    }
}
