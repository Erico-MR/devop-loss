use std::collections::BTreeMap;

use chrono::Utc;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use devop_loss::app::App;
use devop_loss::collectors::docker::{
    ContainerLog, DockerContainer, DockerSnapshot, DockerSummary, PortMapping,
};
use devop_loss::collectors::system::{
    CpuInfo, DiskInfo, HostInfo, LoadAverage, MemoryInfo, NetworkInfo, ProcessInfo, ProcessSummary,
    SystemSnapshot,
};
use devop_loss::config::{Config, Theme};
use devop_loss::core::{
    AppError, CollectionOutcome, CollectorHealth, CollectorRegistry, HealthState,
};
use devop_loss::dashboard::{
    CompatibilityLevel, Dashboard, DashboardPanel, DashboardSource, DashboardTimeRange, GridPos,
    PanelCompatibility, PanelKind, PanelResult, PanelState, PanelTarget, Threshold,
};
use devop_loss::integrations::prometheus::{
    PrometheusSample, PrometheusSeries, QueryResult, QueryResultKind, SeriesPoint,
};
use devop_loss::metrics::MetricSample;
use devop_loss::tui;
use ratatui::Terminal;
use ratatui::backend::TestBackend;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn snapshot() -> SystemSnapshot {
    SystemSnapshot {
        timestamp: Utc::now(),
        host: HostInfo {
            hostname: "test-host".into(),
            os_name: Some("TestOS".into()),
            os_version: Some("1.0".into()),
            long_os_version: Some("TestOS 1.0".into()),
            kernel_version: Some("6.6.0".into()),
            cpu_arch: Some("x86_64".into()),
            uptime_seconds: 90_061,
            logical_cpus: 4,
            in_container: false,
        },
        cpu: CpuInfo {
            usage_percent: 42.5,
            per_core_percent: vec![10.0, 20.0, 30.0, 75.0],
            core_count: 4,
        },
        memory: MemoryInfo {
            total_bytes: 16 * 1024 * 1024 * 1024,
            used_bytes: 8 * 1024 * 1024 * 1024,
            available_bytes: 8 * 1024 * 1024 * 1024,
            usage_percent: 50.0,
            swap_total_bytes: 4 * 1024 * 1024 * 1024,
            swap_used_bytes: 512 * 1024 * 1024,
            swap_usage_percent: 12.5,
        },
        disks: vec![DiskInfo {
            name: "sda1".into(),
            mount_point: "/".into(),
            file_system: "ext4".into(),
            total_bytes: 1024 * 1024 * 1024,
            available_bytes: 256 * 1024 * 1024,
            used_bytes: 768 * 1024 * 1024,
            usage_percent: 75.0,
            read_bytes_per_second: 2048.0,
            write_bytes_per_second: 1024.0,
            total_read_bytes: 10_000,
            total_written_bytes: 20_000,
        }],
        networks: vec![NetworkInfo {
            interface: "eth0".into(),
            received_bytes_per_second: 2048.0,
            transmitted_bytes_per_second: 1024.0,
            total_received_bytes: 500_000,
            total_transmitted_bytes: 600_000,
            total_packets_received: 100,
            total_packets_transmitted: 200,
            total_errors_on_received: 0,
        }],
        load_average: Some(LoadAverage {
            one: 1.5,
            five: 1.0,
            fifteen: 0.5,
        }),
        process_summary: ProcessSummary {
            total: 2,
            running: 1,
        },
    }
}

fn process(pid: u32, name: &str, cpu: f64, memory: u64) -> ProcessInfo {
    ProcessInfo {
        pid,
        name: name.into(),
        user: Some("tester".into()),
        cpu_usage_percent: cpu,
        memory_bytes: memory,
        memory_percent: 1.0,
        threads: Some(3),
        status: "Run".into(),
        run_time_seconds: 125,
    }
}

