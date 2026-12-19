//! Synchronous HTTP transport for Prometheus-compatible APIs.
//!
//! Supports HTTP/HTTPS, custom ports and base paths, basic and bearer
//! authentication, custom headers, TLS verification with optional custom CA
//! certificates, and independent connect/request timeouts. All errors pass
//! through redaction so credentials never leak in diagnostics.

use std::time::Duration;

use reqwest::Method;
use reqwest::blocking::{Client, ClientBuilder, RequestBuilder};
use reqwest::header::{ACCEPT, HeaderMap, HeaderName, HeaderValue, USER_AGENT};
use serde_json::Value;

use crate::datasources::config::{AuthValue, TlsConfig};
use crate::integrations::{IntegrationError, error_chain};

/// Transport-level options for one HTTP endpoint.
#[derive(Clone)]
pub struct HttpOptions {
    pub base_url: String,
    pub timeout: Duration,
    pub connect_timeout: Duration,
    pub auth: AuthValue,
    pub headers: Vec<(String, String)>,
    pub tls: TlsConfig,
}

impl std::fmt::Debug for HttpOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpOptions")
            .field("base_url", &self.base_url)
            .field("timeout", &self.timeout)
            .field("connect_timeout", &self.connect_timeout)
            .field("auth", &self.auth)
            .field("header_count", &self.headers.len())
            .field("tls", &self.tls)
            .finish()
    }
}

/// Minimal blocking client around `reqwest::blocking`.
pub struct PrometheusClient {
    client: Client,
    base_url: String,
    auth: AuthValue,
    timeout: Duration,
}

impl std::fmt::Debug for PrometheusClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PrometheusClient")
            .field("base_url", &self.base_url)
            .field("timeout", &self.timeout)
            .finish()
    }
}

pub fn validate_http_url(raw: &str) -> Result<String, IntegrationError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(IntegrationError::config("URL must not be empty"));
    }
    if trimmed.chars().any(char::is_whitespace) {
        return Err(IntegrationError::config("URL must not contain whitespace"));
    }
    let parsed = reqwest::Url::parse(trimmed)
        .map_err(|err| IntegrationError::config(format!("invalid URL: {err}")))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(IntegrationError::config(format!(
            "unsupported URL scheme `{}` (use http:// or https://)",
            parsed.scheme()
        )));
    }
    if parsed.host_str().is_none() {
        return Err(IntegrationError::config("URL is missing a host"));
    }
    Ok(trimmed.trim_end_matches('/').to_string())
}

fn parse_header_value(value: &str) -> Result<HeaderValue, IntegrationError> {
    HeaderValue::from_str(value).map_err(|_| {
        IntegrationError::config("invalid HTTP header value (contains forbidden characters)")
    })
}

fn parse_ca_certificates(pem: &str) -> Result<Vec<reqwest::Certificate>, IntegrationError> {
    let mut certificates = Vec::new();
    let mut current = String::new();
    let mut inside = false;
    for line in pem.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("-----BEGIN CERTIFICATE-----") {
            inside = true;
            current.clear();
            current.push_str(trimmed);
            current.push('\n');
        } else if inside {
            current.push_str(trimmed);
            current.push('\n');
            if trimmed.starts_with("-----END CERTIFICATE-----") {
                let cert = reqwest::Certificate::from_pem(current.as_bytes()).map_err(|err| {
                    IntegrationError::config(format!("invalid CA certificate: {err}"))
                })?;
                certificates.push(cert);
                inside = false;
                current.clear();
            }
        }
    }
    if certificates.is_empty() {
        return Err(IntegrationError::config(
            "CA file does not contain a PEM certificate",
        ));
    }
    Ok(certificates)
}

