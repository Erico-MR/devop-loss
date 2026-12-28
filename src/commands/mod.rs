//! Non-interactive command handlers.

pub mod observability;

use std::io::IsTerminal;
use std::time::Instant;

use serde::Serialize;
use tokio::runtime::Handle;

use crate::app::App;
use crate::cli::{Cli, CollectorsCommand, Command, ConfigCommand, OutputFormat};
use crate::collectors::docker::{ContainerLog, DockerSnapshot};
use crate::collectors::system::{ProcessInfo, SystemSnapshot};
use crate::collectors::{collector_catalog, register_builtin_collectors};
use crate::config::{Config, init_config, resolve_config_path};
use crate::core::{AppError, Collector, CollectorContext, CollectorHealth, EXIT_ERROR, EXIT_OK};
use crate::format::{format_bytes, format_duration, format_percent, format_rate, truncate};
use crate::metrics::MetricSample;
use crate::tui;

const SCHEMA_VERSION: u32 = 1;

/// Dispatches the parsed CLI command.
pub fn run(cli: Cli, rt: &Handle) -> Result<i32, AppError> {
    match &cli.command {
        None | Some(Command::Dashboard { command: None }) => {
            let loaded = Config::load_effective(cli.config.clone())?;
            let loaded_dashboards = crate::dashboard::load_dashboards(&loaded.config)?;
            for warning in &loaded_dashboards.warnings {
                tracing::warn!("dashboard: {warning}");
            }
            let auto_open =
                loaded.config.dashboard.auto_open && !loaded_dashboards.dashboards.is_empty();
            let mut app = App::new(loaded.config, loaded.path, loaded.used_defaults)?;
            app.set_dashboards(loaded_dashboards.dashboards);
            if auto_open {
                app.open_dashboard_index(0);
            }
            if let Some(warning) = loaded_dashboards.warnings.first() {
                app.set_status(format!("Dashboard warning: {warning}"));
            }
            tui::run(app, rt)?;
            Ok(EXIT_OK)
        }
        Some(Command::Dashboard {
            command: Some(command),
        }) => observability::run_dashboard(&cli, command, rt),
        Some(Command::Connect(args)) => observability::connect_datasource(&cli, args),
        Some(Command::Datasource { command }) => observability::run_datasource(&cli, command),
        Some(Command::Exporter { command }) => observability::run_exporter(&cli, command),
        Some(Command::Query { .. }) => observability::run_query(&cli),
        Some(Command::System) => cmd_system(&cli, rt),
        Some(Command::Metrics) => cmd_metrics(&cli, rt),
        Some(Command::Processes) => cmd_processes(&cli, rt),
        Some(Command::Docker { .. }) => cmd_docker(&cli, rt),
        Some(Command::Hosts) => cmd_hosts(&cli, rt),
        Some(Command::Logs { .. }) => Err(AppError::not_available(
            "the `logs` command is not available in this build.",
        )),
        Some(Command::Alerts) => Err(AppError::not_available(
            "the `alerts` command is not available in this build.",
        )),
        Some(Command::Collectors { command }) => match command {
            CollectorsCommand::List => cmd_collectors_list(&cli),
            CollectorsCommand::Status => cmd_collectors_status(&cli, rt),
        },
        Some(Command::Config { command }) => match command {
            ConfigCommand::Init { force } => cmd_config_init(&cli, *force),
            ConfigCommand::Validate => cmd_config_validate(&cli),
            ConfigCommand::Show => cmd_config_show(&cli),
        },
        Some(Command::Doctor) => cmd_doctor(&cli, rt),
        Some(Command::Version) => cmd_version(&cli),
    }
}

fn output_json<T: Serialize>(value: &T) -> Result<(), AppError> {
    let text = serde_json::to_string_pretty(value)
        .map_err(|err| AppError::Other(format!("cannot serialize JSON output: {err}")))?;
    println!("{text}");
    Ok(())
}