fn docker_snapshot() -> DockerSnapshot {
    DockerSnapshot {
        timestamp: Utc::now(),
        endpoint: "unix:///var/run/docker.sock".into(),
        daemon_version: Some("29.9.2".into()),
        api_version: Some("1.52".into()),
        summary: DockerSummary {
            total: 2,
            running: 1,
            paused: 0,
            stopped: 1,
            restarting: 0,
            unhealthy: 0,
        },
        containers: vec![
            DockerContainer {
                id: "0123456789abcdef0123456789abcdef".into(),
                short_id: "0123456789ab".into(),
                name: "web".into(),
                image: "nginx:1.27".into(),
                state: "running".into(),
                status: "Up 2 minutes (healthy)".into(),
                health: Some("healthy".into()),
                restart_count: 2,
                created_unix: 1_700_000_000,
                started_at: Some("2026-01-01T00:00:00Z".into()),
                cpu_percent: 40.0,
                memory_used_bytes: 800,
                memory_limit_bytes: 4000,
                memory_percent: 20.0,
                network_rx_bytes: 10,
                network_tx_bytes: 20,
                block_read_bytes: 100,
                block_write_bytes: 50,
                pids: Some(4),
                ports: vec![PortMapping {
                    private_port: 80,
                    public_port: Some(8080),
                    port_type: "tcp".into(),
                    ip: Some("0.0.0.0".into()),
                }],
                mounts: vec![],
                networks: vec!["bridge".into()],
            },
            DockerContainer {
                id: "fedcba9876543210fedcba9876543210".into(),
                short_id: "fedcba987654".into(),
                name: "db".into(),
                image: "postgres:16".into(),
                state: "exited".into(),
                status: "Exited (0) 5 minutes ago".into(),
                health: None,
                restart_count: 0,
                created_unix: 1_700_000_000,
                started_at: None,
                cpu_percent: 0.0,
                memory_used_bytes: 0,
                memory_limit_bytes: 0,
                memory_percent: 0.0,
                network_rx_bytes: 0,
                network_tx_bytes: 0,
                block_read_bytes: 0,
                block_write_bytes: 0,
                pids: None,
                ports: vec![],
                mounts: vec![],
                networks: vec!["bridge".into()],
            },
        ],
    }
}

fn sample_app() -> App {
    let config = Config::default();
    let mut app = App::with_collectors(
        config,
        Some("/tmp/devop-loss/config.yaml".into()),
        false,
        CollectorRegistry::new(),
        None,
    );
    app.set_health(vec![
        CollectorHealth {
            id: "system".into(),
            state: HealthState::Healthy,
            last_success: Some(Utc::now()),
            last_error: None,
            message: None,
            samples_collected: 42,
        },
        CollectorHealth::unavailable(
            "docker",
            "Docker daemon not found at unix:///var/run/docker.sock",
        ),
    ]);
    app.ingest_docker_snapshot(docker_snapshot());
    app.ingest_snapshot(
        snapshot(),
        vec![
            process(10, "alpha", 2.0, 10 * 1024 * 1024),
            process(20, "beta", 55.0, 20 * 1024 * 1024),
        ],
    );
    app.record_outcomes(vec![CollectionOutcome {
        collector_id: "system".into(),
        result: Ok(vec![
            MetricSample::gauge("system.cpu.usage", 42.5, Utc::now(), "system"),
            MetricSample::gauge("system.memory.usage", 50.0, Utc::now(), "system"),
        ]),
    }]);
    app
}

fn render(app: &App, width: u16, height: u16) -> String {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| tui::render_frame(frame, app))
        .unwrap();
    let buffer = terminal.backend().buffer();
    let area = buffer.area;
    let mut out = String::new();
    for y in area.y..area.y + area.height {
        for x in area.x..area.x + area.width {
            out.push_str(buffer[(x, y)].symbol());
        }
        out.push('\n');
    }
    out
}

#[test]
fn overview_renders_core_panels_and_data() {
    let app = sample_app();
    let text = render(&app, 140, 42);
    assert!(text.contains("devop-loss"));
    assert!(text.contains("test-host"));
    assert!(text.contains("Overview"));
    assert!(text.contains("CPU"));
    assert!(text.contains("Memory & swap"));
    assert!(text.contains("Filesystems"));
    assert!(text.contains("Network"));
    assert!(text.contains("System & processes"));
    assert!(text.contains("Collectors"));
    assert!(text.contains("42.5%"));
    assert!(text.contains("eth0"));
    assert!(text.contains("HEALTHY"));
    assert!(text.contains("UNAVAILABLE"));
}

#[test]
fn missing_collectors_are_shown_as_disabled() {
    let config = Config::default();
    let mut app = App::with_collectors(config, None, true, CollectorRegistry::new(), None);
    app.ingest_snapshot(snapshot(), vec![]);
    let text = render(&app, 140, 42);
    assert!(text.contains("No collectors enabled"));
}

#[test]
fn small_terminal_shows_clear_message() {
    let app = sample_app();
    let text = render(&app, 40, 10);
    assert!(text.contains("Terminal too small"));
    assert!(text.contains("Need at least 60x16"));
}

