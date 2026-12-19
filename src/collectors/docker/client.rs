//! Minimal read-only Docker Engine HTTP client over a Unix socket, TCP or a
//! Windows named pipe. Only GET requests are implemented: devop-loss never
//! mutates the Docker daemon.

use std::fmt;
use std::fmt::Write as _;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::time::Duration;

pub const DEFAULT_SOCKET: &str = "/var/run/docker.sock";
pub const MAX_RESPONSE_BYTES: usize = 32 * 1024 * 1024;
const MAX_ERROR_SNIPPET: usize = 240;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DockerEndpoint {
    Unix(PathBuf),
    NamedPipe(String),
    Tcp(String),
}

impl DockerEndpoint {
    /// Resolves the configured socket value. When the default Unix socket path
    /// is configured, `DOCKER_HOST` is honored, and on Windows the default
    /// becomes the Docker Desktop named pipe.
    pub fn parse(configured: &str, docker_host: Option<&str>) -> Result<Self, String> {
        let trimmed = configured.trim();
        if trimmed.is_empty() {
            return Err("socket must not be empty".into());
        }
        let raw = if trimmed == DEFAULT_SOCKET {
            docker_host
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| {
                    #[cfg(windows)]
                    {
                        "//./pipe/docker_engine".to_string()
                    }
                    #[cfg(not(windows))]
                    {
                        trimmed.to_string()
                    }
                })
        } else {
            trimmed.to_string()
        };
        Self::parse_value(&raw)
    }

    fn parse_value(raw: &str) -> Result<Self, String> {
        if let Some(rest) = raw.strip_prefix("unix://") {
            if rest.is_empty() {
                return Err("unix:// endpoint is missing a socket path".into());
            }
            return Ok(Self::Unix(PathBuf::from(rest)));
        }
        if let Some(rest) = raw.strip_prefix("npipe://") {
            if rest.is_empty() {
                return Err("npipe:// endpoint is missing a pipe name".into());
            }
            return Ok(Self::NamedPipe(rest.to_string()));
        }
        if raw.starts_with("//./pipe/") || raw.starts_with(r"\\.\pipe\") {
            return Ok(Self::NamedPipe(raw.to_string()));
        }
        if let Some(rest) = raw
            .strip_prefix("tcp://")
            .or_else(|| raw.strip_prefix("http://"))
        {
            let host = rest.trim_end_matches('/');
            if host.is_empty() || host.contains('/') || host.chars().any(char::is_whitespace) {
                return Err(format!("invalid Docker TCP endpoint `{raw}`"));
            }
            return Ok(Self::Tcp(host.to_string()));
        }
        if raw.starts_with("https://") {
            return Err(
                "HTTPS/TLS Docker endpoints are not supported by this build; use a local unix socket, named pipe or tcp:// endpoint".into(),
            );
        }
        if raw.contains("://") {
            return Err(format!("unsupported Docker endpoint scheme: {raw}"));
        }
        Ok(Self::Unix(PathBuf::from(raw)))
    }

    pub fn label(&self) -> String {
        match self {
            Self::Unix(path) => format!("unix://{}", path.display()),
            Self::NamedPipe(name) => format!("npipe://{name}"),
            Self::Tcp(addr) => format!("tcp://{addr}"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientErrorKind {
    PermissionDenied,
    NotFound,
    ConnectionFailed,
    Timeout,
    Protocol,
    Api,
}

#[derive(Debug, Clone)]
pub struct ClientError {
    pub kind: ClientErrorKind,
    pub detail: String,
}

impl ClientError {
    pub fn new(kind: ClientErrorKind, detail: impl Into<String>) -> Self {
        Self {
            kind,
            detail: detail.into(),
        }
    }
}

impl fmt::Display for ClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.detail)
    }
}

impl std::error::Error for ClientError {}

pub struct HttpResponse {
    pub body: Vec<u8>,
}

impl HttpResponse {
    pub fn json<T: serde::de::DeserializeOwned>(&self, path: &str) -> Result<T, ClientError> {
        serde_json::from_slice(&self.body).map_err(|err| {
            ClientError::new(
                ClientErrorKind::Protocol,
                format!("invalid JSON from Docker API {path}: {err}"),
            )
        })
    }
}

fn io_error(err: std::io::Error, context: &str) -> ClientError {
    let kind = match err.kind() {
        std::io::ErrorKind::PermissionDenied => ClientErrorKind::PermissionDenied,
        std::io::ErrorKind::NotFound => ClientErrorKind::NotFound,
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock => ClientErrorKind::Timeout,
        _ => ClientErrorKind::ConnectionFailed,
    };
    ClientError::new(kind, format!("{context}: {err}"))
}