fn collect_system_once(
    config: &Config,
    rt: &Handle,
) -> Result<(SystemSnapshot, Vec<ProcessInfo>), AppError> {
    let builtins = register_builtin_collectors(config)?;
    let system = builtins.system.ok_or_else(|| {
        AppError::not_available(
            "system collector is disabled in configuration (collectors.system.enabled=false)",
        )
    })?;
    let ctx = CollectorContext {
        refresh_interval: config.app.refresh_interval.as_duration(),
    };
    rt.block_on(async {
        system.start(ctx).await?;
        let result = system.collect().await;
        let _ = system.stop().await;
        result?;
        let snapshot = system
            .latest_snapshot()
            .ok_or_else(|| AppError::collector("system", "collector returned no snapshot"))?;
        let processes = system.latest_processes();
        Ok((snapshot, processes))
    })
}

fn cmd_system(cli: &Cli, rt: &Handle) -> Result<i32, AppError> {
    let loaded = Config::load_effective(cli.config.clone())?;
    let (snapshot, _processes) = collect_system_once(&loaded.config, rt)?;
    match cli.output {
        OutputFormat::Json => {
            #[derive(Serialize)]
            struct Envelope<'a> {
                schema_version: u32,
                #[serde(flatten)]
                snapshot: &'a SystemSnapshot,
            }
            output_json(&Envelope {
                schema_version: SCHEMA_VERSION,
                snapshot: &snapshot,
            })?;
        }
        OutputFormat::Table => print_system_table(&snapshot),
    }
    Ok(EXIT_OK)
}

fn print_system_table(snapshot: &SystemSnapshot) {
    let host = &snapshot.host;
    println!(
        "devop-loss system snapshot — {} ({})",
        host.hostname,
        host.long_os_version
            .clone()
            .or_else(|| host.os_name.clone())
            .unwrap_or_else(|| "unknown OS".into())
    );
    println!("Timestamp : {}", snapshot.timestamp.to_rfc3339());
    if host.in_container {
        println!("Scope     : container (devop-loss runs in a container)");
        println!(
            "            Host metrics need mounted volumes/namespaces or Prometheus; see docs/operations/docker.md"
        );
    }
    println!(
        "Kernel    : {}",
        host.kernel_version.as_deref().unwrap_or("unknown")
    );
    println!(
        "Arch      : {}",
        host.cpu_arch.as_deref().unwrap_or("unknown")
    );
    println!("Uptime    : {}", format_duration(host.uptime_seconds));
    println!(
        "CPU       : {} ({} logical cores)",
        format_percent(snapshot.cpu.usage_percent),
        snapshot.cpu.core_count
    );
    if !snapshot.cpu.per_core_percent.is_empty() {
        let cores: Vec<String> = snapshot
            .cpu
            .per_core_percent
            .iter()
            .enumerate()
            .map(|(index, usage)| format!("c{index}={}", format_percent(*usage)))
            .collect();
        println!("Per-core  : {}", cores.join(" "));
    }
    println!(
        "Memory    : {} of {} used ({})",
        format_bytes(snapshot.memory.used_bytes),
        format_bytes(snapshot.memory.total_bytes),
        format_percent(snapshot.memory.usage_percent)
    );
    println!(
        "Swap      : {} of {} used ({})",
        format_bytes(snapshot.memory.swap_used_bytes),
        format_bytes(snapshot.memory.swap_total_bytes),
        format_percent(snapshot.memory.swap_usage_percent)
    );
    match snapshot.load_average {
        Some(load) => println!(
            "Load      : {:.2} {:.2} {:.2}",
            load.one, load.five, load.fifteen
        ),
        None => println!("Load      : unavailable on this platform"),
    }
    println!(
        "Processes : {} total, {} running",
        snapshot.process_summary.total, snapshot.process_summary.running
    );
    if snapshot.disks.is_empty() {
        println!("Filesystems : none reported");
    } else {
        println!("Filesystems:");
        for disk in &snapshot.disks {
            println!(
                "  {:<20} {:<10} {:>6} used  {} free / {}  R {}  W {}",
                truncate(&disk.mount_point, 20),
                truncate(&disk.file_system, 10),
                format_percent(disk.usage_percent),
                format_bytes(disk.available_bytes),
                format_bytes(disk.total_bytes),
                format_rate(disk.read_bytes_per_second),
                format_rate(disk.write_bytes_per_second),
            );
        }
    }
    if snapshot.networks.is_empty() {
        println!("Networks    : none reported");
    } else {
        println!("Networks:");
        for network in &snapshot.networks {
            println!(
                "  {:<12} rx {:<12} tx {:<12} total rx {} / tx {}  errors {}",
                truncate(&network.interface, 12),
                format_rate(network.received_bytes_per_second),
                format_rate(network.transmitted_bytes_per_second),
                format_bytes(network.total_received_bytes),
                format_bytes(network.total_transmitted_bytes),
                network.total_errors_on_received,
            );
        }
    }
}