#[test]
fn navigation_and_resize_render_all_views() {
    let mut app = sample_app();
    let overview = render(&app, 100, 30);
    assert!(overview.contains("Overview"));

    app.handle_key(key(KeyCode::Char('2')));
    let system = render(&app, 120, 40);
    assert!(system.contains("CPU · per-core"));
    assert!(system.contains("Memory & host"));
    assert!(system.contains("Filesystems & disk I/O"));
    assert!(system.contains("Network interfaces"));
    assert!(system.contains("TestOS 1.0"));
    assert!(system.contains("c3"));

    app.handle_key(key(KeyCode::Char('4')));
    let processes = render(&app, 120, 40);
    assert!(processes.contains("Processes"));
    assert!(processes.contains("beta"));
    assert!(processes.contains("alpha"));
    assert!(processes.contains("CPU %*"));

    app.handle_key(key(KeyCode::Char('0')));
    let settings = render(&app, 120, 40);
    assert!(settings.contains("Settings"));
    assert!(settings.contains("Effective configuration"));
    assert!(settings.contains("refresh_interval: 2s"));

    // Resize to a narrow but valid size and to a large size.
    let narrow = render(&app, 70, 18);
    assert!(narrow.contains("Settings"));
    let large = render(&app, 200, 60);
    assert!(large.contains("Settings"));
}

#[test]
fn processes_sort_filter_and_detail_overlay() {
    let mut app = sample_app();
    app.handle_key(key(KeyCode::Char('4')));
    let initial = render(&app, 120, 30);
    // Sorted by CPU: beta (55%) comes before alpha (2%).
    let beta_pos = initial.find("beta").unwrap();
    let alpha_pos = initial.find("alpha").unwrap();
    assert!(beta_pos < alpha_pos);

    app.handle_key(key(KeyCode::Char('/')));
    for ch in "alph".chars() {
        app.handle_key(key(KeyCode::Char(ch)));
    }
    let filtered = render(&app, 120, 30);
    assert!(filtered.contains("alph"));
    assert!(filtered.contains("alpha"));
    assert!(!filtered.contains("beta"));
    app.handle_key(key(KeyCode::Enter));
    app.handle_key(key(KeyCode::Enter));
    let detail = render(&app, 120, 30);
    assert!(detail.contains("Process details"));
    assert!(detail.contains("alpha"));
    assert!(detail.contains("tester"));
    app.handle_key(key(KeyCode::Esc));
    assert!(!render(&app, 120, 30).contains("Process details"));
}

#[test]
fn docker_view_renders_containers_filter_and_detail_logs() {
    let mut app = sample_app();
    app.handle_key(key(KeyCode::Char('5')));
    let docker = render(&app, 140, 36);
    assert!(docker.contains("Docker"));
    assert!(docker.contains("web"));
    assert!(docker.contains("db"));
    assert!(docker.contains("8080->80/tcp"));
    assert!(docker.contains("running"));
    assert!(docker.contains("healthy"));

    app.handle_key(key(KeyCode::Char('/')));
    for ch in "postgres".chars() {
        app.handle_key(key(KeyCode::Char(ch)));
    }
    let filtered = render(&app, 140, 36);
    assert!(filtered.contains("db"));
    assert!(!filtered.contains("web"));
    app.handle_key(key(KeyCode::Enter));
    app.handle_key(key(KeyCode::Enter));
    assert!(app.take_log_request().is_some());
    app.set_container_logs(Ok(vec![ContainerLog {
        stream: "stdout".into(),
        message: "postgres ready".into(),
    }]));
    let detail = render(&app, 140, 40);
    assert!(detail.contains("Container details & logs"));
    assert!(detail.contains("postgres:16"));
    assert!(detail.contains("postgres ready"));
    app.handle_key(key(KeyCode::Esc));
    assert!(!render(&app, 140, 40).contains("Container details & logs"));
}

#[test]
fn docker_unavailable_state_is_visible_in_view() {
    let config = Config::default();
    let mut app = App::with_collectors(config, None, true, CollectorRegistry::new(), None);
    app.set_health(vec![CollectorHealth::unavailable(
        "docker",
        "Docker daemon not found at unix:///var/run/docker.sock",
    )]);
    app.handle_key(key(KeyCode::Char('5')));
    let text = render(&app, 140, 36);
    assert!(text.contains("UNAVAILABLE"));
    assert!(text.contains("Docker daemon not found"));
    assert!(text.contains("docker.sock"));
}

