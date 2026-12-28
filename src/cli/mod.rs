//! Command-line interface definitions.

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};

#[derive(Debug, Parser, PartialEq, Eq)]
#[command(
    name = "devop-loss",
    version,
    about = "Terminal-first observability and monitoring platform",
    long_about = "devop-loss brings essential observability into your terminal: host health, CPU, memory, disks, network, processes, metrics, logs and alerts. Run `devop-loss` with no arguments to open the interactive dashboard."
)]
pub struct Cli {
    /// Path to the YAML configuration file [env: DEVOP_LOSS_CONFIG]
    #[arg(long, global = true, value_name = "PATH", env = "DEVOP_LOSS_CONFIG")]
    pub config: Option<PathBuf>,

    /// Output format for non-interactive commands
    #[arg(long, global = true, value_enum, default_value_t = OutputFormat::Table)]
    pub output: OutputFormat,

    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum OutputFormat {
    Table,
    Json,
}

#[derive(Debug, Subcommand, PartialEq, Eq)]
pub enum Command {
    /// Launch the interactive terminal dashboard or manage imported dashboards
    Dashboard {
        #[command(subcommand)]
        command: Option<DashboardCommand>,
    },

    /// Show a one-shot system snapshot
    System,

    /// Show current metric samples
    Metrics,

    /// Show the process table
    Processes,

    /// Monitor Docker containers (requires access to the Docker socket)
    Docker {
        /// Show recent logs for a container name or ID instead of the list
        #[arg(long, value_name = "CONTAINER")]
        logs: Option<String>,

        /// Number of log lines to show with --logs
        #[arg(long, default_value_t = 100)]
        tail: usize,
    },

    /// Show host information (local host in this build)
    Hosts,

    /// Follow log sources (not available in this build)
    Logs {
        /// Follow new log entries
        #[arg(long)]
        follow: bool,
    },

    /// Inspect alerts (not available in this build)
    Alerts,

    /// Connect a Prometheus datasource: test it live, save it as default and unlock dashboards
    Connect(DatasourceAddArgs),

    /// Manage Prometheus-compatible datasources
    Datasource {
        #[command(subcommand)]
        command: DatasourceCommand,
    },

    /// Manage Prometheus exporters (discovery, health checks, direct scraping)
    Exporter {
        #[command(subcommand)]
        command: ExporterCommand,
    },

    /// Run a PromQL query against a datasource
    Query {
        /// Datasource name (defaults to the configured default datasource)
        #[arg(long)]
        datasource: Option<String>,

        /// PromQL expression
        #[arg(long)]
        expr: String,

        /// Range start (RFC 3339, Unix seconds, `now` or relative like -15m)
        #[arg(long, allow_hyphen_values = true)]
        start: Option<String>,

        /// Range end (defaults to `now` when --start is used)
        #[arg(long, allow_hyphen_values = true)]
        end: Option<String>,

        /// Range step (duration like 15s or seconds); defaults from the range
        #[arg(long)]
        step: Option<String>,
    },

    /// Inspect collectors
    Collectors {
        #[command(subcommand)]
        command: CollectorsCommand,
    },

    /// Manage configuration
    Config {
        #[command(subcommand)]
        command: ConfigCommand,
    },

    /// Check environment, configuration and collector health
    Doctor,

    /// Print version
    Version,
}

#[derive(Debug, Subcommand, PartialEq, Eq)]
#[allow(clippy::large_enum_variant)]
pub enum DatasourceCommand {
    /// List configured datasources (secrets are never shown)
    List,

    /// Add a datasource (interactive when required arguments are missing)
    Add(DatasourceAddArgs),

    /// Remove a datasource
    Remove {
        /// Datasource name
        name: String,
    },

    /// Test and connect a datasource as default (same as `devop-loss connect`)
    Connect(DatasourceAddArgs),

    /// Show datasource configuration and settings
    Inspect {
        /// Datasource name
        name: String,
    },

    /// Test connection and authentication
    Test {
        /// Datasource name
        name: String,
    },

    /// Mark a datasource as the default
    SetDefault {
        /// Datasource name
        name: String,
    },
}

#[derive(Debug, Clone, Args, PartialEq, Eq)]
pub struct DatasourceAddArgs {
    /// Datasource name
    #[arg(long)]
    pub name: Option<String>,

