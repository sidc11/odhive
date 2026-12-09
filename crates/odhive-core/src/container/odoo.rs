//! Odoo and Python in a container (M18), off by default.
//!
//! This module holds the decisions of task 18.1 as code, so later tasks build
//! on one place:
//!
//! - **Image:** the official `python:<ver>-slim-bookworm` image pinned by
//!   digest ([`IMAGES`]), plus a small layer OdHive builds locally through the
//!   engine's `/build` API from a fixed context embedded in OdHive
//!   ([`build_context`]): Odoo's build libraries from Debian's signed
//!   repositories and the patched `wkhtmltopdf` 0.12.6.1-3, refused unless its
//!   SHA-256 matches [`WKHTMLTOPDF`]. The image tag carries a hash of the
//!   context ([`image_tag`]), so a new OdHive release with a new context
//!   builds a new image. Every build step is an argument list; no shell.
//! - **Python:** one version per Odoo major ([`OdooImage::python`]), inside
//!   the range the Odoo series supports.
//! - **Mounts:** the shared Odoo source read-only, each addons folder
//!   read-write, the project's data folder read-write, `odoo.conf` read-only,
//!   the venv in a named volume ([`venv_volume_name`]) because a host venv
//!   does not fit the container's Python. [`PathMap`] turns container paths
//!   back into host paths (tracebacks, **Open in editor**).
//! - **Process model:** one container per instance, all created from the
//!   project's image and sharing its venv volume; short-lived tool containers
//!   for setup, auto-fix and module actions. Start, stop, signals, exit code,
//!   logs and CPU / RAM stats are then the engine's own per-container calls.
//! - **Ports:** published on `127.0.0.1` only ([`check_safe`]).
//! - **User:** the host uid / gid ([`user_plan`]), so files written in the
//!   addons and data folders stay the developer's.
//! - **Hardening:** no privileged mode, no host network, every capability
//!   dropped, `no-new-privileges`, read-only root with a `/tmp` tmpfs, no
//!   engine socket or system folder mounted ([`check_bind_source`]).

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::os::unix::fs::FileTypeExt;
use std::path::{Component, Path, PathBuf};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{ContainerError, EngineKind, our_labels};
use crate::python::PySupport;
use crate::version::OdooVersion;

/// [`super::LABEL_ROLE`] of an instance or tool container running Odoo.
pub const ROLE_ODOO: &str = "odoo";

/// [`super::LABEL_ROLE`] of an image OdHive built.
pub const ROLE_ODOO_IMAGE: &str = "odoo-image";

/// Label holding the project name.
pub const LABEL_PROJECT: &str = "io.odhive.project";

/// Label holding the instance id (instance containers only).
pub const LABEL_INSTANCE: &str = "io.odhive.instance";

/// Label holding the Odoo major version.
pub const LABEL_ODOO_MAJOR: &str = "io.odhive.odoo-major";

/// Label holding the Python `major.minor` of the image.
pub const LABEL_PYTHON: &str = "io.odhive.python";

/// Repository of the official Python image.
pub const BASE_REPO: &str = "docker.io/library/python";

/// Repository of the images OdHive builds (local only, never pushed).
pub const IMAGE_REPO: &str = "localhost/odhive-odoo";

/// Prefix of Odoo container and volume names.
pub const NAME_PREFIX: &str = "odhive-odoo-";

/// Parent of every path OdHive mounts into an Odoo container.
pub const CONTAINER_ROOT: &str = "/odhive";

/// Where the shared Odoo source is mounted (read-only).
pub const SOURCE_TARGET: &str = "/odhive/source";

/// Parent of the addons mounts: the n-th addons folder is `/odhive/addons/<n>`.
pub const ADDONS_TARGET: &str = "/odhive/addons";

/// Where the project's data folder is mounted.
pub const DATA_TARGET: &str = "/odhive/data";

/// Where the venv volume is mounted.
pub const VENV_TARGET: &str = "/odhive/venv";

/// Where `odoo.conf` is mounted (read-only).
pub const CONF_TARGET: &str = "/odhive/odoo.conf";

/// Odoo's HTTP port inside the container.
pub const HTTP_PORT: u16 = 8069;

/// Odoo's gevent (websocket / longpolling) port inside the container.
pub const GEVENT_PORT: u16 = 8072;

