//! Non-interactive handlers for datasources, exporters, queries and dashboards.

use std::collections::BTreeMap;
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};

use chrono::Utc;
use serde::Serialize;
use serde_json::{Value, json};

use crate::app::App;
use crate::cli::{
    Cli, Command, DashboardCommand, DashboardExportArgs, DashboardGenerateCliArgs,
    DashboardImportArgs, DashboardPanelArgs, DatasourceAddArgs, DatasourceCommand, ExporterAddArgs,
    ExporterCommand, OutputFormat,
};
use crate::config::{Config, HumanDuration, resolve_config_path, save_config};
use crate::core::{AppError, EXIT_OK};
use crate::dashboard::{
    Dashboard, DashboardStore, LoadedDashboards, execute_dashboard, execute_panel, load_dashboards,
    populate_query_variables, render_dashboard_text, render_panel_detail, render_panel_section,
    resolve_dashboard_dir, slugify,
};
use crate::datasources::config::{
    AuthConfig, AuthType, DatasourceConfig, DatasourceType, ExporterConfig, TlsConfig,
};
use crate::datasources::connection::{
    self, mark_connected, mark_disconnected, state_path_for_config,
};
use crate::datasources::registry::{DatasourceRegistry, DatasourceSummary, ResolvedDatasource};
use crate::format::{format_sparkline, format_value, truncate};
use crate::integrations::IntegrationError;
use crate::integrations::exporters::{ExporterAdapterInfo, ExporterRegistry, ScrapeOutcome};
use crate::integrations::grafana::{
    COMPATIBILITY_MATRIX, ExportFormat, ImportOptions, ImportReport, export_dashboard,
    generate_commands, generate_script, import_grafana_file,
};
use crate::integrations::prometheus::{
    QueryResult, QueryResultKind, TimeRange, parse_step, parse_time,
};
use crate::tui;

const SCHEMA_VERSION: u32 = 1;

fn output_json<T: Serialize>(value: &T) -> Result<(), AppError> {
    let text = serde_json::to_string_pretty(value)
        .map_err(|err| AppError::Other(format!("cannot serialize JSON output: {err}")))?;
    println!("{text}");
    Ok(())
}

fn load_config(cli: &Cli) -> Result<Config, AppError> {
    Ok(Config::load_effective(cli.config.clone())?.config)
}

fn save_config_file(cli: &Cli, config: &Config) -> Result<PathBuf, AppError> {
    let path = resolve_config_path(cli.config.clone());
    save_config(config, &path)?;
    Ok(path)
}

fn datasource_registry(config: &Config) -> DatasourceRegistry {
    DatasourceRegistry::from_config(&config.datasources)
}

fn exporter_registry(config: &Config, datasources: &DatasourceRegistry) -> ExporterRegistry {
    ExporterRegistry::from_config(&config.exporters, datasources)
}

