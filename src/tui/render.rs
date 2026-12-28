//! Rendering functions for the terminal UI.

use chrono::Utc;
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Cell, Clear, Paragraph, Row, Table, TableState, Wrap};

use crate::app::{App, Overlay, ProcessSortField, View};
use crate::collectors::docker::DockerContainer;
use crate::collectors::system::{DiskInfo, NetworkInfo, ProcessInfo};
use crate::core::{CollectorHealth, HealthState};
use crate::dashboard::{
    DashboardPanel, PanelKind, PanelResult, PanelState, ResolvedField, format_unit_value,
    panel_calc, render_panel_body, render_panel_detail, resolve_sample_field, resolve_series_field,
    series_calc_value,
};
use crate::format::{
    format_bar, format_bytes, format_duration, format_percent, format_rate, format_sparkline,
    format_sparkline_scaled, truncate,
};
use crate::integrations::prometheus::QueryResult;
use crate::tui::theme::Theme;
use ratatui::symbols::Marker;
use ratatui::widgets::{Axis, Chart, Dataset, GraphType};

const MIN_WIDTH: u16 = 60;
const MIN_HEIGHT: u16 = 16;

pub fn draw(frame: &mut Frame, app: &App) {
    let area = frame.area();
    let theme = Theme::from_config(app.config.app.theme);
    frame.render_widget(Block::default().style(base_style(&theme)), area);

    if area.width < MIN_WIDTH || area.height < MIN_HEIGHT {
        render_small_terminal(frame, area, &theme);
        return;
    }

    let chunks = Layout::vertical([
        Constraint::Length(2),
        Constraint::Min(0),
        Constraint::Length(2),
    ])
    .split(area);

    render_header(frame, chunks[0], app, &theme);
    match app.view {
        View::Overview => render_overview(frame, chunks[1], app, &theme),
        View::System => render_system(frame, chunks[1], app, &theme),
        View::Processes => render_processes(frame, chunks[1], app, &theme),
        View::Docker => render_docker(frame, chunks[1], app, &theme),
        View::Dashboard => render_dashboard(frame, chunks[1], app, &theme),
        View::Settings => render_settings(frame, chunks[1], app, &theme),
    }
    render_footer(frame, chunks[2], app, &theme);

    if let Some(overlay) = app.overlay {
        match overlay {
            Overlay::Help => render_help(frame, area, app, &theme),
            Overlay::ProcessDetail => render_process_detail(frame, area, app, &theme),
            Overlay::ContainerDetail => render_container_detail(frame, area, app, &theme),
            Overlay::DashboardPanelDetail => {
                render_dashboard_panel_detail(frame, area, app, &theme)
            }
        }
    }
}

fn base_style(theme: &Theme) -> Style {
    Style::default().fg(theme.fg).bg(theme.bg)
}

fn muted_style(theme: &Theme) -> Style {
    Style::default().fg(theme.muted)
}

fn render_small_terminal(frame: &mut Frame, area: Rect, theme: &Theme) {
    let message = format!(
        "Terminal too small ({}x{})\nNeed at least {}x{}.\nResize the window or press q to quit.",
        area.width, area.height, MIN_WIDTH, MIN_HEIGHT
    );
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.warning));
    let paragraph = Paragraph::new(message)
        .block(block)
        .style(base_style(theme))
        .alignment(Alignment::Center)
        .wrap(Wrap { trim: true });
    frame.render_widget(paragraph, area);
}

fn render_header(frame: &mut Frame, area: Rect, app: &App, theme: &Theme) {
    let now = Utc::now();
    let mut spans: Vec<Span<'static>> = vec![
        Span::styled(
            " devop-loss ",
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled("│ ", muted_style(theme)),
    ];

    match &app.snapshot {
        Some(snapshot) => {
            spans.push(Span::styled(
                snapshot.host.hostname.clone(),
                Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
            ));
            if snapshot.host.in_container {
                spans.push(Span::styled(
                    " [container]",
                    Style::default().fg(theme.warning),
                ));
            }
            let os = snapshot
                .host
                .long_os_version
                .clone()
                .or_else(|| snapshot.host.os_name.clone());
            if let Some(os) = os {
                spans.push(Span::styled(
                    format!(" · {}", truncate(&os, 32)),
                    muted_style(theme),
                ));
            }
            spans.push(Span::styled(
                format!(" · up {}", format_duration(snapshot.host.uptime_seconds)),
                muted_style(theme),
            ));
        }
        None => {
            spans.push(Span::styled(
                "loading host...",
                Style::default().fg(theme.muted),
            ));
        }
    }

    spans.push(Span::styled(" · ", muted_style(theme)));
    spans.push(Span::styled(
        app.format_time(now, "%Y-%m-%d %H:%M:%S"),
        Style::default().fg(theme.fg),
    ));
    if app.paused {
        spans.push(Span::styled(
            "  [PAUSED]",
            Style::default()
                .fg(theme.warning)
                .add_modifier(Modifier::BOLD),
        ));
    }
    if app.is_stale(now) {
        spans.push(Span::styled(
            "  [STALE]",
            Style::default()
                .fg(theme.warning)
                .add_modifier(Modifier::BOLD),
        ));
    }
    if app.last_error.is_some() {
        spans.push(Span::styled(
            "  [ERROR]",
            Style::default()
                .fg(theme.critical)
                .add_modifier(Modifier::BOLD),
        ));
    }

    let mut tabs: Vec<Span<'static>> = vec![Span::raw(" ")];
    for view in [
        View::Overview,
        View::System,
        View::Processes,
        View::Docker,
        View::Dashboard,
        View::Settings,
    ] {
        let active = app.view == view;
        let style = if active {
            Style::default()
                .fg(Color::Black)
                .bg(theme.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(theme.muted)
        };
        tabs.push(Span::styled(
            format!(" {} {} ", view.key(), view.title()),
            style,
        ));
        tabs.push(Span::raw(" "));
    }
    tabs.push(Span::styled(
        " Tab: focus panels · ?: help",
        Style::default().fg(theme.muted),
    ));

    let lines = vec![Line::from(spans), Line::from(tabs)];
    frame.render_widget(Paragraph::new(lines).style(base_style(theme)), area);
}

fn render_footer(frame: &mut Frame, area: Rect, app: &App, theme: &Theme) {
    let now = Utc::now();
    let status_line = if let Some(message) = &app.status_message {
        Line::from(Span::styled(
            format!(" {}", truncate(message, 140)),
            Style::default().fg(theme.accent),
        ))
    } else if let Some(err) = &app.last_error {
        Line::from(Span::styled(
            format!(" Error: {}", truncate(err, 140)),
            Style::default()
                .fg(theme.critical)
                .add_modifier(Modifier::BOLD),
        ))
    } else if app.last_update.is_none() {
        Line::from(Span::styled(
            " Waiting for first collection...",
            muted_style(theme),
        ))
    } else if app.is_stale(now) {
        let age = app.freshness_seconds(now).unwrap_or(0);
        Line::from(Span::styled(
            format!(" STALE: last successful update {age}s ago"),
            Style::default()
                .fg(theme.warning)
                .add_modifier(Modifier::BOLD),
        ))
    } else {
        let age = app.freshness_seconds(now).unwrap_or(0);
        let text = if app.paused {
            format!(" Paused · last update {age}s ago")
        } else {
            format!(
                " Updated {age}s ago · refresh every {} · live mode",
                app.config.app.refresh_interval
            )
        };
        Line::from(Span::styled(text, Style::default().fg(theme.ok)))
    };

    let view_hints = match app.view {
        View::Overview => "  1 Overview  2 System  4 Processes  5 Docker  6 Dashboard  0 Settings",
        View::System => "  ↑↓ Scroll focused panel",
        View::Processes => "  ↑↓ Select  c/m/s Sort  / Filter  Enter Details",
        View::Docker => "  ↑↓ Select  / Filter  Enter Details & logs",
        View::Dashboard => {
            "  ←→↑↓ Select  Enter Details  t Range  v Variable  d Datasource  [ ] Dashboard"
        }
        View::Settings => "  ↑↓ Scroll",
    };
    let hints = format!(
        " Tab Focus · p Pause/Resume · r Refresh · ? Help · q Quit{}",
        view_hints
    );

    let lines = vec![
        status_line,
        Line::from(Span::styled(hints, muted_style(theme))),
    ];
    frame.render_widget(Paragraph::new(lines).style(base_style(theme)), area);
}

fn panel_block(title: &str, focused: bool, theme: &Theme) -> Block<'static> {
    let border_color = if focused {
        theme.border_focus
    } else {
        theme.border
    };
    let title_style = Style::default()
        .fg(if focused { theme.accent } else { theme.fg })
        .add_modifier(Modifier::BOLD);
    Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(border_color))
        .title(Line::from(Span::styled(format!(" {title} "), title_style)))
}

fn render_panel(
    frame: &mut Frame,
    area: Rect,
    title: &str,
    focused: bool,
    theme: &Theme,
    lines: Vec<Line<'static>>,
    scroll: usize,
) {
    let block = panel_block(title, focused, theme);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let paragraph = Paragraph::new(lines)
        .style(base_style(theme))
        .scroll((scroll.min(u16::MAX as usize) as u16, 0));
    frame.render_widget(paragraph, inner);
}

fn sparkline_for(app: &App, metric: &str, width: usize, fixed_max: Option<f64>) -> String {
    let Some(entry) = app.history.get(metric) else {
        return String::new();
    };
    let width = width.max(1);
    let buckets = width.min(entry.buffer.len().max(1));
    let values = entry.buffer.downsample(buckets);
    let unicode = app.config.app.unicode;
    match fixed_max {
        Some(max) => format_sparkline_scaled(&values, max, unicode),
        None => format_sparkline(&values, unicode),
    }
}

