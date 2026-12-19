//! External monitoring integrations: Prometheus API, exporters and Grafana
//! dashboard definitions.
//!
//! Integration modules are independent from rendering: the Prometheus client
//! only returns normalized models, the Grafana parser only produces Grafana
//! structures and the dashboard model is shared by every renderer.

pub mod exporters;
pub mod grafana;
pub mod prometheus;

use std::fmt;

use crate::core::AppError;
use crate::core::error::redact_text;

/// Error returned by integration adapters. Messages are always redacted before
/// they leave the adapter: credentials never appear in diagnostics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IntegrationError {
    Config(String),
    Http(String),
    Api {
        status: Option<u16>,
        message: String,
    },
    Parse(String),
    NotFound(String),
    Unsupported(String),
}

impl IntegrationError {
    pub fn config(message: impl Into<String>) -> Self {
        Self::Config(redact_text(&message.into()))
    }

    pub fn http(message: impl Into<String>) -> Self {
        Self::Http(redact_text(&message.into()))
    }

    pub fn api(status: Option<u16>, message: impl Into<String>) -> Self {
        Self::Api {
            status,
            message: redact_text(&message.into()),
        }
    }

    pub fn parse(message: impl Into<String>) -> Self {
        Self::Parse(redact_text(&message.into()))
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::NotFound(redact_text(&message.into()))
    }

    pub fn unsupported(message: impl Into<String>) -> Self {
        Self::Unsupported(redact_text(&message.into()))
    }
}

impl fmt::Display for IntegrationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Config(message) => write!(f, "configuration: {message}"),
            Self::Http(message) => write!(f, "HTTP error: {message}"),
            Self::Api { status, message } => match status {
                Some(code) => write!(f, "API error (HTTP {code}): {message}"),
                None => write!(f, "API error: {message}"),
            },
            Self::Parse(message) => write!(f, "parse error: {message}"),
            Self::NotFound(message) => write!(f, "{message}"),
            Self::Unsupported(message) => write!(f, "unsupported: {message}"),
        }
    }
}

impl std::error::Error for IntegrationError {}

impl From<IntegrationError> for AppError {
    fn from(err: IntegrationError) -> Self {
        AppError::Other(err.to_string())
    }
}

/// Percent-encodes one URL path segment.
pub fn encode_segment(raw: &str) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(raw.len());
    for byte in raw.bytes() {
        let unreserved = byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~');
        if unreserved {
            out.push(byte as char);
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

/// Builds a readable error chain (`outer: cause: cause`) without panicking.
pub fn error_chain(err: &(dyn std::error::Error + 'static)) -> String {
    let mut parts = vec![err.to_string()];
    let mut source = err.source();
    while let Some(current) = source {
        parts.push(current.to_string());
        source = current.source();
    }
    parts.join(": ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_are_redacted() {
        let err = IntegrationError::http("failed for https://alice:s3cret@example.com token=abc");
        let text = err.to_string();
        assert!(!text.contains("s3cret"));
        assert!(!text.contains("abc"));
        assert!(text.contains("***"));
    }

    #[test]
    fn encodes_path_segments() {
        assert_eq!(encode_segment("up"), "up");
        assert_eq!(encode_segment("node:load/1"), "node%3Aload%2F1");
    }
}