/// Host name a container uses for PostgreSQL and the mail catcher on this
/// machine (Podman knows it; Docker gets it through `host-gateway`).
pub const HOST_ALIAS: &str = "host.containers.internal";

/// A Python base image for one Odoo major version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OdooImage {
    /// Odoo major version (19 or 20).
    pub odoo_major: u8,
    /// Python `(major, minor)` in the image.
    pub python: (u8, u8),
    /// Tag of the official image the digest was read from.
    pub base_tag: &'static str,
    /// Digest of the multi-platform image index for [`Self::base_tag`].
    pub base_digest: &'static str,
}

impl OdooImage {
    /// The base image reference (`repo@digest`).
    #[must_use]
    pub fn base_reference(&self) -> String {
        format!("{BASE_REPO}@{}", self.base_digest)
    }

    /// `3.12` style Python version.
    #[must_use]
    pub fn python_label(&self) -> String {
        format!("{}.{}", self.python.0, self.python.1)
    }
}

/// Base images, one per Odoo major. Digests are updated with OdHive releases.
///
/// Python 3.12 for Odoo 19 (its main target, Ubuntu 24.04's Python), 3.13 for
/// Odoo 20 (its minimum is 3.12; 3.13 is Debian 13's Python). Both are
/// Debian 12 images because the patched `wkhtmltopdf` ships for Debian 12.
pub const IMAGES: &[OdooImage] = &[
    OdooImage {
        odoo_major: 19,
        python: (3, 12),
        base_tag: "3.12-slim-bookworm",
        base_digest: "sha256:44cf1793efa7c7a476bb0f2cff81443f4a072c90c1cb127e2924933daa3e8c64",
    },
    OdooImage {
        odoo_major: 20,
        python: (3, 13),
        base_tag: "3.13-slim-bookworm",
        base_digest: "sha256:f0fa218d5b06f9b9235024fa061cde2cb141f726de52134471053d2d9b5324a3",
    },
];

/// The base image for an Odoo version, if OdHive has one.
#[must_use]
pub fn image(version: OdooVersion) -> Option<&'static OdooImage> {
    IMAGES.iter().find(|i| i.odoo_major == version.major)
}

/// CPU architectures the image is built for (those `wkhtmltopdf` ships for).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arch {
    /// x86-64.
    Amd64,
    /// 64-bit ARM.
    Arm64,
}

impl Arch {
    /// Reads the engine's `/version` `Arch` (`amd64`, `arm64`; also the
    /// kernel names `x86_64` and `aarch64`). Anything else is not supported.
    #[must_use]
    pub fn from_engine(arch: &str) -> Option<Self> {
        match arch {
            "amd64" | "x86_64" => Some(Self::Amd64),
            "arm64" | "aarch64" => Some(Self::Arm64),
            _ => None,
        }
    }

    /// Debian's name for it.
    #[must_use]
    pub const fn debian(self) -> &'static str {
        match self {
            Self::Amd64 => "amd64",
            Self::Arm64 => "arm64",
        }
    }
}

/// A pinned `wkhtmltopdf` package.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WkhtmltopdfPackage {
    /// Architecture.
    pub arch: Arch,
    /// Download URL (GitHub release of `wkhtmltopdf/packaging`).
    pub url: &'static str,
    /// SHA-256 of the file, lower-case hex.
    pub sha256: &'static str,
}

/// `wkhtmltopdf` 0.12.6.1-3 (patched Qt, the version Odoo recommends) for
/// Debian 12.
pub const WKHTMLTOPDF: &[WkhtmltopdfPackage] = &[
    WkhtmltopdfPackage {
        arch: Arch::Amd64,
        url: "https://github.com/wkhtmltopdf/packaging/releases/download/0.12.6.1-3/wkhtmltox_0.12.6.1-3.bookworm_amd64.deb",
        sha256: "98ba0d157b50d36f23bd0dedf4c0aa28c7b0c50fcdcdc54aa5b6bbba81a3941d",
    },
    WkhtmltopdfPackage {
        arch: Arch::Arm64,
        url: "https://github.com/wkhtmltopdf/packaging/releases/download/0.12.6.1-3/wkhtmltox_0.12.6.1-3.bookworm_arm64.deb",
        sha256: "b6606157b27c13e044d0abbe670301f88de4e1782afca4f9c06a5817f3e03a9c",
    },
];