fn render_overview(frame: &mut Frame, area: Rect, app: &App, theme: &Theme) {
    let rows = Layout::vertical([
        Constraint::Ratio(1, 3),
        Constraint::Ratio(1, 3),
        Constraint::Ratio(1, 3),
    ])
    .split(area);
    let row1 =
        Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)]).split(rows[0]);
    let row2 =
        Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)]).split(rows[1]);
    let row3 = Layout::horizontal([
        Constraint::Percentage(34),
        Constraint::Percentage(33),
        Constraint::Percentage(33),
    ])
    .split(rows[2]);

    let width_for = |rect: Rect| rect.width.saturating_sub(2) as usize;

    render_panel(
        frame,
        row1[0],
        "CPU",
        app.focus == 0,
        theme,
        cpu_panel_lines(app, theme, width_for(row1[0])),
        0,
    );
    render_panel(
        frame,
        row1[1],
        "Memory & swap",
        app.focus == 1,
        theme,
        memory_panel_lines(app, theme, width_for(row1[1])),
        0,
    );
    render_panel(
        frame,
        row2[0],
        "Filesystems",
        app.focus == 2,
        theme,
        disk_lines(app, theme, width_for(row2[0]), 3),
        0,
    );
    render_panel(
        frame,
        row2[1],
        "Network",
        app.focus == 3,
        theme,
        network_lines(app, theme, 3),
        0,
    );
    render_panel(
        frame,
        row3[0],
        "System & processes",
        app.focus == 4,
        theme,
        system_summary_lines(app, theme),
        0,
    );
    render_panel(
        frame,
        row3[1],
        "Docker",
        app.focus == 5,
        theme,
        docker_overview_lines(app, theme, width_for(row3[1])),
        0,
    );
    render_panel(
        frame,
        row3[2],
        "Collectors",
        app.focus == 6,
        theme,
        collector_lines(app, theme, width_for(row3[2])),
        0,
    );
}

fn docker_overview_lines(app: &App, theme: &Theme, width: usize) -> Vec<Line<'static>> {
    if !app.config.collectors.docker.enabled {
        return vec![Line::from(Span::styled(
            " Docker collector disabled in configuration",
            muted_style(theme),
        ))];
    }
    match &app.docker_snapshot {
        Some(snapshot) => {
            let summary = snapshot.summary;
            let mut lines = vec![Line::from(vec![
                Span::styled(
                    format!(" ● {} running", summary.running),
                    Style::default().fg(theme.ok).add_modifier(Modifier::BOLD),
                ),
                Span::styled(format!(" / {} total", summary.total), muted_style(theme)),
            ])];
            let mut extra = Vec::new();
            if summary.paused > 0 {
                extra.push(format!("{} paused", summary.paused));
            }
            if summary.restarting > 0 {
                extra.push(format!("{} restarting", summary.restarting));
            }
            if summary.stopped > 0 {
                extra.push(format!("{} stopped", summary.stopped));
            }
            if summary.unhealthy > 0 {
                extra.push(format!("{} unhealthy", summary.unhealthy));
            }
            if !extra.is_empty() {
                lines.push(Line::from(Span::styled(
                    format!(" {}", truncate(&extra.join(" · "), width.saturating_sub(1))),
                    muted_style(theme),
                )));
            }
            if snapshot.containers.is_empty() {
                lines.push(Line::from(Span::styled(
                    " No containers found",
                    muted_style(theme),
                )));
            } else {
                let mut top: Vec<&DockerContainer> = snapshot
                    .containers
                    .iter()
                    .filter(|container| container.state == "running")
                    .collect();
                top.sort_by(|a, b| {
                    b.cpu_percent
                        .total_cmp(&a.cpu_percent)
                        .then_with(|| a.name.cmp(&b.name))
                });
                let limit = 2usize;
                for container in top.iter().take(limit) {
                    let text = format!(
                        " {} {:.1}% {} mem",
                        truncate(&container.name, 14),
                        container.cpu_percent,
                        format_bytes(container.memory_used_bytes)
                    );
                    lines.push(Line::from(Span::styled(
                        truncate(&text, width),
                        muted_style(theme),
                    )));
                }
                if top.len() > limit {
                    lines.push(Line::from(Span::styled(
                        format!(" … {} more running", top.len() - limit),
                        muted_style(theme),
                    )));
                }
            }
            lines
        }
        None => {
            if let Some(health) = app.health.iter().find(|entry| entry.id == "docker")
                && matches!(
                    health.state,
                    HealthState::Unavailable | HealthState::Degraded
                )
            {
                let message = health
                    .last_error
                    .as_deref()
                    .or(health.message.as_deref())
                    .unwrap_or("Docker daemon unavailable");
                return vec![
                    Line::from(vec![
                        Span::styled(" Docker ", Style::default().fg(theme.fg)),
                        Span::styled(health.state.label(), state_style(health.state, theme)),
                    ]),
                    Line::from(Span::styled(
                        format!(" {}", truncate(message, width.saturating_sub(1))),
                        Style::default().fg(theme.warning),
                    )),
                    Line::from(Span::styled(
                        " Mount /var/run/docker.sock or set collectors.docker.socket",
                        muted_style(theme),
                    )),
                ];
            }
            vec![Line::from(Span::styled(
                " Waiting for Docker data...",
                muted_style(theme),
            ))]
        }
    }
}

fn waiting_lines(theme: &Theme, app: &App) -> Vec<Line<'static>> {
    let message = if let Some(err) = &app.last_error {
        Span::styled(
            format!("Collection error: {}", truncate(err, 80)),
            Style::default().fg(theme.critical),
        )
    } else {
        Span::styled("Waiting for first collection...", muted_style(theme))
    };
    vec![Line::from(message)]
}

fn cpu_panel_lines(app: &App, theme: &Theme, width: usize) -> Vec<Line<'static>> {
    let Some(snapshot) = &app.snapshot else {
        return waiting_lines(theme, app);
    };
    let cpu = &snapshot.cpu;
    let bar_width = width.saturating_sub(30).clamp(8, 30);
    let usage = cpu.usage_percent;
    let mut lines = vec![Line::from(vec![
        Span::styled(
            format!(" {:<5}", "CPU"),
            Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format_bar(usage, bar_width, app.config.app.unicode),
            Style::default().fg(theme.severity(usage)),
        ),
        Span::styled(
            format!(" {:>5}", format_percent(usage)),
            Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
        ),
        Span::styled(format!("  {} cores", cpu.core_count), muted_style(theme)),
    ])];

    let trend = sparkline_for(
        app,
        "system.cpu.usage",
        width.saturating_sub(8),
        Some(100.0),
    );
    if trend.is_empty() {
        lines.push(Line::from(Span::styled(
            " Trend  no history yet",
            muted_style(theme),
        )));
    } else {
        lines.push(Line::from(vec![
            Span::styled(" Trend  ", muted_style(theme)),
            Span::styled(trend, Style::default().fg(theme.accent)),
        ]));
    }

    let core_text = if cpu.per_core_percent.is_empty() {
        "per-core: unavailable".to_string()
    } else {
        let shown = 12usize;
        let parts: Vec<String> = cpu
            .per_core_percent
            .iter()
            .take(shown)
            .enumerate()
            .map(|(index, value)| format!("c{index} {:.0}%", value))
            .collect();
        let mut text = parts.join(" ");
        if cpu.per_core_percent.len() > shown {
            text.push_str(" …");
        }
        text
    };
    lines.push(Line::from(Span::styled(
        format!(" {}", truncate(&core_text, width.saturating_sub(1))),
        muted_style(theme),
    )));
    lines
}

fn memory_panel_lines(app: &App, theme: &Theme, width: usize) -> Vec<Line<'static>> {
    let Some(snapshot) = &app.snapshot else {
        return waiting_lines(theme, app);
    };
    let memory = &snapshot.memory;
    let bar_width = width.saturating_sub(34).clamp(8, 20);
    let ram_bar = format_bar(memory.usage_percent, bar_width, app.config.app.unicode);
    let swap_bar = format_bar(memory.swap_usage_percent, bar_width, app.config.app.unicode);
    let lines = vec![
        Line::from(vec![
            Span::styled(
                format!(" {:<5}", "RAM"),
                Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                ram_bar,
                Style::default().fg(theme.severity(memory.usage_percent)),
            ),
            Span::styled(
                format!(" {:>5}", format_percent(memory.usage_percent)),
                Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!(
                    "  {} / {}",
                    format_bytes(memory.used_bytes),
                    format_bytes(memory.total_bytes)
                ),
                muted_style(theme),
            ),
        ]),
        Line::from(vec![
            Span::styled(
                format!(" {:<5}", "SWAP"),
                Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                swap_bar,
                Style::default().fg(theme.severity(memory.swap_usage_percent)),
            ),
            Span::styled(
                format!(" {:>5}", format_percent(memory.swap_usage_percent)),
                Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!(
                    "  {} / {}",
                    format_bytes(memory.swap_used_bytes),
                    format_bytes(memory.swap_total_bytes)
                ),
                muted_style(theme),
            ),
        ]),
        Line::from(Span::styled(
            format!(" Available: {}", format_bytes(memory.available_bytes)),
            muted_style(theme),
        )),
    ];
    lines
}

fn disk_lines(app: &App, theme: &Theme, width: usize, limit: usize) -> Vec<Line<'static>> {
    let Some(snapshot) = &app.snapshot else {
        return waiting_lines(theme, app);
    };
    if snapshot.disks.is_empty() {
        return vec![Line::from(Span::styled(
            " No filesystems reported by the OS",
            muted_style(theme),
        ))];
    }
    let mut lines = Vec::new();
    for disk in snapshot.disks.iter().take(limit) {
        lines.extend(disk_to_lines(disk, app, theme, width));
    }
    if snapshot.disks.len() > limit {
        lines.push(Line::from(Span::styled(
            format!(" … {} more filesystem(s)", snapshot.disks.len() - limit),
            muted_style(theme),
        )));
    }
    lines
}

fn disk_to_lines(disk: &DiskInfo, app: &App, theme: &Theme, width: usize) -> Vec<Line<'static>> {
    let bar_width = width.saturating_sub(35).clamp(4, 12);
    let mount = truncate(&disk.mount_point, 10);
    let mut lines = vec![Line::from(vec![
        Span::styled(
            format!(" {mount:<10} "),
            Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format_bar(disk.usage_percent, bar_width, app.config.app.unicode),
            Style::default().fg(theme.severity(disk.usage_percent)),
        ),
        Span::styled(
            format!(" {:>5}", format_percent(disk.usage_percent)),
            Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!(
                " {}/{}",
                format_bytes(disk.used_bytes),
                format_bytes(disk.total_bytes)
            ),
            muted_style(theme),
        ),
    ])];
    let details = format!(
        "   {} · {} · R {} · W {}",
        truncate(&disk.name, 18),
        truncate(&disk.file_system, 8),
        format_rate(disk.read_bytes_per_second),
        format_rate(disk.write_bytes_per_second),
    );
    lines.push(Line::from(Span::styled(
        truncate(&details, width),
        muted_style(theme),
    )));
    lines
}

fn network_lines(app: &App, theme: &Theme, limit: usize) -> Vec<Line<'static>> {
    let Some(snapshot) = &app.snapshot else {
        return waiting_lines(theme, app);
    };
    if snapshot.networks.is_empty() {
        return vec![Line::from(Span::styled(
            " No network interfaces reported by the OS",
            muted_style(theme),
        ))];
    }
    let mut lines = Vec::new();
    for network in snapshot.networks.iter().take(limit) {
        lines.extend(network_to_lines(network, theme));
    }
    if snapshot.networks.len() > limit {
        lines.push(Line::from(Span::styled(
            format!(" … {} more interface(s)", snapshot.networks.len() - limit),
            muted_style(theme),
        )));
    }
    lines
}