/// Performs a read-only GET request against the Docker Engine API.
pub fn get(
    endpoint: &DockerEndpoint,
    path: &str,
    timeout: Duration,
) -> Result<HttpResponse, ClientError> {
    let (status, body) = match endpoint {
        DockerEndpoint::Unix(path_buf) => unix_get(path_buf, endpoint, path, timeout)?,
        DockerEndpoint::Tcp(addr) => tcp_get(addr, endpoint, path, timeout)?,
        DockerEndpoint::NamedPipe(name) => named_pipe_get(name, endpoint, path, timeout)?,
    };
    if status >= 400 {
        let message = extract_api_message(&body).unwrap_or_else(|| {
            String::from_utf8_lossy(&body)
                .trim()
                .chars()
                .take(MAX_ERROR_SNIPPET)
                .collect()
        });
        let detail = if message.is_empty() {
            format!("Docker API GET {path} returned HTTP {status}")
        } else {
            format!("Docker API GET {path} returned HTTP {status}: {message}")
        };
        return Err(ClientError::new(ClientErrorKind::Api, detail));
    }
    Ok(HttpResponse { body })
}

fn build_request(path: &str, host: &str) -> String {
    format!(
        "GET {path} HTTP/1.1\r\nHost: {host}\r\nAccept: application/json\r\nUser-Agent: devop-loss\r\nConnection: close\r\n\r\n"
    )
}

#[cfg(unix)]
fn unix_get(
    path_buf: &std::path::Path,
    endpoint: &DockerEndpoint,
    path: &str,
    timeout: Duration,
) -> Result<(u16, Vec<u8>), ClientError> {
    use std::os::unix::net::UnixStream;
    let context = format!("cannot connect to Docker socket {}", path_buf.display());
    let mut stream = UnixStream::connect(path_buf).map_err(|err| io_error(err, &context))?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));
    let request = build_request(path, "localhost");
    stream.write_all(request.as_bytes()).map_err(|err| {
        io_error(
            err,
            &format!("cannot send request to Docker at {}", endpoint.label()),
        )
    })?;
    let _ = stream.flush();
    read_response(stream, endpoint)
}

#[cfg(not(unix))]
fn unix_get(
    path_buf: &std::path::Path,
    endpoint: &DockerEndpoint,
    path: &str,
    timeout: Duration,
) -> Result<(u16, Vec<u8>), ClientError> {
    let _ = (path_buf, path, timeout);
    Err(ClientError::new(
        ClientErrorKind::ConnectionFailed,
        format!(
            "unix socket endpoints are not supported on this platform ({}); use a Windows named pipe or tcp:// endpoint",
            endpoint.label()
        ),
    ))
}

fn tcp_get(
    addr: &str,
    endpoint: &DockerEndpoint,
    path: &str,
    timeout: Duration,
) -> Result<(u16, Vec<u8>), ClientError> {
    use std::net::{TcpStream, ToSocketAddrs};
    let context = format!("cannot connect to Docker daemon at {}", endpoint.label());
    let socket_addrs = addr
        .to_socket_addrs()
        .map_err(|err| io_error(err, &format!("cannot resolve {addr}")))?;
    let mut stream = None;
    let mut last_err = None;
    for socket_addr in socket_addrs {
        match TcpStream::connect_timeout(&socket_addr, timeout) {
            Ok(connected) => {
                stream = Some(connected);
                break;
            }
            Err(err) => last_err = Some(err),
        }
    }
    let mut stream = stream.ok_or_else(|| {
        let err = last_err.unwrap_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::NotFound, "host did not resolve")
        });
        io_error(err, &context)
    })?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));
    let request = build_request(path, addr);
    stream.write_all(request.as_bytes()).map_err(|err| {
        io_error(
            err,
            &format!("cannot send request to Docker at {}", endpoint.label()),
        )
    })?;
    let _ = stream.flush();
    read_response(stream, endpoint)
}

#[cfg(windows)]
fn named_pipe_get(
    name: &str,
    endpoint: &DockerEndpoint,
    path: &str,
    timeout: Duration,
) -> Result<(u16, Vec<u8>), ClientError> {
    let pipe_path = windows_pipe_path(name);
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&pipe_path)
        .map_err(|err| io_error(err, &format!("cannot open Docker named pipe {pipe_path}")))?;
    let request = build_request(path, "localhost");
    file.write_all(request.as_bytes()).map_err(|err| {
        io_error(
            err,
            &format!("cannot send request to Docker at {}", endpoint.label()),
        )
    })?;
    let _ = file.flush();
    let _ = timeout;
    read_response(file, endpoint)
}

#[cfg(windows)]
fn windows_pipe_path(name: &str) -> String {
    if name.starts_with(r"\\.\pipe\") {
        name.to_string()
    } else {
        let trimmed = name.trim_start_matches("//./pipe/").trim_start_matches('/');
        format!(r"\\.\pipe\{trimmed}")
    }
}

