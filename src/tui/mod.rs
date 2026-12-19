//! Terminal user interface: rendering and event loop.

pub mod render;
pub mod theme;

use std::io::{IsTerminal, stdout};
use std::sync::Once;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crossterm::event::{self, Event, KeyEventKind};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;

use crate::app::{App, AppAction};
use crate::core::AppError;

pub use render::draw as render_frame;

static SHUTDOWN: AtomicBool = AtomicBool::new(false);
static PANIC_HOOK: Once = Once::new();

/// Runs the interactive dashboard until the user quits or a signal arrives.
///
/// The runtime handle is used for async collection while the terminal loop
/// stays synchronous so keyboard polling and draw timing stay predictable.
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
    let mut dirty = true;

    loop {
        if SHUTDOWN.load(Ordering::SeqCst) {
            break;
        }
        let now = Instant::now();
        if !app.paused && now >= next_collect {
            collect_once(&mut app, rt);
            next_collect = Instant::now() + app.refresh_interval();
            dirty = true;
        }

        if dirty {
            terminal.draw(|frame| render::draw(frame, &app))?;
            dirty = false;
        }

        let wait = if app.paused {
            Duration::from_millis(250)
        } else {
            next_collect
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(250))
        };

        if event::poll(wait)? {
            match event::read()? {
                Event::Key(key)
                    if matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) =>
                {
                    match app.handle_key(key) {
                        AppAction::Quit => break,
                        AppAction::Refresh => {
                            collect_once(&mut app, rt);
                            next_collect = Instant::now() + app.refresh_interval();
                        }
                        AppAction::None => {}
                    }
                    handle_log_request(&mut app, rt);
                    if app.view == crate::app::View::Dashboard && app.take_dashboard_loading() {
                        refresh_dashboard(&mut app, rt);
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

fn collect_once(app: &mut App, rt: &tokio::runtime::Handle) {
    let outcomes = rt.block_on(app.registry.collect_all());
    let health = rt.block_on(app.registry.health_all());
    app.record_outcomes(outcomes);
    app.set_health(health);
    if app.view == crate::app::View::Dashboard {
        refresh_dashboard(app, rt);
    }
}

/// Executes the current dashboard panels off the UI thread (blocking HTTP
/// requests run inside `spawn_blocking`).
fn refresh_dashboard(app: &mut App, rt: &tokio::runtime::Handle) {
    let Some((dashboard, range, overrides, datasource_override)) = app.dashboard_request() else {
        return;
    };
    let registry = app.datasource_registry.clone();
    let joined = rt.block_on(async move {
        tokio::task::spawn_blocking(move || {
            crate::dashboard::execute_dashboard(
                &registry,
                &dashboard,
                &range,
                &overrides,
                datasource_override.as_deref(),
            )
        })
        .await
    });
    match joined {
        Ok(results) => app.set_dashboard_results(results),
        Err(err) => app.set_status(format!("dashboard query task failed: {err}")),
    }
}

/// Fetches container logs on demand when a container detail overlay opens.
fn handle_log_request(app: &mut App, rt: &tokio::runtime::Handle) {
    if let Some(id) = app.take_log_request() {
        let result = match app.docker_collector.clone() {
            Some(collector) => rt
                .block_on(collector.fetch_logs(&id, 120))
                .map_err(|err| err.to_string()),
            None => Err("Docker collector is not configured".to_string()),
        };
        app.set_container_logs(result);
    }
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
