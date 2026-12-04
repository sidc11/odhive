//! Where the container engine's API socket is looked for.
//!
//! Only unix sockets on this machine are used, never TCP. `DOCKER_HOST` and
//! `CONTAINER_HOST` are not read: the service often runs without the user's
//! shell environment, so an engine elsewhere is set with `socket` in
//! `[containers]` instead. Rootless Podman comes first.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Which engine the user picked in `[containers] engine`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EngineChoice {
    /// Look for Podman, then Docker.
    #[default]
    Auto,
    /// Podman only.
    Podman,
    /// Docker only.
    Docker,
}

/// A container engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EngineKind {
    /// Podman (its Docker-compatible API).
    Podman,
    /// Docker Engine.
    Docker,
}

/// A socket path to try.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    /// Absolute socket path.
    pub path: PathBuf,
    /// Engine expected behind it; `None` for a socket the user set.
    pub engine: Option<EngineKind>,
    /// Whether this is a per-user (rootless) socket; `None` when unknown.
    pub rootless: Option<bool>,
}

/// Rootful Podman socket (systemd `podman.socket`).
pub const PODMAN_ROOTFUL_SOCKET: &str = "/run/podman/podman.sock";

/// Docker Engine's default socket.
pub const DOCKER_ROOTFUL_SOCKET: &str = "/var/run/docker.sock";

/// The sockets to try, in order.
///
/// `socket` (from the config) wins and is the only candidate. Otherwise the
/// per-user sockets under `runtime_dir` (`$XDG_RUNTIME_DIR`, only when
/// absolute) come before the system ones, Podman before Docker.
#[must_use]
pub fn candidates(
    choice: EngineChoice,
    socket: Option<&Path>,
    runtime_dir: Option<&Path>,
) -> Vec<Candidate> {
    if let Some(path) = socket {
        return vec![Candidate {
            path: path.to_path_buf(),
            engine: match choice {
                EngineChoice::Auto => None,
                EngineChoice::Podman => Some(EngineKind::Podman),
                EngineChoice::Docker => Some(EngineKind::Docker),
            },
            rootless: None,
        }];
    }
    let runtime_dir = runtime_dir.filter(|p| p.is_absolute());
    let mut out = Vec::new();
    let want = |k: EngineKind| match choice {
        EngineChoice::Auto => true,
        EngineChoice::Podman => k == EngineKind::Podman,
        EngineChoice::Docker => k == EngineKind::Docker,
    };
    if let Some(dir) = runtime_dir {
        if want(EngineKind::Podman) {
            out.push(Candidate {
                path: dir.join("podman/podman.sock"),
                engine: Some(EngineKind::Podman),
                rootless: Some(true),
            });
        }
        if want(EngineKind::Docker) {
            out.push(Candidate {
                path: dir.join("docker.sock"),
                engine: Some(EngineKind::Docker),
                rootless: Some(true),
            });
        }
    }
    if want(EngineKind::Podman) {
        out.push(Candidate {
            path: PODMAN_ROOTFUL_SOCKET.into(),
            engine: Some(EngineKind::Podman),
            rootless: Some(false),
        });
    }
    if want(EngineKind::Docker) {
        out.push(Candidate {
            path: DOCKER_ROOTFUL_SOCKET.into(),
            engine: Some(EngineKind::Docker),
            rootless: Some(false),
        });
    }
    out
}

/// The user's runtime directory: `$XDG_RUNTIME_DIR` when absolute, else
/// `/run/user/<uid>`.
#[must_use]
pub fn runtime_dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| {
            PathBuf::from(format!("/run/user/{}", rustix::process::getuid().as_raw()))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(c: &[Candidate]) -> Vec<String> {
        c.iter().map(|c| c.path.display().to_string()).collect()
    }

    #[test]
    fn auto_prefers_rootless_podman() {
        let c = candidates(EngineChoice::Auto, None, Some(Path::new("/run/user/1000")));
        assert_eq!(
            paths(&c),
            [
                "/run/user/1000/podman/podman.sock",
                "/run/user/1000/docker.sock",
                "/run/podman/podman.sock",
                "/var/run/docker.sock",
            ]
        );
        assert_eq!(c[0].rootless, Some(true));
        assert_eq!(c[3].rootless, Some(false));
        assert_eq!(c[1].engine, Some(EngineKind::Docker));
    }

    #[test]
    fn a_chosen_engine_limits_the_list() {
        let rt = Some(Path::new("/run/user/1000"));
        assert_eq!(
            paths(&candidates(EngineChoice::Podman, None, rt)),
            [
                "/run/user/1000/podman/podman.sock",
                "/run/podman/podman.sock"
            ]
        );
        assert_eq!(
            paths(&candidates(EngineChoice::Docker, None, rt)),
            ["/run/user/1000/docker.sock", "/var/run/docker.sock"]
        );
    }

    #[test]
    fn a_set_socket_is_the_only_candidate() {
        let c = candidates(
            EngineChoice::Auto,
            Some(Path::new("/srv/engine.sock")),
            Some(Path::new("/run/user/1000")),
        );
        assert_eq!(paths(&c), ["/srv/engine.sock"]);
        assert_eq!(c[0].engine, None);
        assert_eq!(c[0].rootless, None);
        let c = candidates(EngineChoice::Docker, Some(Path::new("/srv/e.sock")), None);
        assert_eq!(c[0].engine, Some(EngineKind::Docker));
    }

    #[test]
    fn a_relative_runtime_dir_is_ignored() {
        let c = candidates(EngineChoice::Auto, None, Some(Path::new("run/user")));
        assert_eq!(
            paths(&c),
            ["/run/podman/podman.sock", "/var/run/docker.sock"]
        );
    }

    #[test]
    fn runtime_dir_is_absolute() {
        assert!(runtime_dir().is_absolute());
    }
}