#[test]
fn dashboard_panels_render_grafana_style_widgets() {
    let panel = |id: &str, title: &str, kind: PanelKind, x: u32, unit: &str| DashboardPanel {
        id: id.into(),
        title: title.into(),
        description: None,
        kind,
        compatibility: PanelCompatibility {
            level: CompatibilityLevel::Supported,
            grafana_type: kind.to_grafana().into(),
            notes: vec![],
        },
        grid: GridPos {
            x,
            y: 0,
            w: 8,
            h: 6,
        },
        unit: Some(unit.into()),
        decimals: Some(1),
        datasource: Some("prom".into()),
        datasource_ref: None,
        targets: vec![PanelTarget {
            ref_id: "A".into(),
            expr: "up".into(),
            legend: None,
            instant: false,
            unit: None,
            hidden: false,
            datasource: None,
            range: None,
            step: None,
        }],
        thresholds: vec![
            Threshold {
                color: Some("green".into()),
                value: None,
            },
            Threshold {
                color: Some("red".into()),
                value: Some(80.0),
            },
        ],
        legends: vec![],
        value_mappings: vec![],
        transformations: vec![],
        unsupported: vec![],
        repeat: None,
        text: None,
        requires_configuration: false,
        styling: devop_loss::dashboard::PanelStyling::default(),
    };
    let dashboard = Dashboard {
        name: "node".into(),
        title: "Node Exporter".into(),
        description: String::new(),
        uid: Some("node".into()),
        source: DashboardSource::Grafana,
        imported_at: Utc::now(),
        time_range: DashboardTimeRange::default(),
        refresh: Some("10s".into()),
        variables: vec![],
        panels: vec![
            panel("cpu", "CPU utilisé", PanelKind::Stat, 0, "percent"),
            panel(
                "disk",
                "Utilisation disques",
                PanelKind::Gauge,
                8,
                "percent",
            ),
            panel(
                "modes",
                "CPU par mode",
                PanelKind::TimeSeries,
                16,
                "percent",
            ),
        ],
        datasource_mappings: BTreeMap::new(),
        original: None,
    };
    let now = Utc::now();
    let results = vec![
        PanelResult {
            panel_id: "cpu".into(),
            panel_title: "CPU utilisé".into(),
            state: PanelState::Success,
            result: Some(QueryResult {
                kind: QueryResultKind::Vector,
                samples: vec![PrometheusSample {
                    metric: "cpu".into(),
                    labels: BTreeMap::new(),
                    timestamp: now,
                    value: 42.5,
                    legend: None,
                }],
                ..QueryResult::default()
            }),
            ..PanelResult::default()
        },
        PanelResult {
            panel_id: "disk".into(),
            panel_title: "Utilisation disques".into(),
            state: PanelState::Success,
            result: Some(QueryResult {
                kind: QueryResultKind::Vector,
                samples: vec![PrometheusSample {
                    metric: "disk".into(),
                    labels: BTreeMap::from([("mountpoint".into(), "/".into())]),
                    timestamp: now,
                    value: 71.3,
                    legend: None,
                }],
                ..QueryResult::default()
            }),
            ..PanelResult::default()
        },
        PanelResult {
            panel_id: "modes".into(),
            panel_title: "CPU par mode".into(),
            state: PanelState::Success,
            result: Some(QueryResult {
                kind: QueryResultKind::Matrix,
                series: vec![
                    PrometheusSeries {
                        metric: "cpu".into(),
                        labels: BTreeMap::from([("mode".into(), "user".into())]),
                        points: [10.0, 14.5, 19.2]
                            .iter()
                            .enumerate()
                            .map(|(index, value)| SeriesPoint {
                                timestamp: now + chrono::Duration::seconds(index as i64 * 60),
                                value: *value,
                            })
                            .collect(),
                        legend: None,
                    },
                    PrometheusSeries {
                        metric: "cpu".into(),
                        labels: BTreeMap::from([("mode".into(), "system".into())]),
                        points: [2.0, 3.0, 4.0]
                            .iter()
                            .enumerate()
                            .map(|(index, value)| SeriesPoint {
                                timestamp: now + chrono::Duration::seconds(index as i64 * 60),
                                value: *value,
                            })
                            .collect(),
                        legend: None,
                    },
                ],
                ..QueryResult::default()
            }),
            ..PanelResult::default()
        },
    ];

    let mut app = sample_app();
    app.set_dashboards(vec![dashboard]);
    app.handle_key(key(KeyCode::Char('6')));
    app.set_dashboard_results(results);
    let text = render(&app, 140, 42);
    assert!(text.contains("Node Exporter"), "{text}");
    assert!(text.contains("[1/1]"), "{text}");
    assert!(text.contains("CPU utilisé"), "{text}");
    assert!(text.contains("42.5%"), "{text}");
    assert!(text.contains("Utilisation disques"), "{text}");
    assert!(text.contains("71.3%"), "{text}");
    assert!(text.contains("CPU par mode"), "{text}");
    assert!(text.contains("user"), "{text}");
    assert!(text.contains("19.2%"), "{text}");
    assert!(text.contains('█'), "{text}");
}