/// Debian packages installed in the image: what Odoo's requirements need to
/// build from source when no wheel fits (`psycopg2`, `python-ldap`) and the
/// fonts reports use. `wkhtmltopdf`'s own dependencies come with its package.
pub const SYSTEM_PACKAGES: &[&str] = &[
    "gcc",
    "libc6-dev",
    "libpq-dev",
    "libldap2-dev",
    "libsasl2-dev",
    "fontconfig",
    "fonts-dejavu-core",
];

/// The build step script, copied into the build context.
pub const BUILD_PY: &str = include_str!("odoo/build.py");

/// Files of the build context for `image` on `arch`, in tar order. Built only
/// from constants in OdHive: nothing from the project or the user goes in.
#[must_use]
pub fn build_context(image: &OdooImage, arch: Arch) -> Vec<(&'static str, String)> {
    vec![
        ("Dockerfile", dockerfile(image, arch)),
        ("build.py", BUILD_PY.to_owned()),
    ]
}

/// The Dockerfile of the build context.
#[must_use]
pub fn dockerfile(image: &OdooImage, arch: Arch) -> String {
    let wk = wkhtmltopdf(arch);
    let mut run = vec![
        "python3".to_owned(),
        "-I".to_owned(),
        "/odhive-build/build.py".to_owned(),
        wk.url.to_owned(),
        wk.sha256.to_owned(),
    ];
    run.extend(SYSTEM_PACKAGES.iter().map(|p| (*p).to_owned()));
    let run = serde_json::to_string(&run).expect("strings serialize");
    format!(
        "# OdHive image for Odoo {major}: Python {py} on Debian 12 ({tag}).\n\
         FROM {base}\n\
         ENV DEBIAN_FRONTEND=noninteractive PIP_DISABLE_PIP_VERSION_CHECK=1 PYTHONDONTWRITEBYTECODE=1\n\
         COPY build.py /odhive-build/build.py\n\
         RUN {run}\n\
         LABEL io.odhive.managed=\"true\" io.odhive.role=\"{ROLE_ODOO_IMAGE}\" {LABEL_ODOO_MAJOR}=\"{major}\" {LABEL_PYTHON}=\"{py}\"\n",
        major = image.odoo_major,
        py = image.python_label(),
        tag = image.base_tag,
        base = image.base_reference(),
    )
}

fn wkhtmltopdf(arch: Arch) -> &'static WkhtmltopdfPackage {
    WKHTMLTOPDF
        .iter()
        .find(|w| w.arch == arch)
        .expect("every Arch has a pinned package")
}

