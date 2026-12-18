//! Structured logging setup.
//!
//! Non-interactive commands log to stderr. The interactive dashboard logs to a
//! file so terminal rendering is never corrupted.

use std::fs::OpenOptions;
use std::path::PathBuf;
use std::sync::Mutex;

use tracing_subscriber::EnvFilter;

pub fn init(interactive: bool) {
    let raw_filter = std::env::var("DEVOP_LOSS_LOG_LEVEL").unwrap_or_else(|_| "warn".to_string());
    let filter = EnvFilter::try_new(&raw_filter).unwrap_or_else(|_| EnvFilter::new("warn"));

    if interactive {
        if let Some(path) = log_file_path() {
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if let Ok(file) = OpenOptions::new().create(true).append(true).open(&path) {
                let writer = Mutex::new(file);
                let _ = tracing_subscriber::fmt()
                    .with_env_filter(filter)
                    .with_ansi(false)
                    .with_writer(writer)
                    .try_init();
                return;
            }
        }
        let _ = tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_writer(std::io::sink)
            .try_init();
    } else {
        let _ = tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_writer(std::io::stderr)
            .try_init();
    }
}

fn log_file_path() -> Option<PathBuf> {
    dirs::data_dir()
        .map(|dir| dir.join("devop-loss").join("devop-loss.log"))
        .or_else(|| {
            dirs::home_dir().map(|home| {
                home.join(".local")
                    .join("share")
                    .join("devop-loss")
                    .join("devop-loss.log")
            })
        })
}
