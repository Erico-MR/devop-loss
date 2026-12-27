# ADR 0001 — Rust stack choices

- **Status:** Accepted
- **Date:** 2026-12-17

## Context

devop-loss is a terminal-first monitoring application that must have a small resource footprint, produce native binaries for Linux, macOS and Windows, and support asynchronous collection for future remote integrations. The specification mandates Rust as the core language.

## Decision

Use the following crates, verified current on crates.io at selection time:

| Concern | Crate / version | Notes |
| --- | --- | --- |
| Async runtime | `tokio` 1 (rt-multi-thread, sync, time, signal) | Blocking `sysinfo` work runs in `spawn_blocking`. |
| TUI | `ratatui` 0.30 | Stable widget/layout API; `TestBackend` enables rendering tests. |
| Terminal backend | `crossterm` 0.29 | Event polling, raw mode, alternate screen, resize events. |
| CLI | `clap` 4 (derive, env) | Subcommands, global options, env fallback, help/version. |
| Config | `serde` + `serde_yaml` 0.9 | YAML matches the specified default configuration format. |
| Dates | `chrono` 0.4 | UTC timestamps and local/UTC display. |
| Logging | `tracing` + `tracing-subscriber` | Structured logging; stderr for CLI, file for TUI. |
| System metrics | `sysinfo` 0.40 | Cross-platform CPU, memory, disks, network, processes. |
| HTTP client | `reqwest` 0.12 (blocking, json, rustls-tls) | Prometheus API queries and exporter scraping. |
| Async traits | `async-trait` 0.1 | Object-safe collector trait stored in registry. |
| Errors | `thiserror` 2 | Typed errors at library boundaries. |
| Paths | `dirs` 7 | Config/data directories. |
| JSON | `serde_json` 1 | Stable machine-readable output. |
| Tests | built-in test framework, `tokio::test`, `tempfile` | Unit, CLI integration and TUI rendering tests. |

`serde_yaml` 0.9 is marked deprecated upstream; it is isolated behind `src/config/mod.rs` so it can be replaced without touching the rest of the codebase (for example by another maintained YAML parser) when a replacement is evaluated.

## Consequences

- Single static binary with no runtime service dependency.
- The pinned toolchain (`rust-toolchain.toml`) keeps local and CI builds aligned.
- The HTTP client is isolated behind `src/integrations/`; additional crates are added only when a feature needs them.