    /// Datasource type
    #[arg(long = "type", default_value = "prometheus")]
    pub ds_type: String,

    /// Base URL (http:// or https://, custom ports and base paths allowed)
    #[arg(long)]
    pub url: Option<String>,

    /// Authentication: none, basic or bearer
    #[arg(long)]
    pub auth_type: Option<String>,

    /// Basic auth username (prefer --username-env)
    #[arg(long)]
    pub username: Option<String>,

    /// Environment variable holding the basic auth username
    #[arg(long)]
    pub username_env: Option<String>,

    /// Basic auth password (prefer --password-env)
    #[arg(long)]
    pub password: Option<String>,

    /// Environment variable holding the basic auth password
    #[arg(long)]
    pub password_env: Option<String>,

    /// Environment variable holding the bearer token
    #[arg(long)]
    pub token_env: Option<String>,

    /// Custom HTTP header (repeatable, KEY=VALUE)
    #[arg(long = "header", value_name = "KEY=VALUE")]
    pub headers: Vec<String>,

    /// Request timeout (default 10s)
    #[arg(long)]
    pub timeout: Option<String>,

    /// Connection timeout (default 5s)
    #[arg(long)]
    pub connect_timeout: Option<String>,

    /// Custom CA certificate file (PEM)
    #[arg(long)]
    pub ca_file: Option<PathBuf>,

    /// Disable TLS verification (not recommended)
    #[arg(long)]
    pub insecure_skip_verify: bool,

    /// Mark this datasource as the default
    #[arg(long)]
    pub default: bool,

    /// Create the datasource disabled
    #[arg(long)]
    pub disabled: bool,

    /// Do not prompt for missing values
    #[arg(long)]
    pub non_interactive: bool,
}

#[derive(Debug, Subcommand, PartialEq, Eq)]
#[allow(clippy::large_enum_variant)]
pub enum ExporterCommand {
    /// List registered exporters and their collection mode
    List,

    /// Register an exporter endpoint
    Add(ExporterAddArgs),

    /// Inspect an exporter, its adapter and supported metrics
    Inspect {
        /// Exporter name
        name: String,
    },

    /// Check exporter availability and parse its metrics endpoint
    Test {
        /// Exporter name
        name: String,
        /// Scrape even when the exporter is managed by Prometheus
        #[arg(long)]
        direct: bool,
    },

    /// Scrape an exporter and print its metrics
    Scrape {
        /// Exporter name
        name: String,
        /// Scrape even when the exporter is managed by Prometheus
        #[arg(long)]
        direct: bool,
        /// Maximum samples shown in table output
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
}

#[derive(Debug, Clone, Args, PartialEq, Eq)]
pub struct ExporterAddArgs {
    /// Exporter name
    #[arg(long)]
    pub name: Option<String>,

    /// Exporter type (prometheus-exporter, node-exporter, cadvisor, ...)
    #[arg(long = "type", default_value = "prometheus-exporter")]
    pub exporter_type: String,

    /// Metrics endpoint URL
    #[arg(long)]
    pub url: Option<String>,

    /// Scrape interval (default 15s)
    #[arg(long)]
    pub scrape_interval: Option<String>,

    /// Scrape timeout (default 5s)
    #[arg(long)]
    pub scrape_timeout: Option<String>,

    /// Datasource that already scrapes this exporter (avoids duplicate collection)
    #[arg(long)]
    pub managed_by_datasource: Option<String>,

    /// Authentication: none, basic or bearer
    #[arg(long)]
    pub auth_type: Option<String>,

    #[arg(long)]
    pub username: Option<String>,

    #[arg(long)]
    pub username_env: Option<String>,

    #[arg(long)]
    pub password: Option<String>,

    #[arg(long)]
    pub password_env: Option<String>,

    #[arg(long)]
    pub token_env: Option<String>,

    /// Custom HTTP header (repeatable, KEY=VALUE)
    #[arg(long = "header", value_name = "KEY=VALUE")]
    pub headers: Vec<String>,