fn cmd_metrics(cli: &Cli, rt: &Handle) -> Result<i32, AppError> {
    let loaded = Config::load_effective(cli.config.clone())?;
    if !loaded.config.metrics.enabled {
        return Err(AppError::not_available(
            "metrics are disabled in configuration (metrics.enabled=false)",
        ));
    }
    let builtins = register_builtin_collectors(&loaded.config)?;
    let ctx = CollectorContext {
        refresh_interval: loaded.config.app.refresh_interval.as_duration(),
    };
    let (outcomes, health) = rt.block_on(async {
        let _ = builtins.registry.start_all(ctx).await;
        let outcomes = builtins.registry.collect_all().await;
        let health = builtins.registry.health_all().await;
        let _ = builtins.registry.stop_all().await;
        (outcomes, health)
    });

    let mut samples: Vec<MetricSample> = Vec::new();
    let mut errors: Vec<String> = Vec::new();
    for outcome in outcomes {
        match outcome.result {
            Ok(mut collected) => samples.append(&mut collected),
            Err(err) => errors.push(err.to_string()),
        }
    }
    for err in &errors {
        eprintln!("warning: {err}");
    }
    if samples.is_empty() && !errors.is_empty() {
        return Err(AppError::Other(errors.join("; ")));
    }
    samples.sort_by(|a, b| a.name.cmp(&b.name));

    match cli.output {
        OutputFormat::Json => {
            #[derive(Serialize)]
            struct Envelope<'a> {
                schema_version: u32,
                timestamp: chrono::DateTime<chrono::Utc>,
                count: usize,
                samples: &'a [MetricSample],
            }
            output_json(&Envelope {
                schema_version: SCHEMA_VERSION,
                timestamp: chrono::Utc::now(),
                count: samples.len(),
                samples: &samples,
            })?;
        }
        OutputFormat::Table => {
            println!(
                "{:<40} {:<12} {:<28} {:<14} TYPE",
                "NAME", "VALUE", "LABELS", "UNIT"
            );
            for sample in &samples {
                let labels = sample
                    .labels
                    .iter()
                    .map(|(k, v)| format!("{k}={v}"))
                    .collect::<Vec<_>>()
                    .join(",");
                println!(
                    "{:<40} {:<12} {:<28} {:<14} {}",
                    sample.name,
                    crate::format::format_value(sample.value),
                    truncate(&labels, 28),
                    sample.unit.as_deref().unwrap_or("-"),
                    sample.metric_type.label()
                );
            }
            if let Some(unhealthy) = health.iter().find(|entry| !entry.is_healthy()) {
                eprintln!(
                    "inactive collector: {} ({})",
                    unhealthy.id,
                    unhealthy.message.as_deref().unwrap_or("not available")
                );
            }
        }
    }
    Ok(EXIT_OK)
}