fn network_to_lines(network: &NetworkInfo, theme: &Theme) -> Vec<Line<'static>> {
    vec![
        Line::from(vec![
            Span::styled(
                format!(" {:<10} ", truncate(&network.interface, 10)),
                Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
            ),
            Span::styled("↓ ", muted_style(theme)),
            Span::styled(
                format_rate(network.received_bytes_per_second),
                Style::default().fg(theme.accent),
            ),
            Span::styled("  ↑ ", muted_style(theme)),
            Span::styled(
                format_rate(network.transmitted_bytes_per_second),
                Style::default().fg(theme.accent),
            ),
        ]),
        Line::from(Span::styled(
            format!(
                "   total ↓ {} · ↑ {} · errors {}",
                format_bytes(network.total_received_bytes),
                format_bytes(network.total_transmitted_bytes),
                network.total_errors_on_received,
            ),
            muted_style(theme),
        )),
    ]
}

fn system_summary_lines(app: &App, theme: &Theme) -> Vec<Line<'static>> {
    let Some(snapshot) = &app.snapshot else {
        return waiting_lines(theme, app);
    };
    let host = &snapshot.host;
    let os = host
        .long_os_version
        .clone()
        .or_else(|| host.os_name.clone())
        .unwrap_or_else(|| "unknown OS".to_string());
    let kernel = host
        .kernel_version
        .clone()
        .unwrap_or_else(|| "unknown".to_string());
    let arch = host
        .cpu_arch
        .clone()
        .unwrap_or_else(|| "unknown".to_string());
    let load = match snapshot.load_average {
        Some(load) => format!("{:.2} {:.2} {:.2}", load.one, load.five, load.fifteen),
        None => "unavailable on this platform".to_string(),
    };
    let mut lines = vec![
        Line::from(vec![
            Span::styled(
                format!(" {}  ", host.hostname),
                Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
            ),
            Span::styled(truncate(&os, 40), muted_style(theme)),
            if host.in_container {
                Span::styled("  [container]", Style::default().fg(theme.warning))
            } else {
                Span::raw("")
            },
        ]),
        Line::from(Span::styled(
            format!(" Kernel {kernel} · {arch}"),
            muted_style(theme),
        )),
        Line::from(vec![
            Span::styled(" Uptime ", muted_style(theme)),
            Span::styled(
                format_duration(host.uptime_seconds),
                Style::default().fg(theme.fg),
            ),
            Span::styled(" · Load ", muted_style(theme)),
            Span::styled(load, Style::default().fg(theme.fg)),
        ]),
        Line::from(vec![
            Span::styled(" Processes ", muted_style(theme)),
            Span::styled(
                format!(
                    "{} total · {} running",
                    snapshot.process_summary.total, snapshot.process_summary.running
                ),
                Style::default().fg(theme.fg),
            ),
        ]),
    ];
    if host.in_container {
        lines.push(Line::from(Span::styled(
            " Container scope: mount host paths/namespaces or use Prometheus",
            Style::default().fg(theme.warning),
        )));
    }
    lines
}

fn state_style(state: HealthState, theme: &Theme) -> Style {
    let color = match state {
        HealthState::Healthy => theme.ok,
        HealthState::Degraded => theme.warning,
        HealthState::Unavailable => theme.critical,
        HealthState::Starting | HealthState::Stopped => theme.muted,
    };
    Style::default().fg(color).add_modifier(Modifier::BOLD)
}

fn collector_health_lines(
    health: &CollectorHealth,
    theme: &Theme,
    now: chrono::DateTime<Utc>,
) -> Vec<Line<'static>> {
    let last = health
        .last_success
        .map(|ts| {
            format!(
                "{}s ago",
                now.signed_duration_since(ts).num_seconds().max(0)
            )
        })
        .unwrap_or_else(|| "-".to_string());
    let mut lines = vec![Line::from(vec![
        Span::styled(" ● ", state_style(health.state, theme)),
        Span::styled(
            format!("{:<10}", health.id),
            Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("{:<11}", health.state.label()),
            state_style(health.state, theme),
        ),
        Span::styled(
            format!("samples {} · last {}", health.samples_collected, last),
            muted_style(theme),
        ),
    ])];
    if let Some(error) = &health.last_error {
        lines.push(Line::from(Span::styled(
            format!("   error: {}", truncate(error, 70)),
            Style::default().fg(theme.critical),
        )));
    } else if let Some(message) = &health.message {
        lines.push(Line::from(Span::styled(
            format!("   {}", truncate(message, 70)),
            Style::default().fg(theme.warning),
        )));
    }
    lines
}

fn collector_lines(app: &App, theme: &Theme, _width: usize) -> Vec<Line<'static>> {
    if app.health.is_empty() {
        return vec![
            Line::from(Span::styled(
                " No collectors enabled.",
                Style::default().fg(theme.warning),
            )),
            Line::from(Span::styled(
                " Enable collectors.system in configuration.",
                muted_style(theme),
            )),
        ];
    }
    let now = Utc::now();
    let mut lines = Vec::new();
    for health in &app.health {
        lines.extend(collector_health_lines(health, theme, now));
    }
    lines
}

fn render_system(frame: &mut Frame, area: Rect, app: &App, theme: &Theme) {
    let columns =
        Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)]).split(area);
    let left = Layout::vertical([Constraint::Percentage(45), Constraint::Percentage(55)])
        .split(columns[0]);
    let right = Layout::vertical([Constraint::Percentage(55), Constraint::Percentage(45)])
        .split(columns[1]);

    let scroll_for = |index: usize| if app.focus == index { app.scroll } else { 0 };
    let width_of = |rect: Rect| rect.width.saturating_sub(2) as usize;

    render_panel(
        frame,
        left[0],
        "CPU · per-core",
        app.focus == 0,
        theme,
        system_cpu_lines(app, theme, width_of(left[0])),
        scroll_for(0),
    );
    render_panel(
        frame,
        left[1],
        "Memory & host",
        app.focus == 1,
        theme,
        system_memory_lines(app, theme, width_of(left[1])),
        scroll_for(1),
    );
    render_panel(
        frame,
        right[0],
        "Filesystems & disk I/O",
        app.focus == 2,
        theme,
        system_filesystem_lines(app, theme, width_of(right[0])),
        scroll_for(2),
    );
    render_panel(
        frame,
        right[1],
        "Network interfaces",
        app.focus == 3,
        theme,
        system_network_lines(app, theme),
        scroll_for(3),
    );
}

fn system_cpu_lines(app: &App, theme: &Theme, width: usize) -> Vec<Line<'static>> {
    let Some(snapshot) = &app.snapshot else {
        return waiting_lines(theme, app);
    };
    let cpu = &snapshot.cpu;
    let bar_width = width.saturating_sub(20).clamp(8, 24);
    let mut lines = vec![
        Line::from(vec![
            Span::styled(
                " Global ",
                Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format_bar(cpu.usage_percent, bar_width, app.config.app.unicode),
                Style::default().fg(theme.severity(cpu.usage_percent)),
            ),
            Span::styled(
                format!(" {:>6}", format_percent(cpu.usage_percent)),
                Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
            ),
        ]),
        Line::from(""),
    ];
    if cpu.per_core_percent.is_empty() {
        lines.push(Line::from(Span::styled(
            " No per-core data available",
            muted_style(theme),
        )));
    } else {
        for (index, usage) in cpu.per_core_percent.iter().enumerate() {
            lines.push(Line::from(vec![
                Span::styled(format!(" c{index:<3} "), muted_style(theme)),
                Span::styled(
                    format_bar(*usage, bar_width, app.config.app.unicode),
                    Style::default().fg(theme.severity(*usage)),
                ),
                Span::styled(
                    format!(" {:>6}", format_percent(*usage)),
                    Style::default().fg(theme.fg),
                ),
            ]));
        }
    }
    lines
}

fn system_memory_lines(app: &App, theme: &Theme, width: usize) -> Vec<Line<'static>> {
    let Some(snapshot) = &app.snapshot else {
        return waiting_lines(theme, app);
    };
    let memory = &snapshot.memory;
    let bar_width = width.saturating_sub(24).clamp(8, 22);
    let host = &snapshot.host;
    let load = match snapshot.load_average {
        Some(load) => format!("{:.2} / {:.2} / {:.2}", load.one, load.five, load.fifteen),
        None => "unavailable on this platform".to_string(),
    };
    vec![
        Line::from(vec![
            Span::styled(
                " RAM  ",
                Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format_bar(memory.usage_percent, bar_width, app.config.app.unicode),
                Style::default().fg(theme.severity(memory.usage_percent)),
            ),
            Span::styled(
                format!(" {:>6}", format_percent(memory.usage_percent)),
                Style::default().fg(theme.fg),
            ),
        ]),
        Line::from(Span::styled(
            format!(
                "   {} used / {} total · {} available",
                format_bytes(memory.used_bytes),
                format_bytes(memory.total_bytes),
                format_bytes(memory.available_bytes)
            ),
            muted_style(theme),
        )),
        Line::from(vec![
            Span::styled(
                " SWAP ",
                Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format_bar(memory.swap_usage_percent, bar_width, app.config.app.unicode),
                Style::default().fg(theme.severity(memory.swap_usage_percent)),
            ),
            Span::styled(
                format!(" {:>6}", format_percent(memory.swap_usage_percent)),
                Style::default().fg(theme.fg),
            ),
        ]),
        Line::from(Span::styled(
            format!(
                "   {} used / {} total",
                format_bytes(memory.swap_used_bytes),
                format_bytes(memory.swap_total_bytes)
            ),
            muted_style(theme),
        )),
        Line::from(""),
        Line::from(Span::styled(
            if host.in_container {
                format!(" Host: {} [container]", host.hostname)
            } else {
                format!(" Host: {}", host.hostname)
            },
            Style::default().fg(theme.fg),
        )),
        Line::from(Span::styled(
            if host.in_container {
                " Scope: container (mount host paths/namespaces or use Prometheus)"
            } else {
                ""
            },
            if host.in_container {
                Style::default().fg(theme.warning)
            } else {
                muted_style(theme)
            },
        )),
        Line::from(Span::styled(
            format!(
                " OS: {}",
                host.long_os_version
                    .clone()
                    .or_else(|| host.os_name.clone())
                    .unwrap_or_else(|| "unknown".into())
            ),
            muted_style(theme),
        )),
        Line::from(Span::styled(
            format!(
                " Kernel: {} · Arch: {}",
                host.kernel_version
                    .clone()
                    .unwrap_or_else(|| "unknown".into()),
                host.cpu_arch.clone().unwrap_or_else(|| "unknown".into())
            ),
            muted_style(theme),
        )),
        Line::from(Span::styled(
            format!(" Uptime: {}", format_duration(host.uptime_seconds)),
            muted_style(theme),
        )),
        Line::from(Span::styled(format!(" Load: {load}"), muted_style(theme))),
    ]
}