    /// Custom CA certificate file (PEM)
    #[arg(long)]
    pub ca_file: Option<PathBuf>,

    /// Disable TLS verification (not recommended)
    #[arg(long)]
    pub insecure_skip_verify: bool,

    /// Create the exporter disabled
    #[arg(long)]
    pub disabled: bool,

    /// Do not prompt for missing values
    #[arg(long)]
    pub non_interactive: bool,
}

#[derive(Debug, Subcommand, PartialEq, Eq)]
pub enum DashboardCommand {
    /// List imported dashboards
    List,

    /// Import a Grafana dashboard JSON file
    Import(DashboardImportArgs),

    /// Export a stored dashboard
    Export(DashboardExportArgs),

    /// Open a stored dashboard in the interactive TUI
    Open {
        /// Dashboard name
        name: String,
    },

    /// Render a stored dashboard to plain text
    Show {
        /// Dashboard name
        name: String,
    },

    /// Show the import compatibility report of a stored dashboard
    Inspect {
        /// Dashboard name
        name: String,
    },

    /// Generate devop-loss CLI commands from a stored dashboard or a Grafana JSON file
    GenerateCli(DashboardGenerateCliArgs),

    /// Execute or inspect one panel of a stored dashboard
    Panel(DashboardPanelArgs),
}

#[derive(Debug, Clone, Args, PartialEq, Eq)]
pub struct DashboardImportArgs {
    /// Grafana dashboard JSON file
    pub file: PathBuf,

    /// Map a Grafana datasource UID/name to a devop-loss datasource (repeatable)
    #[arg(long = "map-datasource", value_name = "GRAFANA=DATASOURCE")]
    pub map_datasource: Vec<String>,

    /// Default devop-loss datasource for unmapped references
    #[arg(long)]
    pub datasource: Option<String>,

    /// Override the stored dashboard name
    #[arg(long)]
    pub name: Option<String>,

    /// Never prompt for missing datasource mappings
    #[arg(long)]
    pub non_interactive: bool,
}

#[derive(Debug, Clone, Args, PartialEq, Eq)]
pub struct DashboardExportArgs {
    /// Dashboard name
    pub name: String,

    /// Output format: json (native) or grafana (compatible subset)
    #[arg(long, default_value = "json")]
    pub format: String,

    /// Write the exported document to a file instead of stdout
    #[arg(short = 'o', long = "output-file", value_name = "PATH")]
    pub output_file: Option<PathBuf>,
}

#[derive(Debug, Clone, Args, PartialEq, Eq)]
pub struct DashboardGenerateCliArgs {
    /// Stored dashboard name or path to a Grafana dashboard JSON file
    pub target: String,

    /// Write the shell script to a file instead of stdout
    #[arg(short = 'o', long = "output-file", value_name = "PATH")]
    pub output_file: Option<PathBuf>,

    /// Run every supported query now
    #[arg(long)]
    pub exec: bool,

    /// Default datasource when reading a Grafana JSON file
    #[arg(long)]
    pub datasource: Option<String>,
}

#[derive(Debug, Clone, Args, PartialEq, Eq)]
pub struct DashboardPanelArgs {
    /// Dashboard name
    pub name: String,

    /// Panel slug or title (for example `cpu-usage`)
    pub panel: String,

    /// Show panel metadata and the PromQL expression without executing it
    #[arg(long)]
    pub inspect: bool,
}

#[derive(Debug, Subcommand, PartialEq, Eq)]
pub enum CollectorsCommand {
    /// List known collectors and availability
    List,

    /// Start collectors and print their health
    Status,
}

#[derive(Debug, Subcommand, PartialEq, Eq)]
pub enum ConfigCommand {
    /// Write the default configuration file
    Init {
        /// Overwrite an existing configuration file
        #[arg(long)]
        force: bool,
    },

    /// Validate the configuration file
    Validate,