fn cmd_processes(cli: &Cli, rt: &Handle) -> Result<i32, AppError> {
    let loaded = Config::load_effective(cli.config.clone())?;
    let (snapshot, mut processes) = collect_system_once(&loaded.config, rt)?;
    processes.sort_by(|a, b| {
        b.cpu_usage_percent
            .partial_cmp(&a.cpu_usage_percent)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.pid.cmp(&b.pid))
    });
    match cli.output {
        OutputFormat::Json => {
            #[derive(Serialize)]
            struct Envelope<'a> {
                schema_version: u32,
                timestamp: chrono::DateTime<chrono::Utc>,
                count: usize,
                processes: &'a [ProcessInfo],
            }
            output_json(&Envelope {
                schema_version: SCHEMA_VERSION,
                timestamp: snapshot.timestamp,
                count: processes.len(),
                processes: &processes,
            })?;
        }
        OutputFormat::Table => {
            println!(
                "{:<7} {:<24} {:<14} {:>7} {:>10} {:>7} {:>5} {:<10} {:>9}",
                "PID", "NAME", "USER", "CPU %", "MEM", "MEM %", "THR", "STATE", "TIME"
            );
            for process in &processes {
                println!(
                    "{:<7} {:<24} {:<14} {:>7.1} {:>10} {:>7.1} {:>5} {:<10} {:>9}",
                    process.pid,
                    truncate(&process.name, 24),
                    truncate(process.user.as_deref().unwrap_or("-"), 14),
                    process.cpu_usage_percent,
                    format_bytes(process.memory_bytes),
                    process.memory_percent,
                    process
                        .threads
                        .map(|threads| threads.to_string())
                        .unwrap_or_else(|| "-".into()),
                    truncate(&process.status, 10),
                    format_duration(process.run_time_seconds),
                );
            }
        }
    }
    Ok(EXIT_OK)
}

fn cmd_docker(cli: &Cli, rt: &Handle) -> Result<i32, AppError> {
    let loaded = Config::load_effective(cli.config.clone())?;
    if !loaded.config.collectors.docker.enabled {
        return Err(AppError::not_available(
            "docker collector is disabled in configuration (collectors.docker.enabled=false)",
        ));
    }
    let builtins = register_builtin_collectors(&loaded.config)?;
    let docker = builtins.docker.ok_or_else(|| {
        AppError::not_available("docker collector is unavailable: check collectors.docker.socket")
    })?;
    let ctx = CollectorContext {
        refresh_interval: loaded.config.app.refresh_interval.as_duration(),
    };
    rt.block_on(async {
        docker.start(ctx).await?;
        if let Some(Command::Docker {
            logs: Some(container),
            tail,
        }) = &cli.command
        {
            let logs: Vec<ContainerLog> = docker.fetch_logs(container, *tail).await?;
            let _ = docker.stop().await;
            match cli.output {
                OutputFormat::Json => {
                    #[derive(Serialize)]
                    struct Envelope<'a> {
                        schema_version: u32,
                        container: &'a str,
                        count: usize,
                        logs: &'a [ContainerLog],
                    }
                    output_json(&Envelope {
                        schema_version: SCHEMA_VERSION,
                        container,
                        count: logs.len(),
                        logs: &logs,
                    })?;
                }
                OutputFormat::Table => {
                    if logs.is_empty() {
                        println!("No log lines returned for container {container}.");
                    }
                    for log in &logs {
                        if log.stream == "stderr" {
                            println!("[stderr] {}", log.message);
                        } else {
                            println!("{}", log.message);
                        }
                    }
                }
            }
            return Ok(EXIT_OK);
        }

        let collected = docker.collect().await;
        let _ = docker.stop().await;
        collected?;
        let snapshot = docker
            .latest_snapshot()
            .ok_or_else(|| AppError::collector("docker", "collector returned no snapshot"))?;
        match cli.output {
            OutputFormat::Json => {
                #[derive(Serialize)]
                struct Envelope<'a> {
                    schema_version: u32,
                    #[serde(flatten)]
                    snapshot: &'a DockerSnapshot,
                }
                output_json(&Envelope {
                    schema_version: SCHEMA_VERSION,
                    snapshot: &snapshot,
                })?;
            }
            OutputFormat::Table => print_docker_table(&snapshot),
        }
        Ok(EXIT_OK)
    })
}

