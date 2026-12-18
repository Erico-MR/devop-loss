# ADR 0002 — Collector abstraction and registry

- **Status:** Accepted
- **Date:** 2026-12-17

## Context

The specification requires a stable collector abstraction and registration-based registry so that adding integrations does not require rewriting dashboard code and so that unavailable integrations never prevent startup or crash the application. It also warns against forcing streaming sources (logs) into the periodic metric collector abstraction.

## Decision

- `core::collector::Collector` is an `async_trait` trait for **periodic metric collectors**: `descriptor`, `start(ctx)`, `collect`, `health`, `stop`.
- `CollectorHealth` exposes a `HealthState` (`Starting`, `Healthy`, `Degraded`, `Unavailable`, `Stopped`), `last_success`, `last_error`, `message`, and `samples_collected`.
- `CollectorRegistry` owns `Arc<dyn Collector>` values, deduplicates by id, and runs each lifecycle call independently so one failure is isolated.
- `register_builtin_collectors(&Config)` wires the native `system` collector and the read-only `DockerCollector` when enabled, and registers `UnavailableCollector` entries for enabled-but-planned integrations (Kubernetes, Prometheus). `UnavailableCollector` starts successfully, reports `UNAVAILABLE`, and returns a clear error from `collect`.
- Built-in collectors are exposed as `Arc<SystemCollector>` alongside the registry when the TUI or CLI needs typed snapshot data, without hard-coding collection into view rendering.
- Streaming log sources will use a separate log source abstraction in Phase 3.
- Collector failures are recorded in app state and shown in the UI with `DEGRADED`/`UNAVAILABLE` states, last success time and a redacted error summary.

## Consequences

- Adding a periodic collector means implementing the trait and registering it; views consume normalized `MetricSample`s and collector health generically.
- The dashboard shows missing or disabled collectors explicitly rather than hiding them.
- Blocking OS reads are isolated in `spawn_blocking`, keeping the Tokio runtime responsive.
