//! Collector abstraction shared by every integration.

use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::Serialize;

use crate::core::error::AppError;
use crate::metrics::MetricSample;

/// Runtime context passed to collectors when they start.
#[derive(Debug, Clone)]
pub struct CollectorContext {
    pub refresh_interval: Duration,
}

impl Default for CollectorContext {
    fn default() -> Self {
        Self {
            refresh_interval: Duration::from_secs(2),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HealthState {
    Starting,
    Healthy,
    Degraded,
    Unavailable,
    Stopped,
}

impl HealthState {
    pub fn label(self) -> &'static str {
        match self {
            HealthState::Starting => "STARTING",
            HealthState::Healthy => "HEALTHY",
            HealthState::Degraded => "DEGRADED",
            HealthState::Unavailable => "UNAVAILABLE",
            HealthState::Stopped => "STOPPED",
        }
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct CollectorHealth {
    pub id: String,
    pub state: HealthState,
    pub last_success: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
    pub message: Option<String>,
    pub samples_collected: u64,
}

impl CollectorHealth {
    pub fn new(id: impl Into<String>, state: HealthState) -> Self {
        Self {
            id: id.into(),
            state,
            last_success: None,
            last_error: None,
            message: None,
            samples_collected: 0,
        }
    }

    pub fn starting(id: impl Into<String>) -> Self {
        Self::new(id, HealthState::Starting)
    }

    pub fn unavailable(id: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            message: Some(message.into()),
            ..Self::new(id, HealthState::Unavailable)
        }
    }

    pub fn is_healthy(&self) -> bool {
        self.state == HealthState::Healthy
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct CollectorDescriptor {
    pub id: &'static str,
    pub display_name: &'static str,
    pub description: &'static str,
    pub capabilities: &'static [&'static str],
}

/// A periodic metric collector.
///
/// Streaming integrations (logs) use a different abstraction. The registry only
/// stores periodic collectors.
#[async_trait]
pub trait Collector: Send + Sync {
    fn descriptor(&self) -> CollectorDescriptor;

    fn id(&self) -> &'static str {
        self.descriptor().id
    }

    async fn start(&self, ctx: CollectorContext) -> Result<(), AppError>;

    async fn collect(&self) -> Result<Vec<MetricSample>, AppError>;

    async fn health(&self) -> CollectorHealth;

    async fn stop(&self) -> Result<(), AppError>;
}