/// SHA-256 (hex) over the build context: names and contents, length-prefixed.
#[must_use]
pub fn context_hash(files: &[(&str, String)]) -> String {
    let mut h = Sha256::new();
    for (name, content) in files {
        h.update((name.len() as u64).to_be_bytes());
        h.update(name.as_bytes());
        h.update((content.len() as u64).to_be_bytes());
        h.update(content.as_bytes());
    }
    let mut out = String::with_capacity(64);
    for b in h.finalize().iter() {
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// Local tag of the image for `image` on `arch`: `localhost/odhive-odoo:<major>-<hash12>`.
#[must_use]
pub fn image_tag(image: &OdooImage, arch: Arch) -> String {
    let hash = context_hash(&build_context(image, arch));
    format!("{IMAGE_REPO}:{}-{}", image.odoo_major, &hash[..12])
}

/// Name of the project's venv volume.
#[must_use]
pub fn venv_volume_name(project: &str) -> String {
    format!("{NAME_PREFIX}{project}-venv")
}

/// Name of an instance container of a project.
#[must_use]
pub fn instance_container_name(project: &str, instance: &str) -> String {
    format!("{NAME_PREFIX}{project}-{instance}")
}

/// Who the container runs as.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserPlan {
    /// `User` of the container (`uid:gid`).
    pub user: String,
    /// `HostConfig.UsernsMode`, when one is needed.
    pub userns_mode: Option<&'static str>,
}

/// How to run as the host user on each engine:
///
/// - rootless Podman: `keep-id` maps the host uid to the same uid inside, and
///   the container runs as `uid:gid`;
/// - rootless Docker: container root *is* the host user, so the container
///   runs as `0:0` (with every capability dropped);
/// - rootful Docker or Podman (or unknown): `uid:gid` directly.
#[must_use]
pub fn user_plan(engine: EngineKind, rootless: Option<bool>, uid: u32, gid: u32) -> UserPlan {
    match (engine, rootless) {
        (EngineKind::Podman, Some(true)) => UserPlan {
            user: format!("{uid}:{gid}"),
            userns_mode: Some("keep-id"),
        },
        (EngineKind::Docker, Some(true)) => UserPlan {
            user: "0:0".to_owned(),
            userns_mode: None,
        },
        _ => UserPlan {
            user: format!("{uid}:{gid}"),
            userns_mode: None,
        },
    }
}

/// Host folders refused as bind sources (and anything under them): system
/// folders and the places engine sockets live.
pub const REFUSED_BIND_ROOTS: &[&str] = &[
    "/run", "/var/run", "/proc", "/sys", "/dev", "/etc", "/boot", "/usr", "/bin", "/sbin", "/lib",
    "/lib64", "/var/lib",
];

/// Where removable and extra disks are mounted (udisks2:
/// `/run/media/<user>/<volume>`). Folders on such a disk may be mounted
/// although they are under `/run`; `/run/media` and `/run/media/<user>`
/// themselves may not. No engine socket lives there.
pub const MEDIA_ROOT: &str = "/run/media";

fn on_media_disk(p: &Path) -> bool {
    p.strip_prefix(MEDIA_ROOT)
        .is_ok_and(|rest| rest.components().count() >= 2)
}

/// Checks a host path before it is bind-mounted: absolute, no `.` / `..`,
/// not `/`, not under [`REFUSED_BIND_ROOTS`] unless on a disk under
/// [`MEDIA_ROOT`] (also after resolving links), and not a socket.
///
/// # Errors
/// [`ContainerError::Invalid`] saying why.
pub fn check_bind_source(path: &Path) -> Result<(), ContainerError> {
    let bad = |why: &str| {
        Err(ContainerError::Invalid(format!(
            "{} cannot be mounted into a container: {why}",
            path.display()
        )))
    };
    if !path.is_absolute() {
        return bad("not an absolute path");
    }
    if path
        .components()
        .any(|c| matches!(c, Component::CurDir | Component::ParentDir))
    {
        return bad("contains . or ..");
    }
    let refused = |p: &Path| {
        p == Path::new("/")
            || (!on_media_disk(p) && REFUSED_BIND_ROOTS.iter().any(|r| p.starts_with(r)))
    };
    if refused(path) {
        return bad("system folder");
    }
    if let Ok(real) = path.canonicalize()
        && refused(&real)
    {
        return bad("links to a system folder");
    }
    if let Ok(meta) = std::fs::metadata(path)
        && meta.file_type().is_socket()
    {
        return bad("a socket");
    }
    Ok(())
}

/// Host folders of a project mounted into its Odoo containers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountPlan {
    /// Shared Odoo source (read-only).
    pub source: PathBuf,
    /// Addons folders, in `addons_path` order (read-write).
    pub addons: Vec<PathBuf>,
    /// The project's data folder (read-write).
    pub data: PathBuf,
    /// The instance's `odoo.conf` (read-only); `None` for tool containers.
    pub conf: Option<PathBuf>,
}

impl MountPlan {
    /// Host path → container path pairs, in mount order.
    #[must_use]
    pub fn path_map(&self) -> PathMap {
        let mut pairs = vec![(self.source.clone(), PathBuf::from(SOURCE_TARGET))];
        for (i, a) in self.addons.iter().enumerate() {
            pairs.push((a.clone(), Path::new(ADDONS_TARGET).join(i.to_string())));
        }
        pairs.push((self.data.clone(), PathBuf::from(DATA_TARGET)));
        if let Some(conf) = &self.conf {
            pairs.push((conf.clone(), PathBuf::from(CONF_TARGET)));
        }
        PathMap { pairs }
    }