fn print_docker_table(snapshot: &DockerSnapshot) {
    let daemon = match (&snapshot.daemon_version, &snapshot.api_version) {
        (Some(version), Some(api)) => format!("Docker {version}, API {api}"),
        (Some(version), None) => format!("Docker {version}"),
        _ => "Docker".to_string(),
    };
    println!("devop-loss docker — {} ({daemon})", snapshot.endpoint);
    let summary = snapshot.summary;
    println!(
        "Containers: {} total · {} running · {} paused · {} restarting · {} stopped · {} unhealthy",
        summary.total,
        summary.running,
        summary.paused,
        summary.restarting,
        summary.stopped,
        summary.unhealthy
    );
    if snapshot.containers.is_empty() {
        println!("No containers found.");
        return;
    }
    println!(
        "{:<24} {:<10} {:<10} {:>6} {:>10} {:>6} {:<22} {:>8} {:<24}",
        "NAME", "STATE", "HEALTH", "CPU %", "MEM", "MEM %", "PORTS", "RESTARTS", "IMAGE"
    );
    for container in &snapshot.containers {
        let ports = if container.ports.is_empty() {
            "-".to_string()
        } else {
            container
                .ports
                .iter()
                .take(2)
                .map(|port| port.label())
                .collect::<Vec<_>>()
                .join(",")
        };
        println!(
            "{:<24} {:<10} {:<10} {:>6.1} {:>10} {:>6.1} {:<22} {:>8} {:<24}",
            truncate(&container.name, 24),
            truncate(&container.state, 10),
            truncate(container.health.as_deref().unwrap_or("-"), 10),
            container.cpu_percent,
            format_bytes(container.memory_used_bytes),
            container.memory_percent,
            truncate(&ports, 22),
            container.restart_count,
            truncate(&container.image, 24)
        );
    }
}

fn cmd_hosts(cli: &Cli, rt: &Handle) -> Result<i32, AppError> {
    let loaded = Config::load_effective(cli.config.clone())?;
    let (snapshot, _processes) = collect_system_once(&loaded.config, rt)?;
    match cli.output {
        OutputFormat::Json => {
            #[derive(Serialize)]
            struct HostEntry<'a> {
                host: &'a crate::collectors::system::HostInfo,
                load_average: Option<crate::collectors::system::LoadAverage>,
                process_summary: crate::collectors::system::ProcessSummary,
            }
            #[derive(Serialize)]
            struct Envelope<'a> {
                schema_version: u32,
                scope: &'static str,
                timestamp: chrono::DateTime<chrono::Utc>,
                hosts: Vec<HostEntry<'a>>,
                note: &'static str,
            }
            output_json(&Envelope {
                schema_version: SCHEMA_VERSION,
                scope: "local",
                timestamp: snapshot.timestamp,
                hosts: vec![HostEntry {
                    host: &snapshot.host,
                    load_average: snapshot.load_average,
                    process_summary: snapshot.process_summary,
                }],
                note: "Remote hosts are not supported in this build; the local host is reported.",
            })?;
        }
        OutputFormat::Table => {
            println!("Hosts (scope: local)");
            let host = &snapshot.host;
            println!(
                "{:<24} {:<28} {:<16} {:<10} {:<12} LOAD",
                "HOST", "OS", "KERNEL", "ARCH", "UPTIME"
            );
            let load = match snapshot.load_average {
                Some(load) => format!("{:.2} {:.2} {:.2}", load.one, load.five, load.fifteen),
                None => "unavailable".to_string(),
            };
            println!(
                "{:<24} {:<28} {:<16} {:<10} {:<12} {}",
                truncate(&host.hostname, 24),
                truncate(
                    host.long_os_version
                        .as_deref()
                        .or(host.os_name.as_deref())
                        .unwrap_or("unknown"),
                    28
                ),
                truncate(host.kernel_version.as_deref().unwrap_or("unknown"), 16),
                truncate(host.cpu_arch.as_deref().unwrap_or("unknown"), 10),
                format_duration(host.uptime_seconds),
                load
            );
            if host.in_container {
                println!(
                    "\nScope: container namespaces (devop-loss runs in a container). Remote hosts and agents are not supported in this build."
                );
                println!(
                    "Host metrics need mounted volumes/namespaces or Prometheus; see docs/operations/docker.md"
                );
            } else {
                println!(
                    "\nScope: local host only. Remote hosts and agents are not supported in this build."
                );
            }
        }
    }
    Ok(EXIT_OK)
}