fn non_empty(value: &Option<String>) -> Option<String> {
    value
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

fn parse_header_args(raw: &[String]) -> Result<BTreeMap<String, String>, AppError> {
    let mut headers = BTreeMap::new();
    for item in raw {
        let (key, value) = item.split_once('=').ok_or_else(|| {
            AppError::Config(format!("invalid --header `{item}` (expected KEY=VALUE)"))
        })?;
        let key = key.trim();
        if key.is_empty() {
            return Err(AppError::Config(format!(
                "invalid --header `{item}` (header name is empty)"
            )));
        }
        headers.insert(key.to_string(), value.to_string());
    }
    Ok(headers)
}

#[allow(clippy::too_many_arguments)]
fn build_auth(
    auth_type: Option<&str>,
    username: Option<&str>,
    username_env: Option<&str>,
    password: Option<&str>,
    password_env: Option<&str>,
    token: Option<&str>,
    token_env: Option<&str>,
) -> Result<Option<AuthConfig>, AppError> {
    let trim = |value: Option<&str>| {
        value
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    };
    let has_any = trim(username).is_some()
        || trim(username_env).is_some()
        || trim(password).is_some()
        || trim(password_env).is_some()
        || trim(token).is_some()
        || trim(token_env).is_some();
    let Some(raw_type) = auth_type.map(str::trim).filter(|value| !value.is_empty()) else {
        if has_any {
            return Err(AppError::Config(
                "authentication values were given without --auth-type (use none, basic or bearer)"
                    .into(),
            ));
        }
        return Ok(None);
    };
    let parsed = AuthType::parse(raw_type).map_err(AppError::Config)?;
    if parsed == AuthType::None {
        return Ok(None);
    }
    Ok(Some(AuthConfig {
        auth_type: parsed,
        username: trim(username),
        username_env: trim(username_env),
        password: trim(password),
        password_env: trim(password_env),
        token: trim(token),
        token_env: trim(token_env),
    }))
}

fn prompt_line(label: &str) -> Result<String, AppError> {
    print!("{label}");
    std::io::stdout().flush().map_err(AppError::Io)?;
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    Ok(line.trim().to_string())
}

fn interactive(args_non_interactive: bool) -> bool {
    !args_non_interactive && std::io::stdin().is_terminal()
}

fn parse_duration_arg(
    raw: Option<&str>,
    fallback: HumanDuration,
    flag: &str,
) -> Result<HumanDuration, AppError> {
    match raw.map(str::trim).filter(|value| !value.is_empty()) {
        Some(value) => {
            HumanDuration::parse(value).map_err(|err| AppError::Config(format!("{flag}: {err}")))
        }
        None => Ok(fallback),
    }
}

// ---------------------------------------------------------------------------
// Datasources
// ---------------------------------------------------------------------------

pub fn run_datasource(cli: &Cli, command: &DatasourceCommand) -> Result<i32, AppError> {
    match command {
        DatasourceCommand::List => datasource_list(cli),
        DatasourceCommand::Connect(args) => connect_datasource(cli, args),
        DatasourceCommand::Add(args) => datasource_add(cli, args),
        DatasourceCommand::Remove { name } => datasource_remove(cli, name),
        DatasourceCommand::Inspect { name } => datasource_inspect(cli, name),
        DatasourceCommand::Test { name } => datasource_test(cli, name),
        DatasourceCommand::SetDefault { name } => datasource_set_default(cli, name),
    }
}

fn datasource_list(cli: &Cli) -> Result<i32, AppError> {
    let config = load_config(cli)?;
    let registry = datasource_registry(&config);
    let summaries: Vec<DatasourceSummary> = registry
        .datasources()
        .iter()
        .map(ResolvedDatasource::summary)
        .collect();
    let state = connection::load_state(&state_path_for_config(Some(&resolve_config_path(
        cli.config.clone(),
    ))));
    let is_live = |summary: &DatasourceSummary| -> bool {
        state
            .connections
            .get(&summary.name)
            .is_some_and(|info| info.connected && info.url == summary.url)
    };
    match cli.output {
        OutputFormat::Json => {
            let datasources: Vec<Value> = summaries
                .iter()
                .map(|summary| {
                    let mut value = serde_json::to_value(summary).unwrap_or_else(|_| json!({}));
                    if let Some(object) = value.as_object_mut() {
                        object.insert("connected".into(), json!(is_live(summary)));
                    }
                    value
                })
                .collect();
            output_json(&json!({
                "schema_version": SCHEMA_VERSION,
                "default": registry.default_datasource().map(|ds| ds.name.clone()),
                "datasources": datasources,
            }))?;
        }
        OutputFormat::Table => {
            if summaries.is_empty() {
                println!("No datasources configured.");
                println!("Connect one with: devop-loss connect --url http://prometheus:9090");
            } else {
                println!(
                    "{:<22} {:<10} {:<10} {:<8} {:<8} {:<8} {:<9} URL",
                    "NAME", "TYPE", "DEFAULT", "ENABLED", "AUTH", "CREDS", "CONNECTED"
                );
                for summary in &summaries {
                    let auth = summary
                        .auth
                        .as_ref()
                        .map(|auth| auth.auth_type.label())
                        .unwrap_or("none");
                    let creds = if summary.credential_error.is_some() {
                        "missing"
                    } else {
                        "ok"
                    };
                    println!(
                        "{:<22} {:<10} {:<10} {:<8} {:<8} {:<8} {:<9} {}",
                        truncate(&summary.name, 22),
                        summary.ds_type.label(),
                        summary.is_default,
                        summary.enabled,
                        auth,
                        creds,
                        if is_live(summary) { "yes" } else { "no" },
                        truncate(&summary.url, 48)
                    );
                }
                for summary in &summaries {
                    if let Some(error) = &summary.credential_error {
                        eprintln!("warning: datasource `{}`: {error}", summary.name);
                    }
                }
            }
        }
    }
    Ok(EXIT_OK)
}

fn datasource_entry(
    args: &DatasourceAddArgs,
    name: String,
    url: String,
    is_default: bool,
) -> Result<DatasourceConfig, AppError> {
    let ds_type = DatasourceType::parse(&args.ds_type).map_err(AppError::Config)?;
    let timeout = parse_duration_arg(
        args.timeout.as_deref(),
        HumanDuration(std::time::Duration::from_secs(10)),
        "--timeout",
    )?;
    let connect_timeout = parse_duration_arg(
        args.connect_timeout.as_deref(),
        HumanDuration(std::time::Duration::from_secs(5)),
        "--connect-timeout",
    )?;
    let auth = build_auth(
        args.auth_type.as_deref(),
        args.username.as_deref(),
        args.username_env.as_deref(),
        args.password.as_deref(),
        args.password_env.as_deref(),
        None,
        args.token_env.as_deref(),
    )?;
    let headers = parse_header_args(&args.headers)?;
    Ok(DatasourceConfig {
        name,
        ds_type,
        url,
        enabled: !args.disabled,
        is_default,
        access: "proxy".to_string(),
        timeout,
        connect_timeout,
        auth,
        headers,
        tls: TlsConfig {
            ca_file: args.ca_file.clone(),
            insecure_skip_verify: args.insecure_skip_verify,
        },
    })
}

/// Connects a Prometheus datasource: the URL is tested live before anything is
/// saved. On success the datasource becomes the default, the dashboard default
/// datasource is wired to it and dashboards unlock.
pub fn connect_datasource(cli: &Cli, args: &DatasourceAddArgs) -> Result<i32, AppError> {
    if args.disabled {
        return Err(AppError::Config(
            "connect needs an enabled datasource; remove --disabled".into(),
        ));
    }
    let prompt = interactive(args.non_interactive);
    let mut name = non_empty(&args.name);
    let mut url = non_empty(&args.url);
    if prompt && name.is_none() {
        let value = prompt_line("Datasource name [prometheus]: ")?;
        if !value.is_empty() {
            name = Some(value);
        }
    }
    if prompt && url.is_none() {
        let value = prompt_line("Prometheus URL (for example http://prometheus:9090): ")?;
        if !value.is_empty() {
            url = Some(value);
        }
    }
    let name = name.unwrap_or_else(|| "prometheus".to_string());
    let url = url.ok_or_else(|| {
        AppError::Config("missing Prometheus URL (use --url http://host:9090)".into())
    })?;
    let entry = datasource_entry(args, name.clone(), url.clone(), true)?;
    let candidate = ResolvedDatasource::from_config(&entry);
    let api = candidate.api().map_err(|err| {
        AppError::Other(format!(
            "cannot connect to Prometheus at {url}: {err}. Datasource was not saved."
        ))
    })?;
    let health = api.health_check().map_err(|err| {
        AppError::Other(format!(
            "Prometheus is not reachable at {url}: {err}. Datasource was not saved and dashboards stay locked."
        ))
    })?;

    let mut config = load_config(cli)?;
    let existing = config
        .datasources
        .iter()
        .position(|ds| ds.name.trim() == name);
    for datasource in &mut config.datasources {
        datasource.is_default = false;
    }
    match existing {
        Some(index) => config.datasources[index] = entry,
        None => config.datasources.push(entry),
    }
    config.dashboard.datasource = Some(name.clone());
    let known: Vec<String> = config
        .datasources
        .iter()
        .map(|ds| ds.name.trim().to_string())
        .collect();
    for target in config.dashboard.datasource_mappings.values_mut() {
        if !known.iter().any(|known| known == target.trim()) {
            *target = name.clone();
        }
    }
    let path = save_config_file(cli, &config)?;
    mark_connected(
        Some(path.as_path()),
        &name,
        &url,
        health.version.as_deref(),
        health.latency_ms as u64,
    );
    match cli.output {
        OutputFormat::Json => {
            output_json(&json!({
                "schema_version": SCHEMA_VERSION,
                "ok": true,
                "connected": true,
                "name": name,
                "url": url,
                "version": health.version,
                "latency_ms": health.latency_ms,
                "default": true,
                "dashboards_unlocked": true,
                "path": path.display().to_string(),
            }))?;
        }
        OutputFormat::Table => {
            println!("Connected to Prometheus at {url}");
            if let Some(version) = &health.version {
                println!("Version   : {version}");
            }
            println!("Latency   : {} ms", health.latency_ms);
            println!("Datasource: {name} (default, saved in {})", path.display());
            println!("Dashboards are unlocked while this datasource stays reachable.");
        }
    }
    Ok(EXIT_OK)
}

fn datasource_add(cli: &Cli, args: &DatasourceAddArgs) -> Result<i32, AppError> {
    let prompt = interactive(args.non_interactive);
    let mut name = non_empty(&args.name);
    let mut url = non_empty(&args.url);
    if prompt && name.is_none() {
        let value = prompt_line("Datasource name: ")?;
        if !value.is_empty() {
            name = Some(value);
        }
    }
    if prompt && url.is_none() {
        let value = prompt_line("Prometheus URL (for example http://prometheus:9090): ")?;
        if !value.is_empty() {
            url = Some(value);
        }
    }
    let name = name.ok_or_else(|| {
        AppError::Config(
            "missing datasource name (use --name or run in an interactive terminal)".into(),
        )
    })?;
    let url = url.ok_or_else(|| {
        AppError::Config(
            "missing datasource URL (use --url or run in an interactive terminal)".into(),
        )
    })?;
    let config_entry = datasource_entry(args, name.clone(), url, args.default)?;

    let mut config = load_config(cli)?;
    if config.datasources.iter().any(|ds| ds.name.trim() == name) {
        return Err(AppError::Config(format!(
            "datasource `{name}` already exists (remove it first or choose another name)"
        )));
    }
    if config_entry.is_default {
        for existing in &mut config.datasources {
            existing.is_default = false;
        }
    }
    let summary = ResolvedDatasource::from_config(&config_entry).summary();
    config.datasources.push(config_entry);
    let path = save_config_file(cli, &config)?;
    match cli.output {
        OutputFormat::Json => {
            output_json(&json!({
                "schema_version": SCHEMA_VERSION,
                "path": path.display().to_string(),
                "datasource": summary,
            }))?;
        }
        OutputFormat::Table => {
            println!("Datasource `{name}` added to {}", path.display());
        }
    }
    Ok(EXIT_OK)
}

fn datasource_remove(cli: &Cli, name: &str) -> Result<i32, AppError> {
    let mut config = load_config(cli)?;
    let position = config
        .datasources
        .iter()
        .position(|ds| ds.name.trim() == name.trim())
        .ok_or_else(|| AppError::Config(format!("datasource `{name}` not found")))?;
    config.datasources.remove(position);
    if config.dashboard.datasource.as_deref().map(str::trim) == Some(name.trim()) {
        config.dashboard.datasource = None;
    }
    let mut reset_exporters = Vec::new();
    for exporter in &mut config.exporters {
        if exporter
            .managed_by_datasource
            .as_deref()
            .is_some_and(|value| value.trim() == name.trim())
        {
            exporter.managed_by_datasource = None;
            reset_exporters.push(exporter.name.clone());
        }
    }
    let path = save_config_file(cli, &config)?;
    connection::forget(Some(path.as_path()), name);
    match cli.output {
        OutputFormat::Json => {
            output_json(&json!({
                "schema_version": SCHEMA_VERSION,
                "path": path.display().to_string(),
                "removed": name,
                "exporters_switched_to_direct": reset_exporters,
            }))?;
        }
        OutputFormat::Table => {
            println!("Datasource `{name}` removed from {}", path.display());
            for exporter in &reset_exporters {
                println!(
                    "Exporter `{exporter}` now uses direct scraping (managed_by_datasource cleared)."
                );
            }
        }
    }
    Ok(EXIT_OK)
}

fn datasource_inspect(cli: &Cli, name: &str) -> Result<i32, AppError> {
    let config = load_config(cli)?;
    let registry = datasource_registry(&config);
    let datasource = registry
        .get(name)
        .ok_or_else(|| AppError::Other(format!("datasource `{name}` not found")))?;
    let summary = datasource.summary();
    match cli.output {
        OutputFormat::Json => {
            output_json(&json!({
                "schema_version": SCHEMA_VERSION,
                "datasource": summary,
            }))?;
        }
        OutputFormat::Table => {
            println!("Datasource: {}", summary.name);
            println!("Type       : {}", summary.ds_type);
            println!("URL        : {}", summary.url);
            println!("Enabled    : {}", summary.enabled);
            println!("Default    : {}", summary.is_default);
            println!("Access     : {}", summary.access);
            println!(
                "Timeouts   : request {} / connect {}",
                summary.timeout, summary.connect_timeout
            );
            match &summary.auth {
                Some(auth) => {
                    println!("Auth       : {}", auth.auth_type.label());
                    if let Some(username) = &auth.username {
                        println!("Username   : {username}");
                    }
                    if let Some(source) = &auth.secret_source {
                        println!("Secret     : {source}");
                    }
                }
                None => println!("Auth       : none"),
            }
            if !summary.headers.is_empty() {
                println!("Headers    : {}", summary.headers.join(", "));
            }
            println!(
                "TLS        : verify={} ca_file={}",
                !summary.tls_insecure_skip_verify,
                summary.tls_ca_file.as_deref().unwrap_or("system")
            );
            if let Some(error) = &summary.credential_error {
                println!("Credentials: ERROR — {error}");
            }
        }
    }
    Ok(EXIT_OK)
}

fn datasource_test(cli: &Cli, name: &str) -> Result<i32, AppError> {
    let config = load_config(cli)?;
    let registry = datasource_registry(&config);
    let datasource = registry
        .get(name)
        .ok_or_else(|| AppError::Other(format!("datasource `{name}` not found")))?;
    let config_path = resolve_config_path(cli.config.clone());
    let api = match datasource.api() {
        Ok(api) => api,
        Err(err) => {
            let message = err.to_string();
            mark_disconnected(
                Some(config_path.as_path()),
                &datasource.name,
                &datasource.url,
                &message,
            );
            return Err(AppError::Other(format!(
                "datasource `{}` is not connected: {message}",
                datasource.name
            )));
        }
    };
    let health = match api.health_check() {
        Ok(health) => health,
        Err(err) => {
            let message = err.to_string();
            mark_disconnected(
                Some(config_path.as_path()),
                &datasource.name,
                &datasource.url,
                &message,
            );
            return Err(AppError::Other(format!(
                "Prometheus datasource `{}` ({}) is not reachable: {message}",
                datasource.name, datasource.url
            )));
        }
    };
    mark_connected(
        Some(config_path.as_path()),
        &datasource.name,
        &datasource.url,
        health.version.as_deref(),
        health.latency_ms as u64,
    );
    match cli.output {
        OutputFormat::Json => {
            output_json(&json!({
                "schema_version": SCHEMA_VERSION,
                "ok": true,
                "connected": true,
                "name": datasource.name,
                "url": datasource.url,
                "version": health.version,
                "latency_ms": health.latency_ms,
            }))?;
        }
        OutputFormat::Table => {
            println!("Datasource: {} ({})", datasource.name, datasource.url);
            println!("Connection: OK");
            if let Some(version) = &health.version {
                println!("Version   : {version}");
            }
            println!("Latency   : {} ms", health.latency_ms);
        }
    }
    Ok(EXIT_OK)
}

fn datasource_set_default(cli: &Cli, name: &str) -> Result<i32, AppError> {
    let mut config = load_config(cli)?;
    let matches = config
        .datasources
        .iter()
        .any(|ds| ds.name.trim() == name.trim());
    if !matches {
        return Err(AppError::Config(format!("datasource `{name}` not found")));
    }
    for datasource in &mut config.datasources {
        datasource.is_default = datasource.name.trim() == name.trim();
    }
    let path = save_config_file(cli, &config)?;
    match cli.output {
        OutputFormat::Json => {
            output_json(&json!({
                "schema_version": SCHEMA_VERSION,
                "path": path.display().to_string(),
                "default": name,
            }))?;
        }
        OutputFormat::Table => {
            println!("Default datasource set to `{name}` ({})", path.display());
        }
    }
    Ok(EXIT_OK)
}

// ---------------------------------------------------------------------------
// Exporters
// ---------------------------------------------------------------------------

pub fn run_exporter(cli: &Cli, command: &ExporterCommand) -> Result<i32, AppError> {
    match command {
        ExporterCommand::List => exporter_list(cli),
        ExporterCommand::Add(args) => exporter_add(cli, args),
        ExporterCommand::Inspect { name } => exporter_inspect(cli, name),
        ExporterCommand::Test { name, direct } => exporter_scrape(cli, name, *direct, 0, true),
        ExporterCommand::Scrape {
            name,
            direct,
            limit,
        } => exporter_scrape(cli, name, *direct, *limit, false),
    }
}

fn exporter_list(cli: &Cli) -> Result<i32, AppError> {
    let config = load_config(cli)?;
    let datasources = datasource_registry(&config);
    let registry = exporter_registry(&config, &datasources);
    let summaries = registry.list();
    let duplicates = registry.duplicate_targets();
    match cli.output {
        OutputFormat::Json => {
            output_json(&json!({
                "schema_version": SCHEMA_VERSION,
                "exporters": summaries,
                "duplicates": duplicates,
            }))?;
        }
        OutputFormat::Table => {
            if summaries.is_empty() {
                println!("No exporters registered.");
                println!(
                    "Add one with: devop-loss exporter add --name node --url http://host:9100/metrics"
                );
            } else {
                println!(
                    "{:<26} {:<22} {:<10} {:<16} {:<8} URL",
                    "NAME", "TYPE", "MODE", "ADAPTER", "INTERVAL"
                );
                for summary in &summaries {
                    let adapter = summary
                        .adapter
                        .as_ref()
                        .map(|adapter| adapter.id)
                        .unwrap_or("-");
                    let mode = match &summary.managed_by_datasource {
                        Some(datasource) => format!("prometheus:{datasource}"),
                        None => summary.mode.label().to_string(),
                    };
                    println!(
                        "{:<26} {:<22} {:<10} {:<16} {:<8} {}",
                        truncate(&summary.name, 26),
                        truncate(&summary.exporter_type, 22),
                        truncate(&mode, 10),
                        truncate(adapter, 16),
                        summary.scrape_interval,
                        truncate(&summary.url, 48)
                    );
                }
                for (url, names) in &duplicates {
                    eprintln!(
                        "warning: duplicate exporter target {url} configured by: {}",
                        names.join(", ")
                    );
                }
            }
        }
    }
    Ok(EXIT_OK)
}

fn exporter_add(cli: &Cli, args: &ExporterAddArgs) -> Result<i32, AppError> {
    let prompt = interactive(args.non_interactive);
    let mut name = non_empty(&args.name);
    let mut url = non_empty(&args.url);
    if prompt && name.is_none() {
        let value = prompt_line("Exporter name: ")?;
        if !value.is_empty() {
            name = Some(value);
        }
    }
    if prompt && url.is_none() {
        let value = prompt_line("Exporter URL (for example http://192.168.1.10:9100/metrics): ")?;
        if !value.is_empty() {
            url = Some(value);
        }
    }
    let name = name.ok_or_else(|| {
        AppError::Config(
            "missing exporter name (use --name or run in an interactive terminal)".into(),
        )
    })?;
    let url = url.ok_or_else(|| {
        AppError::Config(
            "missing exporter URL (use --url or run in an interactive terminal)".into(),
        )
    })?;
    let scrape_interval = parse_duration_arg(
        args.scrape_interval.as_deref(),
        HumanDuration(std::time::Duration::from_secs(15)),
        "--scrape-interval",
    )?;
    let scrape_timeout = parse_duration_arg(
        args.scrape_timeout.as_deref(),
        HumanDuration(std::time::Duration::from_secs(5)),
        "--scrape-timeout",
    )?;
    let auth = build_auth(
        args.auth_type.as_deref(),
        args.username.as_deref(),
        args.username_env.as_deref(),
        args.password.as_deref(),
        args.password_env.as_deref(),
        None,
        args.token_env.as_deref(),
    )?;
    let headers = parse_header_args(&args.headers)?;
    let entry = ExporterConfig {
        name: name.clone(),
        exporter_type: args.exporter_type.trim().to_string(),
        url,
        enabled: !args.disabled,
        scrape_interval,
        scrape_timeout,
        managed_by_datasource: non_empty(&args.managed_by_datasource),
        auth,
        headers,
        tls: TlsConfig {
            ca_file: args.ca_file.clone(),
            insecure_skip_verify: args.insecure_skip_verify,
        },
    };
    let mut config = load_config(cli)?;
    if config
        .exporters
        .iter()
        .any(|exporter| exporter.name.trim() == name)
    {
        return Err(AppError::Config(format!(
            "exporter `{name}` already exists (remove it from the configuration first or choose another name)"
        )));
    }
    let summary_registry = exporter_registry(
        &Config {
            exporters: vec![entry.clone()],
            ..Config::default()
        },
        &datasource_registry(&config),
    );
    let summary = summary_registry.summary(&name);
    config.exporters.push(entry);
    let path = save_config_file(cli, &config)?;
    match cli.output {
        OutputFormat::Json => {
            output_json(&json!({
                "schema_version": SCHEMA_VERSION,
                "path": path.display().to_string(),
                "exporter": summary,
            }))?;
        }
        OutputFormat::Table => {
            println!("Exporter `{name}` added to {}", path.display());
        }
    }
    Ok(EXIT_OK)
}

fn exporter_inspect(cli: &Cli, name: &str) -> Result<i32, AppError> {
    let config = load_config(cli)?;
    let datasources = datasource_registry(&config);
    let registry = exporter_registry(&config, &datasources);
    let summary = registry
        .summary(name)
        .ok_or_else(|| AppError::Other(format!("exporter `{name}` not found")))?;
    let adapter: Option<ExporterAdapterInfo> = summary.adapter.clone();
    let duplicates: Vec<String> = registry
        .duplicate_targets()
        .into_iter()
        .filter(|(_, names)| names.iter().any(|item| item == name))
        .map(|(url, names)| format!("{url} ({})", names.join(", ")))
        .collect();
    match cli.output {
        OutputFormat::Json => {
            output_json(&json!({
                "schema_version": SCHEMA_VERSION,
                "exporter": summary,
                "adapter": adapter,
                "duplicate_targets": duplicates,
            }))?;
        }
        OutputFormat::Table => {
            println!("Exporter    : {}", summary.name);
            println!("Type        : {}", summary.exporter_type);
            println!("URL         : {}", summary.url);
            println!("Mode        : {}", summary.mode.label());
            if let Some(datasource) = &summary.managed_by_datasource {
                println!("Managed by  : datasource `{datasource}` (direct scrape disabled)");
            }
            println!(
                "Scrape      : interval {} / timeout {}",
                summary.scrape_interval, summary.scrape_timeout
            );
            if let Some(adapter) = &adapter {
                println!("Adapter     : {} ({})", adapter.id, adapter.display_name);
                println!("Description : {}", adapter.description);
                if let Some(port) = adapter.default_port {
                    println!("Default port: {port}");
                }
                println!(
                    "Defaults    : interval {} · endpoint {}",
                    adapter.default_scrape_interval, adapter.metrics_endpoint
                );
                println!("Health check: {}", adapter.health_check);
                println!("Metrics     : {}", adapter.supported_metrics.join(", "));
                println!("Labels      : {}", adapter.labels.join(", "));
                if let Some(template) = adapter.dashboard_template {
                    println!("Dashboard   : {template}");
                }
            }
            if let Some(error) = &summary.credential_error {
                println!("Credentials : ERROR — {error}");
            }
            for duplicate in &duplicates {
                println!("Duplicate   : {duplicate}");
            }
        }
    }
    Ok(EXIT_OK)
}

fn print_scrape_outcome(outcome: &ScrapeOutcome, limit: usize) -> Result<(), AppError> {
    println!(
        "Exporter: {} · adapter: {} ({}) · URL: {}",
        outcome.exporter, outcome.adapter, outcome.adapter_display, outcome.url
    );
    if let Some(error) = &outcome.error {
        println!("Status  : unavailable — {error}");
        return Ok(());
    }
    println!(
        "Status  : reachable (HTTP {}) · {} families · {} samples · {} ms",
        outcome.status.unwrap_or(0),
        outcome.family_count,
        outcome.sample_count,
        outcome.duration_ms
    );
    for warning in &outcome.warnings {
        println!("Warning : {warning}");
    }
    if limit > 0 && !outcome.samples.is_empty() {
        println!("{:<44} {:>12} {:<22} TYPE", "NAME", "VALUE", "LABELS");
        for sample in outcome.samples.iter().take(limit) {
            let labels = sample
                .labels
                .iter()
                .map(|(key, value)| format!("{key}={value}"))
                .collect::<Vec<_>>()
                .join(",");
            println!(
                "{:<44} {:>12} {:<22} {}",
                truncate(&sample.name, 44),
                format_value(sample.value),
                truncate(&labels, 22),
                sample.metric_type.label()
            );
        }
        if outcome.samples.len() > limit {
            println!("... {} more samples", outcome.samples.len() - limit);
        }
    }
    Ok(())
}

fn exporter_scrape(
    cli: &Cli,
    name: &str,
    direct: bool,
    limit: usize,
    test_only: bool,
) -> Result<i32, AppError> {
    let config = load_config(cli)?;
    let datasources = datasource_registry(&config);
    let registry = exporter_registry(&config, &datasources);
    let outcome = registry.scrape(name, direct, &datasources)?;
    match cli.output {
        OutputFormat::Json => {
            #[derive(Serialize)]
            struct Envelope<'a> {
                schema_version: u32,
                #[serde(flatten)]
                outcome: &'a ScrapeOutcome,
            }
            output_json(&Envelope {
                schema_version: SCHEMA_VERSION,
                outcome: &outcome,
            })?;
        }
        OutputFormat::Table => {
            if test_only && outcome.is_success() {
                println!(
                    "Exporter `{name}` is available: adapter {} · {} families · {} samples · {} ms",
                    outcome.adapter,
                    outcome.family_count,
                    outcome.sample_count,
                    outcome.duration_ms
                );
            } else {
                print_scrape_outcome(&outcome, if test_only { 0 } else { limit.max(1) })?;
            }
        }
    }
    if !outcome.is_success() {
        return Err(AppError::Other(format!(
            "exporter `{name}` is unavailable: {}",
            outcome.error.as_deref().unwrap_or("scrape failed")
        )));
    }
    Ok(EXIT_OK)
}

