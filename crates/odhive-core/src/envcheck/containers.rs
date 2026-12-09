//! Container engine check: Docker or Podman for PostgreSQL in a container.
//!
//! Off by default. While `[containers] enabled` is false the check says so
//! and touches no socket. When on, it finds the engine's API socket (see
//! [`crate::container::socket`]), pings it and reads `/version` and `/info`:
//! engine, version, API version and whether it runs rootless. Problems are
//! warnings — projects can still use PostgreSQL on this machine — and each
//! has a fix whose commands are text for the user.

use std::time::Duration;

use super::{Check, CheckId, Fix, Status};
use crate::container::{
    self, ContainerError, ContainerSettings, Engine, EngineInfo, EngineKind, EngineVersion,
};
use crate::syslib::PackageManager;

const DOCS_URL: &str = "https://podman.io/docs/installation";

/// Runs the check. Never fails: problems are findings.
pub(super) async fn check(
    settings: &ContainerSettings,
    pm: Option<PackageManager>,
    timeout: Duration,
) -> Check {
    if !settings.enabled {
        return off();
    }
    match Engine::connect_with_timeout(settings, timeout).await {
        Ok(engine) => {
            let (version, info) = tokio::join!(engine.version(), engine.info());
            found(&engine, version, info, pm)
        }
        Err(e) => failed(&e, settings, pm),
    }
}

/// The feature is off: nothing was looked at.
fn off() -> Check {
    let mut c = Check::new(
        CheckId::Containers,
        Status::Info,
        "Off: projects use PostgreSQL on this machine",
    );
    c.details.push(
        "OdHive can run PostgreSQL in a Docker or Podman container instead. \
         Turn it on with enabled = true under [containers] in config.toml."
            .to_owned(),
    );
    c
}

fn engine_name(kind: EngineKind) -> &'static str {
    match kind {
        EngineKind::Podman => "Podman",
        EngineKind::Docker => "Docker",
    }
}

/// The engine answered a ping; judge its version and mode.
fn found(
    engine: &Engine,
    version: Result<EngineVersion, ContainerError>,
    info: Result<EngineInfo, ContainerError>,
    pm: Option<PackageManager>,
) -> Check {
    let socket = engine.socket().display().to_string();
    let version = match version {
        Ok(v) => v,
        Err(e) => {
            let mut c = Check::new(
                CheckId::Containers,
                Status::Warning,
                "The container engine answered but its version could not be read",
            );
            c.location = Some(socket);
            c.details.push(e.to_string());
            return c;
        }
    };
    let name = engine_name(version.kind);
    // `/info` is the engine's own word; the socket's place is the fallback.
    let rootless = match &info {
        Ok(i) => Some(i.rootless),
        Err(_) => engine.rootless(),
    };
    let mode = match rootless {
        Some(true) => "rootless",
        Some(false) => "rootful",
        None => "mode unknown",
    };
    let mut c = Check::new(
        CheckId::Containers,
        Status::Ok,
        format!("{name} {} ({mode})", version.version),
    );
    c.version = Some(version.version.clone());
    c.location = Some(socket);
    c.details
        .push(format!("API version {}", version.api_version));
    match &info {
        Ok(i) => {
            let s = if i.containers == 1 { "" } else { "s" };
            c.details
                .push(format!("{} container{s} on this engine", i.containers));
        }
        Err(e) => c.details.push(format!("Engine details not read: {e}")),
    }
    if rootless != Some(true) {
        c.details.push(format!(
            "Access to a rootful {name} socket is root-equivalent. Rootless Podman is preferred."
        ));
    }
    if version.kind == EngineKind::Docker
        && rootless != Some(true)
        && docker_leaks_loopback_ports(&version.version)
    {
        c.status = Status::Warning;
        c.summary = format!(
            "Docker {} (rootful) lets other machines on your network reach its \
             127.0.0.1 ports",
            version.version
        );
        c.details.push(
            "Before Docker 28.0, a rootful Docker accepts packets for a port published on \
             127.0.0.1 from any machine on the same network segment, so OdHive's \
             PostgreSQL and Odoo containers are not limited to this machine."
                .to_owned(),
        );
        c.fix = Some(Fix {
            text: "Update Docker to 28.0 or newer, or use rootless Podman (or rootless \
                   Docker), whose ports stay on this machine."
                .to_owned(),
            commands: vec![start_command(EngineKind::Podman)],
            url: Some(DOCKER_LOOPBACK_URL.to_owned()),
        });
    }
    if !container::api_supported(&version.api_version) {
        let (major, minor) = container::MIN_API_VERSION;
        c.status = Status::Warning;
        c.summary = format!(
            "{name} {} is too old (API {} < {major}.{minor})",
            version.version, version.api_version
        );
        c.fix = Some(Fix {
            text: format!(
                "Update {name}: OdHive needs Docker 20.10 or Podman 4 or newer \
                 (API {major}.{minor})."
            ),
            commands: install_commands(version.kind, pm),
            url: Some(DOCS_URL.to_owned()),
        });
    }
    c
}