fn collect_docker_once(config: &Config, rt: &Handle) -> Result<DockerSnapshot, AppError> {
    let builtins = register_builtin_collectors(config)?;
    let docker = builtins.docker.ok_or_else(|| {
        AppError::not_available(
            "docker collector is disabled in configuration (collectors.docker.enabled=false)",
        )
    })?;
    let ctx = CollectorContext {
        refresh_interval: config.app.refresh_interval.as_duration(),
    };
    rt.block_on(async {
        docker.start(ctx).await?;
        let result = docker.collect().await;
        let _ = docker.stop().await;
        result?;
        docker
            .latest_snapshot()
            .ok_or_else(|| AppError::collector("docker", "collector returned no snapshot"))
    })
}

fn cmd_collectors_list(cli: &Cli) -> Result<i32, AppError> {
    let loaded = Config::load_effective(cli.config.clone())?;
    let catalog = collector_catalog(&loaded.config);
    match cli.output {
        OutputFormat::Json => {
            #[derive(Serialize)]
            struct Entry {
                id: &'static str,
                name: &'static str,
                enabled: bool,
                available: bool,
                description: &'static str,
                capabilities: &'static [&'static str],
            }
            #[derive(Serialize)]
            struct Envelope {
                schema_version: u32,
                collectors: Vec<Entry>,
            }
            let entries = catalog
                .iter()
                .map(|entry| Entry {
                    id: entry.entry.id,
                    name: entry.entry.name,
                    enabled: entry.entry.enabled,
                    available: entry.entry.available,
                    description: entry.entry.description,
                    capabilities: entry.capabilities,
                })
                .collect();
            output_json(&Envelope {
                schema_version: SCHEMA_VERSION,
                collectors: entries,
            })?;
        }
        OutputFormat::Table => {
            println!(
                "{:<12} {:<12} {:<8} {:<10} DESCRIPTION",
                "ID", "NAME", "ENABLED", "AVAILABLE"
            );
            for item in &catalog {
                println!(
                    "{:<12} {:<12} {:<8} {:<10} {}",
                    item.entry.id,
                    item.entry.name,
                    item.entry.enabled,
                    item.entry.available,
                    item.entry.description
                );
            }
        }
    }
    Ok(EXIT_OK)
}

fn cmd_collectors_status(cli: &Cli, rt: &Handle) -> Result<i32, AppError> {
    let loaded = Config::load_effective(cli.config.clone())?;
    let builtins = register_builtin_collectors(&loaded.config)?;
    let ctx = CollectorContext {
        refresh_interval: loaded.config.app.refresh_interval.as_duration(),
    };
    let health: Vec<CollectorHealth> = rt.block_on(async {
        let _ = builtins.registry.start_all(ctx).await;
        let _ = builtins.registry.collect_all().await;
        let health = builtins.registry.health_all().await;
        let _ = builtins.registry.stop_all().await;
        health
    });
    match cli.output {
        OutputFormat::Json => {
            #[derive(Serialize)]
            struct Envelope<'a> {
                schema_version: u32,
                collectors: &'a [CollectorHealth],
            }
            output_json(&Envelope {
                schema_version: SCHEMA_VERSION,
                collectors: &health,
            })?;
        }
        OutputFormat::Table => {
            if health.is_empty() {
                println!("No collectors are enabled in configuration.");
            } else {
                println!(
                    "{:<12} {:<12} {:<10} {:<24} DETAIL",
                    "ID", "STATE", "SAMPLES", "LAST SUCCESS"
                );
                for entry in &health {
                    let last = entry
                        .last_success
                        .map(|ts| ts.to_rfc3339())
                        .unwrap_or_else(|| "-".to_string());
                    let detail = entry
                        .last_error
                        .as_deref()
                        .or(entry.message.as_deref())
                        .unwrap_or("-");
                    println!(
                        "{:<12} {:<12} {:<10} {:<24} {}",
                        entry.id,
                        entry.state.label(),
                        entry.samples_collected,
                        last,
                        truncate(detail, 80)
                    );
                }
            }
        }
    }
    Ok(EXIT_OK)
}