// ---------------------------------------------------------------------------
// Query
// ---------------------------------------------------------------------------

fn series_label(metric: &str, labels: &BTreeMap<String, String>) -> String {
    if labels.is_empty() {
        metric.to_string()
    } else {
        let pairs = labels
            .iter()
            .map(|(key, value)| format!("{key}=\"{value}\""))
            .collect::<Vec<_>>()
            .join(",");
        format!("{metric}{{{pairs}}}")
    }
}

fn query_result_lines(result: &QueryResult) -> Vec<String> {
    let mut lines = Vec::new();
    match result.kind {
        QueryResultKind::Vector => {
            for sample in &result.samples {
                lines.push(format!(
                    "{:<60} {}",
                    truncate(&series_label(&sample.metric, &sample.labels), 60),
                    format_value(sample.value)
                ));
            }
        }
        QueryResultKind::Scalar => {
            if let Some(sample) = result.samples.first() {
                lines.push(format_value(sample.value));
            }
        }
        QueryResultKind::Matrix => {
            for series in &result.series {
                if let Some(last) = series.points.last() {
                    let values: Vec<f64> = series.points.iter().map(|point| point.value).collect();
                    lines.push(format!(
                        "{:<46} {:>12}  {} ({} pts)",
                        truncate(&series_label(&series.metric, &series.labels), 46),
                        format_value(last.value),
                        format_sparkline(&values, true),
                        values.len()
                    ));
                }
            }
        }
        QueryResultKind::String | QueryResultKind::Unknown => {
            if let Some(text) = &result.text {
                lines.extend(text.lines().map(str::to_string));
            }
        }
    }
    if lines.is_empty() {
        lines.push("No data returned".to_string());
    }
    lines
}

