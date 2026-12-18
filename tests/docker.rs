use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use serde_json::Value;
use tempfile::TempDir;

struct MockDocker {
    base_url: String,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl MockDocker {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock docker");
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = stop.clone();
        let handle = thread::spawn(move || {
            while !stop_flag.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = handle_request(stream);
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            base_url: format!("tcp://127.0.0.1:{port}"),
            stop,
            handle: Some(handle),
        }
    }
}

impl Drop for MockDocker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn handle_request(mut stream: TcpStream) -> std::io::Result<()> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
    let mut buffer = [0u8; 4096];
    let read = stream.read(&mut buffer)?;
    let request = String::from_utf8_lossy(&buffer[..read]);
    let path = request
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .unwrap_or("/");
    write_response(&mut stream, path)
}

fn write_response(stream: &mut TcpStream, path: &str) -> std::io::Result<()> {
    let json_headers = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\n";
    if path == "/version" {
        return write_json(
            stream,
            json_headers,
            r#"{"Version":"29.9.2","ApiVersion":"1.52"}"#,
        );
    }
    if path.starts_with("/containers/json") {
        return write_json(
            stream,
            json_headers,
            r#"[
              {"Id":"0123456789abcdef0123456789abcdef","Names":["/web"],"Image":"nginx:latest","State":"running","Status":"Up 2 minutes (healthy)","Created":1700000000,"Ports":[{"IP":"0.0.0.0","PrivatePort":80,"PublicPort":8080,"Type":"tcp"}]},
              {"Id":"fedcba9876543210fedcba9876543210","Names":["/db"],"Image":"postgres:16","State":"exited","Status":"Exited (0) 5 minutes ago","Created":1700000000,"Ports":[]}
            ]"#,
        );
    }
    if path == "/containers/0123456789abcdef0123456789abcdef/json" {
        return write_json(
            stream,
            json_headers,
            r#"{"RestartCount":2,"State":{"StartedAt":"2026-01-01T00:00:00Z","Health":{"Status":"healthy"}},"Mounts":[{"Source":"/data","Destination":"/var/www","Type":"bind","RW":false}],"NetworkSettings":{"Networks":{"bridge":{}}},"Config":{"Image":"nginx:1.27"}}"#,
        );
    }
    if path == "/containers/fedcba9876543210fedcba9876543210/json" {
        return write_json(
            stream,
            json_headers,
            r#"{"RestartCount":0,"State":{"StartedAt":"2026-01-01T00:00:00Z"},"Mounts":[],"NetworkSettings":{"Networks":{"bridge":{}}},"Config":{"Image":"postgres:16"}}"#,
        );
    }
    if path == "/containers/0123456789abcdef0123456789abcdef/stats?stream=false" {
        return write_json(
            stream,
            json_headers,
            r#"{
              "cpu_stats":{"cpu_usage":{"total_usage":300},"system_cpu_usage":1000,"online_cpus":2},
              "precpu_stats":{"cpu_usage":{"total_usage":100},"system_cpu_usage":0},
              "memory_stats":{"usage":1000,"limit":4000,"stats":{"total_inactive_file":200}},
              "networks":{"eth0":{"rx_bytes":10,"tx_bytes":20}},
              "blkio_stats":{"io_service_bytes_recursive":[{"op":"read","value":100},{"op":"write","value":50}]},
              "pids_stats":{"current":4}
            }"#,
        );
    }
    if path.starts_with("/containers/web/logs") {
        // Exercise chunked transfer encoding and Docker log multiplexing.
        let mut payload = Vec::new();
        payload.extend_from_slice(&[1, 0, 0, 0, 0, 0, 0, 15]);
        payload.extend_from_slice(b"hello from web\n");
        payload.extend_from_slice(&[2, 0, 0, 0, 0, 0, 0, 10]);
        payload.extend_from_slice(b"warn line\n");
        let head = "HTTP/1.1 200 OK\r\nContent-Type: application/vnd.docker.raw-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
        let body = format!("{:x}\r\n", payload.len());
        stream.write_all(head.as_bytes())?;
        stream.write_all(body.as_bytes())?;
        stream.write_all(&payload)?;
        stream.write_all(b"\r\n0\r\n\r\n")?;
        stream.flush()?;
        return Ok(());
    }
    let body = r#"{"message":"page not found"}"#;
    let head = "HTTP/1.1 404 Not Found\r\nContent-Type: application/json\r\nConnection: close\r\n";
    write_json(stream, head, body)
}

fn write_json(stream: &mut TcpStream, headers: &str, body: &str) -> std::io::Result<()> {
    write!(
        stream,
        "{headers}Content-Length: {}\r\n\r\n{body}",
        body.len()
    )?;
    stream.flush()
}