    /// `HostConfig.Mounts` for a project's container: the folders as binds
    /// plus the venv volume. Every bind source is checked first.
    ///
    /// # Errors
    /// [`ContainerError::Invalid`] for a path [`check_bind_source`] refuses.
    pub fn mounts(&self, project: &str) -> Result<Vec<Value>, ContainerError> {
        let mut out = Vec::new();
        let bind = |host: &Path, target: &Path, read_only: bool| -> Result<Value, ContainerError> {
            check_bind_source(host)?;
            Ok(json!({
                "Type": "bind",
                "Source": host.to_string_lossy(),
                "Target": target.to_string_lossy(),
                "ReadOnly": read_only,
            }))
        };
        out.push(bind(&self.source, Path::new(SOURCE_TARGET), true)?);
        for (i, a) in self.addons.iter().enumerate() {
            out.push(bind(
                a,
                &Path::new(ADDONS_TARGET).join(i.to_string()),
                false,
            )?);
        }
        out.push(bind(&self.data, Path::new(DATA_TARGET), false)?);
        if let Some(conf) = &self.conf {
            out.push(bind(conf, Path::new(CONF_TARGET), true)?);
        }
        out.push(json!({
            "Type": "volume",
            "Source": venv_volume_name(project),
            "Target": VENV_TARGET,
            "ReadOnly": false,
        }));
        Ok(out)
    }
}

/// Maps paths between the host and the container, by mount.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathMap {
    pairs: Vec<(PathBuf, PathBuf)>,
}

impl PathMap {
    /// Host path of a container path, by the longest matching mount target;
    /// `None` for paths outside every mount (the venv, the image).
    #[must_use]
    pub fn to_host(&self, container: &Path) -> Option<PathBuf> {
        Self::map(self.pairs.iter().map(|(h, c)| (c, h)), container)
    }

    /// Container path of a host path, by the longest matching mount source.
    #[must_use]
    pub fn to_container(&self, host: &Path) -> Option<PathBuf> {
        Self::map(self.pairs.iter().map(|(h, c)| (h, c)), host)
    }

    fn map<'a>(
        pairs: impl Iterator<Item = (&'a PathBuf, &'a PathBuf)>,
        path: &Path,
    ) -> Option<PathBuf> {
        if path
            .components()
            .any(|c| matches!(c, Component::CurDir | Component::ParentDir))
        {
            return None;
        }
        pairs
            .filter_map(|(from, to)| {
                let rest = path.strip_prefix(from).ok()?;
                // `join("")` would add a trailing `/`.
                let mapped = if rest.as_os_str().is_empty() {
                    to.clone()
                } else {
                    to.join(rest)
                };
                Some((from.components().count(), mapped))
            })
            .max_by_key(|(depth, _)| *depth)
            .map(|(_, p)| p)
    }
}

/// What an Odoo container is created with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OdooContainerSpec {
    /// Project name (already validated).
    pub project: String,
    /// Instance id for an instance container; `None` for a tool container.
    pub instance: Option<String>,
    /// Image reference ([`image_tag`]).
    pub image: String,
    /// Odoo version the image is for.
    pub odoo_major: u8,
    /// Who it runs as.
    pub user: UserPlan,
    /// Host folders.
    pub mounts: MountPlan,
    /// Host ports on `127.0.0.1`: HTTP and gevent (instance containers).
    pub ports: Option<(u16, u16)>,
    /// User-defined network to join (an M16 PostgreSQL's); `None` = the
    /// engine's default bridge. Never `host`.
    pub network: Option<String>,
    /// Command (argument list, no shell).
    pub cmd: Vec<String>,
    /// Extra environment variables (the project's `[env]`); names OdHive
    /// sets itself ([`RESERVED_ENV`]) are refused.
    pub env: BTreeMap<String, String>,
}

/// Environment variables every Odoo container gets from OdHive; a project
/// may not set them.
pub const RESERVED_ENV: &[&str] = &[
    "HOME",
    "PATH",
    "VIRTUAL_ENV",
    "PYTHONDONTWRITEBYTECODE",
    "PYTHONHOME",
    "PYTHONPATH",
    "UV_PYTHON",
    "CONDA_PREFIX",
];