fn execute_simple_query(
    registry: &DatasourceRegistry,
    datasource: Option<&str>,
    expr: &str,
) -> Result<(String, QueryResult), AppError> {
    let resolved = registry.resolve(datasource).map_err(AppError::from)?;
    let api = resolved.api().map_err(AppError::from)?;
    let result = api.query(expr, None, None).map_err(AppError::from)?;
    Ok((resolved.name.clone(), result))
}

pub fn run_query(cli: &Cli) -> Result<i32, AppError> {
    let Some(Command::Query {
        datasource,
        expr,
        start,
        end,
        step,
    }) = &cli.command
    else {
        return Err(AppError::Other("not a query command".into()));
    };
    let config = load_config(cli)?;
    let registry = datasource_registry(&config);
    let resolved = registry
        .resolve(datasource.as_deref())
        .map_err(AppError::from)?;
    let api = resolved.api().map_err(AppError::from)?;

    let now = Utc::now();
    let is_range = start.is_some() || end.is_some() || step.is_some();
    let (result, query_type, range_info) = if is_range {
        let start_raw = start.as_deref().ok_or_else(|| {
            AppError::Config("range queries require --start (and optionally --end, --step)".into())
        })?;
        let start_time = parse_time(start_raw, now).map_err(AppError::from)?;
        let end_time = parse_time(end.as_deref().unwrap_or("now"), now).map_err(AppError::from)?;
        if end_time < start_time {
            return Err(AppError::Config("--end must be after --start".into()));
        }
        let step_value = match step {
            Some(step) => parse_step(step).map_err(AppError::from)?,
            None => {
                let seconds = end_time
                    .signed_duration_since(start_time)
                    .num_seconds()
                    .max(60);
                format!("{}s", (seconds / 100).max(1))
            }
        };
        let result = api
            .query_range(expr, start_time, end_time, &step_value, None)
            .map_err(AppError::from)?;
        (result, "range", Some((start_time, end_time, step_value)))
    } else {
        let result = api.query(expr, None, None).map_err(AppError::from)?;
        (result, "instant", None)
    };

    for warning in &result.warnings {
        eprintln!("warning: {warning}");
    }
    match cli.output {
        OutputFormat::Json => {
            #[derive(Serialize)]
            struct Envelope<'a> {
                schema_version: u32,
                datasource: &'a str,
                expr: &'a str,
                query_type: &'static str,
                #[serde(skip_serializing_if = "Option::is_none")]
                range: Option<Value>,
                result: &'a QueryResult,
                normalized_samples: Vec<crate::metrics::MetricSample>,
            }
            let range_value = range_info.as_ref().map(|(start, end, step)| {
                json!({
                    "start": start.to_rfc3339(),
                    "end": end.to_rfc3339(),
                    "step": step,
                })
            });
            let normalized = result.to_metric_samples(&resolved.name, expr);
            output_json(&Envelope {
                schema_version: SCHEMA_VERSION,
                datasource: &resolved.name,
                expr,
                query_type,
                range: range_value,
                result: &result,
                normalized_samples: normalized,
            })?;
        }
        OutputFormat::Table => {
            let range_text = match &range_info {
                Some((start_time, end_time, step_value)) => format!(
                    " · {} → {} step {}",
                    start_time.to_rfc3339(),
                    end_time.to_rfc3339(),
                    step_value
                ),
                None => String::new(),
            };
            if resolved.name.is_empty() {
                println!("Query ({query_type}){range_text}");
            } else {
                println!("Datasource: {} · {query_type}{range_text}", resolved.name);
            }
            for line in query_result_lines(&result) {
                println!("{line}");
            }
        }
    }
    Ok(EXIT_OK)
}

