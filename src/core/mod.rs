//! Core abstractions: errors, collectors and the collector registry.

pub mod collector;
pub mod error;
pub mod registry;

pub use collector::{
    Collector, CollectorContext, CollectorDescriptor, CollectorHealth, HealthState,
};
pub use error::{AppError, EXIT_ERROR, EXIT_NOT_AVAILABLE, EXIT_OK, EXIT_USAGE};
pub use registry::{CollectionOutcome, CollectorRegistry};