fn system_filesystem_lines(app: &App, theme: &Theme, width: usize) -> Vec<Line<'static>> {
    let Some(snapshot) = &app.snapshot else {
        return waiting_lines(theme, app);
    };
    if snapshot.disks.is_empty() {
        return vec![Line::from(Span::styled(
            " No filesystems reported by the OS",
            muted_style(theme),
        ))];
    }
    let mut lines = Vec::new();
    for (index, disk) in snapshot.disks.iter().enumerate() {
        if index > 0 {
            lines.push(Line::from(""));
        }
        lines.extend(disk_to_lines(disk, app, theme, width));
        let totals = format!(
            "   total read {} · total written {} · {} free",
            format_bytes(disk.total_read_bytes),
            format_bytes(disk.total_written_bytes),
            format_bytes(disk.available_bytes)
        );
        lines.push(Line::from(Span::styled(
            truncate(&totals, width),
            muted_style(theme),
        )));
    }
    lines
}

fn system_network_lines(app: &App, theme: &Theme) -> Vec<Line<'static>> {
    let Some(snapshot) = &app.snapshot else {
        return waiting_lines(theme, app);
    };
    if snapshot.networks.is_empty() {
        return vec![Line::from(Span::styled(
            " No network interfaces reported by the OS",
            muted_style(theme),
        ))];
    }
    let mut lines = Vec::new();
    for (index, network) in snapshot.networks.iter().enumerate() {
        if index > 0 {
            lines.push(Line::from(""));
        }
        lines.extend(network_to_lines(network, theme));
        lines.push(Line::from(Span::styled(
            format!(
                "   packets rx {} · tx {}",
                network.total_packets_received, network.total_packets_transmitted
            ),
            muted_style(theme),
        )));
    }
    lines
}

fn render_processes(frame: &mut Frame, area: Rect, app: &App, theme: &Theme) {
    let chunks = Layout::vertical([Constraint::Length(1), Constraint::Min(0)]).split(area);
    let filtered = app.filtered_processes();
    let info = if app.filter_input {
        format!(
            " Filter: {}_  (Enter apply · Esc cancel)",
            app.process_filter
        )
    } else {
        let filter_text = if app.process_filter.is_empty() {
            "none".to_string()
        } else {
            format!("\"{}\"", app.process_filter)
        };
        format!(
            " Sort: {}  ·  Filter: {}  ·  {} of {} processes",
            app.process_sort.label(),
            filter_text,
            filtered.len(),
            app.processes.len()
        )
    };
    let info_style = if app.filter_input {
        Style::default()
            .fg(theme.warning)
            .add_modifier(Modifier::BOLD)
    } else {
        muted_style(theme)
    };
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(info, info_style))).style(base_style(theme)),
        chunks[0],
    );

    if app.processes.is_empty() {
        let message = if let Some(err) = &app.last_error {
            format!("Collection error: {err}")
        } else if app.last_update.is_none() {
            "Waiting for first collection...".to_string()
        } else {
            "No processes were reported by the system collector.".to_string()
        };
        let block = panel_block("Processes", app.focus == 0, theme);
        frame.render_widget(
            Paragraph::new(message)
                .block(block)
                .style(base_style(theme))
                .wrap(Wrap { trim: true }),
            chunks[1],
        );
        return;
    }

    let header = Row::new(vec![
        header_cell("PID", app.process_sort == ProcessSortField::Pid, theme),
        header_cell("NAME", false, theme),
        header_cell("USER", false, theme),
        header_cell("CPU %", app.process_sort == ProcessSortField::Cpu, theme),
        header_cell("MEM", app.process_sort == ProcessSortField::Memory, theme),
        header_cell("MEM %", false, theme),
        header_cell("THR", false, theme),
        header_cell("STATE", false, theme),
        header_cell("TIME", false, theme),
    ])
    .style(
        Style::default()
            .fg(theme.accent)
            .add_modifier(Modifier::BOLD),
    );

    let rows: Vec<Row> = filtered
        .iter()
        .map(|process| process_row(process, theme))
        .collect();

    let widths = [
        Constraint::Length(7),
        Constraint::Min(12),
        Constraint::Length(10),
        Constraint::Length(7),
        Constraint::Length(10),
        Constraint::Length(7),
        Constraint::Length(5),
        Constraint::Length(9),
        Constraint::Length(9),
    ];

    let title = if app.filtered_processes().is_empty() {
        "Processes · no match".to_string()
    } else {
        "Processes".to_string()
    };
    let block = panel_block(&title, app.focus == 0, theme);
    let table = Table::new(rows, widths)
        .header(header)
        .block(block)
        .column_spacing(1)
        .row_highlight_style(Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD))
        .highlight_symbol("› ");

    let mut state = TableState::default();
    if !filtered.is_empty() {
        state = state.with_selected(Some(app.selected_process.min(filtered.len() - 1)));
    }
    frame.render_stateful_widget(table, chunks[1], &mut state);
}

fn header_cell(label: &str, active: bool, theme: &Theme) -> Cell<'static> {
    let text = if active {
        format!("{label}*")
    } else {
        label.to_string()
    };
    let style = Style::default()
        .fg(theme.accent)
        .add_modifier(Modifier::BOLD);
    Cell::from(text).style(style)
}

fn process_row(process: &ProcessInfo, theme: &Theme) -> Row<'static> {
    let cpu_style = if process.cpu_usage_percent >= 50.0 {
        Style::default()
            .fg(theme.warning)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(theme.fg)
    };
    Row::new(vec![
        Cell::from(process.pid.to_string()),
        Cell::from(process.name.clone()),
        Cell::from(process.user.clone().unwrap_or_else(|| "-".into())),
        Cell::from(format!("{:.1}", process.cpu_usage_percent)).style(cpu_style),
        Cell::from(format_bytes(process.memory_bytes)),
        Cell::from(format!("{:.1}", process.memory_percent)),
        Cell::from(
            process
                .threads
                .map(|threads| threads.to_string())
                .unwrap_or_else(|| "-".into()),
        ),
        Cell::from(process.status.clone()),
        Cell::from(format_duration(process.run_time_seconds)),
    ])
}

fn container_state_style(state: &str, theme: &Theme) -> Style {
    match state {
        "running" => Style::default().fg(theme.ok),
        "paused" | "restarting" | "created" => Style::default().fg(theme.warning),
        "dead" | "removing" => Style::default().fg(theme.critical),
        _ => muted_style(theme),
    }
}

fn container_health_style(health: Option<&str>, theme: &Theme) -> Style {
    match health {
        Some("healthy") => Style::default().fg(theme.ok),
        Some("unhealthy") => Style::default().fg(theme.critical),
        Some("starting") => Style::default().fg(theme.warning),
        _ => muted_style(theme),
    }
}

fn render_docker(frame: &mut Frame, area: Rect, app: &App, theme: &Theme) {
    let health = app.health.iter().find(|entry| entry.id == "docker");
    let stale = health
        .map(|entry| {
            !matches!(
                entry.state,
                HealthState::Healthy | HealthState::Starting | HealthState::Stopped
            )
        })
        .unwrap_or(false);
    let filtered = app.filtered_containers();
    let mut constraints = vec![Constraint::Length(1)];
    if stale {
        constraints.push(Constraint::Length(1));
    }
    constraints.push(Constraint::Min(0));
    let chunks = Layout::vertical(constraints).split(area);

    let info = if app.container_filter_input {
        format!(
            " Filter containers: {}_  (Enter apply · Esc cancel)",
            app.container_filter
        )
    } else {
        let filter_text = if app.container_filter.is_empty() {
            "none".to_string()
        } else {
            format!("\"{}\"", app.container_filter)
        };
        match &app.docker_snapshot {
            Some(snapshot) => {
                let summary = snapshot.summary;
                let daemon = snapshot
                    .daemon_version
                    .as_deref()
                    .map(|version| format!(" · Docker {version}"))
                    .unwrap_or_default();
                format!(
                    " {}{}  ·  {} running · {} total · {} stopped{}  ·  Filter: {}  ·  {} of {} containers",
                    snapshot.endpoint,
                    daemon,
                    summary.running,
                    summary.total,
                    summary.stopped,
                    if summary.unhealthy > 0 {
                        format!(" · {} unhealthy", summary.unhealthy)
                    } else {
                        String::new()
                    },
                    filter_text,
                    filtered.len(),
                    snapshot.containers.len()
                )
            }
            None => format!(
                " {}  ·  Filter: {}  ·  waiting for Docker data...",
                app.config.collectors.docker.socket, filter_text
            ),
        }
    };
    let info_style = if app.container_filter_input {
        Style::default()
            .fg(theme.warning)
            .add_modifier(Modifier::BOLD)
    } else {
        muted_style(theme)
    };
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(info, info_style))).style(base_style(theme)),
        chunks[0],
    );

    let mut body_index = 1usize;
    if stale {
        let message = health
            .and_then(|entry| entry.last_error.as_deref().or(entry.message.as_deref()))
            .unwrap_or("Docker collector error");
        let state = health.map(|entry| entry.state.label()).unwrap_or("ERROR");
        let style = if health.map(|entry| entry.state) == Some(HealthState::Unavailable) {
            Style::default()
                .fg(theme.critical)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
                .fg(theme.warning)
                .add_modifier(Modifier::BOLD)
        };
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                format!(" {state}: {}", truncate(message, 150)),
                style,
            )))
            .style(base_style(theme)),
            chunks[1],
        );
        body_index = 2;
    }
    let body = chunks[body_index];

    if !app.config.collectors.docker.enabled {
        let block = panel_block("Docker", app.focus == 0, theme);
        frame.render_widget(
            Paragraph::new(
                "Docker collector is disabled in configuration (collectors.docker.enabled=false).",
            )
            .block(block)
            .style(base_style(theme))
            .wrap(Wrap { trim: true }),
            body,
        );
        return;
    }

    let Some(snapshot) = &app.docker_snapshot else {
        let message = match health {
            Some(entry) if !matches!(entry.state, HealthState::Healthy | HealthState::Starting) => {
                let detail = entry
                    .last_error
                    .as_deref()
                    .or(entry.message.as_deref())
                    .unwrap_or("Docker daemon unavailable");
                format!(
                    "Docker monitoring is unavailable.\n\n{detail}\n\nHint: mount the host Docker socket (for example docker run -v /var/run/docker.sock:/var/run/docker.sock:ro) or set collectors.docker.socket."
                )
            }
            _ => "Waiting for Docker data...".to_string(),
        };
        let block = panel_block("Docker", app.focus == 0, theme);
        frame.render_widget(
            Paragraph::new(message)
                .block(block)
                .style(base_style(theme))
                .wrap(Wrap { trim: true }),
            body,
        );
        return;
    };

    if filtered.is_empty() {
        let message = if snapshot.containers.is_empty() {
            "No containers found on this Docker daemon."
        } else {
            "No containers match the filter."
        };
        let block = panel_block("Docker · no match", app.focus == 0, theme);
        frame.render_widget(
            Paragraph::new(message)
                .block(block)
                .style(base_style(theme))
                .wrap(Wrap { trim: true }),
            body,
        );
        return;
    }

    let header = Row::new(vec![
        header_cell("NAME", false, theme),
        header_cell("STATE", false, theme),
        header_cell("HEALTH", false, theme),
        header_cell("CPU %", false, theme),
        header_cell("MEM", false, theme),
        header_cell("MEM %", false, theme),
        header_cell("PORTS", false, theme),
        header_cell("RESTARTS", false, theme),
    ]);
    let rows: Vec<Row> = filtered
        .iter()
        .map(|container| docker_container_row(container, theme))
        .collect();
    let widths = [
        Constraint::Min(12),
        Constraint::Length(9),
        Constraint::Length(9),
        Constraint::Length(6),
        Constraint::Length(10),
        Constraint::Length(6),
        Constraint::Min(12),
        Constraint::Length(4),
    ];
    let panes =
        Layout::horizontal([Constraint::Percentage(64), Constraint::Percentage(36)]).split(body);
    let title = format!("Docker · {} containers", snapshot.containers.len());
    let block = panel_block(&title, app.focus == 0, theme);
    let table = Table::new(rows, widths)
        .header(header)
        .block(block)
        .column_spacing(1)
        .row_highlight_style(Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD))
        .highlight_symbol("› ");
    let mut state = TableState::default();
    let selected = app.selected_container.min(filtered.len().saturating_sub(1));
    state = state.with_selected(Some(selected));
    frame.render_stateful_widget(table, panes[0], &mut state);

    let selected_container = filtered.get(selected).copied();
    render_docker_live_logs(
        frame,
        panes[1],
        app,
        theme,
        selected_container.map(|container| container.name.as_str()),
    );
}