// ---------------------------------------------------------------------------
// Dashboards
// ---------------------------------------------------------------------------

pub fn run_dashboard(
    cli: &Cli,
    command: &DashboardCommand,
    rt: &tokio::runtime::Handle,
) -> Result<i32, AppError> {
    match command {
        DashboardCommand::List => dashboard_list(cli),
        DashboardCommand::Import(args) => dashboard_import(cli, args),
        DashboardCommand::Export(args) => dashboard_export(cli, args),
        DashboardCommand::Open { name } => dashboard_open(cli, name, rt),
        DashboardCommand::Show { name } => dashboard_show(cli, name),
        DashboardCommand::Inspect { name } => dashboard_inspect(cli, name),
        DashboardCommand::GenerateCli(args) => dashboard_generate_cli(cli, args),
        DashboardCommand::Panel(args) => dashboard_panel(cli, args),
    }
}

/// Loads configuration, the datasource registry and dashboards from the
/// dashboard directory (raw Grafana files or native dashboards).
fn configured_dashboards(
    cli: &Cli,
) -> Result<(Config, DatasourceRegistry, LoadedDashboards), AppError> {
    let config = load_config(cli)?;
    let datasources = datasource_registry(&config);
    let loaded = load_dashboards(&config)?;
    Ok((config, datasources, loaded))
}

