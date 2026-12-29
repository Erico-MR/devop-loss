//! Terminal user interface: rendering and event loop.

pub mod render;
pub mod theme;

use std::collections::BTreeMap;
use std::io::{IsTerminal, stdout};
use std::path::Path;
use std::sync::Once;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use crossterm::event::{self, Event, KeyEventKind};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;

use crate::app::{App, AppAction, View};
use crate::collectors::docker::ContainerLog;
use crate::core::{AppError, CollectionOutcome, CollectorHealth};
use crate::dashboard::PanelResult;
use crate::datasources::connection::{mark_connected, mark_disconnected};
use crate::datasources::registry::DatasourceRegistry;

pub use render::draw as render_frame;

static SHUTDOWN: AtomicBool = AtomicBool::new(false);
static PANIC_HOOK: Once = Once::new();

/// Runs the interactive dashboard until the user quits or a signal arrives.
///
/// Collection, log tailing, dashboard queries and datasource health checks all
/// run in background tasks and report back over channels: the UI loop never
/// blocks on Docker or Prometheus I/O. A new collection is scheduled only
/// after the previous one finishes, so slow hosts never pile up work.
type LiveLogsMessage = (String, Result<Vec<ContainerLog>, String>);

pub fn run(mut app: App, rt: &tokio::runtime::Handle) -> Result<(), AppError> {
    if !stdout().is_terminal() {
        return Err(AppError::Other(
            "the interactive dashboard requires a terminal (TTY). Use `devop-loss system --output table` or `--output json` for non-interactive output.".into(),
        ));
    }

    SHUTDOWN.store(false, Ordering::SeqCst);
    install_panic_hook();
    spawn_signal_listener(rt);

    let _guard = TerminalGuard::enter()?;
    let backend = CrosstermBackend::new(stdout());
    let mut terminal = Terminal::new(backend)?;

    let start_results = rt.block_on(app.registry.start_all(app.collector_context()));
    for (id, result) in start_results {
        if let Err(err) = result {
            app.report_collector_error(&id, err.to_string());
        }
    }

    let mut next_collect = Instant::now();
    let mut next_dashboard = Instant::now();
    let mut next_connectivity = Instant::now();
    let mut next_logs = Instant::now();
    let mut force_collect = false;
    let mut dirty = true;

    let mut collect_rx: Option<Receiver<CollectBatch>> = None;
    let mut connectivity_rx: Option<Receiver<BTreeMap<String, bool>>> = None;
    let mut dashboard_rx: Option<Receiver<Result<Vec<PanelResult>, String>>> = None;
    let mut live_logs_rx: Option<Receiver<LiveLogsMessage>> = None;
    let mut overlay_logs_rx: Option<Receiver<Result<Vec<ContainerLog>, String>>> = None;

    loop {
        if SHUTDOWN.load(Ordering::SeqCst) {
            break;
        }
        if let Some(batch) = poll_channel(&mut collect_rx) {
            app.record_outcomes(batch.outcomes);
            app.set_health(batch.health);
            next_collect = Instant::now() + app.refresh_interval();
            dirty = true;
        }

        if let Some(map) = poll_channel(&mut connectivity_rx) {
            let changed = !app.connectivity_checked || app.connected_datasources != map;
            app.set_connectivity(map);
            next_connectivity = Instant::now() + Duration::from_secs(15);
            if changed && app.view == View::Dashboard {
                app.mark_dashboard_reload();
            }
            dirty = true;
        }

        if let Some((id, result)) = poll_channel(&mut live_logs_rx)
            && app.view == View::Docker
        {
            app.finish_docker_live_logs(&id, result);
            dirty = true;
        }

        if let Some(result) = poll_channel(&mut overlay_logs_rx) {
            app.set_container_logs(result);
            dirty = true;
        }

        if let Some(result) = poll_channel(&mut dashboard_rx) {
            match result {
                Ok(results) => app.set_dashboard_results(results),
                Err(err) => {
                    let _ = app.take_dashboard_loading();
                    app.set_status(err);
                }
            }
            next_dashboard = Instant::now() + app.dashboard_refresh_interval();
            dirty = true;
        }

        let now = Instant::now();
        if (force_collect || (!app.paused && now >= next_collect)) && collect_rx.is_none() {
            force_collect = false;
            next_collect = Instant::now() + Duration::from_secs(1);
            let registry = app.registry.clone();
            let (tx, rx) = mpsc::channel();
            rt.spawn(async move {
                let outcomes = registry.collect_all().await;
                let health = registry.health_all().await;
                let _ = tx.send(CollectBatch { outcomes, health });
            });
            collect_rx = Some(rx);
        }

        if now >= next_connectivity && connectivity_rx.is_none() {
            next_connectivity = Instant::now() + Duration::from_secs(15);
            let registry = app.datasource_registry.clone();
            let config_path = app.config_path.clone();
            let (tx, rx) = mpsc::channel();
            rt.spawn_blocking(move || {
                let result = connectivity_pass(&registry, config_path.as_deref());
                let _ = tx.send(result);
            });
            connectivity_rx = Some(rx);
        }

        if overlay_logs_rx.is_none()
            && let Some(id) = app.take_log_request()
        {
            let (tx, rx) = mpsc::channel();
            let collector = app.docker_collector.clone();
            rt.spawn(async move {
                let result = match collector {
                    Some(collector) => collector
                        .fetch_logs(&id, 120)
                        .await
                        .map_err(|err| err.to_string()),
                    None => Err("Docker collector is not configured".to_string()),
                };
                let _ = tx.send(result);
            });
            overlay_logs_rx = Some(rx);
        }

        if app.view == View::Docker && !app.paused {
            match app
                .selected_container()
                .map(|container| (container.id.clone(), container.name.clone()))
            {
                Some((id, name)) => {
                    if app.begin_docker_live_logs(&id, &name) {
                        next_logs = Instant::now();
                        dirty = true;
                    }
                    if live_logs_rx.is_none() && Instant::now() >= next_logs {
                        next_logs = Instant::now() + Duration::from_millis(1000);
                        let (tx, rx) = mpsc::channel();
                        let collector = app.docker_collector.clone();
                        let target_id = id.clone();
                        rt.spawn(async move {
                            let result = match collector {
                                Some(collector) => collector
                                    .fetch_logs(&target_id, 200)
                                    .await
                                    .map_err(|err| err.to_string()),
                                None => Err("Docker collector is not configured".to_string()),
                            };
                            let _ = tx.send((target_id, result));
                        });
                        live_logs_rx = Some(rx);
                    }
                }
                None => {
                    if app.docker_live_logs_container.is_some() {
                        app.clear_docker_live_logs();
                        dirty = true;
                    }
                }
            }
        }

        if app.view == View::Dashboard
            && !app.paused
            && dashboard_rx.is_none()
            && app.connectivity_checked
            && now >= next_dashboard
            && app.dashboard_connection_issue().is_none()
        {
            app.mark_dashboard_reload();
            next_dashboard = now + app.dashboard_refresh_interval();
        }

        if app.view == View::Dashboard
            && dashboard_rx.is_none()
            && app.connectivity_checked
            && app.take_dashboard_loading()
        {
            if app.dashboard_connection_issue().is_some() {
                dirty = true;
            } else if let Some((dashboard, range, overrides, ds_override)) = app.dashboard_request()
            {
                let registry = app.datasource_registry.clone();
                let (tx, rx) = mpsc::channel();
                rt.spawn(async move {
                    let result = tokio::task::spawn_blocking(move || {
                        crate::dashboard::execute_dashboard(
                            &registry,
                            &dashboard,
                            &range,
                            &overrides,
                            ds_override.as_deref(),
                        )
                    })
                    .await
                    .map_err(|err| format!("dashboard query task failed: {err}"));
                    let _ = tx.send(result);
                });
                dashboard_rx = Some(rx);
            }
        }

        if dirty {
            terminal.draw(|frame| render::draw(frame, &app))?;
            dirty = false;
        }

        let wait = Duration::from_millis(100);
        if event::poll(wait)? {
            match event::read()? {
                Event::Key(key)
                    if matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) =>
                {
                    match app.handle_key(key) {
                        AppAction::Quit => break,
                        AppAction::Refresh => {
                            force_collect = true;
                            if app.view == View::Dashboard {
                                app.mark_dashboard_reload();
                            }
                        }
                        AppAction::None => {}
                    }
                    dirty = true;
                }
                Event::Resize(_, _) => {
                    dirty = true;
                }
                _ => {}
            }
        }
    }

    let _ = rt.block_on(app.registry.stop_all());
    Ok(())
}

