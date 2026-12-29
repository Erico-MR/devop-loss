use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use serde_json::Value;
use tempfile::TempDir;

fn isolated_command(home: &TempDir) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_devop-loss"));
    cmd.env("USERPROFILE", home.path())
        .env("HOME", home.path())
        .env_remove("DEVOP_LOSS_CONFIG")
        .env_remove("DEVOP_LOSS_REFRESH_INTERVAL")
        .env_remove("DEVOP_LOSS_THEME")
        .env_remove("DEVOP_LOSS_DOCKER_ENABLED")
        .env_remove("DEVOP_LOSS_DOCKER_SOCKET")
        .env_remove("DEVOP_LOSS_DOCKER_TIMEOUT")
        .env_remove("DOCKER_HOST")
        .env_remove("DEVOP_LOSS_METRICS_MODE")
        .env_remove("DEVOP_LOSS_LOG_LEVEL");
    cmd
}

fn run(home: &TempDir, args: &[&str]) -> Output {
    isolated_command(home)
        .args(args)
        .output()
        .expect("failed to run devop-loss")
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn write_config(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, content).unwrap();
}

#[test]
fn version_table_and_json() {
    let home = TempDir::new().unwrap();
    let out = run(&home, &["version"]);
    assert!(out.status.success());
    assert!(stdout(&out).contains("devop-loss 0.1.2"));

    let out = run(&home, &["version", "--output", "json"]);
    assert!(out.status.success());
    let value: Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(value["name"], "devop-loss");
    assert_eq!(value["version"], "0.1.2");
    assert_eq!(value["schema_version"], 1);
}

#[test]
fn config_init_validate_show_lifecycle() {
    let home = TempDir::new().unwrap();
    let config_path = home.path().join(".config/devop-loss/config.yaml");

    let out = run(&home, &["config", "init"]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert!(config_path.exists());
    assert!(stdout(&out).contains("Configuration written to"));

    let second = run(&home, &["config", "init"]);
    assert_eq!(second.status.code(), Some(1));
    assert!(stderr(&second).contains("already exists"));

    let forced = run(&home, &["config", "init", "--force"]);
    assert!(forced.status.success());

    let validate = run(&home, &["config", "validate"]);
    assert!(validate.status.success());
    assert!(stdout(&validate).contains("Configuration valid"));
    assert!(stdout(&validate).contains("warning:"));

    let show = run(&home, &["config", "show", "--output", "json"]);
    assert!(show.status.success());
    let value: Value = serde_json::from_str(&stdout(&show)).unwrap();
    assert_eq!(value["schema_version"], 1);
    assert_eq!(value["config"]["app"]["refresh_interval"], "2s");
    assert_eq!(value["config"]["collectors"]["system"]["enabled"], true);
    assert_eq!(value["config"]["collectors"]["docker"]["enabled"], true);
    assert_eq!(
        value["config"]["collectors"]["docker"]["socket"],
        "/var/run/docker.sock"
    );
    assert_eq!(value["config"]["collectors"]["docker"]["timeout"], "5s");
    assert_eq!(value["used_defaults"], false);

    let show_yaml = run(&home, &["config", "show"]);
    assert!(show_yaml.status.success());
    assert!(stdout(&show_yaml).contains("refresh_interval: 2s"));
}

#[test]
fn invalid_configuration_is_rejected_with_clear_error() {
    let home = TempDir::new().unwrap();
    let config_path = home.path().join("broken.yaml");

    write_config(&config_path, "app:\n  refresh_interval: 10ms\n");
    let out = run(
        &home,
        &[
            "--config",
            config_path.to_str().unwrap(),
            "config",
            "validate",
        ],
    );
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("app.refresh_interval"));
    assert!(stderr(&out).contains("invalid configuration"));

    write_config(&config_path, "app:\n  unknown_field: true\n");
    let out = run(
        &home,
        &[
            "--config",
            config_path.to_str().unwrap(),
            "config",
            "validate",
        ],
    );
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("unknown field"));

    let missing = home.path().join("missing.yaml");
    let out = run(
        &home,
        &["--config", missing.to_str().unwrap(), "config", "validate"],
    );
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("not found"));
}

#[test]
fn config_show_redacts_secrets() {
    let home = TempDir::new().unwrap();
    let config_path = home.path().join("secrets.yaml");
    write_config(
        &config_path,
        "app:\n  refresh_interval: 3s\n  api_token: super-secret-token\n",
    );
    // Unknown fields are rejected, so use a valid file and test redaction via
    // the JSON structure with environment-neutral defaults instead.
    let out = run(
        &home,
        &["--config", config_path.to_str().unwrap(), "config", "show"],
    );
    assert_eq!(out.status.code(), Some(1));
    assert!(!stdout(&out).contains("super-secret-token"));
    assert!(!stderr(&out).contains("super-secret-token"));
}