fn find_dashboard(loaded: &LoadedDashboards, name: &str) -> Result<Dashboard, AppError> {
    let slug = slugify(name);
    loaded
        .dashboards
        .iter()
        .find(|dashboard| {
            dashboard.name == slug
                || dashboard.name.eq_ignore_ascii_case(name)
                || slugify(&dashboard.title) == slug
                || dashboard.title.eq_ignore_ascii_case(name)
        })
        .cloned()
        .ok_or_else(|| {
            let available = loaded
                .dashboards
                .iter()
                .map(|dashboard| dashboard.name.clone())
                .collect::<Vec<_>>()
                .join(", ");
            AppError::Other(format!(
                "dashboard `{name}` not found in {} (available: {})",
                loaded.dir.display(),
                if available.is_empty() {
                    "none".to_string()
                } else {
                    available
                }
            ))
        })
}

fn dashboard_range(dashboard: &Dashboard) -> TimeRange {
    TimeRange::from_grafana(
        &dashboard.time_range.from,
        &dashboard.time_range.to,
        dashboard.refresh.as_deref(),
        Utc::now(),
    )
}

fn dashboard_list(cli: &Cli) -> Result<i32, AppError> {
    let (_, _, loaded) = configured_dashboards(cli)?;
    for warning in &loaded.warnings {
        eprintln!("warning: {warning}");
    }
    let dashboards = &loaded.dashboards;
    match cli.output {
        OutputFormat::Json => {
            let entries: Vec<Value> = dashboards
                .iter()
                .map(|dashboard| {
                    let report = dashboard.compatibility();
                    json!({
                        "name": dashboard.name,
                        "title": dashboard.title,
                        "description": dashboard.description,
                        "uid": dashboard.uid,
                        "source": dashboard.source,
                        "panels": dashboard.panels.len(),
                        "variables": dashboard.variables.len(),
                        "imported_at": dashboard.imported_at,
                        "issues": report.has_issues(),
                    })
                })
                .collect();
            output_json(&json!({
                "schema_version": SCHEMA_VERSION,
                "directory": loaded.dir.display().to_string(),
                "warnings": loaded.warnings,
                "dashboards": entries,
            }))?;
        }
        OutputFormat::Table => {
            if dashboards.is_empty() {
                println!(
                    "No dashboards in {} (set dashboard.dir to change this directory).",
                    loaded.dir.display()
                );
                println!(
                    "Add dashboard JSON files there, or import one with: devop-loss dashboard import ./grafana-dashboard.json"
                );
            } else {
                println!(
                    "{:<26} {:<32} {:<9} {:>7} {:>9} LOCAL",
                    "NAME", "TITLE", "SOURCE", "PANELS", "VARIABLES"
                );
                for dashboard in dashboards {
                    println!(
                        "{:<26} {:<32} {:<9} {:>7} {:>9} {}",
                        truncate(&dashboard.name, 26),
                        truncate(&dashboard.title, 32),
                        match dashboard.source {
                            crate::dashboard::DashboardSource::Grafana => "grafana",
                            crate::dashboard::DashboardSource::Native => "native",
                        },
                        dashboard.panels.len(),
                        dashboard.variables.len(),
                        dashboard.imported_at.format("%Y-%m-%d %H:%M")
                    );
                }
            }
        }
    }
    Ok(EXIT_OK)
}

fn print_import_report(report: &ImportReport, path: Option<&Path>) {
    println!("Dashboard: {} ({})", report.name, report.title);
    if let Some(path) = path {
        println!("Stored   : {}", path.display());
    }
    println!(
        "Panels   : {} total · {} imported · {} partial · {} unsupported",
        report.panels,
        report.imported_panels.len(),
        report.partial_panels.len(),
        report.unsupported_panels.len()
    );
    if !report.variables.is_empty() {
        println!("Variables: {}", report.variables.join(", "));
    }
    if !report.datasource_mappings.is_empty() {
        let mappings: Vec<String> = report
            .datasource_mappings
            .iter()
            .map(|(from, to)| format!("{from} → {to}"))
            .collect();
        println!("Mappings : {}", mappings.join(", "));
    }
    for item in &report.partial_panels {
        println!(
            "  partial   : {} ({}){}",
            item.title,
            item.id,
            format_detail(item)
        );
    }
    for item in &report.unsupported_panels {
        println!("  unsupported: {} ({})", item.title, item.id);
    }
    if !report.unsupported_visualizations.is_empty() {
        println!(
            "Unsupported visualizations: {}",
            report.unsupported_visualizations.join(", ")
        );
    }
    if !report.unsupported_transformations.is_empty() {
        println!(
            "Unsupported transformations: {}",
            report.unsupported_transformations.join(", ")
        );
    }
    if !report.missing_datasources.is_empty() {
        println!(
            "Missing datasources: {} (use --map-datasource <grafana>=<datasource>)",
            report.missing_datasources.join(", ")
        );
    }
    for item in &report.invalid_queries {
        println!(
            "  invalid query: {} ({}){}",
            item.title,
            item.id,
            format_detail(item)
        );
    }
    for reference in &report.unresolved_references {
        println!("  reference : {reference}");
    }
}

fn format_detail(item: &crate::dashboard::PanelRef) -> String {
    item.detail
        .as_ref()
        .map(|detail| format!(" — {detail}"))
        .unwrap_or_default()
}

fn dashboard_import(cli: &Cli, args: &DashboardImportArgs) -> Result<i32, AppError> {
    let config = load_config(cli)?;
    let datasources = datasource_registry(&config);
    let mut mappings = BTreeMap::new();
    for raw in &args.map_datasource {
        let (source, target) = ImportOptions::parse_mapping(raw).map_err(AppError::from)?;
        mappings.insert(source, target);
    }
    let mut options = ImportOptions {
        map_datasources: mappings,
        default_datasource: args.datasource.clone(),
        name: args.name.clone(),
    };
    let (mut dashboard, mut report) =
        import_grafana_file(&args.file, &datasources, &options).map_err(AppError::from)?;
    if interactive(args.non_interactive) && !report.missing_datasources.is_empty() {
        let candidates = datasources.names().join(", ");
        let mut changed = false;
        for label in report.missing_datasources.clone() {
            let answer = prompt_line(&format!(
                "Map Grafana datasource `{label}` to a devop-loss datasource [{candidates}] (empty to skip): "
            ))?;
            if !answer.is_empty() {
                options.map_datasources.insert(label.clone(), answer);
                changed = true;
            }
        }
        if changed {
            let (reimported, reimport_report) =
                import_grafana_file(&args.file, &datasources, &options).map_err(AppError::from)?;
            dashboard = reimported;
            report = reimport_report;
        }
    }
    let store = DashboardStore::new(resolve_dashboard_dir(&config));
    let stored_path = store.save(&dashboard)?;
    match cli.output {
        OutputFormat::Json => {
            output_json(&json!({
                "schema_version": SCHEMA_VERSION,
                "path": stored_path.display().to_string(),
                "report": report,
            }))?;
        }
        OutputFormat::Table => {
            print_import_report(&report, Some(&stored_path));
            println!(
                "\nOpen it in the terminal: devop-loss dashboard open {}",
                dashboard.name
            );
        }
    }
    Ok(EXIT_OK)
}

