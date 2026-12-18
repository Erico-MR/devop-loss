# ADR 0003 — Storage strategy

- **Status:** Accepted (Phase 1 decision; Phases 2+ planned)
- **Date:** 2026-12-17

## Context

devop-loss must avoid unbounded memory and disk growth. The specification requires three operating modes: live-only bounded in-memory buffers, local history with configurable retention, and external Prometheus query mode. SQLite is the recommended relational store for metadata (alert history, host metadata, saved dashboards). Building a full Prometheus-compatible TSDB in the MVP is explicitly out of scope.

## Decision

For Phase 1 (this build):

- Provide **live-only mode** only, using `HistoryStore` with bounded `SeriesBuffer` ring buffers (120 points per series, 256 series maximum).
- Reject/ignore non-finite values and out-of-order samples to keep series integrity.
- Keep configuration in YAML; do not introduce SQLite or a time-series database yet.
- Accept `metrics.mode: history|external` in configuration but emit a warning and use live mode, because those modes are not implemented.

Planned for Phase 2:

- Choose an embedded time-series storage layer suitable for local history (evaluated then, with retention and cleanup tests); keep it behind a `storage` module with explicit gap/downsampling semantics.
- Use SQLite (via `rusqlite` or `sqlx`, decided in a later ADR) for relational metadata: alert history, host metadata, saved dashboard definitions.
- Keep external Prometheus query mode free of local time-series storage.

## Consequences

- Phase 1 has predictable bounded memory and no persistent metric history, so the "last update" / stale indicators are driven by live collection.
- Historical queries will communicate gaps and downsampling instead of presenting incomplete data as continuous.