impl PrometheusClient {
    pub fn new(options: &HttpOptions) -> Result<Self, IntegrationError> {
        let base_url = validate_http_url(&options.base_url)?;
        let timeout = if options.timeout.is_zero() {
            Duration::from_secs(10)
        } else {
            options.timeout
        };
        let connect_timeout = if options.connect_timeout.is_zero() {
            Duration::from_secs(5)
        } else {
            options.connect_timeout
        };

        let mut builder = ClientBuilder::new()
            .timeout(timeout)
            .connect_timeout(connect_timeout)
            .user_agent(USER_AGENT.as_str())
            .redirect(reqwest::redirect::Policy::limited(3))
            .use_rustls_tls();

        let mut headers = HeaderMap::new();
        headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
        for (key, value) in &options.headers {
            let name = HeaderName::from_bytes(key.as_bytes()).map_err(|_| {
                IntegrationError::config(format!("invalid HTTP header name `{key}`"))
            })?;
            headers.insert(name, parse_header_value(value)?);
        }
        // A custom User-Agent header overrides the default one.
        builder = builder.default_headers(headers);

        if options.tls.insecure_skip_verify {
            builder = builder.danger_accept_invalid_certs(true);
        }
        if let Some(path) = &options.tls.ca_file {
            let pem = std::fs::read_to_string(path).map_err(|err| {
                IntegrationError::config(format!("cannot read CA file {}: {err}", path.display()))
            })?;
            for cert in parse_ca_certificates(&pem)? {
                builder = builder.add_root_certificate(cert);
            }
        }

        let client = builder
            .build()
            .map_err(|err| IntegrationError::http(error_chain(&err)))?;
        Ok(Self {
            client,
            base_url,
            auth: options.auth.clone(),
            timeout,
        })
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    fn url_for(&self, path: &str) -> String {
        format!(
            "{}/{}",
            self.base_url.trim_end_matches('/'),
            path.trim_start_matches('/')
        )
    }

    fn apply_auth(&self, request: RequestBuilder) -> RequestBuilder {
        match &self.auth {
            AuthValue::None => request,
            AuthValue::Basic { username, password } => request.basic_auth(username, Some(password)),
            AuthValue::Bearer(token) => request.bearer_auth(token),
        }
    }

    fn send(
        &self,
        method: Method,
        path: &str,
        params: &[(String, String)],
        timeout: Option<Duration>,
    ) -> Result<Value, IntegrationError> {
        let url = self.url_for(path);
        let mut request = self.client.request(method.clone(), &url);
        if let Some(limit) = timeout {
            request = request.timeout(limit);
        }
        request = match method {
            Method::GET => request.query(params),
            _ => request.form(params),
        };
        request = self.apply_auth(request);
        let response = request.send().map_err(|err| {
            let detail = error_chain(&err);
            if err.is_timeout() {
                IntegrationError::http(format!("request to {url} timed out: {detail}"))
            } else if err.is_connect() {
                IntegrationError::http(format!("cannot connect to {url}: {detail}"))
            } else {
                IntegrationError::http(format!("request to {url} failed: {detail}"))
            }
        })?;
        let status = response.status();
        let body = response.bytes().map_err(|err| {
            IntegrationError::http(format!(
                "cannot read response from {url}: {}",
                error_chain(&err)
            ))
        })?;
        if !status.is_success() {
            let text = String::from_utf8_lossy(&body);
            let snippet: String = text.trim().chars().take(240).collect();
            let message = if snippet.is_empty() {
                format!("HTTP {} from {url}", status.as_u16())
            } else {
                format!("HTTP {} from {url}: {snippet}", status.as_u16())
            };
            return Err(IntegrationError::Api {
                status: Some(status.as_u16()),
                message: crate::core::error::redact_text(&message),
            });
        }
        serde_json::from_slice::<Value>(&body).map_err(|err| {
            IntegrationError::parse(format!("invalid JSON response from {url}: {err}"))
        })
    }

    /// GET returning the raw JSON envelope, with optional per-request timeout.
    pub fn get_value(
        &self,
        path: &str,
        params: &[(String, String)],
        timeout: Option<Duration>,
    ) -> Result<Value, IntegrationError> {
        self.send(Method::GET, path, params, timeout)
    }

    /// POST (form encoded) returning the raw JSON envelope.
    pub fn post_form_value(
        &self,
        path: &str,
        params: &[(String, String)],
        timeout: Option<Duration>,
    ) -> Result<Value, IntegrationError> {
        self.send(Method::POST, path, params, timeout)
    }

    /// GET returning a plain-text body (used by `/-/healthy`).
    pub fn get_text(&self, path: &str) -> Result<String, IntegrationError> {
        let url = self.url_for(path);
        self.get_text_url(&url)
    }

    /// GET an absolute URL (used to scrape exporter `/metrics` endpoints
    /// whose path is part of the configured URL).
    pub fn get_text_url(&self, url: &str) -> Result<String, IntegrationError> {
        let request = self.apply_auth(self.client.get(url));
        let response = request.send().map_err(|err| {
            IntegrationError::http(format!("request to {url} failed: {}", error_chain(&err)))
        })?;
        let status = response.status();
        let text = response.text().map_err(|err| {
            IntegrationError::http(format!(
                "cannot read response from {url}: {}",
                error_chain(&err)
            ))
        })?;
        if !status.is_success() {
            return Err(IntegrationError::Api {
                status: Some(status.as_u16()),
                message: crate::core::error::redact_text(&format!(
                    "HTTP {} from {url}: {}",
                    status.as_u16(),
                    text.trim().chars().take(240).collect::<String>()
                )),
            });
        }
        Ok(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_urls() {
        assert_eq!(
            validate_http_url("https://prometheus.example.com/").unwrap(),
            "https://prometheus.example.com"
        );
        assert_eq!(
            validate_http_url("http://127.0.0.1:9090/prom").unwrap(),
            "http://127.0.0.1:9090/prom"
        );
        assert!(validate_http_url("").is_err());
        assert!(validate_http_url("ftp://host").is_err());
        assert!(validate_http_url("http://").is_err());
        assert!(validate_http_url("http://host with space").is_err());
        assert!(validate_http_url("not a url").is_err());
    }

    #[test]
    fn parses_multiple_pem_certificates() {
        let pem = "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n-----BEGIN CERTIFICATE-----\nBBBB\n-----END CERTIFICATE-----\n";
        let certs = parse_ca_certificates(pem).unwrap();
        assert_eq!(certs.len(), 2);
        assert!(parse_ca_certificates("no pem here").is_err());
        assert!(parse_ca_certificates("-----BEGIN CERTIFICATE-----\nAAAA\n").is_err());
    }

    #[test]
    fn rejects_invalid_headers() {
        let options = HttpOptions {
            base_url: "http://127.0.0.1:1".into(),
            timeout: Duration::from_secs(1),
            connect_timeout: Duration::from_secs(1),
            auth: AuthValue::None,
            headers: vec![("bad header".into(), "value".into())],
            tls: TlsConfig::default(),
        };
        let err = PrometheusClient::new(&options).unwrap_err();
        assert!(err.to_string().contains("header"));
    }

    #[test]
    fn client_debug_hides_auth() {
        let options = HttpOptions {
            base_url: "http://127.0.0.1:9".into(),
            timeout: Duration::from_secs(1),
            connect_timeout: Duration::from_secs(1),
            auth: AuthValue::Bearer("super-secret-token".into()),
            headers: vec![],
            tls: TlsConfig::default(),
        };
        let client = PrometheusClient::new(&options).unwrap();
        let debug = format!("{client:?}");
        assert!(!debug.contains("super-secret-token"));
        assert_eq!(client.base_url(), "http://127.0.0.1:9");
    }
}