fn write_output_file(path: &Path, content: &str) -> Result<(), AppError> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .map_err(|err| AppError::Other(format!("cannot create {}: {err}", parent.display())))?;
    }
    std::fs::write(path, content)
        .map_err(|err| AppError::Other(format!("cannot write {}: {err}", path.display())))
}

fn dashboard_export(cli: &Cli, args: &DashboardExportArgs) -> Result<i32, AppError> {
    let (_, _, loaded) = configured_dashboards(cli)?;
    let dashboard = find_dashboard(&loaded, &args.name)?;
    let format = ExportFormat::parse(&args.format).map_err(AppError::from)?;
    let content = export_dashboard(&dashboard, format).map_err(AppError::from)?;
    match &args.output_file {
        Some(path) => {
            write_output_file(path, &content)?;
            match cli.output {
                OutputFormat::Json => {
                    output_json(&json!({
                        "schema_version": SCHEMA_VERSION,
                        "dashboard": dashboard.name,
                        "format": args.format,
                        "path": path.display().to_string(),
                    }))?;
                }
                OutputFormat::Table => {
                    println!(
                        "Exported dashboard `{}` ({}) to {}",
                        dashboard.name,
                        args.format,
                        path.display()
                    );
                }
            }
        }
        None => {
            println!("{content}");
        }
    }
    Ok(EXIT_OK)
}

/// Datasources needed by the query panels of a dashboard.
fn required_datasources(dashboard: &Dashboard) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for panel in &dashboard.panels {
        if panel.kind.needs_query()
            && !panel.visible_targets().is_empty()
            && let Some(name) = &panel.datasource
            && !names.contains(name)
        {
            names.push(name.clone());
        }
    }
    names
}

/// Live connectivity gate: dashboards only run when every required datasource
/// answers a health check right now. Results update the connection state file.
fn ensure_datasources_connected(
    cli: &Cli,
    registry: &DatasourceRegistry,
    names: &[String],
) -> Result<(), AppError> {
    let config_path = resolve_config_path(cli.config.clone());
    for name in names {
        let datasource = registry.get(name).ok_or_else(|| {
            AppError::Config(format!(
                "datasource `{name}` is not configured. Run `devop-loss connect --url http://<prometheus>:9090 --name {name}` first; dashboards stay locked until a datasource is connected."
            ))
        })?;
        if !datasource.enabled {
            return Err(AppError::Config(format!(
                "datasource `{name}` is disabled; enable it before opening dashboards"
            )));
        }
        let api = match datasource.api() {
            Ok(api) => api,
            Err(err) => {
                let message = err.to_string();
                mark_disconnected(
                    Some(config_path.as_path()),
                    &datasource.name,
                    &datasource.url,
                    &message,
                );
                return Err(AppError::Other(format!(
                    "datasource `{name}` is not connected: {message}. Dashboards stay locked."
                )));
            }
        };
        match api.health_check() {
            Ok(health) => mark_connected(
                Some(config_path.as_path()),
                &datasource.name,
                &datasource.url,
                health.version.as_deref(),
                health.latency_ms as u64,
            ),
            Err(err) => {
                let message = err.to_string();
                mark_disconnected(
                    Some(config_path.as_path()),
                    &datasource.name,
                    &datasource.url,
                    &message,
                );
                return Err(AppError::Other(format!(
                    "Prometheus datasource `{name}` ({}) is not reachable: {message}. Dashboards stay locked until the connection test succeeds. Run `devop-loss connect --url {} --name {name}`.",
                    datasource.url, datasource.url
                )));
            }
        }
    }
    Ok(())
}

fn require_dashboard_connected(
    cli: &Cli,
    registry: &DatasourceRegistry,
    dashboard: &Dashboard,
) -> Result<(), AppError> {
    let names = required_datasources(dashboard);
    let has_query_panels = dashboard
        .panels
        .iter()
        .any(|panel| panel.kind.needs_query() && !panel.visible_targets().is_empty());
    if names.is_empty() && has_query_panels {
        return Err(AppError::Config(
            "this dashboard has query panels but no connected datasource. Run `devop-loss connect --url http://<prometheus>:9090` first; JSON dashboards stay locked until a datasource is connected."
                .into(),
        ));
    }
    ensure_datasources_connected(cli, registry, &names)
}

fn dashboard_open(cli: &Cli, name: &str, rt: &tokio::runtime::Handle) -> Result<i32, AppError> {
    let loaded = Config::load_effective(cli.config.clone())?;
    let loaded_dashboards = load_dashboards(&loaded.config)?;
    let slug = slugify(name);
    let index = loaded_dashboards
        .dashboards
        .iter()
        .position(|dashboard| {
            dashboard.name == slug
                || dashboard.name.eq_ignore_ascii_case(name)
                || slugify(&dashboard.title) == slug
                || dashboard.title.eq_ignore_ascii_case(name)
        })
        .ok_or_else(|| {
            AppError::Other(format!(
                "dashboard `{name}` not found in {}; add a JSON file there or import one with `devop-loss dashboard import <file>`",
                loaded_dashboards.dir.display()
            ))
        })?;
    let mut app = App::new(loaded.config, loaded.path, loaded.used_defaults)?;
    app.set_dashboards(loaded_dashboards.dashboards);
    app.open_dashboard_index(index);
    tui::run(app, rt)?;
    Ok(EXIT_OK)
}

fn dashboard_show(cli: &Cli, name: &str) -> Result<i32, AppError> {
    let (_, datasources, loaded) = configured_dashboards(cli)?;
    let dashboard = find_dashboard(&loaded, name)?;
    require_dashboard_connected(cli, &datasources, &dashboard)?;
    let range = dashboard_range(&dashboard);
    let results = execute_dashboard(&datasources, &dashboard, &range, &BTreeMap::new(), None);
    match cli.output {
        OutputFormat::Json => {
            output_json(&json!({
                "schema_version": SCHEMA_VERSION,
                "dashboard": dashboard,
                "results": results,
            }))?;
        }
        OutputFormat::Table => {
            print!("{}", render_dashboard_text(&dashboard, &results, 100, true));
        }
    }
    Ok(EXIT_OK)
}

fn dashboard_inspect(cli: &Cli, name: &str) -> Result<i32, AppError> {
    let (_, _, loaded) = configured_dashboards(cli)?;
    let dashboard = find_dashboard(&loaded, name)?;
    let report = dashboard.compatibility();
    let matrix: Vec<Value> = COMPATIBILITY_MATRIX
        .iter()
        .map(|(grafana, native, status)| {
            json!({"grafana": grafana, "devop_loss": native, "compatibility": status})
        })
        .collect();
    match cli.output {
        OutputFormat::Json => {
            output_json(&json!({
                "schema_version": SCHEMA_VERSION,
                "name": dashboard.name,
                "title": dashboard.title,
                "uid": dashboard.uid,
                "source": dashboard.source,
                "description": dashboard.description,
                "time_range": dashboard.time_range,
                "refresh": dashboard.refresh,
                "variables": dashboard.variables,
                "datasource_mappings": dashboard.datasource_mappings,
                "compatibility": report,
                "compatibility_matrix": matrix,
            }))?;
        }
        OutputFormat::Table => {
            println!("Dashboard : {} ({})", dashboard.title, dashboard.name);
            if let Some(uid) = &dashboard.uid {
                println!("UID       : {uid}");
            }
            println!(
                "Time range: {} → {} · refresh {}",
                dashboard.time_range.from,
                dashboard.time_range.to,
                dashboard.refresh.as_deref().unwrap_or("manual")
            );
            println!(
                "Variables : {}",
                if dashboard.variables.is_empty() {
                    "none".to_string()
                } else {
                    dashboard
                        .variables
                        .iter()
                        .map(|variable| format!("${}", variable.name))
                        .collect::<Vec<_>>()
                        .join(", ")
                }
            );
            print_import_report(
                &ImportReport::from_dashboard(
                    &dashboard,
                    dashboard
                        .panels
                        .iter()
                        .filter_map(|panel| panel.datasource_ref.clone())
                        .collect(),
                    dashboard.datasource_mappings.clone(),
                ),
                None,
            );
            println!("Compatibility matrix:");
            for (grafana, native, status) in COMPATIBILITY_MATRIX {
                println!("  {:<16} → {:<14} {}", grafana, native, status);
            }
        }
    }
    Ok(EXIT_OK)
}

