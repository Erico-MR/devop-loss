//! Command-line interface definitions.

use std::path::PathBuf;

use clap::{Parser, Subcommand, ValueEnum};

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
    /// Launch the interactive dashboard (default)
    Dashboard,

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

    /// Follow log sources (planned, Phase 3)
    Logs {
        /// Follow new log entries
        #[arg(long)]
        follow: bool,
    },

    /// Inspect alerts (planned, Phase 3)
    Alerts,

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
    matches!(cli.command, None | Some(Command::Dashboard))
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
        assert!(matches!(cli.command, Some(Command::Dashboard)));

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