fn run_cli(home: &TempDir, config: &str, args: &[&str]) -> std::process::Output {
    let config_path = home.path().join("config.yaml");
    fs::write(&config_path, config).unwrap();
    std::process::Command::new(env!("CARGO_BIN_EXE_devop-loss"))
        .env("HOME", home.path())
        .env("USERPROFILE", home.path())
        .env_remove("DEVOP_LOSS_CONFIG")
        .env_remove("DEVOP_LOSS_DOCKER_ENABLED")
        .env_remove("DEVOP_LOSS_DOCKER_SOCKET")
        .env_remove("DEVOP_LOSS_DOCKER_TIMEOUT")
        .env_remove("DOCKER_HOST")
        .env_remove("DEVOP_LOSS_METRICS_MODE")
        .arg("--config")
        .arg(&config_path)
        .args(args)
        .output()
        .expect("run devop-loss")
}

fn docker_config(mock: &MockDocker, system_enabled: bool) -> String {
    format!(
        "collectors:\n  system:\n    enabled: {system_enabled}\n  docker:\n    enabled: true\n    socket: {}\n    timeout: 2s\n",
        mock.base_url
    )
}

#[test]
fn docker_list_json_and_table_from_mock_daemon() {
    let mock = MockDocker::start();
    let home = TempDir::new().unwrap();
    let output = run_cli(
        &home,
        &docker_config(&mock, false),
        &["docker", "--output", "json"],
    );
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["schema_version"], 1);
    assert_eq!(value["endpoint"], mock.base_url);
    assert_eq!(value["daemon_version"], "29.9.2");
    assert_eq!(value["summary"]["total"], 2);
    assert_eq!(value["summary"]["running"], 1);
    assert_eq!(value["summary"]["stopped"], 1);
    let containers = value["containers"].as_array().unwrap();
    assert_eq!(containers.len(), 2);
    let web = containers.iter().find(|c| c["name"] == "web").unwrap();
    assert_eq!(web["state"], "running");
    assert_eq!(web["health"], "healthy");
    assert_eq!(web["cpu_percent"], 40.0);
    assert_eq!(web["memory_used_bytes"], 800);
    assert_eq!(web["memory_limit_bytes"], 4000);
    assert_eq!(web["memory_percent"], 20.0);
    assert_eq!(web["restart_count"], 2);
    assert_eq!(web["network_rx_bytes"], 10);
    assert_eq!(web["block_write_bytes"], 50);
    assert_eq!(web["pids"], 4);
    assert_eq!(web["ports"][0]["public_port"], 8080);
    assert_eq!(web["image"], "nginx:1.27");

    let table = run_cli(&home, &docker_config(&mock, false), &["docker"]);
    assert!(table.status.success());
    let text = String::from_utf8_lossy(&table.stdout);
    assert!(text.contains("devop-loss docker"));
    assert!(text.contains("web"));
    assert!(text.contains("db"));
    assert!(text.contains("8080->80/tcp"));
}

#[test]
fn docker_logs_and_metrics_from_mock_daemon() {
    let mock = MockDocker::start();
    let home = TempDir::new().unwrap();
    let output = run_cli(
        &home,
        &docker_config(&mock, false),
        &[
            "docker", "--logs", "web", "--tail", "10", "--output", "json",
        ],
    );
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["container"], "web");
    assert_eq!(value["count"], 2);
    assert_eq!(value["logs"][0]["stream"], "stdout");
    assert_eq!(value["logs"][0]["message"], "hello from web");
    assert_eq!(value["logs"][1]["stream"], "stderr");
    assert_eq!(value["logs"][1]["message"], "warn line");

    let metrics = run_cli(
        &home,
        &docker_config(&mock, false),
        &["metrics", "--output", "json"],
    );
    assert!(
        metrics.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&metrics.stderr)
    );
    let value: Value = serde_json::from_slice(&metrics.stdout).unwrap();
    let samples = value["samples"].as_array().unwrap();
    let cpu = samples
        .iter()
        .find(|sample| {
            sample["name"] == "docker.container.cpu.usage" && sample["labels"]["name"] == "web"
        })
        .expect("docker cpu sample");
    assert_eq!(cpu["source"], "docker");
    assert_eq!(cpu["value"], 40.0);
    assert!(
        samples
            .iter()
            .any(|sample| sample["name"] == "docker.containers.total" && sample["value"] == 2.0)
    );

    let status = run_cli(
        &home,
        &docker_config(&mock, false),
        &["collectors", "status", "--output", "json"],
    );
    assert!(status.status.success());
    let value: Value = serde_json::from_slice(&status.stdout).unwrap();
    let docker = value["collectors"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == "docker")
        .unwrap();
    assert_eq!(docker["state"], "healthy");
    assert_eq!(docker["last_error"], Value::Null);
}

#[test]
fn docker_logs_unknown_container_reports_api_error() {
    let mock = MockDocker::start();
    let home = TempDir::new().unwrap();
    let output = run_cli(
        &home,
        &docker_config(&mock, false),
        &["docker", "--logs", "nope"],
    );
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("404"), "stderr: {stderr}");
    assert!(stderr.contains("page not found"), "stderr: {stderr}");
}