/// Body of `POST /containers/create` for `spec`.
///
/// # Errors
/// [`ContainerError::Invalid`] for a refused mount, the `host` network or an
/// empty command.
pub fn create_body(spec: &OdooContainerSpec) -> Result<Value, ContainerError> {
    if spec.cmd.is_empty() {
        return Err(ContainerError::Invalid(
            "no command for the Odoo container".into(),
        ));
    }
    let network = spec.network.clone().unwrap_or_else(|| "bridge".to_owned());
    if matches!(network.as_str(), "host" | "none") || network.starts_with("container:") {
        return Err(ContainerError::Invalid(format!(
            "network {network} is not allowed for an Odoo container"
        )));
    }
    let mut env = vec![
        "HOME=/tmp".to_owned(),
        format!("VIRTUAL_ENV={VENV_TARGET}"),
        format!("PATH={VENV_TARGET}/bin:/usr/local/bin:/usr/bin:/bin"),
        "PYTHONDONTWRITEBYTECODE=1".to_owned(),
    ];
    for (k, v) in &spec.env {
        if RESERVED_ENV.contains(&k.as_str()) {
            return Err(ContainerError::Invalid(format!(
                "{k} is set by OdHive in an Odoo container; remove it from the project's [env]"
            )));
        }
        crate::names::validate_env_key(k).map_err(|e| ContainerError::Invalid(e.to_string()))?;
        env.push(format!("{k}={v}"));
    }
    let mut labels: BTreeMap<String, String> = our_labels(ROLE_ODOO);
    labels.insert(LABEL_PROJECT.into(), spec.project.clone());
    labels.insert(LABEL_ODOO_MAJOR.into(), spec.odoo_major.to_string());
    if let Some(i) = &spec.instance {
        labels.insert(LABEL_INSTANCE.into(), i.clone());
    }
    let mut host = json!({
        "Mounts": spec.mounts.mounts(&spec.project)?,
        "NetworkMode": network,
        "Privileged": false,
        "CapDrop": ["ALL"],
        "SecurityOpt": ["no-new-privileges"],
        "ReadonlyRootfs": true,
        "Tmpfs": { "/tmp": "rw,nosuid,nodev,size=512m" },
        "Init": true,
        "ExtraHosts": [format!("{HOST_ALIAS}:host-gateway")],
        "RestartPolicy": { "Name": "no" },
    });
    let mut body = json!({
        "Image": spec.image,
        "Cmd": spec.cmd,
        "User": spec.user.user,
        "WorkingDir": DATA_TARGET,
        "Env": env,
        "Labels": labels,
    });
    if let Some(mode) = spec.user.userns_mode {
        host["UsernsMode"] = json!(mode);
    }
    if let Some((http, gevent)) = spec.ports {
        let bind = |p: u16| json!([{ "HostIp": "127.0.0.1", "HostPort": p.to_string() }]);
        host["PortBindings"] = json!({
            format!("{HTTP_PORT}/tcp"): bind(http),
            format!("{GEVENT_PORT}/tcp"): bind(gevent),
        });
        body["ExposedPorts"] = json!({
            format!("{HTTP_PORT}/tcp"): {},
            format!("{GEVENT_PORT}/tcp"): {},
        });
    }
    body["HostConfig"] = host;
    Ok(body)
}