/// Docker's note on ports published to `127.0.0.1` before Engine 28.0.
const DOCKER_LOOPBACK_URL: &str = "https://github.com/moby/moby/issues/45610";

/// True for a Docker Engine older than 28.0: a rootful one forwards packets
/// from other machines of the same network segment to ports published on
/// `127.0.0.1` (moby/moby#45610, fixed in 28.0.0). An unreadable version
/// counts as old.
#[must_use]
pub fn docker_leaks_loopback_ports(version: &str) -> bool {
    let major: String = version
        .trim()
        .trim_start_matches(['v', 'V'])
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    major.parse::<u32>().map_or(true, |m| m < 28)
}

/// No usable engine; a warning with a fix for the cause.
fn failed(err: &ContainerError, settings: &ContainerSettings, pm: Option<PackageManager>) -> Check {
    let docker_only = settings.engine == container::EngineChoice::Docker;
    let kind = if docker_only {
        EngineKind::Docker
    } else {
        EngineKind::Podman
    };
    let mut c = Check::new(CheckId::Containers, Status::Warning, String::new());
    match err {
        ContainerError::NoSocket { tried } => {
            c.summary = "No Docker or Podman socket found".to_owned();
            c.details
                .extend(tried.iter().map(|p| format!("Not found: {}", p.display())));
            let mut commands = install_commands(kind, pm);
            commands.push(start_command(kind));
            c.fix = Some(Fix {
                text: if docker_only {
                    "Install Docker and start it, or set socket under [containers] \
                     in config.toml to its API socket."
                        .to_owned()
                } else {
                    "Install Podman and turn on its per-user API socket, or set socket \
                     under [containers] in config.toml to your engine's API socket."
                        .to_owned()
                },
                commands,
                url: Some(DOCS_URL.to_owned()),
            });
        }
        ContainerError::PermissionDenied { path } => {
            c.summary = format!("No permission to use {}", path.display());
            c.location = Some(path.display().to_string());
            c.fix = Some(Fix {
                text: "This socket belongs to a rootful engine. Use rootless Podman \
                       (its socket is per user) instead of giving this user root-equivalent \
                       access to the system socket."
                    .to_owned(),
                commands: vec![start_command(EngineKind::Podman)],
                url: Some(DOCS_URL.to_owned()),
            });
        }
        ContainerError::NotRunning { path } => {
            c.summary = "The container engine is not running".to_owned();
            c.location = Some(path.display().to_string());
            let kind = engine_at(path, kind);
            c.fix = Some(Fix {
                text: format!(
                    "Start {} and try again; nothing answers on {}.",
                    engine_name(kind),
                    path.display()
                ),
                commands: vec![start_command_for(path, kind)],
                url: None,
            });
        }
        ContainerError::Disabled => return off(),
        other => {
            c.summary = "The container engine could not be checked".to_owned();
            c.details.push(other.to_string());
        }
    }
    c
}

/// Which engine a socket path most likely belongs to.
fn engine_at(path: &std::path::Path, fallback: EngineKind) -> EngineKind {
    let p = path.to_string_lossy();
    if p.contains("podman") {
        EngineKind::Podman
    } else if p.contains("docker") {
        EngineKind::Docker
    } else {
        fallback
    }
}

fn install_commands(kind: EngineKind, pm: Option<PackageManager>) -> Vec<String> {
    let Some(pm) = pm else {
        return Vec::new();
    };
    let package = match (kind, pm) {
        (EngineKind::Podman, _) => "podman",
        (EngineKind::Docker, PackageManager::Apt) => "docker.io",
        (EngineKind::Docker, PackageManager::Pacman) => "docker",
        (EngineKind::Docker, PackageManager::Dnf) => "moby-engine",
    };
    vec![pm.install_command(&[package])]
}

