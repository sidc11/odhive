//! PostgreSQL in a container (Docker or Podman), off by default.
//!
//! OdHive talks to the engine through its HTTP API on a unix socket — the
//! Docker Engine API, which Podman serves too — with its own small client
//! ([`http`]). It never runs the `docker` or `podman` program and never uses a
//! shell. Nothing here opens, stats or connects to a socket while
//! `[containers] enabled` is false (the default): [`Engine::connect`] returns
//! [`ContainerError::Disabled`] first.
//!
//! OdHive only acts on containers carrying its labels ([`LABEL_MANAGED`]);
//! [`ensure_ours`] is checked before any change to a container.

pub mod exec;
#[cfg(test)]
pub(crate) mod fake;
pub mod http;
pub mod logs;
pub mod odoo;
pub mod postgres;
pub mod socket;

use std::collections::BTreeMap;
use std::io;
use std::os::unix::fs::FileTypeExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use socket::{Candidate, EngineChoice, EngineKind};

use http::{HttpError, Method, Response};

/// API version prefix sent on every call. Docker Engine 20.10+ and Podman 4+
/// (its compatible API) both serve it.
pub const API_PREFIX: &str = "/v1.41";

/// Label every OdHive container carries, with value [`LABEL_MANAGED_VALUE`].
pub const LABEL_MANAGED: &str = "io.odhive.managed";

/// Value of [`LABEL_MANAGED`].
pub const LABEL_MANAGED_VALUE: &str = "true";

/// Label naming what the container is for (only [`ROLE_POSTGRES`] so far).
pub const LABEL_ROLE: &str = "io.odhive.role";

/// [`LABEL_ROLE`] of a managed PostgreSQL.
pub const ROLE_POSTGRES: &str = "postgres";

/// `[containers]` in `config.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContainerSettings {
    /// Turns the feature on. Off by default; while off no socket is touched.
    #[serde(default)]
    pub enabled: bool,
    /// Engine to use; `auto` tries Podman, then Docker.
    #[serde(default)]
    pub engine: EngineChoice,
    /// Absolute path of the engine's API socket; unset = the usual places
    /// (see [`socket::candidates`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub socket: Option<PathBuf>,
}

