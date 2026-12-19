//! Typed application errors, exit codes and secret redaction helpers.

use thiserror::Error;

/// Process exit codes documented in the README.
pub const EXIT_OK: i32 = 0;
pub const EXIT_ERROR: i32 = 1;
pub const EXIT_USAGE: i32 = 2;
pub const EXIT_NOT_AVAILABLE: i32 = 3;

#[derive(Debug, Error)]
pub enum AppError {
    #[error("configuration error: {0}")]
    Config(String),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("collector `{collector}` failed: {message}")]
    Collector { collector: String, message: String },

    #[error("{0}")]
    NotAvailable(String),

    #[error("{0}")]
    Other(String),
}

impl AppError {
    pub fn exit_code(&self) -> i32 {
        match self {
            AppError::NotAvailable(_) => EXIT_NOT_AVAILABLE,
            _ => EXIT_ERROR,
        }
    }

    pub fn collector(collector: impl Into<String>, message: impl Into<String>) -> Self {
        AppError::Collector {
            collector: collector.into(),
            message: redact_text(&message.into()),
        }
    }

    pub fn not_available(message: impl Into<String>) -> Self {
        AppError::NotAvailable(message.into())
    }
}

/// Returns true when a configuration key may hold a secret value.
pub fn is_sensitive_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    // Environment variable names are references, not secret values.
    if lower.ends_with("_env") || lower.ends_with("_env_var") {
        return false;
    }
    const TERMS: &[&str] = &[
        "password",
        "passwd",
        "secret",
        "token",
        "credential",
        "api_key",
        "apikey",
        "private_key",
        "access_key",
        "authorization",
        "auth_header",
    ];
    lower == "auth" || TERMS.iter().any(|term| lower.contains(term))
}

/// Redacts secret-looking assignments in free-form error or log text.
///
/// Handles `key=value`, `key: value` and `scheme://user:pass@host` patterns.
pub fn redact_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for (idx, line) in text.split('\n').enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        out.push_str(&redact_line(line));
    }
    out
}

fn redact_line(line: &str) -> String {
    let mut result = line.to_string();

    // Redact credentials embedded in URLs: scheme://user:password@host
    if let Some(scheme_pos) = result.find("://") {
        let auth_start = scheme_pos + 3;
        if let Some(at_rel) = result[auth_start..].find('@') {
            let at = auth_start + at_rel;
            if let Some(colon_rel) = result[auth_start..at].find(':') {
                let colon = auth_start + colon_rel;
                result.replace_range(colon + 1..at, "***");
            }
        }
    }

    // Redact key=value / key: value pairs for sensitive keys.
    for separator in ['=', ':'] {
        let mut search_from = 0usize;
        while let Some(rel) = result[search_from..].find(separator) {
            let sep_pos = search_from + rel;
            let key = result[..sep_pos]
                .rsplit(|c: char| c.is_whitespace() || c == ',' || c == ';' || c == '{' || c == '(')
                .next()
                .unwrap_or("")
                .trim_matches(|c: char| c == '"' || c == '\'');
            if is_sensitive_key(key) {
                let value_start = result[sep_pos + separator.len_utf8()..]
                    .find(|c: char| !c.is_whitespace())
                    .map(|offset| sep_pos + separator.len_utf8() + offset);
                if let Some(value_start) = value_start {
                    let value_end = result[value_start..]
                        .find(|c: char| {
                            c.is_whitespace()
                                || c == ','
                                || c == ';'
                                || c == '&'
                                || c == '"'
                                || c == '\''
                        })
                        .map(|offset| value_start + offset)
                        .unwrap_or(result.len());
                    if value_end > value_start && !result[value_start..value_end].starts_with("***")
                    {
                        result.replace_range(value_start..value_end, "***");
                    }
                    search_from = value_start;
                    continue;
                }
            }
            search_from = sep_pos + separator.len_utf8();
            if search_from >= result.len() {
                break;
            }
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_sensitive_keys() {
        assert!(is_sensitive_key("password"));
        assert!(is_sensitive_key("webhook_token"));
        assert!(is_sensitive_key("API_KEY"));
        assert!(is_sensitive_key("Authorization"));
        assert!(!is_sensitive_key("keyboard"));
        assert!(!is_sensitive_key("url"));
    }

    #[test]
    fn redacts_assignments() {
        let text = "token=abc123 user=bob password: hunter2";
        let redacted = redact_text(text);
        assert!(!redacted.contains("abc123"));
        assert!(!redacted.contains("hunter2"));
        assert!(redacted.contains("user=bob"));
        assert!(redacted.contains("token=***"));
        assert!(redacted.contains("password: ***"));
    }

    #[test]
    fn redacts_url_credentials() {
        let text = "scrape failed for https://alice:s3cret@example.com/metrics";
        let redacted = redact_text(text);
        assert!(!redacted.contains("s3cret"));
        assert!(redacted.contains("https://alice:***@example.com/metrics"));
    }

    #[test]
    fn exit_codes_are_stable() {
        assert_eq!(AppError::Other("x".into()).exit_code(), EXIT_ERROR);
        assert_eq!(AppError::not_available("x").exit_code(), EXIT_NOT_AVAILABLE);
    }
}