fn render_docker_live_logs(
    frame: &mut Frame,
    area: Rect,
    app: &App,
    theme: &Theme,
    container_name: Option<&str>,
) {
    let scroll_hint = if app.log_scroll > 0 {
        format!(" · ↑{}", app.log_scroll)
    } else {
        String::new()
    };
    let title = match container_name {
        Some(name) => format!("Logs · {name} · live{scroll_hint}"),
        None => "Logs".to_string(),
    };
    let block = panel_block(
        &truncate(&title, area.width.saturating_sub(4) as usize),
        app.focus == 1,
        theme,
    );
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    let mut lines: Vec<Line<'static>> = Vec::new();
    if container_name.is_none() {
        lines.push(Line::from(Span::styled(
            " Select a container to see its logs.",
            muted_style(theme),
        )));
    } else if let Some(error) = &app.docker_live_logs_error {
        lines.push(Line::from(Span::styled(
            format!(
                " {}",
                truncate(error, inner.width.saturating_sub(2) as usize)
            ),
            Style::default().fg(theme.critical),
        )));
    } else if app.docker_live_logs.is_empty() {
        let message = if app.docker_live_logs_loading {
            " Loading logs..."
        } else {
            " No log lines yet (container may be silent or stopped)."
        };
        lines.push(Line::from(Span::styled(message, muted_style(theme))));
    } else {
        let visible = inner.height as usize;
        let total = app.docker_live_logs.len();
        let max_scroll = total.saturating_sub(visible);
        let scroll_up = app.log_scroll.min(max_scroll);
        let end = total - scroll_up;
        let start = end.saturating_sub(visible);
        let width = inner.width.saturating_sub(1) as usize;
        for log in &app.docker_live_logs[start..end] {
            let is_error = log.stream.eq_ignore_ascii_case("stderr");
            let prefix = if is_error { "! " } else { "  " };
            let style = if is_error {
                Style::default().fg(theme.warning)
            } else {
                base_style(theme)
            };
            lines.push(Line::from(Span::styled(
                format!(
                    "{prefix}{}",
                    truncate(&log.message, width.saturating_sub(2))
                ),
                style,
            )));
        }
    }
    frame.render_widget(Paragraph::new(lines).style(base_style(theme)), inner);
}

fn docker_container_row(container: &DockerContainer, theme: &Theme) -> Row<'static> {
    let ports = if container.ports.is_empty() {
        "-".to_string()
    } else {
        let shown = container
            .ports
            .iter()
            .take(2)
            .map(|port| {
                let label = port.label();
                match label.split_once("->") {
                    Some((left, right)) => {
                        let public = left.rsplit_once(':').map(|(_, port)| port).unwrap_or(left);
                        format!("{public}->{right}")
                    }
                    None => label,
                }
            })
            .collect::<Vec<_>>()
            .join(",");
        if container.ports.len() > 2 {
            format!("{shown},+{}", container.ports.len() - 2)
        } else {
            shown
        }
    };
    Row::new(vec![
        Cell::from(container.name.clone()),
        Cell::from(container.state.clone()).style(container_state_style(&container.state, theme)),
        Cell::from(container.health.clone().unwrap_or_else(|| "-".into()))
            .style(container_health_style(container.health.as_deref(), theme)),
        Cell::from(format!("{:.1}", container.cpu_percent)),
        Cell::from(format_bytes(container.memory_used_bytes)),
        Cell::from(format!("{:.1}", container.memory_percent)),
        Cell::from(ports),
        Cell::from(container.restart_count.to_string()),
    ])
}

fn render_container_detail(frame: &mut Frame, area: Rect, app: &App, theme: &Theme) {
    let rect = centered_rect(78, 86, area);
    frame.render_widget(Clear, rect);
    let mut lines: Vec<Line<'static>> = Vec::new();
    match app.selected_container() {
        Some(container) => {
            lines.push(detail_line("Name", container.name.clone(), theme));
            lines.push(detail_line("ID", container.short_id.clone(), theme));
            lines.push(detail_line("Image", container.image.clone(), theme));
            lines.push(detail_line("State", container.state.clone(), theme));
            lines.push(detail_line(
                "Health",
                container.health.clone().unwrap_or_else(|| "none".into()),
                theme,
            ));
            lines.push(detail_line("Status", container.status.clone(), theme));
            lines.push(detail_line(
                "Restarts",
                container.restart_count.to_string(),
                theme,
            ));
            lines.push(detail_line(
                "Started",
                container
                    .started_at
                    .clone()
                    .unwrap_or_else(|| "unknown".into()),
                theme,
            ));
            lines.push(detail_line(
                "CPU",
                format!("{:.2}%", container.cpu_percent),
                theme,
            ));
            lines.push(detail_line(
                "Memory",
                format!(
                    "{} / {} ({:.1}%)",
                    format_bytes(container.memory_used_bytes),
                    format_bytes(container.memory_limit_bytes),
                    container.memory_percent
                ),
                theme,
            ));
            lines.push(detail_line(
                "Network I/O",
                format!(
                    "rx {} · tx {}",
                    format_bytes(container.network_rx_bytes),
                    format_bytes(container.network_tx_bytes)
                ),
                theme,
            ));
            lines.push(detail_line(
                "Block I/O",
                format!(
                    "read {} · write {}",
                    format_bytes(container.block_read_bytes),
                    format_bytes(container.block_write_bytes)
                ),
                theme,
            ));
            if let Some(pids) = container.pids {
                lines.push(detail_line("PIDs", pids.to_string(), theme));
            }
            let ports = if container.ports.is_empty() {
                "none".to_string()
            } else {
                container
                    .ports
                    .iter()
                    .map(|port| port.label())
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            lines.push(detail_line("Ports", ports, theme));
            let mounts = if container.mounts.is_empty() {
                "none".to_string()
            } else {
                container
                    .mounts
                    .iter()
                    .map(|mount| {
                        format!(
                            "{} -> {} ({}, {})",
                            mount.source,
                            mount.destination,
                            mount.mount_type,
                            if mount.read_write { "rw" } else { "ro" }
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("; ")
            };
            lines.push(detail_line("Mounts", mounts, theme));
            lines.push(detail_line(
                "Networks",
                if container.networks.is_empty() {
                    "none".to_string()
                } else {
                    container.networks.join(", ")
                },
                theme,
            ));
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                " Recent logs",
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD),
            )));
            if app.container_logs_loading {
                lines.push(Line::from(Span::styled(
                    " Loading logs...",
                    muted_style(theme),
                )));
            } else if let Some(err) = &app.container_logs_error {
                lines.push(Line::from(Span::styled(
                    format!(" Logs unavailable: {}", truncate(err, 160)),
                    Style::default().fg(theme.critical),
                )));
            } else if app.container_logs.is_empty() {
                lines.push(Line::from(Span::styled(
                    " No log lines returned.",
                    muted_style(theme),
                )));
            } else {
                for log in &app.container_logs {
                    let prefix = if log.stream == "stderr" { "err" } else { "out" };
                    lines.push(Line::from(Span::styled(
                        format!(" {prefix} {}", log.message),
                        muted_style(theme),
                    )));
                }
            }
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                " Esc/Enter close · ↑↓ scroll · r reload logs",
                muted_style(theme),
            )));
        }
        None => lines.push(Line::from("No container selected.")),
    }
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.accent))
        .title(Line::from(Span::styled(
            " Container details & logs ",
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        )));
    let paragraph = Paragraph::new(lines)
        .block(block)
        .style(base_style(theme))
        .scroll((app.scroll.min(u16::MAX as usize) as u16, 0))
        .wrap(Wrap { trim: false });
    frame.render_widget(paragraph, rect);
}