/// Checks a create body (or an inspected container's `Config` + `HostConfig`
/// in the same shape) against the hardening rules: not privileged, not on the
/// host network, every capability dropped and none added,
/// `no-new-privileges`, read-only root, no refused bind source, ports on
/// `127.0.0.1` only.
///
/// # Errors
/// [`ContainerError::Invalid`] naming the first rule broken.
pub fn check_safe(body: &Value) -> Result<(), ContainerError> {
    let fail = |why: &str| {
        Err(ContainerError::Invalid(format!(
            "unsafe Odoo container: {why}"
        )))
    };
    let host = &body["HostConfig"];
    if host["Privileged"].as_bool() != Some(false) {
        return fail("privileged mode");
    }
    let net = host["NetworkMode"].as_str().unwrap_or("");
    if net == "host" || net.starts_with("container:") {
        return fail("host network");
    }
    // Host namespaces (`host`) or another container's (`container:<id>`):
    // OdHive never asks for either; both engines report `""`, `private` or
    // `shareable` otherwise.
    for key in ["PidMode", "IpcMode", "UTSMode"] {
        let mode = host[key].as_str().unwrap_or("");
        if mode == "host" || mode.starts_with("container:") {
            return fail("shares the host's or another container's namespaces");
        }
    }
    if host["Devices"].as_array().is_some_and(|d| !d.is_empty()) {
        return fail("host devices");
    }
    if !host["CapDrop"].as_array().is_some_and(|c| all_dropped(c)) {
        return fail("capabilities not dropped");
    }
    if host["CapAdd"].as_array().is_some_and(|c| !c.is_empty()) {
        return fail("capabilities added");
    }
    // Podman's inspect also says what the container holds.
    for key in ["EffectiveCaps", "BoundingCaps"] {
        if [&body[key], &host[key]]
            .iter()
            .any(|v| v.as_array().is_some_and(|c| !c.is_empty()))
        {
            return fail("capabilities kept");
        }
    }
    if !host["SecurityOpt"]
        .as_array()
        .is_some_and(|o| o.iter().filter_map(Value::as_str).any(is_no_new_privileges))
    {
        return fail("no-new-privileges missing");
    }
    if host["ReadonlyRootfs"].as_bool() != Some(true) {
        return fail("writable root");
    }
    // `HostConfig.Mounts` of a create body (and Docker's inspect), the
    // inspect's own `Mounts` list (both engines).
    for m in host["Mounts"]
        .as_array()
        .into_iter()
        .chain(body["Mounts"].as_array())
        .flatten()
    {
        if m["Type"].as_str() == Some("bind") {
            let src = m["Source"].as_str().unwrap_or("");
            check_bind_source(Path::new(src)).or_else(|_| fail("refused bind mount"))?;
        }
    }
    // Podman's inspect writes every mount back as `source:target[:options]`
    // (a named volume's source is its name); OdHive's own bodies never
    // carry any.
    for bind in host["Binds"].as_array().into_iter().flatten() {
        let Some(src) = bind.as_str().and_then(|b| b.split(':').next()) else {
            return fail("unreadable bind mount");
        };
        let ok = if src.starts_with('/') {
            check_bind_source(Path::new(src)).is_ok()
        } else {
            is_volume_name(src)
        };
        if !ok {
            return fail("refused bind mount");
        }
    }
    for bindings in host["PortBindings"]
        .as_object()
        .into_iter()
        .flat_map(|o| o.values())
    {
        for b in bindings.as_array().into_iter().flatten() {
            if b["HostIp"].as_str() != Some("127.0.0.1") {
                return fail("port published beyond 127.0.0.1");
            }
        }
    }
    Ok(())
}

/// Capabilities Podman gives a container unless told otherwise (its
/// `containers.conf` default). Podman's inspect reports the dropped ones
/// from that list as `CapDrop`, not `ALL` as sent.
pub const PODMAN_DEFAULT_CAPS: &[&str] = &[
    "CHOWN",
    "DAC_OVERRIDE",
    "FOWNER",
    "FSETID",
    "KILL",
    "NET_BIND_SERVICE",
    "SETFCAP",
    "SETGID",
    "SETPCAP",
    "SETUID",
    "SYS_CHROOT",
];

/// `CapDrop` drops everything: `ALL` (as sent, and Docker's inspect), or
/// every one of [`PODMAN_DEFAULT_CAPS`] (Podman's inspect, `CAP_` names).
fn all_dropped(list: &[Value]) -> bool {
    let names: Vec<String> = list
        .iter()
        .filter_map(Value::as_str)
        .map(|c| {
            let c = c.to_ascii_uppercase();
            c.strip_prefix("CAP_").map(str::to_owned).unwrap_or(c)
        })
        .collect();
    names.iter().any(|n| n == "ALL")
        || PODMAN_DEFAULT_CAPS
            .iter()
            .all(|cap| names.iter().any(|n| n == cap))
}

/// A named volume as `Binds` names it: letters, digits, `_`, `.`, `-`.
fn is_volume_name(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

/// `no-new-privileges` as engines write it back on inspect (`:true`, `=true`).
fn is_no_new_privileges(opt: &str) -> bool {
    matches!(
        opt,
        "no-new-privileges" | "no-new-privileges:true" | "no-new-privileges=true"
    )
}

/// True when `image`'s Python is inside what Odoo `version` supports.
#[must_use]
pub fn python_fits(image: &OdooImage, version: OdooVersion) -> bool {
    let s = PySupport::for_odoo(version);
    (s.min..=s.max).contains(&image.python)
}

mod lifecycle;
pub use lifecycle::*;

pub mod tool;
pub use tool::ToolEnv;

pub mod instance;

pub mod reach;
pub use reach::PgPlan;

pub mod relay;

pub mod stats;

pub mod overview;
pub use overview::{OdooVenv, ProjectOdoo, RemovedOdoo};

#[cfg(test)]
mod tests;