fn dashboard_panel(cli: &Cli, args: &DashboardPanelArgs) -> Result<i32, AppError> {
    let (_, datasources, loaded) = configured_dashboards(cli)?;
    let dashboard = find_dashboard(&loaded, &args.name)?;
    let panel = dashboard.panel(&args.panel).ok_or_else(|| {
        let available = dashboard
            .ordered_panels()
            .into_iter()
            .map(|panel| panel.id.clone())
            .collect::<Vec<_>>()
            .join(", ");
        AppError::Other(format!(
            "panel `{}` not found in dashboard `{}` (panels: {})",
            args.panel, dashboard.name, available
        ))
    })?;
    if args.inspect {
        let detail = render_panel_detail(panel, None);
        match cli.output {
            OutputFormat::Json => {
                output_json(&json!({
                    "schema_version": SCHEMA_VERSION,
                    "dashboard": dashboard.name,
                    "panel": panel,
                    "detail": detail,
                }))?;
            }
            OutputFormat::Table => {
                for line in detail {
                    println!("{line}");
                }
            }
        }
        return Ok(EXIT_OK);
    }
    if panel.kind.needs_query() && !panel.visible_targets().is_empty() {
        match &panel.datasource {
            Some(name) => {
                ensure_datasources_connected(cli, &datasources, std::slice::from_ref(name))?
            }
            None if !panel.requires_configuration => {
                return Err(AppError::Config(
                    "this panel has no connected datasource. Run `devop-loss connect --url http://<prometheus>:9090` first."
                        .into(),
                ));
            }
            None => {}
        }
    }
    let range = dashboard_range(&dashboard);
    let mut resolved_dashboard = dashboard.clone();
    populate_query_variables(
        &datasources,
        &mut resolved_dashboard,
        &BTreeMap::new(),
        None,
    );
    let variables = resolved_dashboard.variable_values(&BTreeMap::new());
    let result = execute_panel(&datasources, &dashboard, panel, &range, &variables, None);
    match cli.output {
        OutputFormat::Json => {
            output_json(&json!({
                "schema_version": SCHEMA_VERSION,
                "dashboard": dashboard.name,
                "panel": panel,
                "result": result,
            }))?;
        }
        OutputFormat::Table => {
            print!("{}", render_panel_section(panel, Some(&result), 100, true));
        }
    }
    if result.state == crate::dashboard::PanelState::Error {
        return Ok(1);
    }
    Ok(EXIT_OK)
}

fn load_generate_target(
    args: &DashboardGenerateCliArgs,
    config: &Config,
    datasources: &DatasourceRegistry,
) -> Result<Dashboard, AppError> {
    let path = Path::new(&args.target);
    if path.is_file() {
        let is_json = path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("json"));
        if !is_json {
            return Err(AppError::Config(format!(
                "{} is not a dashboard JSON file",
                path.display()
            )));
        }
        let options = ImportOptions {
            default_datasource: args.datasource.clone(),
            ..ImportOptions::default()
        };
        let (dashboard, _) =
            import_grafana_file(path, datasources, &options).map_err(AppError::from)?;
        return Ok(dashboard);
    }
    let loaded = load_dashboards(config)?;
    find_dashboard(&loaded, &args.target)
}

fn dashboard_generate_cli(cli: &Cli, args: &DashboardGenerateCliArgs) -> Result<i32, AppError> {
    let config = load_config(cli)?;
    let datasources = datasource_registry(&config);
    let dashboard = load_generate_target(args, &config, &datasources)?;
    let commands = generate_commands(&dashboard);
    let script = generate_script(&dashboard);

    if let Some(path) = &args.output_file {
        write_output_file(path, &script)?;
    }

    let mut executed: Vec<Value> = Vec::new();
    if args.exec {
        if cli.output == OutputFormat::Table {
            println!(
                "Executing {} generated command(s) for dashboard `{}`",
                commands.len(),
                dashboard.name
            );
        }
        for item in &commands {
            if !item.is_query() {
                continue;
            }
            let Some(expr) = item.expr.as_deref() else {
                continue;
            };
            let datasource = item.datasource.as_deref();
            match execute_simple_query(&datasources, datasource, expr) {
                Ok((datasource_name, result)) => {
                    if cli.output == OutputFormat::Table {
                        println!("\n# {} ({})", item.panel_title, datasource_name);
                        println!("{}", item.command);
                        for line in query_result_lines(&result) {
                            println!("{line}");
                        }
                    } else {
                        executed.push(json!({
                            "panel_id": item.panel_id,
                            "panel_title": item.panel_title,
                            "datasource": datasource_name,
                            "expr": expr,
                            "ok": true,
                            "result": result,
                        }));
                    }
                }
                Err(err) => {
                    if cli.output == OutputFormat::Table {
                        eprintln!("error: panel `{}` query failed: {err}", item.panel_id);
                    } else {
                        executed.push(json!({
                            "panel_id": item.panel_id,
                            "panel_title": item.panel_title,
                            "datasource": datasource,
                            "expr": expr,
                            "ok": false,
                            "error": err.to_string(),
                        }));
                    }
                }
            }
        }
    }

    match cli.output {
        OutputFormat::Json => {
            output_json(&json!({
                "schema_version": SCHEMA_VERSION,
                "dashboard": dashboard.name,
                "commands": commands.iter().map(|item| json!({
                    "panel_id": item.panel_id,
                    "panel_title": item.panel_title,
                    "datasource": item.datasource,
                    "expr": item.expr,
                    "command": item.command,
                })).collect::<Vec<_>>(),
                "executed": executed,
                "script_path": args.output_file.as_ref().map(|path| path.display().to_string()),
            }))?;
        }
        OutputFormat::Table => {
            if args.exec {
                if let Some(path) = &args.output_file {
                    println!("\nScript written to {}", path.display());
                }
            } else if let Some(path) = &args.output_file {
                println!(
                    "Generated {} command(s) for dashboard `{}` in {}",
                    commands.len(),
                    dashboard.name,
                    path.display()
                );
            } else {
                print!("{script}");
            }
        }
    }
    Ok(EXIT_OK)
}

/// Helper shared with `commands::run` for `dashboard open`.
pub fn dashboard_is_available() -> bool {
    true
}

#[allow(dead_code)]
fn _unused_pathbuf(_: PathBuf) {}

#[allow(dead_code)]
fn _unused_generated(_: crate::integrations::grafana::GeneratedCommand) {}

#[allow(dead_code)]
fn _unused_integration_error(_: IntegrationError) {}