impl ContainerSettings {
    /// True when nothing differs from the default (the section is then not
    /// written to `config.toml`).
    #[must_use]
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// Errors from container engine work.
#[derive(Debug, Error)]
pub enum ContainerError {
    /// The feature is off in the config.
    #[error("PostgreSQL in a container is turned off")]
    Disabled,
    /// No engine socket was found.
    #[error("no Docker or Podman socket found (looked at {})", list(.tried))]
    NoSocket {
        /// Paths looked at.
        tried: Vec<PathBuf>,
    },
    /// The socket exists but this user may not use it.
    #[error("no permission to use {path}")]
    PermissionDenied {
        /// Socket path.
        path: PathBuf,
    },
    /// The socket exists but nothing answers on it.
    #[error("the container engine is not running ({path})")]
    NotRunning {
        /// Socket path.
        path: PathBuf,
    },
    /// The engine returned an error status.
    #[error("container engine error {status}: {message}")]
    Api {
        /// HTTP status.
        status: u16,
        /// The engine's `message`, or the raw body.
        message: String,
    },
    /// The engine's answer could not be read.
    #[error("unexpected answer from the container engine: {0}")]
    BadResponse(String),
    /// A container without OdHive's labels.
    #[error("container {0} is not managed by OdHive")]
    NotOurs(String),
    /// Transport error.
    #[error(transparent)]
    Http(#[from] HttpError),
    /// A request that cannot be met (bad name, unknown version, name taken…).
    #[error("{0}")]
    Invalid(String),
    /// No OdHive container (or volume) has this name.
    #[error("no OdHive PostgreSQL named {0}")]
    NotFound(String),
    /// No OdHive Odoo container (or venv volume, or image) has this name.
    #[error("no OdHive Odoo container named {0}")]
    OdooNotFound(String),
    /// Reading or writing a file OdHive keeps for a container failed.
    #[error("{}: {source}", path.display())]
    Io {
        /// File involved.
        path: PathBuf,
        /// Underlying error.
        source: io::Error,
    },
}

fn list(paths: &[PathBuf]) -> String {
    paths
        .iter()
        .map(|p| p.display().to_string())
        .collect::<Vec<_>>()
        .join(", ")
}

/// Labels of an OdHive container with role `role`.
#[must_use]
pub fn our_labels(role: &str) -> BTreeMap<String, String> {
    BTreeMap::from([
        (LABEL_MANAGED.to_owned(), LABEL_MANAGED_VALUE.to_owned()),
        (LABEL_ROLE.to_owned(), role.to_owned()),
    ])
}

/// True when `labels` mark an OdHive container.
#[must_use]
pub fn is_ours(labels: &BTreeMap<String, String>) -> bool {
    labels.get(LABEL_MANAGED).map(String::as_str) == Some(LABEL_MANAGED_VALUE)
}

/// Refuses a container that is not OdHive's.
///
/// # Errors
/// [`ContainerError::NotOurs`] naming `id`.
pub fn ensure_ours(id: &str, labels: &BTreeMap<String, String>) -> Result<(), ContainerError> {
    if is_ours(labels) {
        Ok(())
    } else {
        Err(ContainerError::NotOurs(id.to_owned()))
    }
}

/// Query string value (`filters=`) that limits a list call to OdHive's
/// containers.
#[must_use]
pub fn ours_filter() -> String {
    let json = serde_json::json!({ "label": [format!("{LABEL_MANAGED}={LABEL_MANAGED_VALUE}")] });
    percent_encode(&json.to_string())
}

/// Percent-encodes everything but unreserved characters (RFC 3986).
#[must_use]
pub fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// What `/version` reports.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EngineVersion {
    /// Docker or Podman.
    pub kind: EngineKind,
    /// Engine version.
    pub version: String,
    /// Highest API version served.
    pub api_version: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawVersion {
    #[serde(default)]
    version: String,
    #[serde(default)]
    api_version: String,
    #[serde(default)]
    components: Vec<RawComponent>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawComponent {
    #[serde(default)]
    name: String,
}

/// Reads a `/version` body.
///
/// # Errors
/// [`ContainerError::BadResponse`] for anything but the expected JSON.
pub fn parse_version(body: &[u8]) -> Result<EngineVersion, ContainerError> {
    let raw: RawVersion =
        serde_json::from_slice(body).map_err(|e| ContainerError::BadResponse(e.to_string()))?;
    if raw.version.is_empty() {
        return Err(ContainerError::BadResponse("no version".into()));
    }
    let podman = raw
        .components
        .iter()
        .any(|c| c.name.to_ascii_lowercase().contains("podman"));
    Ok(EngineVersion {
        kind: if podman {
            EngineKind::Podman
        } else {
            EngineKind::Docker
        },
        version: raw.version,
        api_version: raw.api_version,
    })
}

/// What `/info` reports that OdHive uses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EngineInfo {
    /// The engine runs as the user (its `SecurityOptions` list
    /// `name=rootless`; Docker and Podman both report it there).
    pub rootless: bool,
    /// Containers the engine has, all states.
    pub containers: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawInfo {
    #[serde(default)]
    security_options: Vec<String>,
    #[serde(default)]
    containers: u64,
}

/// Reads an `/info` body.
///
/// # Errors
/// [`ContainerError::BadResponse`] for anything but a JSON object.
pub fn parse_info(body: &[u8]) -> Result<EngineInfo, ContainerError> {
    let raw: RawInfo =
        serde_json::from_slice(body).map_err(|e| ContainerError::BadResponse(e.to_string()))?;
    let rootless = raw.security_options.iter().any(|o| {
        o.split(',')
            .any(|part| part.trim().eq_ignore_ascii_case("name=rootless"))
    });
    Ok(EngineInfo {
        rootless,
        containers: raw.containers,
    })
}

/// Oldest engine API version OdHive works with ([`API_PREFIX`]).
pub const MIN_API_VERSION: (u32, u32) = (1, 41);

/// True when the engine's `api_version` (e.g. `1.47`) is at least
/// [`MIN_API_VERSION`]; false when it cannot be read.
#[must_use]
pub fn api_supported(api_version: &str) -> bool {
    let mut parts = api_version.trim().split('.');
    let major = parts.next().and_then(|p| p.parse::<u32>().ok());
    let minor = parts.next().and_then(|p| p.parse::<u32>().ok());
    match (major, minor) {
        (Some(major), Some(minor)) => (major, minor) >= MIN_API_VERSION,
        _ => false,
    }
}

/// A connection to a container engine that answered a ping.
#[derive(Debug, Clone)]
pub struct Engine {
    socket: PathBuf,
    rootless: Option<bool>,
    timeout: Duration,
}

impl Engine {
    /// Finds the engine socket and checks that it answers.
    ///
    /// Returns [`ContainerError::Disabled`] without touching the file system
    /// when the feature is off.
    ///
    /// # Errors
    /// Disabled, no socket, no permission, not running, or a transport error.
    pub async fn connect(settings: &ContainerSettings) -> Result<Self, ContainerError> {
        Self::connect_with_timeout(settings, http::DEFAULT_TIMEOUT).await
    }

    /// [`Engine::connect`] with `timeout` for each call (the environment
    /// check uses a short one).
    ///
    /// # Errors
    /// See [`Engine::connect`].
    pub async fn connect_with_timeout(
        settings: &ContainerSettings,
        timeout: Duration,
    ) -> Result<Self, ContainerError> {
        if !settings.enabled {
            return Err(ContainerError::Disabled);
        }
        let rt = socket::runtime_dir();
        let cands = socket::candidates(settings.engine, settings.socket.as_deref(), Some(&rt));
        Self::connect_to(&cands, timeout).await
    }

    /// Tries `candidates` in order; the first socket that exists decides.
    async fn connect_to(
        candidates: &[Candidate],
        timeout: Duration,
    ) -> Result<Self, ContainerError> {
        for c in candidates {
            match std::fs::metadata(&c.path) {
                Ok(m) if m.file_type().is_socket() => {}
                Ok(_) => continue,
                Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                    return Err(ContainerError::PermissionDenied {
                        path: c.path.clone(),
                    });
                }
                Err(_) => continue,
            }
            let engine = Self {
                socket: c.path.clone(),
                rootless: c.rootless,
                timeout,
            };
            engine.ping().await?;
            return Ok(engine);
        }
        Err(ContainerError::NoSocket {
            tried: candidates.iter().map(|c| c.path.clone()).collect(),
        })
    }

    /// Socket in use.
    #[must_use]
    pub fn socket(&self) -> &Path {
        &self.socket
    }

    /// Whether the socket is a per-user one; `None` for a socket the user set.
    #[must_use]
    pub fn rootless(&self) -> Option<bool> {
        self.rootless
    }

    /// `GET /_ping`.
    ///
    /// # Errors
    /// Not running, no permission, transport or API error.
    pub async fn ping(&self) -> Result<(), ContainerError> {
        self.call(Method::Get, "/_ping", None).await.map(drop)
    }

    /// `GET /version`.
    ///
    /// # Errors
    /// See [`Engine::ping`], or a body that is not a version.
    pub async fn version(&self) -> Result<EngineVersion, ContainerError> {
        let r = self.call(Method::Get, "/version", None).await?;
        parse_version(&r.body)
    }

    /// `GET /info`.
    ///
    /// # Errors
    /// See [`Engine::ping`], or a body that is not an info object.
    pub async fn info(&self) -> Result<EngineInfo, ContainerError> {
        let r = self.call(Method::Get, "/info", None).await?;
        parse_info(&r.body)
    }

    /// An engine on `socket` without a ping (tests in this crate).
    #[cfg(test)]
    pub(crate) fn at(socket: &Path, timeout: Duration) -> Self {
        Self {
            socket: socket.to_path_buf(),
            rootless: None,
            timeout,
        }
    }

    /// One API call; `path` is relative to [`API_PREFIX`]. A non-`2xx` status
    /// becomes [`ContainerError::Api`].
    ///
    /// # Errors
    /// Transport errors mapped to friendly ones, or [`ContainerError::Api`].
    pub async fn call(
        &self,
        method: Method,
        path: &str,
        body: Option<&serde_json::Value>,
    ) -> Result<Response, ContainerError> {
        self.call_with_timeout(method, path, body, self.timeout)
            .await
    }

    /// [`Engine::call`] with its own `timeout` (an image pull or a stop takes
    /// longer than the usual call).
    ///
    /// # Errors
    /// See [`Engine::call`].
    pub async fn call_with_timeout(
        &self,
        method: Method,
        path: &str,
        body: Option<&serde_json::Value>,
        timeout: Duration,
    ) -> Result<Response, ContainerError> {
        let body = body.map(|b| b.to_string().into_bytes());
        self.call_raw(method, path, body.as_deref(), http::JSON, timeout)
            .await
    }

    /// [`Engine::call_with_timeout`] with a raw body of `content_type` (an
    /// image build sends its context as [`http::TAR`]).
    ///
    /// # Errors
    /// See [`Engine::call`].
    pub async fn call_raw(
        &self,
        method: Method,
        path: &str,
        body: Option<&[u8]>,
        content_type: &'static str,
        timeout: Duration,
    ) -> Result<Response, ContainerError> {
        let target = format!("{API_PREFIX}{path}");
        let r = http::request_typed(&self.socket, method, &target, body, content_type, timeout)
            .await
            .map_err(|e| classify(e, &self.socket))?;
        if r.is_success() {
            Ok(r)
        } else {
            Err(api_error(&r))
        }
    }
}

/// Maps a transport error on `path` to a friendly one.
fn classify(err: HttpError, path: &Path) -> ContainerError {
    match &err {
        HttpError::Io(e) => match e.kind() {
            io::ErrorKind::PermissionDenied => ContainerError::PermissionDenied {
                path: path.to_path_buf(),
            },
            io::ErrorKind::ConnectionRefused | io::ErrorKind::NotFound => {
                ContainerError::NotRunning {
                    path: path.to_path_buf(),
                }
            }
            _ => ContainerError::Http(err),
        },
        _ => ContainerError::Http(err),
    }
}

fn api_error(r: &Response) -> ContainerError {
    #[derive(Deserialize)]
    struct Msg {
        message: String,
    }
    let message = serde_json::from_slice::<Msg>(&r.body).map_or_else(
        |_| {
            let text = String::from_utf8_lossy(&r.body);
            text.chars().take(500).collect::<String>().trim().to_owned()
        },
        |m| m.message,
    );
    ContainerError::Api {
        status: r.status,
        message,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::UnixListener;

    const PODMAN_VERSION: &str = r#"{"Platform":{"Name":"linux/amd64/arch-unknown"},"Components":[{"Name":"Podman Engine","Version":"5.3.1"}],"Version":"5.3.1","ApiVersion":"1.41","Os":"linux"}"#;
    const DOCKER_VERSION: &str = r#"{"Components":[{"Name":"Engine","Version":"27.3.1"},{"Name":"containerd"}],"Version":"27.3.1","ApiVersion":"1.47","Os":"linux"}"#;

    /// Serves canned answers by request line; records every request line.
    async fn fake_engine(
        listener: UnixListener,
        answers: Vec<(&'static str, &'static str)>,
    ) -> Vec<String> {
        let mut seen = Vec::new();
        for _ in 0..answers.len() {
            let (mut s, _) = listener.accept().await.expect("accept");
            let mut buf = vec![0u8; 8192];
            let mut got = Vec::new();
            loop {
                let n = s.read(&mut buf).await.expect("read");
                got.extend_from_slice(&buf[..n]);
                if n == 0 || got.windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            let line = String::from_utf8_lossy(&got)
                .lines()
                .next()
                .unwrap_or_default()
                .to_owned();
            let reply = answers
                .iter()
                .find(|(req, _)| line.starts_with(req))
                .map_or("HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n", |a| {
                    a.1
                });
            s.write_all(reply.as_bytes()).await.expect("write");
            s.shutdown().await.ok();
            seen.push(line);
        }
        seen
    }

    fn enabled(socket: &Path) -> ContainerSettings {
        ContainerSettings {
            enabled: true,
            engine: EngineChoice::Auto,
            socket: Some(socket.to_path_buf()),
        }
    }

    #[test]
    fn settings_are_off_by_default() {
        let s = ContainerSettings::default();
        assert!(!s.enabled);
        assert_eq!(s.engine, EngineChoice::Auto);
        assert!(s.socket.is_none());
        assert!(s.is_default());
    }

    #[tokio::test]
    async fn turned_off_never_touches_the_socket() {
        let dir = tempfile::tempdir().expect("tmp");
        let path = dir.path().join("engine.sock");
        let listener = UnixListener::bind(&path).expect("bind");
        let settings = ContainerSettings {
            enabled: false,
            ..enabled(&path)
        };
        assert!(matches!(
            Engine::connect(&settings).await,
            Err(ContainerError::Disabled)
        ));
        let accepted = tokio::time::timeout(Duration::from_millis(100), listener.accept()).await;
        assert!(accepted.is_err(), "a turned-off feature connected");
    }

    #[tokio::test]
    async fn connects_pings_and_reads_the_version() {
        let dir = tempfile::tempdir().expect("tmp");
        let path = dir.path().join("engine.sock");
        let listener = UnixListener::bind(&path).expect("bind");
        let ping = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nOK";
        let version = Box::leak(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{PODMAN_VERSION}\r\n0\r\n\r\n",
                PODMAN_VERSION.len()
            )
            .into_boxed_str(),
        );
        let server = tokio::spawn(fake_engine(
            listener,
            vec![
                ("GET /v1.41/_ping ", ping),
                ("GET /v1.41/version ", version),
            ],
        ));
        let engine = Engine::connect(&enabled(&path)).await.expect("connect");
        assert_eq!(engine.socket(), path);
        assert_eq!(engine.rootless(), None);
        let v = engine.version().await.expect("version");
        assert_eq!(v.kind, EngineKind::Podman);
        assert_eq!(v.version, "5.3.1");
        let seen = server.await.expect("server");
        assert_eq!(
            seen,
            ["GET /v1.41/_ping HTTP/1.1", "GET /v1.41/version HTTP/1.1"]
        );
    }

    #[tokio::test]
    async fn api_errors_carry_the_engine_message() {
        let dir = tempfile::tempdir().expect("tmp");
        let path = dir.path().join("engine.sock");
        let listener = UnixListener::bind(&path).expect("bind");
        let body = r#"{"message":"No such container: x"}"#;
        let reply = Box::leak(
            format!(
                "HTTP/1.1 404 Not Found\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )
            .into_boxed_str(),
        );
        let server = tokio::spawn(fake_engine(
            listener,
            vec![("GET /v1.41/containers/x/json ", reply)],
        ));
        let engine = Engine {
            socket: path,
            rootless: Some(true),
            timeout: Duration::from_secs(5),
        };
        let err = engine
            .call(Method::Get, "/containers/x/json", None)
            .await
            .expect_err("404");
        match err {
            ContainerError::Api { status, message } => {
                assert_eq!(status, 404);
                assert_eq!(message, "No such container: x");
            }
            other => panic!("{other:?}"),
        }
        server.await.expect("server");
    }

    #[tokio::test]
    async fn missing_and_stale_sockets_are_told_apart() {
        let dir = tempfile::tempdir().expect("tmp");
        let missing = dir.path().join("none.sock");
        let err = Engine::connect(&enabled(&missing)).await.expect_err("none");
        assert!(
            matches!(&err, ContainerError::NoSocket { tried } if tried == std::slice::from_ref(&missing)),
            "{err:?}"
        );

        let stale = dir.path().join("stale.sock");
        drop(UnixListener::bind(&stale).expect("bind"));
        let err = Engine::connect(&enabled(&stale)).await.expect_err("stale");
        assert!(matches!(err, ContainerError::NotRunning { .. }), "{err:?}");

        let plain = dir.path().join("plain.sock");
        std::fs::write(&plain, b"").expect("write");
        let err = Engine::connect(&enabled(&plain)).await.expect_err("file");
        assert!(matches!(err, ContainerError::NoSocket { .. }), "{err:?}");
    }

    #[test]
    fn io_errors_map_to_friendly_ones() {
        let p = Path::new("/run/x.sock");
        let e = classify(
            HttpError::Io(io::Error::from(io::ErrorKind::PermissionDenied)),
            p,
        );
        assert!(matches!(e, ContainerError::PermissionDenied { .. }));
        assert!(e.to_string().contains("/run/x.sock"));
        let e = classify(HttpError::Timeout, p);
        assert!(matches!(e, ContainerError::Http(HttpError::Timeout)));
    }

    #[test]
    fn version_tells_podman_from_docker() {
        let p = parse_version(PODMAN_VERSION.as_bytes()).expect("podman");
        assert_eq!(p.kind, EngineKind::Podman);
        assert_eq!(p.api_version, "1.41");
        let d = parse_version(DOCKER_VERSION.as_bytes()).expect("docker");
        assert_eq!(d.kind, EngineKind::Docker);
        assert_eq!(d.version, "27.3.1");
        assert!(parse_version(b"{}").is_err());
        assert!(parse_version(b"not json").is_err());
    }

    #[test]
    fn info_tells_rootless_engines() {
        let podman = br#"{"Containers":3,"SecurityOptions":["name=seccomp,profile=default","name=rootless"]}"#;
        let i = parse_info(podman).expect("podman");
        assert!(i.rootless);
        assert_eq!(i.containers, 3);
        let docker = br#"{"Containers":0,"SecurityOptions":["name=apparmor","name=seccomp,profile=builtin","name=cgroupns"]}"#;
        assert!(!parse_info(docker).expect("docker").rootless);
        let combined = br#"{"SecurityOptions":["name=seccomp,profile=default,name=rootless"]}"#;
        assert!(parse_info(combined).expect("combined").rootless);
        assert!(!parse_info(b"{}").expect("empty").rootless);
        assert!(parse_info(b"\"text\"").is_err());
    }

    #[test]
    fn api_versions_below_1_41_are_refused() {
        assert!(api_supported("1.41"));
        assert!(api_supported("1.47"));
        assert!(api_supported("2.0"));
        assert!(!api_supported("1.40"));
        assert!(!api_supported("1"));
        assert!(!api_supported(""));
        assert!(!api_supported("x.y"));
    }

    #[test]
    fn only_labelled_containers_are_ours() {
        let ours = our_labels(ROLE_POSTGRES);
        assert!(is_ours(&ours));
        assert!(ensure_ours("abc", &ours).is_ok());
        let mut other = BTreeMap::new();
        assert!(matches!(
            ensure_ours("abc", &other),
            Err(ContainerError::NotOurs(id)) if id == "abc"
        ));
        other.insert(LABEL_MANAGED.to_owned(), "yes".to_owned());
        assert!(!is_ours(&other));
        other.insert(LABEL_ROLE.to_owned(), ROLE_POSTGRES.to_owned());
        assert!(!is_ours(&other));
    }

    #[test]
    fn the_list_filter_selects_our_label() {
        let f = ours_filter();
        assert_eq!(
            f,
            "%7B%22label%22%3A%5B%22io.odhive.managed%3Dtrue%22%5D%7D"
        );
        assert!(http::valid_target(&format!(
            "/v1.41/containers/json?all=1&filters={f}"
        )));
    }
}