fn cmd_config_init(cli: &Cli, force: bool) -> Result<i32, AppError> {
    let path = resolve_config_path(cli.config.clone());
    init_config(&path, force)?;
    match cli.output {
        OutputFormat::Json => {
            #[derive(Serialize)]
            struct Result {
                schema_version: u32,
                path: String,
                written: bool,
            }
            output_json(&Result {
                schema_version: SCHEMA_VERSION,
                path: path.display().to_string(),
                written: true,
            })?;
        }
        OutputFormat::Table => {
            println!("Configuration written to {}", path.display());
        }
    }
    Ok(EXIT_OK)
}

fn cmd_config_validate(cli: &Cli) -> Result<i32, AppError> {
    let loaded = Config::load_effective(cli.config.clone())?;
    let warnings = loaded.config.warnings();
    let path = loaded
        .path
        .as_ref()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "<none>".into());
    match cli.output {
        OutputFormat::Json => {
            #[derive(Serialize)]
            struct Result<'a> {
                schema_version: u32,
                valid: bool,
                path: &'a str,
                used_defaults: bool,
                warnings: &'a [String],
            }
            output_json(&Result {
                schema_version: SCHEMA_VERSION,
                valid: true,
                path: &path,
                used_defaults: loaded.used_defaults,
                warnings: &warnings,
            })?;
        }
        OutputFormat::Table => {
            println!("Configuration valid: {path}");
            println!(
                "Source: {}",
                if loaded.used_defaults {
                    "built-in defaults (no configuration file found)"
                } else {
                    "configuration file"
                }
            );
            for warning in &warnings {
                println!("warning: {warning}");
            }
        }
    }
    Ok(EXIT_OK)
}

fn cmd_config_show(cli: &Cli) -> Result<i32, AppError> {
    let loaded = Config::load_effective(cli.config.clone())?;
    match cli.output {
        OutputFormat::Json => {
            let config_value: serde_json::Value =
                serde_json::from_str(&loaded.config.to_redacted_json()?)
                    .map_err(|err| AppError::Other(format!("cannot encode config: {err}")))?;
            #[derive(Serialize)]
            struct Envelope<'a> {
                schema_version: u32,
                path: &'a str,
                used_defaults: bool,
                config: serde_json::Value,
            }
            let path = loaded
                .path
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default();
            output_json(&Envelope {
                schema_version: SCHEMA_VERSION,
                path: &path,
                used_defaults: loaded.used_defaults,
                config: config_value,
            })?;
        }
        OutputFormat::Table => {
            print!("{}", loaded.config.to_redacted_yaml()?);
        }
    }
    Ok(EXIT_OK)
}

#[derive(Serialize)]
struct DoctorCheck {
    name: &'static str,
    status: &'static str,
    detail: String,
}