#[test]
fn help_overlay_and_pause_indicator() {
    let mut app = sample_app();
    app.handle_key(key(KeyCode::Char('?')));
    let help = render(&app, 120, 36);
    assert!(help.contains("Help · keyboard shortcuts"));
    assert!(help.contains("Toggle this help"));
    app.handle_key(key(KeyCode::Esc));
    let normal = render(&app, 120, 36);
    assert!(!normal.contains("Help · keyboard shortcuts"));
    assert!(!normal.contains("[PAUSED]"));

    app.handle_key(key(KeyCode::Char('p')));
    let paused = render(&app, 120, 36);
    assert!(paused.contains("[PAUSED]"));
    assert!(paused.contains("paused"));
    app.handle_key(key(KeyCode::Char('p')));
    assert!(!render(&app, 120, 36).contains("[PAUSED]"));
}

#[test]
fn collector_error_is_visible() {
    let mut app = sample_app();
    app.record_outcomes(vec![CollectionOutcome {
        collector_id: "system".into(),
        result: Err(AppError::collector("system", "sensor failure")),
    }]);
    let text = render(&app, 120, 36);
    assert!(text.contains("[ERROR]"));
    assert!(text.contains("Error:"));
    assert!(text.contains("sensor failure"));
    assert!(!text.contains("test-host") || text.contains("ERROR"));
}

#[test]
fn stale_data_indicator_is_visible() {
    let mut app = sample_app();
    app.last_update = Some(Utc::now() - chrono::Duration::seconds(60));
    let text = render(&app, 120, 36);
    assert!(text.contains("[STALE]"));
    assert!(text.contains("STALE: last successful update"));
}

#[test]
fn waiting_and_empty_process_states() {
    let mut app = App::with_collectors(
        Config::default(),
        None,
        true,
        CollectorRegistry::new(),
        None,
    );
    let waiting = render(&app, 120, 36);
    assert!(waiting.contains("Waiting for first collection"));
    assert!(waiting.contains("loading host"));

    let snapshot = snapshot();
    app.record_outcomes(vec![CollectionOutcome {
        collector_id: "system".into(),
        result: Ok(vec![MetricSample::gauge(
            "system.cpu.usage",
            1.0,
            Utc::now(),
            "system",
        )]),
    }]);
    app.ingest_snapshot(snapshot, vec![]);
    app.handle_key(key(KeyCode::Char('4')));
    let empty = render(&app, 120, 36);
    assert!(empty.contains("No processes were reported"));
    assert!(empty.contains("0 processes"));
}

#[test]
fn ascii_fallback_and_light_theme_render() {
    let mut app = sample_app();
    app.config.app.unicode = false;
    app.config.app.theme = Theme::Light;
    let text = render(&app, 120, 36);
    assert!(text.contains("test-host"));
    assert!(!text.contains('█'));
    assert!(!text.contains('░'));
    assert!(text.contains('#') || text.contains('-'));
}

#[test]
fn focus_cycling_and_scrolling_update_highlight() {
    let mut app = sample_app();
    app.handle_key(key(KeyCode::Tab));
    app.handle_key(key(KeyCode::Tab));
    let text = render(&app, 120, 36);
    assert!(text.contains("Tab: focus panels"));
    app.handle_key(key(KeyCode::Char('2')));
    app.handle_key(key(KeyCode::Down));
    app.handle_key(key(KeyCode::Down));
    app.handle_key(key(KeyCode::Up));
    let system = render(&app, 120, 36);
    assert!(system.contains("CPU · per-core"));
}