fn render_settings(frame: &mut Frame, area: Rect, app: &App, theme: &Theme) {
    let path = app
        .config_path
        .as_ref()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "<none>".to_string());
    let source = if app.used_defaults {
        format!("built-in defaults (no file at {path})")
    } else {
        format!("file {path}")
    };
    let mut lines: Vec<Line<'static>> = vec![
        Line::from(Span::styled(
            " Configuration",
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(Span::styled(
            format!(" Source: {source}"),
            muted_style(theme),
        )),
        Line::from(Span::styled(
            format!(
                " Theme: {} · Refresh: {} · Unicode: {} · Timezone: {}",
                match app.config.app.theme {
                    crate::config::Theme::Dark => "dark",
                    crate::config::Theme::Light => "light",
                },
                app.config.app.refresh_interval,
                if app.config.app.unicode {
                    "on"
                } else {
                    "off (ASCII)"
                },
                match app.config.app.timezone {
                    crate::config::Timezone::Local => "local",
                    crate::config::Timezone::Utc => "utc",
                }
            ),
            muted_style(theme),
        )),
        Line::from(Span::styled(
            format!(
                " Metrics: enabled={} · mode={} · retention={}",
                app.config.metrics.enabled,
                match app.config.metrics.mode {
                    crate::config::MetricsMode::Live => "live",
                    crate::config::MetricsMode::History => "history",
                    crate::config::MetricsMode::External => "external",
                },
                app.config.metrics.retention
            ),
            muted_style(theme),
        )),
        Line::from(Span::styled(
            format!(
                " Collectors: system={} docker={} (socket={} timeout={}) kubernetes={} prometheus={}",
                app.config.collectors.system.enabled,
                app.config.collectors.docker.enabled,
                app.config.collectors.docker.socket,
                app.config.collectors.docker.timeout,
                app.config.collectors.kubernetes.enabled,
                app.config.collectors.prometheus.enabled
            ),
            muted_style(theme),
        )),
    ];
    for warning in app.config.warnings() {
        lines.push(Line::from(Span::styled(
            format!(" Warning: {warning}"),
            Style::default().fg(theme.warning),
        )));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        " Effective configuration (secrets redacted)",
        Style::default()
            .fg(theme.accent)
            .add_modifier(Modifier::BOLD),
    )));
    match app.config.to_redacted_yaml() {
        Ok(yaml) => {
            for line in yaml.lines() {
                lines.push(Line::from(Span::styled(
                    format!(" {line}"),
                    muted_style(theme),
                )));
            }
        }
        Err(err) => lines.push(Line::from(Span::styled(
            format!(" Unable to render configuration: {err}"),
            Style::default().fg(theme.critical),
        ))),
    }

    render_panel(
        frame,
        area,
        "Settings",
        app.focus == 0,
        theme,
        lines,
        app.scroll,
    );
}

fn centered_rect(percent_x: u16, percent_y: u16, area: Rect) -> Rect {
    let vertical = Layout::vertical([
        Constraint::Percentage((100 - percent_y) / 2),
        Constraint::Percentage(percent_y),
        Constraint::Percentage((100 - percent_y) / 2),
    ])
    .split(area);
    let horizontal = Layout::horizontal([
        Constraint::Percentage((100 - percent_x) / 2),
        Constraint::Percentage(percent_x),
        Constraint::Percentage((100 - percent_x) / 2),
    ])
    .split(vertical[1]);
    horizontal[1]
}

fn render_dashboard(frame: &mut Frame, area: Rect, app: &App, theme: &Theme) {
    let Some(dashboard) = app.current_dashboard() else {
        render_panel(
            frame,
            area,
            "Dashboard",
            true,
            theme,
            vec![
                Line::from(Span::styled(
                    " No dashboards loaded.",
                    Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
                )),
                Line::from(Span::styled(
                    " Put Grafana (or devop-loss) dashboard JSON files in the dashboard folder",
                    muted_style(theme),
                )),
                Line::from(Span::styled(
                    " (set dashboard.dir in config, or use ./dashboard / ./dashboards).",
                    muted_style(theme),
                )),
                Line::from(Span::styled(
                    " You can also import one: devop-loss dashboard import ./grafana-dashboard.json",
                    Style::default().fg(theme.accent),
                )),
                Line::from(Span::styled(
                    " Then press 6 or restart `devop-loss` to open it automatically.",
                    muted_style(theme),
                )),
            ],
            0,
        );
        return;
    };
    let ordered = dashboard.ordered_panels();
    if ordered.is_empty() {
        render_panel(
            frame,
            area,
            &dashboard.title,
            true,
            theme,
            vec![Line::from(Span::styled(
                " This dashboard has no panels.",
                muted_style(theme),
            ))],
            0,
        );
        return;
    }

    if let Some(issue) = app.dashboard_connection_issue() {
        let hint_name = app
            .dashboard_required_datasources()
            .first()
            .cloned()
            .unwrap_or_else(|| "prometheus".to_string());
        let url = app
            .datasource_registry
            .get(&hint_name)
            .map(|ds| ds.url.clone())
            .unwrap_or_else(|| "http://localhost:9090".to_string());
        render_panel(
            frame,
            area,
            &format!("Dashboard locked · {}", dashboard.title),
            true,
            theme,
            vec![
                Line::from(Span::styled(
                    " Prometheus datasource is not connected.",
                    Style::default()
                        .fg(theme.warning)
                        .add_modifier(Modifier::BOLD),
                )),
                Line::from(Span::styled(format!(" {issue}"), muted_style(theme))),
                Line::from(Span::styled(
                    format!(" Connect it: devop-loss connect --url {url} --name {hint_name}"),
                    Style::default().fg(theme.accent),
                )),
                Line::from(Span::styled(
                    " JSON dashboards unlock automatically after the connection test succeeds.",
                    muted_style(theme),
                )),
            ],
            0,
        );
        return;
    }

    let chunks = Layout::vertical([Constraint::Length(1), Constraint::Min(0)]).split(area);
    let variables: Vec<String> = dashboard
        .variables
        .iter()
        .map(|variable| {
            let value = app
                .dashboard_variable_overrides
                .get(&variable.name)
                .cloned()
                .unwrap_or_else(|| variable.value());
            format!("${}={value}", variable.name)
        })
        .collect();
    let meta = format!(
        " {} [{}/{}] · range last {} · datasource: {} · {}{}",
        truncate(&dashboard.title, 32),
        app.dashboard_index + 1,
        app.dashboards.len(),
        app.dashboard_range.lookback(),
        app.dashboard_datasource_override
            .as_deref()
            .unwrap_or("dashboard mapping"),
        if variables.is_empty() {
            "no variables".to_string()
        } else {
            truncate(&variables.join(" "), 48)
        },
        if app.dashboard_loading {
            " · refreshing..."
        } else {
            ""
        }
    );
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(meta, muted_style(theme)))).style(base_style(theme)),
        chunks[0],
    );

    // Group panels by Grafana grid row (top-to-bottom) and split each row
    // horizontally according to panel widths (24-column grid).
    let mut rows: Vec<(u32, Vec<&crate::dashboard::DashboardPanel>)> = Vec::new();
    for panel in &ordered {
        let grid = panel.grid.sanitized();
        match rows.last_mut() {
            Some((y, panels)) if *y == grid.y => panels.push(panel),
            _ => rows.push((grid.y, vec![panel])),
        }
    }
    let row_heights: Vec<u32> = rows
        .iter()
        .map(|(_, panels)| {
            panels
                .iter()
                .map(|panel| panel.grid.sanitized().h)
                .max()
                .unwrap_or(1)
        })
        .collect();
    let total_height: u32 = row_heights.iter().sum::<u32>().max(1);
    let row_constraints: Vec<Constraint> = row_heights
        .iter()
        .map(|height| Constraint::Ratio(*height, total_height))
        .collect();
    let row_areas = Layout::vertical(row_constraints).split(chunks[1]);
    let selected_id = ordered
        .get(app.dashboard_panel_index)
        .map(|panel| panel.id.clone());

    for ((_, panels), row_area) in rows.iter().zip(row_areas.iter()) {
        let widths: Vec<u32> = panels
            .iter()
            .map(|panel| panel.grid.sanitized().w)
            .collect();
        let total_width: u32 = widths.iter().sum::<u32>().max(1);
        let column_constraints: Vec<Constraint> = widths
            .iter()
            .map(|width| Constraint::Ratio(*width, total_width))
            .collect();
        let column_areas = Layout::horizontal(column_constraints).split(*row_area);
        for (panel, column_area) in panels.iter().zip(column_areas.iter()) {
            let focused = selected_id.as_deref() == Some(panel.id.as_str());
            let result = app.dashboard_result(&panel.id);
            render_dashboard_panel(
                frame,
                *column_area,
                panel,
                result,
                focused,
                theme,
                app.config.app.unicode,
            );
        }
    }
}

fn render_dashboard_panel(
    frame: &mut Frame,
    area: Rect,
    panel: &DashboardPanel,
    result: Option<&PanelResult>,
    focused: bool,
    theme: &Theme,
    unicode: bool,
) {
    if panel.kind == PanelKind::Stat {
        render_stat_panel(frame, area, panel, result, focused, theme);
        return;
    }
    render_standard_panel(frame, area, panel, result, focused, theme, unicode);
}

fn render_standard_panel(
    frame: &mut Frame,
    area: Rect,
    panel: &DashboardPanel,
    result: Option<&PanelResult>,
    focused: bool,
    theme: &Theme,
    unicode: bool,
) {
    let title = truncate(&panel.title, area.width.saturating_sub(4).max(4) as usize);
    let block = panel_block(&title, focused, theme);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let Some(result) = result else {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                "Not loaded yet",
                muted_style(theme),
            )))
            .style(base_style(theme)),
            inner,
        );
        return;
    };
    if result.state != PanelState::Success {
        let is_error = result.state == PanelState::Error;
        let lines: Vec<Line<'static>> = render_panel_body(
            panel,
            result,
            inner.width.max(4) as usize,
            inner.height.max(1) as usize,
            unicode,
        )
        .into_iter()
        .map(|line| {
            Line::from(Span::styled(
                line,
                Style::default().fg(if is_error {
                    theme.critical
                } else {
                    theme.muted
                }),
            ))
        })
        .collect();
        frame.render_widget(Paragraph::new(lines).style(base_style(theme)), inner);
        return;
    }
    let data = result.result.as_ref().filter(|data| !data.is_empty());
    match (panel.kind, data) {
        (PanelKind::TimeSeries, Some(data)) if !data.series.is_empty() && inner.height >= 5 => {
            render_timeseries_chart(frame, inner, panel, data, theme, unicode);
        }
        (
            PanelKind::Gauge | PanelKind::BarChart | PanelKind::PieChart | PanelKind::Histogram,
            Some(data),
        ) if !data.samples.is_empty() || !data.series.is_empty() => {
            let lines = render_gauge_lines(
                panel,
                data,
                inner.width as usize,
                inner.height as usize,
                unicode,
                theme,
            );
            frame.render_widget(Paragraph::new(lines).style(base_style(theme)), inner);
        }
        _ => {
            let lines: Vec<Line<'static>> = render_panel_body(
                panel,
                result,
                inner.width.max(4) as usize,
                inner.height.max(1) as usize,
                unicode,
            )
            .into_iter()
            .map(|line| Line::from(Span::styled(line, Style::default().fg(theme.fg))))
            .collect();
            frame.render_widget(Paragraph::new(lines).style(base_style(theme)), inner);
        }
    }
}