struct CollectBatch {
    outcomes: Vec<CollectionOutcome>,
    health: Vec<CollectorHealth>,
}

fn poll_channel<T>(slot: &mut Option<Receiver<T>>) -> Option<T> {
    let rx = slot.as_ref()?;
    match rx.try_recv() {
        Ok(value) => {
            *slot = None;
            Some(value)
        }
        Err(TryRecvError::Empty) => None,
        Err(TryRecvError::Disconnected) => {
            *slot = None;
            None
        }
    }
}

/// Live connectivity test of every configured datasource. Updates the
/// connection state file and returns reachability per datasource.
fn connectivity_pass(
    registry: &DatasourceRegistry,
    config_path: Option<&Path>,
) -> BTreeMap<String, bool> {
    let mut map = BTreeMap::new();
    for ds in registry.datasources() {
        let reachable = if !ds.enabled {
            false
        } else {
            match ds.api() {
                Ok(api) => match api.health_check() {
                    Ok(info) => {
                        mark_connected(
                            config_path,
                            &ds.name,
                            &ds.url,
                            info.version.as_deref(),
                            info.latency_ms as u64,
                        );
                        true
                    }
                    Err(err) => {
                        mark_disconnected(config_path, &ds.name, &ds.url, &err.to_string());
                        false
                    }
                },
                Err(err) => {
                    mark_disconnected(config_path, &ds.name, &ds.url, &err.to_string());
                    false
                }
            }
        };
        map.insert(ds.name.clone(), reachable);
    }
    map
}

struct TerminalGuard;

impl TerminalGuard {
    fn enter() -> Result<Self, AppError> {
        enable_raw_mode()?;
        if let Err(err) = execute!(stdout(), EnterAlternateScreen) {
            let _ = disable_raw_mode();
            return Err(err.into());
        }
        Ok(Self)
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(stdout(), LeaveAlternateScreen, crossterm::cursor::Show);
    }
}

fn install_panic_hook() {
    PANIC_HOOK.call_once(|| {
        let original = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let _ = disable_raw_mode();
            let _ = execute!(stdout(), LeaveAlternateScreen, crossterm::cursor::Show);
            original(info);
        }));
    });
}

fn spawn_signal_listener(rt: &tokio::runtime::Handle) {
    rt.spawn(async {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{SignalKind, signal};
            match signal(SignalKind::terminate()) {
                Ok(mut term) => {
                    tokio::select! {
                        _ = tokio::signal::ctrl_c() => {},
                        _ = term.recv() => {},
                    }
                }
                Err(_) => {
                    let _ = tokio::signal::ctrl_c().await;
                }
            }
        }
        #[cfg(not(unix))]
        {
            let _ = tokio::signal::ctrl_c().await;
        }
        SHUTDOWN.store(true, Ordering::SeqCst);
    });
}
