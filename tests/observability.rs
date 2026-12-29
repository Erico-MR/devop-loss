use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde_json::Value;
use tempfile::TempDir;

const TOKEN: &str = "secret-token-observability-test";

struct MockServer {
    url: String,
    requests: Arc<Mutex<Vec<String>>>,
}

impl MockServer {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock server");
        let addr = listener.local_addr().unwrap();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let captured = Arc::clone(&requests);
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                handle(stream, &captured);
            }
        });
        MockServer {
            url: format!("http://{addr}"),
            requests,
        }
    }

    fn request_contains(&self, needle: &str) -> bool {
        self.requests
            .lock()
            .unwrap()
            .iter()
            .any(|request| request.to_lowercase().contains(&needle.to_lowercase()))
    }
}

fn handle(mut stream: TcpStream, captured: &Arc<Mutex<Vec<String>>>) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(count) => {
                buffer.extend_from_slice(&chunk[..count]);
                if buffer.windows(4).any(|window| window == b"\r\n\r\n") {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    let request = String::from_utf8_lossy(&buffer).into_owned();
    captured.lock().unwrap().push(request.clone());
    let path = request
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .unwrap_or("/");
    let (status, content_type, body) = route(path, request.contains("bad"));
    let reason = if status == 200 { "OK" } else { "Bad Request" };
    let response = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
}

fn route(path: &str, has_bad_query: bool) -> (u16, &'static str, String) {
    if path.starts_with("/metrics") {
        let body = "\
# HELP node_cpu_seconds_total Seconds the CPUs spent in each mode.
# TYPE node_cpu_seconds_total counter
node_cpu_seconds_total{cpu=\"0\",mode=\"idle\"} 123.5
node_cpu_seconds_total{cpu=\"0\",mode=\"user\"} 12.5
# HELP node_memory_MemTotal_bytes Memory information field MemTotal_bytes.
# TYPE node_memory_MemTotal_bytes gauge
node_memory_MemTotal_bytes 1.6e+10
";
        return (200, "text/plain; version=0.0.4", body.to_string());
    }
    if path.starts_with("/api/v1/status/buildinfo") {
        return (
            200,
            "application/json",
            r#"{"status":"success","data":{"version":"2.50.0"}}"#.to_string(),
        );
    }
    if path.starts_with("/api/v1/query_range") {
        return (
            200,
            "application/json",
            r#"{"status":"success","data":{"resultType":"matrix","result":[{"metric":{"instance":"host1","job":"node"},"values":[[1700000000,"1"],[1700000060,"2"]]}]}}"#.to_string(),
        );
    }
    if path.starts_with("/api/v1/query") {
        if has_bad_query {
            return (
                400,
                "application/json",
                r#"{"status":"error","errorType":"bad_data","error":"invalid parameter \"query\": parse error"}"#
                    .to_string(),
            );
        }
        return (
            200,
            "application/json",
            r#"{"status":"success","data":{"resultType":"vector","result":[{"metric":{"instance":"host1","job":"node"},"value":[1700000000,"1"]}]}}"#.to_string(),
        );
    }
    if path.starts_with("/api/v1/labels") {
        return (
            200,
            "application/json",
            r#"{"status":"success","data":["__name__","job"]}"#.to_string(),
        );
    }
    (
        404,
        "application/json",
        r#"{"status":"error","errorType":"not_found","error":"not found"}"#.to_string(),
    )
}

fn base_command(home: &TempDir) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_devop-loss"));
    cmd.env("USERPROFILE", home.path())
        .env("HOME", home.path())
        .current_dir(home.path())
        .env_remove("DEVOP_LOSS_CONFIG")
        .env_remove("DEVOP_LOSS_DASHBOARDS_DIR")
        .env_remove("PROMETHEUS_TOKEN")
        .env_remove("DEVOP_LOSS_LOG_LEVEL");
    cmd
}

fn run(home: &TempDir, args: &[&str]) -> Output {
    base_command(home)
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

fn json_stdout(output: &Output) -> Value {
    serde_json::from_str(&stdout(output)).unwrap_or_else(|err| {
        panic!(
            "invalid JSON output: {err}\nstdout: {}\nstderr: {}",
            stdout(output),
            stderr(output)
        )
    })
}

#[test]
fn prometheus_datasource_query_flow_and_secret_redaction() {
    let server = MockServer::start();
    let home = TempDir::new().unwrap();

    let add = base_command(&home)
        .env("PROMETHEUS_TOKEN", TOKEN)
        .args([
            "datasource",
            "add",
            "--name",
            "prod",
            "--url",
            &server.url,
            "--auth-type",
            "bearer",
            "--token-env",
            "PROMETHEUS_TOKEN",
        ])
        .output()
        .unwrap();
    assert!(add.status.success(), "stderr: {}", stderr(&add));
    assert!(!stdout(&add).contains(TOKEN));

    let list = run(&home, &["datasource", "list", "--output", "json"]);
    assert!(list.status.success(), "stderr: {}", stderr(&list));
    let value = json_stdout(&list);
    let datasources = value["datasources"].as_array().unwrap();
    assert_eq!(datasources.len(), 1);
    assert_eq!(datasources[0]["name"], "prod");
    assert!(!stdout(&list).contains(TOKEN));

    let inspect = base_command(&home)
        .env("PROMETHEUS_TOKEN", TOKEN)
        .args(["datasource", "inspect", "prod", "--output", "json"])
        .output()
        .unwrap();
    assert!(inspect.status.success(), "stderr: {}", stderr(&inspect));
    assert!(!stdout(&inspect).contains(TOKEN));
    assert_eq!(json_stdout(&inspect)["datasource"]["name"], "prod");

    let test = base_command(&home)
        .env("PROMETHEUS_TOKEN", TOKEN)
        .args(["datasource", "test", "prod"])
        .output()
        .unwrap();
    assert!(test.status.success(), "stderr: {}", stderr(&test));
    assert!(
        stdout(&test).contains("Connection: OK"),
        "{}",
        stdout(&test)
    );
    assert!(server.request_contains(&format!("Authorization: Bearer {TOKEN}")));

    let query = base_command(&home)
        .env("PROMETHEUS_TOKEN", TOKEN)
        .args([
            "query",
            "--datasource",
            "prod",
            "--expr",
            "up",
            "--output",
            "json",
        ])
        .output()
        .unwrap();
    assert!(query.status.success(), "stderr: {}", stderr(&query));
    let value = json_stdout(&query);
    assert_eq!(value["query_type"], "instant");
    assert_eq!(value["result"]["kind"], "vector");
    assert_eq!(value["result"]["samples"][0]["value"], 1.0);
    assert!(!value["normalized_samples"].as_array().unwrap().is_empty());
    assert!(!stdout(&query).contains(TOKEN));

    let range = base_command(&home)
        .env("PROMETHEUS_TOKEN", TOKEN)
        .args([
            "query",
            "--datasource",
            "prod",
            "--expr",
            "up",
            "--start",
            "-5m",
            "--step",
            "60s",
            "--output",
            "json",
        ])
        .output()
        .unwrap();
    assert!(range.status.success(), "stderr: {}", stderr(&range));
    let value = json_stdout(&range);
    assert_eq!(value["query_type"], "range");
    assert_eq!(value["result"]["kind"], "matrix");
    assert_eq!(
        value["result"]["series"][0]["points"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    let bad = base_command(&home)
        .env("PROMETHEUS_TOKEN", TOKEN)
        .args([
            "query",
            "--datasource",
            "prod",
            "--expr",
            "bad(",
            "--output",
            "json",
        ])
        .output()
        .unwrap();
    assert!(
        !bad.status.success(),
        "status: {:?}
stdout: {}
stderr: {}",
        bad.status.code(),
        stdout(&bad),
        stderr(&bad)
    );
    assert!(stderr(&bad).contains("bad_data") || stderr(&bad).contains("parse error"));
    assert!(!stderr(&bad).contains(TOKEN));
    assert!(!stdout(&bad).contains(TOKEN));

    // Default datasource selection.
    let set_default = run(&home, &["datasource", "set-default", "prod"]);
    assert!(
        set_default.status.success(),
        "stderr: {}",
        stderr(&set_default)
    );
    let implicit = base_command(&home)
        .env("PROMETHEUS_TOKEN", TOKEN)
        .args(["query", "--expr", "up", "--output", "json"])
        .output()
        .unwrap();
    assert!(implicit.status.success(), "stderr: {}", stderr(&implicit));
    assert_eq!(json_stdout(&implicit)["datasource"], "prod");

    let removed = run(&home, &["datasource", "remove", "prod"]);
    assert!(removed.status.success(), "stderr: {}", stderr(&removed));
    let empty = run(&home, &["datasource", "list", "--output", "json"]);
    assert!(
        json_stdout(&empty)["datasources"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn exporter_registration_scrape_and_managed_by_prometheus() {
    let server = MockServer::start();
    let home = TempDir::new().unwrap();
    let metrics_url = format!("{}/metrics", server.url);

    let ds_add = run(
        &home,
        &["datasource", "add", "--name", "prod", "--url", &server.url],
    );
    assert!(ds_add.status.success(), "stderr: {}", stderr(&ds_add));

    let add = run(
        &home,
        &[
            "exporter",
            "add",
            "--name",
            "node",
            "--type",
            "node-exporter",
            "--url",
            &metrics_url,
        ],
    );
    assert!(add.status.success(), "stderr: {}", stderr(&add));

    let list = run(&home, &["exporter", "list", "--output", "json"]);
    assert!(list.status.success(), "stderr: {}", stderr(&list));
    assert_eq!(json_stdout(&list)["exporters"][0]["name"], "node");

    let inspect = run(&home, &["exporter", "inspect", "node"]);
    assert!(inspect.status.success(), "stderr: {}", stderr(&inspect));
    assert!(stdout(&inspect).contains("node-exporter"));
    assert!(stdout(&inspect).contains("node_cpu_seconds_total"));

    let test = run(&home, &["exporter", "test", "node"]);
    assert!(test.status.success(), "stderr: {}", stderr(&test));
    assert!(stdout(&test).contains("available"), "{}", stdout(&test));

    let scrape = run(&home, &["exporter", "scrape", "node", "--output", "json"]);
    assert!(scrape.status.success(), "stderr: {}", stderr(&scrape));
    let value = json_stdout(&scrape);
    assert_eq!(value["status"], 200);
    assert!(
        value["samples"]
            .as_array()
            .unwrap()
            .iter()
            .any(|sample| sample["name"] == "node_cpu_seconds_total")
    );
    assert_eq!(value["family_count"], 2);

    // Registering an exporter managed by Prometheus must block direct scrapes.
    let managed = run(
        &home,
        &[
            "exporter",
            "add",
            "--name",
            "managed",
            "--url",
            &metrics_url,
            "--managed-by-datasource",
            "prod",
        ],
    );
    assert!(managed.status.success(), "stderr: {}", stderr(&managed));
    let blocked = run(&home, &["exporter", "scrape", "managed"]);
    assert!(!blocked.status.success());
    assert!(
        stderr(&blocked).contains("direct") || stderr(&blocked).contains("managed"),
        "{}",
        stderr(&blocked)
    );
    let forced = run(
        &home,
        &[
            "exporter", "scrape", "managed", "--direct", "--output", "json",
        ],
    );
    assert!(forced.status.success(), "stderr: {}", stderr(&forced));

    // Duplicate target detection.
    let duplicate = run(
        &home,
        &["exporter", "add", "--name", "dup", "--url", &metrics_url],
    );
    let duplicate_text = format!("{}{}", stdout(&duplicate), stderr(&duplicate));
    assert!(
        duplicate.status.success()
            || duplicate_text.contains("duplicate")
            || duplicate_text.contains("already"),
        "{duplicate_text}"
    );

    // Unavailable endpoint reports a scrape error, without crashing.
    let dead = TcpListener::bind("127.0.0.1:0").unwrap();
    let dead_addr = dead.local_addr().unwrap();
    drop(dead);
    let dead_url = format!("http://{dead_addr}/metrics");
    let added = run(
        &home,
        &["exporter", "add", "--name", "dead", "--url", &dead_url],
    );
    assert!(added.status.success(), "stderr: {}", stderr(&added));
    let dead_test = run(&home, &["exporter", "test", "dead"]);
    let dead_text = format!("{}{}", stdout(&dead_test), stderr(&dead_test));
    assert!(
        dead_text.contains("unavailable") || dead_text.to_lowercase().contains("connect"),
        "{dead_text}"
    );
    assert!(!dead_text.contains(TOKEN));
}

#[test]
fn connect_tests_live_saves_default_and_unlocks_dashboards() {
    let server = MockServer::start();
    let home = TempDir::new().unwrap();
    let folder = home.path().join("dashboard");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("node.json"), grafana_fixture()).unwrap();

    // Unreachable URL: nothing is saved and dashboards stay locked.
    let dead = TcpListener::bind("127.0.0.1:0").unwrap();
    let dead_url = format!("http://{}", dead.local_addr().unwrap());
    drop(dead);
    let failed = run(&home, &["connect", "--url", &dead_url, "--name", "prom"]);
    assert!(!failed.status.success());
    let failed_text = format!("{}{}", stdout(&failed), stderr(&failed));
    assert!(
        failed_text.contains("not reachable") || failed_text.to_lowercase().contains("connect"),
        "{failed_text}"
    );
    let config_path = home
        .path()
        .join(".config")
        .join("devop-loss")
        .join("config.yaml");
    assert!(
        !config_path.exists(),
        "failed connect must not write config"
    );
    let locked = run(
        &home,
        &["dashboard", "show", "node-full", "--output", "json"],
    );
    assert!(!locked.status.success());
    let locked_text = format!("{}{}", stdout(&locked), stderr(&locked));
    assert!(
        locked_text.contains("connect") || locked_text.to_lowercase().contains("datasource"),
        "{locked_text}"
    );

    // Reachable URL: live test succeeds, datasource saved as default, dashboards unlock.
    let connected = run(
        &home,
        &[
            "connect",
            "--url",
            &server.url,
            "--name",
            "prom",
            "--output",
            "json",
        ],
    );
    assert!(connected.status.success(), "stderr: {}", stderr(&connected));
    let value = json_stdout(&connected);
    assert_eq!(value["ok"], true);
    assert_eq!(value["connected"], true);
    assert_eq!(value["name"], "prom");
    assert_eq!(value["dashboards_unlocked"], true);
    assert!(config_path.exists());
    let state_path = home
        .path()
        .join(".config")
        .join("devop-loss")
        .join("connections.json");
    let state: Value = serde_json::from_str(&fs::read_to_string(&state_path).unwrap()).unwrap();
    assert_eq!(state["connections"]["prom"]["connected"], true);
    assert_eq!(state["connections"]["prom"]["url"], server.url.as_str());

    let list = run(&home, &["datasource", "list", "--output", "json"]);
    assert!(list.status.success());
    let value = json_stdout(&list);
    assert_eq!(value["default"], "prom");
    assert_eq!(value["datasources"][0]["connected"], true);

    let show = run(
        &home,
        &["dashboard", "show", "node-full", "--output", "json"],
    );
    assert!(show.status.success(), "stderr: {}", stderr(&show));
    assert_eq!(json_stdout(&show)["results"].as_array().unwrap().len(), 3);

    // A later failed connect keeps the existing working connection and config.
    let failed_again = run(&home, &["connect", "--url", &dead_url, "--name", "prom"]);
    assert!(!failed_again.status.success());
    let show_after = run(
        &home,
        &["dashboard", "show", "node-full", "--output", "json"],
    );
    assert!(
        show_after.status.success(),
        "stderr: {}",
        stderr(&show_after)
    );
    let list = run(&home, &["datasource", "list", "--output", "json"]);
    assert_eq!(
        json_stdout(&list)["datasources"][0]["url"],
        server.url.as_str()
    );
}

fn grafana_fixture() -> &'static str {
    r###"{
  "title": "Node Exporter Full",
  "uid": "node-full",
  "description": "Imported fixture dashboard",
  "templating": {
    "list": [
      {
        "name": "instance",
        "type": "query",
        "query": "label_values(up, instance)",
        "current": {"value": "host1"},
        "includeAll": true,
        "multi": true
      }
    ]
  },
  "time": {"from": "now-1h", "to": "now"},
  "refresh": "30s",
  "panels": [
    {
      "id": 1,
      "type": "row",
      "title": "CPU",
      "gridPos": {"x": 0, "y": 0, "w": 24, "h": 1},
      "panels": [
        {
          "id": 2,
          "type": "stat",
          "title": "CPU Usage",
          "datasource": {"type": "prometheus", "uid": "grafana-prom"},
          "gridPos": {"x": 0, "y": 1, "w": 12, "h": 8},
          "targets": [
            {
              "refId": "A",
              "expr": "100 - (avg(rate(node_cpu_seconds_total{mode=\"idle\",instance=\"$instance\"}[5m])) * 100)"
            }
          ],
          "fieldConfig": {
            "defaults": {
              "unit": "percent",
              "thresholds": {
                "mode": "absolute",
                "steps": [
                  {"color": "green", "value": null},
                  {"color": "red", "value": 80}
                ]
              }
            },
            "overrides": []
          }
        },
        {
          "id": 3,
          "type": "timeseries",
          "title": "Memory Usage",
          "datasource": {"type": "prometheus", "uid": "missing-ds"},
          "gridPos": {"x": 12, "y": 1, "w": 12, "h": 8},
          "targets": [
            {"refId": "A", "expr": "node_memory_MemAvailable_bytes{instance=\"$instance\"}"}
          ],
          "fieldConfig": {"defaults": {"unit": "bytes"}, "overrides": []}
        },
        {
          "id": 4,
          "type": "text",
          "title": "Notes",
          "gridPos": {"x": 0, "y": 9, "w": 24, "h": 4},
          "options": {"content": "# Hello\nRead me in the terminal"}
        }
      ]
    }
  ]
}"###
}

#[test]
fn dashboard_folder_is_read_without_import_and_auto_resolves_datasource() {
    let server = MockServer::start();
    let home = TempDir::new().unwrap();

    // Put a raw Grafana export in ./dashboard: no import command is needed.
    let folder = home.path().join("dashboard");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("node.json"), grafana_fixture()).unwrap();

    // Configure a datasource and a fallback for Grafana datasource references.
    let config_path = home.path().join("config.yaml");
    fs::write(
        &config_path,
        format!(
            "dashboard:\n  auto_open: true\n  datasource: prod\ndatasources:\n  - name: prod\n    type: prometheus\n    url: {}\n    enabled: true\n    is_default: true\n    auth:\n      type: bearer\n      token_env: PROMETHEUS_TOKEN\n",
            server.url
        ),
    )
    .unwrap();
    let config_arg = config_path.to_str().unwrap();

    let list = run(
        &home,
        &[
            "--config",
            config_arg,
            "dashboard",
            "list",
            "--output",
            "json",
        ],
    );
    assert!(list.status.success(), "stderr: {}", stderr(&list));
    let value = json_stdout(&list);
    assert_eq!(value["dashboards"][0]["name"], "node-full");
    assert_eq!(value["dashboards"][0]["panels"], 3);
    assert!(value["directory"].as_str().unwrap().ends_with("dashboard"));

    // Panels are executed directly from the folder file, including the panel
    // whose Grafana datasource reference was not registered (missing-ds).
    let show = base_command(&home)
        .env("PROMETHEUS_TOKEN", TOKEN)
        .args([
            "--config",
            config_arg,
            "dashboard",
            "show",
            "node-full",
            "--output",
            "json",
        ])
        .output()
        .unwrap();
    assert!(show.status.success(), "stderr: {}", stderr(&show));
    let value = json_stdout(&show);
    let results = value["results"].as_array().unwrap();
    assert_eq!(results.len(), 3);
    assert!(
        results.iter().all(|result| result["state"] == "success"),
        "{value}"
    );
    assert!(!stdout(&show).contains(TOKEN));

    // A single-folder raw file can also be inspected without importing.
    let inspect = run(
        &home,
        &[
            "--config",
            config_arg,
            "dashboard",
            "inspect",
            "node-full",
            "--output",
            "json",
        ],
    );
    assert!(inspect.status.success(), "stderr: {}", stderr(&inspect));
    assert_eq!(json_stdout(&inspect)["name"], "node-full");
}

#[test]
fn dashboard_panel_resolves_chained_query_variables() {
    let server = MockServer::start();
    let home = TempDir::new().unwrap();
    let folder = home.path().join("dashboard");
    fs::create_dir_all(&folder).unwrap();
    fs::write(
        folder.join("chain.json"),
        r##"{
          "title": "Chained variables",
          "uid": "chain",
          "templating": {"list": [
            {"name": "job", "type": "query", "query": "label_values(up, job)",
             "datasource": {"type": "prometheus", "uid": "${ds_prometheus}"}},
            {"name": "instance", "type": "query", "datasource": {"type": "prometheus", "uid": "${ds_prometheus}"},
             "query": "label_values(up{job=\"$job\"}, instance)"}
          ]},
          "panels": [
            {"id": 1, "type": "stat", "title": "Up", "gridPos": {"x": 0, "y": 0, "w": 12, "h": 8},
             "datasource": {"type": "prometheus", "uid": "${ds_prometheus}"},
             "targets": [{"refId": "A", "expr": "up{instance=\"$instance\", job=\"$job\"}"}]}
          ]
        }"##,
    )
    .unwrap();
    let config_path = home.path().join("config.yaml");
    fs::write(
        &config_path,
        format!(
            "dashboard:\n  auto_open: false\n  datasource: prod\ndatasources:\n  - name: prod\n    type: prometheus\n    url: {}\n    enabled: true\n    is_default: true\n",
            server.url
        ),
    )
    .unwrap();
    let panel = run(
        &home,
        &[
            "--config",
            config_path.to_str().unwrap(),
            "dashboard",
            "panel",
            "chain",
            "up",
            "--output",
            "json",
        ],
    );
    assert!(panel.status.success(), "stderr: {}", stderr(&panel));
    let value = json_stdout(&panel);
    assert_eq!(value["result"]["state"], "success", "{value}");
    assert_eq!(
        value["result"]["result"]["samples"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn grafana_dashboard_import_cli_generation_and_export() {
    let server = MockServer::start();
    let home = TempDir::new().unwrap();
    let token = "grafana-import-secret";
    let add = base_command(&home)
        .env("PROMETHEUS_TOKEN", TOKEN)
        .args([
            "datasource",
            "add",
            "--name",
            "prod",
            "--url",
            &server.url,
            "--auth-type",
            "bearer",
            "--token-env",
            "PROMETHEUS_TOKEN",
        ])
        .output()
        .unwrap();
    assert!(add.status.success(), "stderr: {}", stderr(&add));

    let fixture_path = home.path().join("grafana-dashboard.json");
    fs::write(&fixture_path, grafana_fixture()).unwrap();

    let import = base_command(&home)
        .env("PROMETHEUS_TOKEN", TOKEN)
        .args([
            "dashboard",
            "import",
            fixture_path.to_str().unwrap(),
            "--map-datasource",
            "grafana-prom=prod",
            "--non-interactive",
            "--output",
            "json",
        ])
        .output()
        .unwrap();
    assert!(import.status.success(), "stderr: {}", stderr(&import));
    assert!(!stdout(&import).contains(TOKEN));
    assert!(!stdout(&import).contains(token));
    let value = json_stdout(&import);
    let report = &value["report"];
    assert_eq!(report["title"], "Node Exporter Full");
    let name = report["name"].as_str().unwrap().to_string();
    assert!(Path::new(value["path"].as_str().unwrap()).exists());
    assert_eq!(report["panels"], 3);
    assert!(
        !report["unresolved_references"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let missing = report["missing_datasources"].as_array().unwrap();
    assert!(
        missing
            .iter()
            .any(|item| item.as_str() == Some("missing-ds"))
    );

    let list = run(&home, &["dashboard", "list", "--output", "json"]);
    assert!(list.status.success(), "stderr: {}", stderr(&list));
    let dashboards = json_stdout(&list);
    assert_eq!(dashboards["dashboards"][0]["name"], name);
    assert_eq!(dashboards["dashboards"][0]["panels"], 3);

    let inspect = run(&home, &["dashboard", "inspect", &name, "--output", "json"]);
    assert!(inspect.status.success(), "stderr: {}", stderr(&inspect));
    let value = json_stdout(&inspect);
    assert_eq!(value["uid"], "node-full");
    assert!(!value["compatibility_matrix"].as_array().unwrap().is_empty());

    let panel_inspect = run(
        &home,
        &["dashboard", "panel", &name, "cpu-usage", "--inspect"],
    );
    assert!(
        panel_inspect.status.success(),
        "stderr: {}",
        stderr(&panel_inspect)
    );
    assert!(stdout(&panel_inspect).contains("node_cpu_seconds_total"));

    let panel_run = base_command(&home)
        .env("PROMETHEUS_TOKEN", TOKEN)
        .args(["dashboard", "panel", &name, "cpu-usage", "--output", "json"])
        .output()
        .unwrap();
    assert!(panel_run.status.success(), "stderr: {}", stderr(&panel_run));
    let value = json_stdout(&panel_run);
    assert!(value["panel"]["id"].as_str().is_some());
    assert!(!stdout(&panel_run).contains(TOKEN));

    // Unresolved panel stays inspectable but cannot run until configured.
    let memory = run(
        &home,
        &[
            "dashboard",
            "panel",
            &name,
            "memory-usage",
            "--output",
            "json",
        ],
    );
    assert!(
        !memory.status.success(),
        "unexpected success: {}{}",
        stdout(&memory),
        stderr(&memory)
    );
    let memory_text = format!("{}{}", stdout(&memory), stderr(&memory));
    assert!(
        memory_text.to_lowercase().contains("datasource")
            || memory_text.to_lowercase().contains("configur"),
        "{memory_text}"
    );

    let script_path = home.path().join("node-full.sh");
    let generate = run(
        &home,
        &[
            "dashboard",
            "generate-cli",
            &name,
            "--output-file",
            script_path.to_str().unwrap(),
        ],
    );
    assert!(generate.status.success(), "stderr: {}", stderr(&generate));
    let script = fs::read_to_string(&script_path).unwrap();
    assert!(script.starts_with("#!/usr/bin/env sh"));
    assert!(script.contains("devop-loss query"));
    assert!(script.contains("devop-loss dashboard panel"));
    assert!(script.contains("'prod'"));
    assert!(!script.contains(TOKEN));
    assert!(!script.contains("PROMETHEUS_TOKEN="));

    let export_path: PathBuf = home.path().join("exported.json");
    let export = run(
        &home,
        &[
            "dashboard",
            "export",
            &name,
            "--format",
            "grafana",
            "--output-file",
            export_path.to_str().unwrap(),
        ],
    );
    assert!(export.status.success(), "stderr: {}", stderr(&export));
    let exported: Value = serde_json::from_str(&fs::read_to_string(&export_path).unwrap()).unwrap();
    assert_eq!(exported["title"], "Node Exporter Full");
    assert!(!exported["panels"].as_array().unwrap().is_empty());
    assert!(!fs::read_to_string(&export_path).unwrap().contains(TOKEN));

    // Native JSON export round-trips through import.
    let native_path = home.path().join("native.json");
    let native_export = run(
        &home,
        &[
            "dashboard",
            "export",
            &name,
            "--format",
            "json",
            "--output-file",
            native_path.to_str().unwrap(),
        ],
    );
    assert!(
        native_export.status.success(),
        "stderr: {}",
        stderr(&native_export)
    );
    let native: Value = serde_json::from_str(&fs::read_to_string(&native_path).unwrap()).unwrap();
    assert_eq!(native["name"], name);

    // Re-import the Grafana export with the datasource mapping.
    let reimport = base_command(&home)
        .env("PROMETHEUS_TOKEN", TOKEN)
        .args([
            "dashboard",
            "import",
            export_path.to_str().unwrap(),
            "--datasource",
            "prod",
            "--name",
            "node-full-reimport",
            "--non-interactive",
            "--output",
            "json",
        ])
        .output()
        .unwrap();
    assert!(reimport.status.success(), "stderr: {}", stderr(&reimport));
    let value = json_stdout(&reimport);
    assert_eq!(value["report"]["name"], "node-full-reimport");

    let show = base_command(&home)
        .env("PROMETHEUS_TOKEN", TOKEN)
        .args(["dashboard", "show", &name])
        .output()
        .unwrap();
    assert!(show.status.success(), "stderr: {}", stderr(&show));
    assert!(stdout(&show).contains("CPU Usage"), "{}", stdout(&show));
    assert!(!stdout(&show).contains(TOKEN));
}