#[cfg(not(windows))]
fn named_pipe_get(
    name: &str,
    endpoint: &DockerEndpoint,
    path: &str,
    timeout: Duration,
) -> Result<(u16, Vec<u8>), ClientError> {
    let _ = (name, path, timeout);
    Err(ClientError::new(
        ClientErrorKind::ConnectionFailed,
        format!(
            "Windows named pipe endpoints are only supported on Windows ({}); use a unix socket or tcp:// endpoint",
            endpoint.label()
        ),
    ))
}

fn read_response<R: Read>(
    reader: R,
    endpoint: &DockerEndpoint,
) -> Result<(u16, Vec<u8>), ClientError> {
    let label = endpoint.label();
    let read_context = format!("cannot read response from Docker at {label}");
    let mut reader = BufReader::new(reader);
    let mut status_line = String::new();
    if reader
        .read_line(&mut status_line)
        .map_err(|err| io_error(err, &read_context))?
        == 0
    {
        return Err(ClientError::new(
            ClientErrorKind::Protocol,
            format!("Docker daemon at {label} closed the connection without an HTTP response"),
        ));
    }
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|value| value.parse::<u16>().ok())
        .ok_or_else(|| {
            ClientError::new(
                ClientErrorKind::Protocol,
                format!(
                    "invalid HTTP status line from Docker: {}",
                    status_line.trim()
                ),
            )
        })?;

    let mut content_length: Option<usize> = None;
    let mut chunked = false;
    let mut header_bytes = 0usize;
    loop {
        let mut line = String::new();
        let read = reader
            .read_line(&mut line)
            .map_err(|err| io_error(err, &read_context))?;
        if read == 0 {
            break;
        }
        header_bytes += read;
        if header_bytes > 64 * 1024 {
            return Err(ClientError::new(
                ClientErrorKind::Protocol,
                format!("HTTP headers from Docker at {label} are too large"),
            ));
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((key, value)) = trimmed.split_once(':') {
            let key = key.trim().to_ascii_lowercase();
            let value = value.trim();
            if key == "transfer-encoding" && value.to_ascii_lowercase().contains("chunked") {
                chunked = true;
            } else if key == "content-length" {
                content_length = Some(value.parse::<usize>().map_err(|_| {
                    ClientError::new(
                        ClientErrorKind::Protocol,
                        format!("invalid Content-Length from Docker at {label}: {value}"),
                    )
                })?);
            }
        }
    }

    let body = if status == 204 || status == 304 {
        Vec::new()
    } else if chunked {
        read_chunked(&mut reader, &label)?
    } else if let Some(length) = content_length {
        if length > MAX_RESPONSE_BYTES {
            return Err(ClientError::new(
                ClientErrorKind::Protocol,
                format!("Docker response from {label} is too large ({length} bytes)"),
            ));
        }
        let mut buf = vec![0u8; length];
        reader
            .read_exact(&mut buf)
            .map_err(|err| io_error(err, &read_context))?;
        buf
    } else {
        let mut buf = Vec::new();
        let mut limited = reader.take((MAX_RESPONSE_BYTES + 1) as u64);
        limited
            .read_to_end(&mut buf)
            .map_err(|err| io_error(err, &read_context))?;
        if buf.len() > MAX_RESPONSE_BYTES {
            return Err(ClientError::new(
                ClientErrorKind::Protocol,
                format!("Docker response from {label} exceeds {MAX_RESPONSE_BYTES} bytes"),
            ));
        }
        buf
    };
    Ok((status, body))
}

fn read_chunked<R: BufRead>(reader: &mut R, label: &str) -> Result<Vec<u8>, ClientError> {
    let context = format!("cannot read chunked response from Docker at {label}");
    let mut body = Vec::new();
    loop {
        let mut line = String::new();
        if reader
            .read_line(&mut line)
            .map_err(|err| io_error(err, &context))?
            == 0
        {
            return Err(ClientError::new(
                ClientErrorKind::Protocol,
                format!("unexpected end of chunked response from Docker at {label}"),
            ));
        }
        let size_text = line.trim().split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_text, 16).map_err(|_| {
            ClientError::new(
                ClientErrorKind::Protocol,
                format!("invalid chunk size from Docker at {label}: {size_text:?}"),
            )
        })?;
        if size == 0 {
            loop {
                let mut trailer = String::new();
                if reader
                    .read_line(&mut trailer)
                    .map_err(|err| io_error(err, &context))?
                    == 0
                {
                    break;
                }
                if trailer.trim_end_matches(['\r', '\n']).is_empty() {
                    break;
                }
            }
            break;
        }
        if body.len() + size > MAX_RESPONSE_BYTES {
            return Err(ClientError::new(
                ClientErrorKind::Protocol,
                format!("chunked Docker response from {label} is too large"),
            ));
        }
        let start = body.len();
        body.resize(start + size, 0);
        reader
            .read_exact(&mut body[start..])
            .map_err(|err| io_error(err, &context))?;
        let mut crlf = [0u8; 2];
        reader
            .read_exact(&mut crlf)
            .map_err(|err| io_error(err, &context))?;
    }
    Ok(body)
}