/// Turns on the engine's usual socket: per user for Podman.
fn start_command(kind: EngineKind) -> String {
    match kind {
        EngineKind::Podman => "systemctl --user enable --now podman.socket".to_owned(),
        EngineKind::Docker => "sudo systemctl enable --now docker.socket".to_owned(),
    }
}

/// Starts whatever should be serving `path`.
fn start_command_for(path: &std::path::Path, kind: EngineKind) -> String {
    let p = path.to_string_lossy();
    match kind {
        EngineKind::Podman if p.starts_with("/run/podman") => {
            "sudo systemctl start podman.socket".to_owned()
        }
        EngineKind::Podman => "systemctl --user start podman.socket".to_owned(),
        EngineKind::Docker if p.starts_with("/run/user/") => {
            "systemctl --user start docker".to_owned()
        }
        EngineKind::Docker => "sudo systemctl start docker".to_owned(),
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::path::{Path, PathBuf};

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::UnixListener;

    use super::*;
    use crate::container::EngineChoice;

    const DOCKER_VERSION: &str = r#"{"Components":[{"Name":"Engine","Version":"28.5.1"}],"Version":"28.5.1","ApiVersion":"1.51"}"#;
    const DOCKER_27_VERSION: &str = r#"{"Components":[{"Name":"Engine","Version":"27.3.1"}],"Version":"27.3.1","ApiVersion":"1.47"}"#;
    const OLD_DOCKER_VERSION: &str =
        r#"{"Components":[{"Name":"Engine"}],"Version":"19.03.15","ApiVersion":"1.40"}"#;
    const PODMAN_VERSION: &str = r#"{"Components":[{"Name":"Podman Engine","Version":"5.3.1"}],"Version":"5.3.1","ApiVersion":"1.41"}"#;
    const ROOTLESS_INFO: &str =
        r#"{"Containers":1,"SecurityOptions":["name=seccomp,profile=default","name=rootless"]}"#;
    const ROOTFUL_INFO: &str = r#"{"Containers":4,"SecurityOptions":["name=apparmor"]}"#;

    fn ok(body: &str) -> String {
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
    }

    /// Answers `/_ping`, `/version` and `/info`; returns the request lines.
    async fn engine(listener: UnixListener, version: String, info: String) -> Vec<String> {
        let mut seen = Vec::new();
        for _ in 0..3 {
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
            let reply = if line.starts_with("GET /v1.41/_ping ") {
                "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nOK".to_owned()
            } else if line.starts_with("GET /v1.41/version ") {
                version.clone()
            } else if line.starts_with("GET /v1.41/info ") {
                info.clone()
            } else {
                "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".to_owned()
            };
            s.write_all(reply.as_bytes()).await.expect("write");
            s.shutdown().await.ok();
            seen.push(line);
        }
        seen.sort();
        seen
    }

    /// A rootless Podman 5 answering one check.
    pub(in crate::envcheck) async fn fake_podman(listener: UnixListener) -> Vec<String> {
        engine(listener, ok(PODMAN_VERSION), ok(ROOTLESS_INFO)).await
    }

    fn on(socket: &Path, engine: EngineChoice) -> ContainerSettings {
        ContainerSettings {
            enabled: true,
            engine,
            socket: Some(socket.to_path_buf()),
        }
    }

    const T: Duration = Duration::from_secs(5);

    #[tokio::test]
    async fn off_is_optional_and_touches_no_socket() {
        let dir = tempfile::tempdir().expect("tmp");
        let path = dir.path().join("engine.sock");
        let listener = UnixListener::bind(&path).expect("bind");
        let settings = ContainerSettings {
            enabled: false,
            ..on(&path, EngineChoice::Auto)
        };
        let c = check(&settings, Some(PackageManager::Apt), T).await;
        assert_eq!(c.id, CheckId::Containers);
        assert_eq!(c.status, Status::Info);
        assert!(c.summary.starts_with("Off"), "{}", c.summary);
        assert!(c.fix.is_none());
        assert!(c.location.is_none());
        let accepted = tokio::time::timeout(Duration::from_millis(100), listener.accept()).await;
        assert!(accepted.is_err(), "a turned-off check connected");
    }

    #[tokio::test]
    async fn rootless_podman_is_ok() {
        let dir = tempfile::tempdir().expect("tmp");
        let path = dir.path().join("podman.sock");
        let listener = UnixListener::bind(&path).expect("bind");
        let server = tokio::spawn(engine(listener, ok(PODMAN_VERSION), ok(ROOTLESS_INFO)));
        let c = check(&on(&path, EngineChoice::Auto), None, T).await;
        assert_eq!(c.status, Status::Ok, "{c:?}");
        assert_eq!(c.summary, "Podman 5.3.1 (rootless)");
        assert_eq!(c.version.as_deref(), Some("5.3.1"));
        assert_eq!(c.location.as_deref(), Some(path.to_str().expect("utf8")));
        assert!(c.details.contains(&"API version 1.41".to_owned()));
        assert!(c.details.contains(&"1 container on this engine".to_owned()));
        assert!(!c.details.iter().any(|d| d.contains("root-equivalent")));
        assert!(c.fix.is_none());
        assert_eq!(
            server.await.expect("server"),
            [
                "GET /v1.41/_ping HTTP/1.1",
                "GET /v1.41/info HTTP/1.1",
                "GET /v1.41/version HTTP/1.1"
            ]
        );
    }

    #[tokio::test]
    async fn rootful_docker_is_ok_with_a_note() {
        let dir = tempfile::tempdir().expect("tmp");
        let path = dir.path().join("docker.sock");
        let listener = UnixListener::bind(&path).expect("bind");
        let server = tokio::spawn(engine(listener, ok(DOCKER_VERSION), ok(ROOTFUL_INFO)));
        let c = check(&on(&path, EngineChoice::Docker), None, T).await;
        assert_eq!(c.status, Status::Ok, "{c:?}");
        assert_eq!(c.summary, "Docker 28.5.1 (rootful)");
        assert!(
            c.details
                .contains(&"4 containers on this engine".to_owned())
        );
        assert!(c.details.iter().any(|d| d.contains("root-equivalent")));
        server.await.expect("server");
    }

    #[tokio::test]
    async fn rootful_docker_before_28_warns_its_loopback_ports_reach_the_network() {
        let dir = tempfile::tempdir().expect("tmp");
        let path = dir.path().join("docker.sock");
        let listener = UnixListener::bind(&path).expect("bind");
        let server = tokio::spawn(engine(listener, ok(DOCKER_27_VERSION), ok(ROOTFUL_INFO)));
        let c = check(&on(&path, EngineChoice::Docker), None, T).await;
        assert_eq!(c.status, Status::Warning, "{c:?}");
        assert!(c.summary.contains("other machines"), "{}", c.summary);
        assert!(c.details.iter().any(|d| d.contains("Before Docker 28.0")));
        let fix = c.fix.expect("fix");
        assert!(fix.text.contains("28.0"), "{}", fix.text);
        assert_eq!(fix.url.as_deref(), Some(DOCKER_LOOPBACK_URL));
        server.await.expect("server");
    }

    #[tokio::test]
    async fn rootless_docker_before_28_is_ok() {
        let dir = tempfile::tempdir().expect("tmp");
        let path = dir.path().join("docker.sock");
        let listener = UnixListener::bind(&path).expect("bind");
        let server = tokio::spawn(engine(listener, ok(DOCKER_27_VERSION), ok(ROOTLESS_INFO)));
        let c = check(&on(&path, EngineChoice::Docker), None, T).await;
        assert_eq!(c.status, Status::Ok, "{c:?}");
        assert_eq!(c.summary, "Docker 27.3.1 (rootless)");
        server.await.expect("server");
    }

    #[test]
    fn docker_versions_before_28_leak_loopback_ports() {
        for old in [
            "27.3.1",
            "26.1.3+dfsg1",
            "20.10.24",
            "v27.0.0",
            "",
            "unknown",
        ] {
            assert!(docker_leaks_loopback_ports(old), "{old}");
        }
        for new in ["28.0.0", "28.5.1", "29.0.0-rc.1", " 30.1 "] {
            assert!(!docker_leaks_loopback_ports(new), "{new}");
        }
    }

    #[tokio::test]
    async fn an_old_engine_is_a_warning() {
        let dir = tempfile::tempdir().expect("tmp");
        let path = dir.path().join("docker.sock");
        let listener = UnixListener::bind(&path).expect("bind");
        let server = tokio::spawn(engine(listener, ok(OLD_DOCKER_VERSION), ok(ROOTFUL_INFO)));
        let c = check(&on(&path, EngineChoice::Auto), Some(PackageManager::Apt), T).await;
        assert_eq!(c.status, Status::Warning);
        assert!(c.summary.contains("too old"), "{}", c.summary);
        let fix = c.fix.expect("fix");
        assert_eq!(fix.commands, ["sudo apt install docker.io"]);
        server.await.expect("server");
    }

    #[tokio::test]
    async fn unreadable_info_falls_back_to_the_socket_place() {
        let dir = tempfile::tempdir().expect("tmp");
        let path = dir.path().join("engine.sock");
        let listener = UnixListener::bind(&path).expect("bind");
        let server = tokio::spawn(engine(listener, ok(PODMAN_VERSION), ok("\"text\"")));
        let c = check(&on(&path, EngineChoice::Auto), None, T).await;
        assert_eq!(c.status, Status::Ok);
        // A user-set socket: the mode is unknown.
        assert_eq!(c.summary, "Podman 5.3.1 (mode unknown)");
        assert!(
            c.details
                .iter()
                .any(|d| d.starts_with("Engine details not read"))
        );
        server.await.expect("server");
    }

    #[tokio::test]
    async fn a_missing_socket_offers_podman() {
        let dir = tempfile::tempdir().expect("tmp");
        let path = dir.path().join("none.sock");
        let c = check(
            &on(&path, EngineChoice::Auto),
            Some(PackageManager::Pacman),
            T,
        )
        .await;
        assert_eq!(c.status, Status::Warning);
        assert_eq!(c.summary, "No Docker or Podman socket found");
        assert_eq!(c.details, [format!("Not found: {}", path.display())]);
        let fix = c.fix.expect("fix");
        assert_eq!(
            fix.commands,
            [
                "sudo pacman -S --needed podman",
                "systemctl --user enable --now podman.socket"
            ]
        );
        let c = check(
            &on(&path, EngineChoice::Docker),
            Some(PackageManager::Dnf),
            T,
        )
        .await;
        assert_eq!(
            c.fix.expect("fix").commands,
            [
                "sudo dnf install moby-engine",
                "sudo systemctl enable --now docker.socket"
            ]
        );
        let c = check(&on(&path, EngineChoice::Auto), None, T).await;
        assert_eq!(
            c.fix.expect("fix").commands,
            ["systemctl --user enable --now podman.socket"]
        );
    }

    #[tokio::test]
    async fn a_stale_socket_is_not_running() {
        let dir = tempfile::tempdir().expect("tmp");
        let path = dir.path().join("podman.sock");
        drop(UnixListener::bind(&path).expect("bind"));
        let c = check(&on(&path, EngineChoice::Auto), None, T).await;
        assert_eq!(c.status, Status::Warning);
        assert_eq!(c.summary, "The container engine is not running");
        let fix = c.fix.expect("fix");
        assert!(fix.text.starts_with("Start Podman"), "{}", fix.text);
        assert_eq!(fix.commands, ["systemctl --user start podman.socket"]);
    }

    #[test]
    fn no_permission_steers_to_rootless_podman() {
        let err = ContainerError::PermissionDenied {
            path: PathBuf::from("/var/run/docker.sock"),
        };
        let c = failed(&err, &ContainerSettings::default(), None);
        assert_eq!(c.status, Status::Warning);
        assert_eq!(c.summary, "No permission to use /var/run/docker.sock");
        let fix = c.fix.expect("fix");
        assert!(fix.text.contains("rootless Podman"), "{}", fix.text);
        assert!(!fix.commands.iter().any(|c| c.contains("usermod")));
    }

    #[test]
    fn start_commands_follow_the_socket() {
        let p = |s: &str| PathBuf::from(s);
        assert_eq!(
            start_command_for(&p("/run/podman/podman.sock"), EngineKind::Podman),
            "sudo systemctl start podman.socket"
        );
        assert_eq!(
            start_command_for(&p("/run/user/1000/docker.sock"), EngineKind::Docker),
            "systemctl --user start docker"
        );
        assert_eq!(
            start_command_for(&p("/var/run/docker.sock"), EngineKind::Docker),
            "sudo systemctl start docker"
        );
        assert_eq!(
            engine_at(&p("/srv/e.sock"), EngineKind::Docker),
            EngineKind::Docker
        );
        assert_eq!(
            engine_at(&p("/run/podman/podman.sock"), EngineKind::Docker),
            EngineKind::Podman
        );
    }
}