fn cmd_doctor(cli: &Cli, rt: &Handle) -> Result<i32, AppError> {
    let mut checks: Vec<DoctorCheck> = Vec::new();
    let loaded = match Config::load_effective(cli.config.clone()) {
        Ok(loaded) => loaded,
        Err(err) => {
            checks.push(DoctorCheck {
                name: "configuration",
                status: "fail",
                detail: err.to_string(),
            });
            return print_doctor(cli, &checks);
        }
    };

    let path = loaded
        .path
        .as_ref()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "<none>".into());
    if loaded.used_defaults {
        checks.push(DoctorCheck {
            name: "configuration",
            status: "warn",
            detail: format!(
                "no configuration file at {path}; using built-in defaults (run `devop-loss config init`)"
            ),
        });
    } else {
        checks.push(DoctorCheck {
            name: "configuration",
            status: "ok",
            detail: format!("loaded configuration from {path}"),
        });
    }
    checks.push(DoctorCheck {
        name: "config-validation",
        status: "ok",
        detail: "configuration passes validation".into(),
    });

    if std::io::stdout().is_terminal() {
        checks.push(DoctorCheck {
            name: "terminal",
            status: "ok",
            detail: "interactive terminal (TTY) detected".into(),
        });
    } else {
        checks.push(DoctorCheck {
            name: "terminal",
            status: "warn",
            detail:
                "stdout is not a TTY; the dashboard requires a TTY (use system/metrics/processes)"
                    .into(),
        });
    }

    if loaded.config.collectors.system.enabled {
        let started = Instant::now();
        match collect_system_once(&loaded.config, rt) {
            Ok((snapshot, _)) => {
                let elapsed_ms = started.elapsed().as_millis();
                checks.push(DoctorCheck {
                    name: "collector-system",
                    status: "ok",
                    detail: format!(
                        "healthy; {} processes collected in {} ms",
                        snapshot.process_summary.total, elapsed_ms
                    ),
                });
                if snapshot.load_average.is_some() {
                    checks.push(DoctorCheck {
                        name: "platform",
                        status: "ok",
                        detail: "load average supported on this platform".into(),
                    });
                } else {
                    checks.push(DoctorCheck {
                        name: "platform",
                        status: "warn",
                        detail: "load average is not available on this platform; load metrics are omitted"
                            .into(),
                    });
                }
            }
            Err(err) => checks.push(DoctorCheck {
                name: "collector-system",
                status: "fail",
                detail: err.to_string(),
            }),
        }
    } else {
        checks.push(DoctorCheck {
            name: "collector-system",
            status: "warn",
            detail: "system collector disabled in configuration".into(),
        });
    }

    if loaded.config.collectors.docker.enabled {
        let started = Instant::now();
        match collect_docker_once(&loaded.config, rt) {
            Ok(snapshot) => {
                let elapsed_ms = started.elapsed().as_millis();
                checks.push(DoctorCheck {
                    name: "collector-docker",
                    status: "ok",
                    detail: format!(
                        "healthy; {} containers ({} running) via {} in {} ms",
                        snapshot.summary.total,
                        snapshot.summary.running,
                        snapshot.endpoint,
                        elapsed_ms
                    ),
                });
            }
            Err(err) => checks.push(DoctorCheck {
                name: "collector-docker",
                status: "warn",
                detail: format!("not available: {err}"),
            }),
        }
    } else {
        checks.push(DoctorCheck {
            name: "collector-docker",
            status: "warn",
            detail: "docker collector disabled in configuration".into(),
        });
    }

    for warning in loaded.config.warnings() {
        checks.push(DoctorCheck {
            name: "config",
            status: "warn",
            detail: warning,
        });
    }

    print_doctor(cli, &checks)
}

fn print_doctor(cli: &Cli, checks: &[DoctorCheck]) -> Result<i32, AppError> {
    let healthy = checks.iter().all(|check| check.status != "fail");
    match cli.output {
        OutputFormat::Json => {
            #[derive(Serialize)]
            struct Envelope<'a> {
                schema_version: u32,
                healthy: bool,
                checks: &'a [DoctorCheck],
            }
            output_json(&Envelope {
                schema_version: SCHEMA_VERSION,
                healthy,
                checks,
            })?;
        }
        OutputFormat::Table => {
            println!("devop-loss doctor");
            for check in checks {
                let tag = match check.status {
                    "ok" => "[ OK ]",
                    "warn" => "[WARN]",
                    _ => "[FAIL]",
                };
                println!("{tag} {:<20} {}", check.name, check.detail);
            }
            println!(
                "\nResult: {}",
                if healthy {
                    "no blocking issue found"
                } else {
                    "blocking issue found"
                }
            );
        }
    }
    Ok(if healthy { EXIT_OK } else { EXIT_ERROR })
}

fn cmd_version(cli: &Cli) -> Result<i32, AppError> {
    match cli.output {
        OutputFormat::Json => {
            #[derive(Serialize)]
            struct Version<'a> {
                name: &'a str,
                version: &'a str,
                schema_version: u32,
            }
            output_json(&Version {
                name: env!("CARGO_PKG_NAME"),
                version: env!("CARGO_PKG_VERSION"),
                schema_version: SCHEMA_VERSION,
            })?;
        }
        OutputFormat::Table => {
            println!("{} {}", env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION"));
        }
    }
    Ok(EXIT_OK)
}