fn extract_api_message(body: &[u8]) -> Option<String> {
    let value: serde_json::Value = serde_json::from_slice(body).ok()?;
    value
        .get("message")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
        .filter(|message| !message.is_empty())
}

/// Percent-encodes one URL path segment (container names and IDs).
pub fn encode_path_segment(raw: &str) -> String {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn parses_supported_endpoints() {
        let default_endpoint = DockerEndpoint::parse("/var/run/docker.sock", None).unwrap();
        #[cfg(windows)]
        assert_eq!(
            default_endpoint,
            DockerEndpoint::NamedPipe("//./pipe/docker_engine".into())
        );
        #[cfg(not(windows))]
        assert_eq!(
            default_endpoint,
            DockerEndpoint::Unix(PathBuf::from("/var/run/docker.sock"))
        );
        assert_eq!(
            DockerEndpoint::parse("unix:///tmp/docker.sock", None).unwrap(),
            DockerEndpoint::Unix(PathBuf::from("/tmp/docker.sock"))
        );
        assert_eq!(
            DockerEndpoint::parse("tcp://127.0.0.1:2375", None).unwrap(),
            DockerEndpoint::Tcp("127.0.0.1:2375".into())
        );
        assert_eq!(
            DockerEndpoint::parse("http://127.0.0.1:2375/", None).unwrap(),
            DockerEndpoint::Tcp("127.0.0.1:2375".into())
        );
        assert_eq!(
            DockerEndpoint::parse("//./pipe/docker_engine", None).unwrap(),
            DockerEndpoint::NamedPipe("//./pipe/docker_engine".into())
        );
        assert_eq!(
            DockerEndpoint::parse("npipe:////./pipe/docker_engine", None).unwrap(),
            DockerEndpoint::NamedPipe("//./pipe/docker_engine".into())
        );
    }

    #[test]
    fn honors_docker_host_for_default_socket() {
        assert_eq!(
            DockerEndpoint::parse("/var/run/docker.sock", Some("tcp://10.0.0.5:2375")).unwrap(),
            DockerEndpoint::Tcp("10.0.0.5:2375".into())
        );
        let custom = DockerEndpoint::parse("/custom.sock", Some("tcp://10.0.0.5:2375")).unwrap();
        assert_eq!(custom, DockerEndpoint::Unix(PathBuf::from("/custom.sock")));
    }

    #[test]
    fn rejects_bad_endpoints() {
        assert!(DockerEndpoint::parse("", None).is_err());
        assert!(DockerEndpoint::parse("unix://", None).is_err());
        assert!(DockerEndpoint::parse("https://docker.example:2376", None).is_err());
        assert!(DockerEndpoint::parse("tcp://host:2375/path", None).is_err());
        assert!(DockerEndpoint::parse("ftp://host", None).is_err());
    }

    #[test]
    fn reads_content_length_and_chunked_responses() {
        let endpoint = DockerEndpoint::Tcp("127.0.0.1:2375".into());
        let raw = b"HTTP/1.1 200 OK\r\nContent-Length: 12\r\nContent-Type: application/json\r\n\r\n{\"Id\":\"abc\"}";
        let (status, body) = read_response(Cursor::new(&raw[..]), &endpoint).unwrap();
        assert_eq!(status, 200);
        assert_eq!(body, b"{\"Id\":\"abc\"}");

        let chunked = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n";
        let (status, body) = read_response(Cursor::new(&chunked[..]), &endpoint).unwrap();
        assert_eq!(status, 200);
        assert_eq!(body, b"hello world");
    }

    #[test]
    fn extracts_api_errors_and_path_encoding() {
        assert_eq!(
            extract_api_message(br#"{"message":"No such container: nope"}"#).as_deref(),
            Some("No such container: nope")
        );
        assert_eq!(extract_api_message(b"plain"), None);
        assert_eq!(encode_path_segment("my_container-1.a"), "my_container-1.a");
        assert_eq!(encode_path_segment("a/b c"), "a%2Fb%20c");
    }

    #[test]
    fn endpoint_labels_are_stable() {
        assert_eq!(
            DockerEndpoint::Unix(PathBuf::from("/var/run/docker.sock")).label(),
            "unix:///var/run/docker.sock"
        );
        assert_eq!(
            DockerEndpoint::Tcp("127.0.0.1:2375".into()).label(),
            "tcp://127.0.0.1:2375"
        );
        assert_eq!(
            DockerEndpoint::NamedPipe("//./pipe/docker_engine".into()).label(),
            "npipe:////./pipe/docker_engine"
        );
    }
}