fn grafana_color(name: &str) -> Option<Color> {
    let lower = name.trim().to_ascii_lowercase();
    if let Some(hex) = lower.strip_prefix('#')
        && hex.len() == 6
        && hex.chars().all(|ch| ch.is_ascii_hexdigit())
    {
        let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
        let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
        let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
        return Some(Color::Rgb(r, g, b));
    }
    Some(match lower.as_str() {
        "green" | "semi-dark-green" | "dark-green" => Color::Rgb(115, 191, 105),
        "light-green" => Color::LightGreen,
        "yellow" | "semi-dark-yellow" => Color::Rgb(242, 204, 12),
        "orange" => Color::Rgb(255, 152, 48),
        "red" | "semi-dark-red" | "dark-red" => Color::Rgb(242, 73, 92),
        "blue" | "semi-dark-blue" => Color::Rgb(87, 148, 242),
        "light-blue" | "cyan" => Color::LightCyan,
        "purple" => Color::Rgb(184, 119, 217),
        _ => return None,
    })
}

fn contrast_fg(background: Color) -> Color {
    match background {
        Color::Yellow
        | Color::LightYellow
        | Color::LightGreen
        | Color::LightCyan
        | Color::LightRed => Color::Black,
        _ => Color::White,
    }
}

fn series_palette() -> [Color; 7] {
    [
        Color::Rgb(115, 191, 105),
        Color::Rgb(242, 204, 12),
        Color::Rgb(87, 148, 242),
        Color::Rgb(242, 73, 92),
        Color::Rgb(184, 119, 217),
        Color::Cyan,
        Color::Rgb(255, 152, 48),
    ]
}

struct PanelDisplayValue {
    label: String,
    value: f64,
    field: ResolvedField,
}

/// Values to display for a panel: reduced series values, then instant samples.
fn panel_values(panel: &DashboardPanel, data: &QueryResult) -> Vec<PanelDisplayValue> {
    let calc = panel_calc(panel);
    let mut values = Vec::new();
    for series in &data.series {
        if let Some(value) = series_calc_value(series, calc) {
            let field = resolve_series_field(panel, series);
            values.push(PanelDisplayValue {
                label: field.name.clone(),
                value,
                field,
            });
        }
    }
    for sample in &data.samples {
        let field = resolve_sample_field(panel, sample);
        values.push(PanelDisplayValue {
            label: field.name.clone(),
            value: sample.value,
            field,
        });
    }
    if panel.kind == PanelKind::Histogram {
        let bound = |text: &str| -> f64 {
            if text.eq_ignore_ascii_case("+inf") {
                f64::INFINITY
            } else {
                text.parse::<f64>().unwrap_or(f64::INFINITY)
            }
        };
        values.sort_by(|left, right| bound(&left.label).total_cmp(&bound(&right.label)));
    }
    values
}

fn gauge_max(panel: &DashboardPanel, values: &[PanelDisplayValue]) -> f64 {
    if let Some(max) = panel.styling.max {
        return max;
    }
    match panel.unit.as_deref() {
        Some("percent") | Some("percentunit") => 100.0,
        _ => {
            let thresholds = panel
                .thresholds
                .iter()
                .filter_map(|threshold| threshold.value)
                .filter(|value| *value > 0.0)
                .fold(0.0f64, f64::max);
            let fallback = values.iter().map(|item| item.value).fold(0.0f64, f64::max);
            thresholds.max(fallback)
        }
    }
}

fn render_gauge_lines(
    panel: &DashboardPanel,
    data: &QueryResult,
    width: usize,
    height: usize,
    unicode: bool,
    theme: &Theme,
) -> Vec<Line<'static>> {
    let values = panel_values(panel, data);
    if values.is_empty() {
        return vec![Line::from(Span::styled(
            "No data returned",
            muted_style(theme),
        ))];
    }
    let label_width = (width / 4).clamp(6, 18);
    let value_width = 10usize.min(width / 3).max(5);
    let bar_width = width.saturating_sub(label_width + value_width + 2).max(4);
    let (full, empty) = if unicode { ('█', '░') } else { ('#', '-') };
    let palette = series_palette();
    let data_max = values.iter().map(|item| item.value).fold(0.0f64, f64::max);
    let pie_total: f64 = values.iter().map(|item| item.value.max(0.0)).sum();
    let max = match panel.kind {
        PanelKind::BarChart | PanelKind::Histogram => panel.styling.max.unwrap_or(data_max),
        PanelKind::PieChart => pie_total,
        _ => gauge_max(panel, &values),
    };
    let mut lines = Vec::new();
    for (index, item) in values.into_iter().take(height.max(1)).enumerate() {
        let ratio = if panel.kind == PanelKind::PieChart {
            if pie_total > 0.0 {
                (item.value.max(0.0) / pie_total).clamp(0.0, 1.0)
            } else {
                0.0
            }
        } else if max > 0.0 {
            (item.value / max).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let filled = (ratio * bar_width as f64).round() as usize;
        let color = item
            .field
            .color(item.value)
            .as_deref()
            .and_then(grafana_color)
            .unwrap_or_else(|| {
                if item.field.thresholds.is_empty() {
                    palette[index % palette.len()]
                } else {
                    theme.ok
                }
            });
        let value_text = if panel.kind == PanelKind::PieChart {
            format!("{:>5.1}%", ratio * 100.0)
        } else {
            item.field.format(item.value)
        };
        lines.push(Line::from(vec![
            Span::styled(
                format!(
                    "{:<width$}",
                    truncate(&item.label, label_width),
                    width = label_width
                ),
                Style::default().fg(theme.fg),
            ),
            Span::styled(full.to_string().repeat(filled), Style::default().fg(color)),
            Span::styled(
                empty.to_string().repeat(bar_width - filled),
                Style::default().fg(theme.border),
            ),
            Span::styled(
                format!(" {:>width$}", value_text, width = value_width),
                Style::default().fg(color).add_modifier(Modifier::BOLD),
            ),
        ]));
    }
    lines
}

fn render_stat_panel(
    frame: &mut Frame,
    area: Rect,
    panel: &DashboardPanel,
    result: Option<&PanelResult>,
    focused: bool,
    theme: &Theme,
) {
    let success = result.is_some_and(|result| result.state == PanelState::Success);
    let values = match result.and_then(|result| result.result.as_ref()) {
        Some(data) if success && !data.is_empty() => panel_values(panel, data),
        _ => Vec::new(),
    };
    let Some(background) = values
        .first()
        .and_then(|item| item.field.color(item.value))
        .as_deref()
        .and_then(grafana_color)
    else {
        render_standard_panel(frame, area, panel, result, focused, theme, true);
        return;
    };
    let fg = contrast_fg(background);
    let title = truncate(&panel.title, area.width.saturating_sub(4).max(4) as usize);
    let block = Block::default()
        .borders(Borders::ALL)
        .style(Style::default().bg(background).fg(fg))
        .border_style(
            Style::default()
                .bg(background)
                .fg(if focused { theme.accent } else { fg }),
        )
        .title(Line::from(Span::styled(
            format!(" {title} "),
            Style::default()
                .bg(background)
                .fg(fg)
                .add_modifier(Modifier::BOLD),
        )));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let text_mode = panel
        .styling
        .text_mode
        .as_deref()
        .unwrap_or("value_and_name");
    let max_values = ((inner.height as usize + 1) / 3).max(1);
    let mut lines: Vec<Line<'static>> = Vec::new();
    for (index, item) in values.iter().take(max_values).enumerate() {
        if index > 0 && inner.height >= 6 {
            lines.push(Line::from(""));
        }
        if text_mode != "name" {
            lines.push(Line::from(Span::styled(
                item.field.format(item.value),
                Style::default().fg(fg).add_modifier(Modifier::BOLD),
            )));
        }
        if !item.label.is_empty() && text_mode != "value" {
            lines.push(Line::from(Span::styled(
                truncate(&item.label, inner.width.saturating_sub(2) as usize),
                Style::default().bg(background).fg(fg),
            )));
        }
    }
    // Center the value block vertically inside the tile.
    let padding = (inner.height as usize).saturating_sub(lines.len()) / 2;
    if padding > 0 {
        let blanks = vec![Line::from(""); padding];
        lines.splice(0..0, blanks);
    }
    frame.render_widget(
        Paragraph::new(lines)
            .style(Style::default().bg(background).fg(fg))
            .alignment(Alignment::Center),
        inner,
    );
}