    /// Print the effective configuration with secrets redacted
    Show,
}

/// Returns true when the parsed command needs an interactive terminal.
pub fn requires_tty(cli: &Cli) -> bool {
    matches!(
        cli.command,
        None | Some(Command::Dashboard { command: None })
            | Some(Command::Dashboard {
                command: Some(DashboardCommand::Open { .. })
            })
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn defaults_to_dashboard() {
        let cli = Cli::try_parse_from(["devop-loss"]).unwrap();
        assert!(cli.command.is_none());
        assert!(requires_tty(&cli));
        assert_eq!(cli.output, OutputFormat::Table);
    }

    #[test]
    fn parses_subcommands() {
        let cli = Cli::try_parse_from(["devop-loss", "dashboard"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Dashboard { command: None })
        ));
        assert!(requires_tty(&cli));
        let cli = Cli::try_parse_from(["devop-loss", "dashboard", "open", "node"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Dashboard {
                command: Some(DashboardCommand::Open { ref name })
            }) if name == "node"
        ));
        assert!(requires_tty(&cli));
        let cli = Cli::try_parse_from(["devop-loss", "dashboard", "list"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Dashboard {
                command: Some(DashboardCommand::List)
            })
        ));
        assert!(!requires_tty(&cli));

        let cli = Cli::try_parse_from(["devop-loss", "system", "--output", "json"]).unwrap();
        assert!(matches!(cli.command, Some(Command::System)));
        assert_eq!(cli.output, OutputFormat::Json);
        assert!(!requires_tty(&cli));

        let cli = Cli::try_parse_from(["devop-loss", "logs", "--follow"]).unwrap();
        assert!(matches!(cli.command, Some(Command::Logs { follow: true })));

        let cli = Cli::try_parse_from(["devop-loss", "collectors", "list"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Collectors {
                command: CollectorsCommand::List
            })
        ));

