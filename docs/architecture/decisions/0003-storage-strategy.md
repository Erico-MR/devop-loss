# ADR 0003 — Storage strategy

- **Status:** Accepted
- **Date:** 2026-12-17

## Context

devop-loss must avoid unbounded memory and disk growth. The specification requires three operating modes: live-only bounded in-memory buffers, local history with configurable retention, and external Prometheus query mode. SQLite is the recommended relational store for metadata (alert history, host metadata, saved dashboards). Building a full Prometheus-compatible TSDB in the MVP is explicitly out of scope.

## Decision

Current behavior:

- Provide **live-only mode** only, using `HistoryStore` with bounded `SeriesBuffer` ring buffers (120 points per series, 256 series maximum).
- Reject/ignore non-finite values and out-of-order samples to keep series integrity.
- Keep configuration in YAML; do not introduce SQLite or a time-series database yet.
- Accept `metrics.mode: history|external` in configuration but emit a warning and use live mode, because those modes are not implemented.

## Consequences

- The current build has predictable bounded memory and no persistent metric history, so the "last update" / stale indicators are driven by live collection.
- Local history mode needs explicit gap and downsampling semantics before it is offered.