fn render_timeseries_chart(
    frame: &mut Frame,
    inner: Rect,
    panel: &DashboardPanel,
    data: &QueryResult,
    theme: &Theme,
    unicode: bool,
) {
    let palette = series_palette();
    let mut series_points: Vec<Vec<(f64, f64)>> = Vec::new();
    let mut names: Vec<String> = Vec::new();
    let mut last_values: Vec<f64> = Vec::new();
    let mut fields: Vec<ResolvedField> = Vec::new();
    let mut colors: Vec<Color> = Vec::new();
    for series in &data.series {
        let points: Vec<(f64, f64)> = series
            .points
            .iter()
            .filter(|point| point.value.is_finite())
            .map(|point| (point.timestamp.timestamp() as f64, point.value))
            .collect();
        if points.is_empty() {
            continue;
        }
        let field = resolve_series_field(panel, series);
        let last = points.last().map(|(_, value)| *value).unwrap_or(0.0);
        let color = field
            .color(last)
            .as_deref()
            .and_then(grafana_color)
            .unwrap_or(palette[series_points.len() % palette.len()]);
        names.push(field.name.clone());
        last_values.push(last);
        fields.push(field);
        colors.push(color);
        series_points.push(points);
        if series_points.len() >= 8 {
            break;
        }
    }
    if series_points.is_empty() || inner.height < 4 || inner.width < 12 {
        return;
    }
    let unit = panel.unit.as_deref();
    let legend_hidden = panel
        .styling
        .legend_mode
        .as_deref()
        .is_some_and(|mode| mode.eq_ignore_ascii_case("hidden"));
    let legend_limit = if inner.height >= 8 { 2 } else { 1 };
    let mut legend_lines: Vec<Line<'static>> = Vec::new();
    let mut current: Vec<Span<'static>> = Vec::new();
    let mut current_width = 0usize;
    let marker = if unicode { '●' } else { '*' };
    if !legend_hidden {
        for (index, name) in names.iter().enumerate() {
            let color = colors[index];
            let text = format!(
                "{marker} {} {}  ",
                truncate(name, 14),
                fields[index].format(last_values[index])
            );
            let span_width = text.chars().count();
            if current_width + span_width > inner.width as usize && !current.is_empty() {
                legend_lines.push(Line::from(std::mem::take(&mut current)));
                current_width = 0;
                if legend_lines.len() >= legend_limit {
                    break;
                }
            }
            current.push(Span::styled(text, Style::default().fg(color)));
            current_width += span_width;
        }
        if legend_lines.len() < legend_limit && !current.is_empty() {
            legend_lines.push(Line::from(current));
        }
    }
    let legend_height = legend_lines.len() as u16;
    if inner.height <= legend_height + 1 {
        return;
    }
    let chunks =
        Layout::vertical([Constraint::Length(legend_height), Constraint::Min(2)]).split(inner);
    frame.render_widget(
        Paragraph::new(legend_lines).style(base_style(theme)),
        chunks[0],
    );

    let x_min = series_points
        .iter()
        .flatten()
        .map(|(x, _)| *x)
        .fold(f64::INFINITY, f64::min);
    let mut x_max = series_points
        .iter()
        .flatten()
        .map(|(x, _)| *x)
        .fold(f64::NEG_INFINITY, f64::max);
    if !x_min.is_finite() || !x_max.is_finite() {
        return;
    }
    if (x_max - x_min).abs() < f64::EPSILON {
        x_max = x_min + 1.0;
    }
    let y_min_data = series_points
        .iter()
        .flatten()
        .map(|(_, y)| *y)
        .fold(f64::INFINITY, f64::min);
    let y_max_data = series_points
        .iter()
        .flatten()
        .map(|(_, y)| *y)
        .fold(f64::NEG_INFINITY, f64::max);
    let y_min = panel
        .styling
        .min
        .unwrap_or(if y_min_data >= 0.0 { 0.0 } else { y_min_data });
    let mut y_max = panel.styling.max.unwrap_or_else(|| {
        if !y_min.is_finite() || !y_max_data.is_finite() || y_max_data <= y_min {
            y_min + 1.0
        } else {
            y_max_data + (y_max_data - y_min) * 0.1
        }
    });
    if !y_min.is_finite() || !y_max.is_finite() || y_max <= y_min {
        y_max = y_min + 1.0;
    }
    let time_label = |seconds: f64| -> String {
        chrono::DateTime::from_timestamp(seconds as i64, 0)
            .map(|timestamp| {
                timestamp
                    .with_timezone(&chrono::Local)
                    .format("%H:%M")
                    .to_string()
            })
            .unwrap_or_default()
    };
    let x_labels = vec![Line::from(time_label(x_min)), Line::from(time_label(x_max))];
    let y_labels = vec![
        Line::from(format_unit_value(y_min, unit, panel.decimals)),
        Line::from(format_unit_value(
            (y_min + y_max) / 2.0,
            unit,
            panel.decimals,
        )),
        Line::from(format_unit_value(y_max, unit, panel.decimals)),
    ];
    let mut datasets: Vec<Dataset> = series_points
        .iter()
        .enumerate()
        .map(|(index, points)| {
            Dataset::default()
                .name(names[index].clone())
                .marker(if unicode {
                    Marker::Braille
                } else {
                    Marker::Dot
                })
                .graph_type(GraphType::Line)
                .style(Style::default().fg(colors[index]))
                .data(points.as_slice())
        })
        .collect();
    let percentage = panel
        .styling
        .threshold_mode
        .as_deref()
        .is_some_and(|mode| mode.eq_ignore_ascii_case("percentage"));
    let low = panel.styling.min.unwrap_or(0.0);
    let high = panel.styling.max.unwrap_or(100.0);
    let mut threshold_points: Vec<[(f64, f64); 2]> = Vec::new();
    let mut threshold_colors: Vec<Color> = Vec::new();
    for step in &panel.thresholds {
        let Some(raw) = step.value else {
            continue;
        };
        let effective = if percentage {
            low + (high - low) * raw / 100.0
        } else {
            raw
        };
        if !effective.is_finite() || effective < y_min || effective > y_max {
            continue;
        }
        let color = step
            .color
            .as_deref()
            .and_then(grafana_color)
            .unwrap_or(theme.warning);
        threshold_points.push([(x_min, effective), (x_max, effective)]);
        threshold_colors.push(color);
    }
    for (index, points) in threshold_points.iter().enumerate() {
        datasets.push(
            Dataset::default()
                .name("threshold")
                .marker(Marker::Dot)
                .graph_type(GraphType::Line)
                .style(Style::default().fg(threshold_colors[index]))
                .data(points.as_slice()),
        );
    }
    let chart = Chart::new(datasets)
        .style(base_style(theme))
        .x_axis(
            Axis::default()
                .style(muted_style(theme))
                .bounds([x_min, x_max])
                .labels(x_labels),
        )
        .y_axis(
            Axis::default()
                .style(muted_style(theme))
                .bounds([y_min, y_max])
                .labels(y_labels),
        );
    frame.render_widget(chart, chunks[1]);
}

fn render_dashboard_panel_detail(frame: &mut Frame, area: Rect, app: &App, theme: &Theme) {
    let rect = centered_rect(84, 86, area);
    frame.render_widget(Clear, rect);
    let mut lines: Vec<Line<'static>> = Vec::new();
    match app.selected_dashboard_panel() {
        Some(panel) => {
            let result = app.dashboard_result(&panel.id);
            for line in render_panel_detail(panel, result) {
                lines.push(Line::from(Span::styled(
                    format!(" {line}"),
                    Style::default().fg(theme.fg),
                )));
            }
            if let Some(result) = result {
                lines.push(Line::from(""));
                lines.push(Line::from(Span::styled(
                    format!(" Result ({})", result.state.label()),
                    Style::default()
                        .fg(theme.accent)
                        .add_modifier(Modifier::BOLD),
                )));
                let body = render_panel_body(
                    panel,
                    result,
                    rect.width.saturating_sub(4) as usize,
                    16,
                    app.config.app.unicode,
                );
                for line in body {
                    lines.push(Line::from(Span::styled(
                        format!("  {line}"),
                        Style::default().fg(if result.state == PanelState::Error {
                            theme.critical
                        } else {
                            theme.fg
                        }),
                    )));
                }
                for warning in &result.warnings {
                    lines.push(Line::from(Span::styled(
                        format!("  warning: {warning}"),
                        Style::default().fg(theme.warning),
                    )));
                }
            }
        }
        None => lines.push(Line::from(" No panel selected")),
    }
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.accent))
        .title(Line::from(Span::styled(
            " Dashboard panel · PromQL · result ",
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        )));
    let paragraph = Paragraph::new(lines)
        .style(base_style(theme))
        .block(block)
        .scroll((app.scroll.min(u16::MAX as usize) as u16, 0));
    frame.render_widget(paragraph, rect);
}

fn render_help(frame: &mut Frame, area: Rect, app: &App, theme: &Theme) {
    let rect = centered_rect(78, 86, area);
    frame.render_widget(Clear, rect);
    let rows = [
        (
            "1 / 2 / 4 / 5 / 6 / 0",
            "Overview / System / Processes / Docker / Dashboard / Settings",
        ),
        (
            "t / v / d / [ ]",
            "Dashboard: time range / variable / datasource / switch dashboard",
        ),
        ("Tab / Shift+Tab", "Move focus between panels"),
        ("↑ ↓ / k j", "Move selection or scroll focused panel"),
        ("c / m / s", "Sort processes by CPU / memory / cycle field"),
        ("/", "Filter processes or containers"),
        ("Enter", "Open process or container details"),
        ("p", "Pause / resume live updates"),
        ("r", "Refresh now / reload logs in container details"),
        ("Esc", "Close overlay, cancel filter or go back"),
        ("?", "Toggle this help"),
        ("q", "Quit"),
    ];
    let mut lines = Vec::new();
    for (keys, description) in rows {
        lines.push(Line::from(vec![
            Span::styled(
                format!(" {keys:<16}"),
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(description.to_string(), Style::default().fg(theme.fg)),
        ]));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        " Available views: 1 Overview, 2 System, 4 Processes, 5 Docker, 6 Dashboard, 0 Settings.",
        muted_style(theme),
    )));
    if app.used_defaults {
        lines.push(Line::from(Span::styled(
            " Using built-in defaults. Run `devop-loss config init` to create a config file.",
            muted_style(theme),
        )));
    }
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.accent))
        .title(Line::from(Span::styled(
            " Help · keyboard shortcuts ",
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        )));
    let paragraph = Paragraph::new(lines)
        .block(block)
        .style(base_style(theme))
        .wrap(Wrap { trim: false });
    frame.render_widget(paragraph, rect);
}

fn render_process_detail(frame: &mut Frame, area: Rect, app: &App, theme: &Theme) {
    let rect = centered_rect(66, 64, area);
    frame.render_widget(Clear, rect);
    let lines = match app.selected_process() {
        Some(process) => vec![
            detail_line("PID", process.pid.to_string(), theme),
            detail_line("Name", process.name.clone(), theme),
            detail_line(
                "User",
                process.user.clone().unwrap_or_else(|| "unavailable".into()),
                theme,
            ),
            detail_line("Status", process.status.clone(), theme),
            detail_line(
                "CPU usage",
                format!("{:.1}%", process.cpu_usage_percent),
                theme,
            ),
            detail_line(
                "Memory",
                format!(
                    "{} ({:.1}%)",
                    format_bytes(process.memory_bytes),
                    process.memory_percent
                ),
                theme,
            ),
            detail_line(
                "Threads",
                process
                    .threads
                    .map(|threads| threads.to_string())
                    .unwrap_or_else(|| "not available on this platform".into()),
                theme,
            ),
            detail_line("Runtime", format_duration(process.run_time_seconds), theme),
            detail_line("Source", "system collector".to_string(), theme),
            Line::from(""),
            Line::from(Span::styled(" Esc or Enter to close", muted_style(theme))),
        ],
        None => vec![Line::from("No process selected.")],
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.accent))
        .title(Line::from(Span::styled(
            " Process details ",
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        )));
    frame.render_widget(
        Paragraph::new(lines)
            .block(block)
            .style(base_style(theme))
            .wrap(Wrap { trim: false }),
        rect,
    );
}

fn detail_line(label: &str, value: String, theme: &Theme) -> Line<'static> {
    Line::from(vec![
        Span::styled(
            format!(" {label:<12}"),
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(value, Style::default().fg(theme.fg)),
    ])
}
