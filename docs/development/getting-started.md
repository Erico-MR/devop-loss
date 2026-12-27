# Getting started (development)

## Prerequisites

- Rust toolchain `1.100.1` with `rustfmt` and `clippy` (pinned in `rust-toolchain.toml`; `rustup` installs it automatically when you enter the repository).
- On Windows: Visual Studio Build Tools with the "Desktop development with C++" workload (MSVC linker), **or** use the Docker workflow below.
- Docker (optional) for container builds and host-monitoring experiments.
- Linux/macOS also need a standard C linker/toolchain (`build-essential` / Xcode Command Line Tools) when a dependency requires native linking.

## Common commands

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-targets
cargo build --release --locked
```

or with the Makefile:

```bash
make fmt-check
make lint
make test
make release
make docker-build
```

## Running locally

```bash
# Uses built-in defaults when ~/.config/devop-loss/config.yaml does not exist
cargo run --locked

# One-shot commands
cargo run --locked -- system
cargo run --locked -- system --output json
cargo run --locked -- metrics --output json
cargo run --locked -- processes
cargo run --locked -- doctor
cargo run --locked -- config init
cargo run --locked -- config validate
```

Set `DEVOP_LOSS_LOG_LEVEL=debug` for non-interactive commands to write more logs to stderr. The dashboard writes logs to the platform data directory (`devop-loss/devop-loss.log`), not stderr, to avoid corrupting the terminal.

## Testing

| Test type | Location | What is covered |
| --- | --- | --- |
| Unit tests | inline `#[cfg(test)]` modules | config parsing/validation/env/redaction, CLI parsing, registry isolation, collector mapping, metrics buffers/history, app key handling, formatting |
| CLI integration tests | `tests/cli.rs` | stable JSON schemas, config init/validate/show, env overrides, collector status, exit codes, non-TTY dashboard error, doctor |
| TUI rendering tests | `tests/tui.rs` | Overview rendering with data, missing collectors, small terminal, navigation/resize, sorting/filtering/detail overlay, help, pause/stale/error states, empty data, ASCII fallback, light theme |
| Real collector test | `collectors/system/mod.rs` | collects real host metrics, finite values, health transitions |

TUI tests use `ratatui::backend::TestBackend` and print the rendered buffer to a string. This makes layout regressions visible without an interactive terminal.

## Project layout

See [docs/architecture/overview.md](../architecture/overview.md#high-level-components).

Key rules:

- UI (`tui/`) renders `app::App`; it does not collect metrics or read OS APIs.
- Collectors live in `collectors/` and implement `core::Collector`.
- Normalized samples use `metrics::MetricSample`; bounded history uses `metrics::HistoryStore`.
- Configuration and redaction logic stay in `config/` and `core/error.rs`.
- Do not add empty placeholder modules for unimplemented features.

## Adding a collector

1. Create `collectors/<name>/mod.rs` implementing `core::collector::Collector`:
   - stable `id()`, display name, description and capabilities in `descriptor()`;
   - initialize in `start()`, return normalized `Vec<MetricSample>` from `collect()`;
   - isolate blocking I/O with `tokio::task::spawn_blocking`;
   - report health with `CollectorHealth` (last success, last error, message);
   - clear error on `stop()`.
2. Register it in `register_builtin_collectors` in `src/collectors/mod.rs` when its config flag is enabled, and add it to `collector_catalog` for `collectors list`.
3. Add config fields in `src/config/mod.rs` with defaults, validation, env overrides and warnings where relevant.
4. Add the exported metrics to the README metric list.
5. Add unit tests for snapshot → metric mapping and an integration test using mocks/fixtures (never rely on a live external service in CI).
6. Update the UI only through generic `MetricSample`/health data; if typed snapshot data is needed, add a separate typed view model rather than hard-coding collection in rendering.

## TUI development notes

- State transitions and keyboard handling are in `src/app/mod.rs`; test them without a terminal.
- Rendering is in `src/tui/render.rs`; `tui::render_frame(frame, app)` is public for `TestBackend` tests.
- Terminal lifecycle (raw mode, alternate screen, panic restore, signal shutdown, redraw on dirty state) is in `src/tui/mod.rs`.
- Minimum supported terminal size is `60x16`; below that a clear message is shown.
- Use `config.app.unicode = false` (or `DEVOP_LOSS_UNICODE=false`) to check ASCII fallback.

## Docker development

```bash
docker build -t devop-loss:dev .
docker run --rm devop-loss:dev version
docker run --rm devop-loss:dev system --output json
# Docker monitoring through the host socket (non-root needs the socket group)
docker run --rm --group-add "${DOCKER_GID:-0}" -v /var/run/docker.sock:/var/run/docker.sock:ro devop-loss:dev docker
# Interactive TUI with Docker socket wired by default (published image)
docker compose up -d
docker compose run --rm devop-loss
# Or manually with a local image
docker run --rm -it --group-add "${DOCKER_GID:-0}" -v /var/run/docker.sock:/var/run/docker.sock:ro devop-loss:dev
```

## npm package development

The npm package is a thin installer/launcher. Tests use Node's built-in test runner and a local HTTP server (no npm dependencies):

```bash
npm run test:npm
npm pack --dry-run
# Local install from a checkout (postinstall copies target/release/devop-loss if present)
cargo build --release --locked
npm install -g .
devop-loss --version
```

If the MSVC linker is missing on a Windows machine, Docker is a practical way to build and test the Linux target:

```bash
docker run --rm -v "$(pwd):/src" -w /src rust:bookworm cargo test --all-targets
```

(Run inside a directory where the `/src` mount is resolvable; on Git Bash use `MSYS_NO_PATHCONV=1` with a Windows path mount.)