#[test]
fn docker_live_logs_pane_tails_selected_container() {
    let mut app = sample_app();
    app.handle_key(key(KeyCode::Char('5')));
    let (id, name) = app
        .selected_container()
        .map(|container| (container.id.clone(), container.name.clone()))
        .unwrap();
    assert!(app.begin_docker_live_logs(&id, &name));
    app.finish_docker_live_logs(
        &id,
        Ok(vec![
            ContainerLog {
                stream: "stdout".into(),
                message: "live request served".into(),
            },
            ContainerLog {
                stream: "stderr".into(),
                message: "live error line".into(),
            },
        ]),
    );
    let text = render(&app, 140, 36);
    assert!(text.contains(&format!("Logs · {name} · live")), "{text}");
    assert!(text.contains("live request served"), "{text}");
    assert!(text.contains("live error line"), "{text}");

    // Tab focuses the log pane; arrows scroll it and Esc returns to the table.
    app.handle_key(key(KeyCode::Tab));
    assert_eq!(app.focus, 1);
    app.handle_key(key(KeyCode::Up));
    assert_eq!(app.log_scroll, 1);
    app.handle_key(key(KeyCode::End));
    assert_eq!(app.log_scroll, 0);
    app.handle_key(key(KeyCode::Esc));
    assert_eq!(app.focus, 0);

    // A different container resets the pane.
    app.handle_key(key(KeyCode::Down));
    let (next_id, next_name) = app
        .selected_container()
        .map(|container| (container.id.clone(), container.name.clone()))
        .unwrap();
    assert!(app.begin_docker_live_logs(&next_id, &next_name));
    assert!(app.docker_live_logs.is_empty());
    app.finish_docker_live_logs(
        &id,
        Ok(vec![ContainerLog {
            stream: "stdout".into(),
            message: "stale response".into(),
        }]),
    );
    assert!(app.docker_live_logs.is_empty());
}

#[test]
fn dashboard_view_locks_when_datasource_is_disconnected() {
    let mut app = sample_app();
    let panel = DashboardPanel {
        id: "cpu".into(),
        title: "CPU".into(),
        description: None,
        kind: PanelKind::Stat,
        compatibility: PanelCompatibility {
            level: CompatibilityLevel::Supported,
            grafana_type: "stat".into(),
            notes: vec![],
        },
        grid: GridPos {
            x: 0,
            y: 0,
            w: 12,
            h: 6,
        },
        unit: Some("percent".into()),
        decimals: Some(1),
        datasource: Some("prom".into()),
        datasource_ref: None,
        targets: vec![PanelTarget {
            ref_id: "A".into(),
            expr: "up".into(),
            legend: None,
            instant: false,
            unit: None,
            hidden: false,
            datasource: None,
            range: None,
            step: None,
        }],
        thresholds: vec![],
        legends: vec![],
        value_mappings: vec![],
        transformations: vec![],
        unsupported: vec![],
        repeat: None,
        text: None,
        requires_configuration: false,
        styling: devop_loss::dashboard::PanelStyling::default(),
    };
    let dashboard = Dashboard {
        name: "node".into(),
        title: "Node Exporter".into(),
        description: String::new(),
        uid: None,
        source: DashboardSource::Grafana,
        imported_at: Utc::now(),
        time_range: DashboardTimeRange::default(),
        refresh: None,
        variables: vec![],
        panels: vec![panel],
        datasource_mappings: BTreeMap::new(),
        original: None,
    };
    app.set_dashboards(vec![dashboard]);
    app.handle_key(key(KeyCode::Char('6')));
    app.set_dashboard_results(vec![PanelResult {
        panel_id: "cpu".into(),
        panel_title: "CPU".into(),
        state: PanelState::Success,
        result: Some(QueryResult {
            kind: QueryResultKind::Vector,
            samples: vec![PrometheusSample {
                metric: "up".into(),
                labels: BTreeMap::new(),
                timestamp: Utc::now(),
                value: 1.0,
                legend: None,
            }],
            ..QueryResult::default()
        }),
        ..PanelResult::default()
    }]);
    app.set_connectivity(BTreeMap::from([("prom".to_string(), false)]));
    let locked = render(&app, 140, 42);
    assert!(locked.contains("Dashboard locked"), "{locked}");
    assert!(locked.contains("not connected"), "{locked}");
    assert!(locked.contains("devop-loss connect"), "{locked}");
    assert!(!locked.contains("1.0%"), "{locked}");

    app.set_connectivity(BTreeMap::from([("prom".to_string(), true)]));
    let unlocked = render(&app, 140, 42);
    assert!(!unlocked.contains("Dashboard locked"), "{unlocked}");
    assert!(unlocked.contains("1.0%"), "{unlocked}");
}