        let cli = Cli::try_parse_from(["devop-loss", "collectors", "status"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Collectors {
                command: CollectorsCommand::Status
            })
        ));

        let cli = Cli::try_parse_from(["devop-loss", "config", "init", "--force"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Config {
                command: ConfigCommand::Init { force: true }
            })
        ));

        let cli = Cli::try_parse_from(["devop-loss", "config", "validate"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Config {
                command: ConfigCommand::Validate
            })
        ));

        let cli = Cli::try_parse_from(["devop-loss", "config", "show"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Config {
                command: ConfigCommand::Show
            })
        ));

        let cli = Cli::try_parse_from(["devop-loss", "doctor"]).unwrap();
        assert!(matches!(cli.command, Some(Command::Doctor)));

        let cli = Cli::try_parse_from(["devop-loss", "version"]).unwrap();
        assert!(matches!(cli.command, Some(Command::Version)));

        let cli = Cli::try_parse_from(["devop-loss", "hosts"]).unwrap();
        assert!(matches!(cli.command, Some(Command::Hosts)));

        let cli = Cli::try_parse_from(["devop-loss", "alerts"]).unwrap();
        assert!(matches!(cli.command, Some(Command::Alerts)));

        let cli = Cli::try_parse_from(["devop-loss", "docker"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Docker {
                logs: None,
                tail: 100
            })
        ));
        let cli =
            Cli::try_parse_from(["devop-loss", "docker", "--logs", "web", "--tail", "20"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Docker {
                logs: Some(ref name),
                tail: 20
            }) if name == "web"
        ));

        let cli = Cli::try_parse_from(["devop-loss", "metrics", "--output", "json"]).unwrap();
        assert!(matches!(cli.command, Some(Command::Metrics)));
    }

    #[test]
    fn parses_datasource_exporter_query_and_dashboard_commands() {
        let cli = Cli::try_parse_from(["devop-loss", "datasource", "list"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Datasource {
                command: DatasourceCommand::List
            })
        ));

        let cli = Cli::try_parse_from([
            "devop-loss",
            "datasource",
            "add",
            "--name",
            "prod",
            "--url",
            "http://prometheus:9090",
            "--auth-type",
            "bearer",
            "--token-env",
            "PROMETHEUS_TOKEN",
            "--default",
        ])
        .unwrap();
        match cli.command {
            Some(Command::Datasource {
                command: DatasourceCommand::Add(args),
            }) => {
                assert_eq!(args.name.as_deref(), Some("prod"));
                assert_eq!(args.url.as_deref(), Some("http://prometheus:9090"));
                assert_eq!(args.token_env.as_deref(), Some("PROMETHEUS_TOKEN"));
                assert!(args.default);
            }
            other => panic!("unexpected: {other:?}"),
        }

        let cli =
            Cli::try_parse_from(["devop-loss", "datasource", "test", "prometheus-prod"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Datasource {
                command: DatasourceCommand::Test { ref name }
            }) if name == "prometheus-prod"
        ));

        let cli = Cli::try_parse_from([
            "devop-loss",
            "exporter",
            "scrape",
            "node-exporter-production",
            "--direct",
            "--limit",
            "5",
        ])
        .unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Exporter {
                command: ExporterCommand::Scrape { ref name, direct: true, limit: 5 }
            }) if name == "node-exporter-production"
        ));

        let cli = Cli::try_parse_from([
            "devop-loss",
            "query",
            "--datasource",
            "prometheus-prod",
            "--expr",
            "up",
        ])
        .unwrap();
        match cli.command {
            Some(Command::Query {
                datasource,
                expr,
                start,
                end,
                step,
            }) => {
                assert_eq!(datasource.as_deref(), Some("prometheus-prod"));
                assert_eq!(expr, "up");
                assert!(start.is_none() && end.is_none() && step.is_none());
            }
            other => panic!("unexpected: {other:?}"),
        }

        let cli = Cli::try_parse_from([
            "devop-loss",
            "dashboard",
            "import",
            "./grafana-dashboard.json",
            "--map-datasource",
            "grafana-prometheus=prometheus-prod",
        ])
        .unwrap();
        match cli.command {
            Some(Command::Dashboard {
                command: Some(DashboardCommand::Import(args)),
            }) => {
                assert_eq!(args.file.to_string_lossy(), "./grafana-dashboard.json");
                assert_eq!(
                    args.map_datasource,
                    vec!["grafana-prometheus=prometheus-prod"]
                );
            }
            other => panic!("unexpected: {other:?}"),
        }

        let cli = Cli::try_parse_from([
            "devop-loss",
            "dashboard",
            "export",
            "node-exporter",
            "--format",
            "grafana",
            "--output-file",
            "./node.json",
        ])
        .unwrap();
        match cli.command {
            Some(Command::Dashboard {
                command: Some(DashboardCommand::Export(args)),
            }) => {
                assert_eq!(args.name, "node-exporter");
                assert_eq!(args.format, "grafana");
                assert_eq!(args.output_file.unwrap().to_string_lossy(), "./node.json");
            }
            other => panic!("unexpected: {other:?}"),
        }

        let cli = Cli::try_parse_from([
            "devop-loss",
            "dashboard",
            "panel",
            "node-exporter",
            "cpu-usage",
            "--inspect",
        ])
        .unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Dashboard {
                command: Some(DashboardCommand::Panel(DashboardPanelArgs { ref name, ref panel, inspect: true }))
            }) if name == "node-exporter" && panel == "cpu-usage"
        ));

        let cli = Cli::try_parse_from([
            "devop-loss",
            "dashboard",
            "generate-cli",
            "node-exporter",
            "--output-file",
            "./node.sh",
            "--exec",
        ])
        .unwrap();
        match cli.command {
            Some(Command::Dashboard {
                command: Some(DashboardCommand::GenerateCli(args)),
            }) => {
                assert_eq!(args.target, "node-exporter");
                assert_eq!(args.output_file.unwrap().to_string_lossy(), "./node.sh");
                assert!(args.exec);
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn parses_global_config_option() {
        let cli =
            Cli::try_parse_from(["devop-loss", "--config", "/tmp/devop.yaml", "system"]).unwrap();
        assert_eq!(cli.config.unwrap().to_string_lossy(), "/tmp/devop.yaml");
        let cli =
            Cli::try_parse_from(["devop-loss", "config", "show", "--config", "a.yaml"]).unwrap();
        assert_eq!(cli.config.unwrap().to_string_lossy(), "a.yaml");
    }

    #[test]
    fn rejects_unknown_commands_and_outputs() {
        assert!(Cli::try_parse_from(["devop-loss", "unknown"]).is_err());
        assert!(Cli::try_parse_from(["devop-loss", "system", "--output", "xml"]).is_err());
    }
}