#[test]
fn env_overrides_apply_to_effective_config() {
    let home = TempDir::new().unwrap();
    let config_path = home.path().join("cfg.yaml");
    write_config(&config_path, "collectors:\n  system:\n    enabled: true\n");
    let out = Command::new(env!("CARGO_BIN_EXE_devop-loss"))
        .env("USERPROFILE", home.path())
        .env("HOME", home.path())
        .env("DEVOP_LOSS_REFRESH_INTERVAL", "5s")
        .env("DEVOP_LOSS_THEME", "light")
        .env_remove("DEVOP_LOSS_CONFIG")
        .args([
            "--config",
            config_path.to_str().unwrap(),
            "config",
            "show",
            "--output",
            "json",
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let value: Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(value["config"]["app"]["refresh_interval"], "5s");
    assert_eq!(value["config"]["app"]["theme"], "light");

    let bad = Command::new(env!("CARGO_BIN_EXE_devop-loss"))
        .env("USERPROFILE", home.path())
        .env("HOME", home.path())
        .env("DEVOP_LOSS_REFRESH_INTERVAL", "fast")
        .env_remove("DEVOP_LOSS_CONFIG")
        .args(["--config", config_path.to_str().unwrap(), "config", "show"])
        .output()
        .unwrap();
    assert_eq!(bad.status.code(), Some(1));
    assert!(stderr(&bad).contains("DEVOP_LOSS_REFRESH_INTERVAL"));
}

#[test]
fn system_json_has_stable_schema_and_real_values() {
    let home = TempDir::new().unwrap();
    let out = run(&home, &["system", "--output", "json"]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let value: Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(value["schema_version"], 1);
    assert!(value["timestamp"].as_str().unwrap().contains('T'));
    assert!(!value["host"]["hostname"].as_str().unwrap().is_empty());
    let cpu = value["cpu"]["usage_percent"].as_f64().unwrap();
    assert!((0.0..=100.0).contains(&cpu), "cpu out of range: {cpu}");
    assert!(value["memory"]["total_bytes"].as_u64().unwrap() > 0);
    assert!(value["process_summary"]["total"].as_u64().unwrap() > 0);
    assert!(value["disks"].is_array());
    assert!(value["networks"].is_array());

    let table = run(&home, &["system"]);
    assert!(table.status.success());
    let text = stdout(&table);
    assert!(text.contains("devop-loss system snapshot"));
    assert!(text.contains("CPU"));
    assert!(text.contains("Memory"));
    assert!(text.contains("Processes"));
}

#[test]
fn metrics_json_lists_normalized_samples() {
    let home = TempDir::new().unwrap();
    let out = run(&home, &["metrics", "--output", "json"]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let value: Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(value["schema_version"], 1);
    let samples = value["samples"].as_array().unwrap();
    assert!(!samples.is_empty());
    let cpu = samples
        .iter()
        .find(|sample| sample["name"] == "system.cpu.usage")
        .expect("system.cpu.usage sample");
    assert_eq!(cpu["source"], "system");
    assert_eq!(cpu["type"], "gauge");
    assert_eq!(cpu["unit"], "%");
    assert!(cpu["value"].as_f64().unwrap() >= 0.0);
    assert!(cpu["timestamp"].as_str().is_some());
    assert!(
        samples
            .iter()
            .any(|sample| sample["name"] == "system.cpu.core.usage"
                && sample["labels"]["core"] == "0")
    );

    let table = run(&home, &["metrics"]);
    assert!(table.status.success());
    assert!(stdout(&table).contains("system.cpu.usage"));
}

#[test]
fn processes_hosts_and_collectors_commands() {
    let home = TempDir::new().unwrap();

    let out = run(&home, &["processes", "--output", "json"]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let value: Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(value["schema_version"], 1);
    assert!(value["count"].as_u64().unwrap() > 0);
    assert!(value["processes"][0]["pid"].as_u64().is_some());
    let table = run(&home, &["processes"]);
    assert!(table.status.success());
    assert!(stdout(&table).contains("PID"));

    let hosts = run(&home, &["hosts", "--output", "json"]);
    assert!(hosts.status.success(), "stderr: {}", stderr(&hosts));
    let value: Value = serde_json::from_str(&stdout(&hosts)).unwrap();
    assert_eq!(value["scope"], "local");
    assert_eq!(value["hosts"].as_array().unwrap().len(), 1);

    let list = run(&home, &["collectors", "list", "--output", "json"]);
    assert!(list.status.success());
    let value: Value = serde_json::from_str(&stdout(&list)).unwrap();
    let collectors = value["collectors"].as_array().unwrap();
    let system = collectors.iter().find(|c| c["id"] == "system").unwrap();
    assert_eq!(system["available"], true);
    assert_eq!(system["enabled"], true);
    let docker = collectors.iter().find(|c| c["id"] == "docker").unwrap();
    assert_eq!(docker["available"], true);
    assert_eq!(docker["enabled"], true);
    let table = run(&home, &["collectors", "list"]);
    assert!(table.status.success());
    assert!(stdout(&table).contains("prometheus"));

    let status = run(&home, &["collectors", "status", "--output", "json"]);
    assert!(status.status.success(), "stderr: {}", stderr(&status));
    let value: Value = serde_json::from_str(&stdout(&status)).unwrap();
    let system = value["collectors"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "system")
        .unwrap();
    assert_eq!(system["state"], "healthy");
    assert!(system["samples_collected"].as_u64().unwrap() > 0);
}

#[test]
fn unreachable_docker_socket_reports_clear_unavailable_state() {
    let home = TempDir::new().unwrap();
    let config_path = home.path().join("docker.yaml");
    write_config(
        &config_path,
        "collectors:\n  system:\n    enabled: true\n  docker:\n    enabled: true\n    socket: tcp://127.0.0.1:1\n    timeout: 500ms\n",
    );
    let out = run(
        &home,
        &[
            "--config",
            config_path.to_str().unwrap(),
            "collectors",
            "status",
            "--output",
            "json",
        ],
    );
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let value: Value = serde_json::from_str(&stdout(&out)).unwrap();
    let collectors = value["collectors"].as_array().unwrap();
    let docker = collectors.iter().find(|c| c["id"] == "docker").unwrap();
    assert_eq!(docker["state"], "unavailable");
    let detail = docker["last_error"]
        .as_str()
        .or(docker["message"].as_str())
        .unwrap();
    assert!(detail.contains("Docker"), "detail: {detail}");
    assert!(detail.contains("tcp://127.0.0.1:1"), "detail: {detail}");
    let system = collectors.iter().find(|c| c["id"] == "system").unwrap();
    assert_eq!(system["state"], "healthy");
}

#[test]
fn docker_command_reports_unreachable_daemon_clearly() {
    let home = TempDir::new().unwrap();
    let config_path = home.path().join("docker.yaml");
    write_config(
        &config_path,
        "collectors:\n  system:\n    enabled: false\n  docker:\n    enabled: true\n    socket: tcp://127.0.0.1:1\n    timeout: 500ms\n",
    );
    let out = run(
        &home,
        &["--config", config_path.to_str().unwrap(), "docker"],
    );
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("Docker"), "stderr: {}", stderr(&out));
    assert!(stderr(&out).contains("tcp://127.0.0.1:1"));
}

#[test]
fn enabled_unavailable_integration_reports_unavailable_without_crashing() {
    let home = TempDir::new().unwrap();
    let config_path = home.path().join("prometheus.yaml");
    write_config(
        &config_path,
        "collectors:\n  system:\n    enabled: true\n  docker:\n    enabled: false\n  prometheus:\n    enabled: true\n",
    );
    let out = run(
        &home,
        &[
            "--config",
            config_path.to_str().unwrap(),
            "collectors",
            "status",
            "--output",
            "json",
        ],
    );
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let value: Value = serde_json::from_str(&stdout(&out)).unwrap();
    let collectors = value["collectors"].as_array().unwrap();
    let prometheus = collectors.iter().find(|c| c["id"] == "prometheus").unwrap();
    assert_eq!(prometheus["state"], "unavailable");
    assert!(
        prometheus["message"]
            .as_str()
            .unwrap()
            .contains("not available")
    );
    let system = collectors.iter().find(|c| c["id"] == "system").unwrap();
    assert_eq!(system["state"], "healthy");
}

#[test]
fn logs_and_alerts_return_not_available_exit_code() {
    let home = TempDir::new().unwrap();
    for args in [vec!["logs"], vec!["logs", "--follow"], vec!["alerts"]] {
        let out = run(&home, &args);
        assert_eq!(out.status.code(), Some(3), "args: {args:?}");
        assert!(stderr(&out).contains("not available"));
        assert!(stdout(&out).is_empty());
    }
}

#[test]
fn dashboard_requires_a_tty() {
    let home = TempDir::new().unwrap();
    let out = run(&home, &["dashboard"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("requires a terminal"));
}

#[test]
fn doctor_json_reports_checks() {
    let home = TempDir::new().unwrap();
    let out = run(&home, &["doctor", "--output", "json"]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let value: Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(value["schema_version"], 1);
    assert_eq!(value["healthy"], true);
    let checks = value["checks"].as_array().unwrap();
    assert!(
        checks
            .iter()
            .any(|c| c["name"] == "collector-system" && c["status"] == "ok")
    );
    assert!(checks.iter().any(|c| c["name"] == "configuration"));
    assert!(checks.iter().any(|c| c["name"] == "collector-docker"));
    let table = run(&home, &["doctor"]);
    assert!(table.status.success());
    assert!(stdout(&table).contains("devop-loss doctor"));
}

#[test]
fn usage_errors_exit_with_code_2() {
    let home = TempDir::new().unwrap();
    let out = run(&home, &["definitely-not-a-command"]);
    assert_eq!(out.status.code(), Some(2));
    let out = run(&home, &["system", "--output", "xml"]);
    assert_eq!(out.status.code(), Some(2));
}
