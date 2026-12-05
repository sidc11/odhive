//! Managed PostgreSQL containers: create, start, stop, remove, list.
//!
//! - Images come from a fixed list ([`IMAGES`]): the official `postgres`
//!   image, one entry per major version, pinned by digest and updated with
//!   OdHive releases. Nothing else can be run.
//! - The PostgreSQL port is published on `127.0.0.1` only; [`start`] refuses
//!   a container whose published ports are not loopback-only.
//! - Data lives in a named volume ([`volume_name`]) carrying OdHive's labels,
//!   so removing the container can keep the data and a later [`create`] with
//!   the same name and major version picks it up again.
//! - The superuser password is generated (256 random bits) and stored in
//!   `<data dir>/containers/<name>/password` (mode `0600`, folder `0700`). It is
//!   handed to the container in its environment when created: whoever can use
//!   the engine socket can read it, as they could read the data itself.
//! - Every change starts by reading the container (or volume) and checking
//!   OdHive's labels ([`super::ensure_ours`]); containers without them are
//!   never started, stopped or removed.

use std::collections::BTreeMap;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::http::Method;
use super::{
    ContainerError, Engine, LABEL_ROLE, ROLE_POSTGRES, ensure_ours, is_ours, our_labels,
    ours_filter, percent_encode,
};
use crate::conf::MASK;
use crate::fsutil;
use crate::names::validate_project_name;

/// Repository of the official PostgreSQL image.
pub const IMAGE_REPO: &str = "docker.io/library/postgres";

/// A PostgreSQL image OdHive can run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PgImage {
    /// PostgreSQL major version.
    pub major: u16,
    /// Digest of the multi-platform image index for tag `<major>`.
    pub digest: &'static str,
    /// Where the image keeps its data (the image's `VOLUME`): PostgreSQL 18
    /// images moved it from `/var/lib/postgresql/data` to `/var/lib/postgresql`.
    pub data_target: &'static str,
}

impl PgImage {
    /// The image reference containers are created from (`repo@digest`).
    #[must_use]
    pub fn reference(&self) -> String {
        format!("{IMAGE_REPO}@{}", self.digest)
    }
}

/// Images OdHive runs, oldest first. Digests are updated with releases.
pub const IMAGES: &[PgImage] = &[
    PgImage {
        major: 14,
        digest: "sha256:c0e9c0e9bac7e4c1834b698217a03ee5c708de30d313c84a506972de0e24b059",
        data_target: "/var/lib/postgresql/data",
    },
    PgImage {
        major: 15,
        digest: "sha256:868b5ee219026c0f34c99d696d4494ccb3705cf1a18bed1e0b9de64d9c011ccd",
        data_target: "/var/lib/postgresql/data",
    },
    PgImage {
        major: 16,
        digest: "sha256:ce81150802644ddfac1db4da9e63be6f2a3818aa6ee98a7a28838aeea65dc37a",
        data_target: "/var/lib/postgresql/data",
    },
    PgImage {
        major: 17,
        digest: "sha256:97fb53376be3e4fb1a8a61421daa69dcc3bf2fa39bda3259f5245f9a455af1a9",
        data_target: "/var/lib/postgresql/data",
    },
    PgImage {
        major: 18,
        digest: "sha256:64c8b0d31e4ab6ea665e8426ea406a94bf52de3c05b3a4a8bf713704eefa9328",
        data_target: "/var/lib/postgresql",
    },
];

/// Major version offered first.
pub const DEFAULT_MAJOR: u16 = 17;

/// The image for PostgreSQL `major`, if OdHive has one.
#[must_use]
pub fn image(major: u16) -> Option<&'static PgImage> {
    IMAGES.iter().find(|i| i.major == major)
}

/// Label holding the OdHive name of a container or volume.
pub const LABEL_NAME: &str = "io.odhive.name";

/// Label holding the PostgreSQL major version.
pub const LABEL_PG_MAJOR: &str = "io.odhive.pg-major";

/// Prefix of container and volume names.
pub const NAME_PREFIX: &str = "odhive-pg-";

/// Superuser created in the container. Odoo refuses to connect as `postgres`.
pub const PG_USER: &str = "odoo";

/// Port PostgreSQL listens on inside the container.
pub const CONTAINER_PORT: u16 = 5432;

/// First host port tried when none is given.
pub const FIRST_HOST_PORT: u16 = 15432;

/// Host ports tried when none is given.
pub const PORT_SCAN: u16 = 100;

/// How long an image pull may take.
pub const PULL_TIMEOUT: Duration = Duration::from_secs(15 * 60);

/// Seconds PostgreSQL gets to shut down before the engine kills it.
pub const STOP_GRACE_SECS: u64 = 30;

const PASSWORD_BYTES: usize = 32;
const PASSWORD_FILE: &str = "password";

/// Container name of OdHive PostgreSQL `name`.
#[must_use]
pub fn container_name(name: &str) -> String {
    format!("{NAME_PREFIX}{name}")
}

/// Volume name of OdHive PostgreSQL `name`.
#[must_use]
pub fn volume_name(name: &str) -> String {
    format!("{NAME_PREFIX}{name}-data")
}

/// Folder OdHive keeps files for container `name` in.
#[must_use]
pub fn state_dir(data_dir: &Path, name: &str) -> PathBuf {
    data_dir.join("containers").join(name)
}

/// Password file of container `name`.
#[must_use]
pub fn password_path(data_dir: &Path, name: &str) -> PathBuf {
    state_dir(data_dir, name).join(PASSWORD_FILE)
}

/// A PostgreSQL password. `Debug` and `Display` never show it.
#[derive(Clone, PartialEq, Eq)]
pub struct Password(String);

impl Password {
    /// The password itself, for the Odoo config or a client connection.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Password {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(MASK)
    }
}

impl fmt::Display for Password {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(MASK)
    }
}

fn io_err(path: &Path) -> impl FnOnce(io::Error) -> ContainerError + '_ {
    move |source| ContainerError::Io {
        path: path.to_path_buf(),
        source,
    }
}

/// Reads the stored password of container `name`; `None` when there is none.
///
/// # Errors
/// [`ContainerError::Io`] when the file cannot be read or is not a password.
pub fn read_password(data_dir: &Path, name: &str) -> Result<Option<Password>, ContainerError> {
    let path = password_path(data_dir, name);
    let text = fsutil::read_private(&path, 1024).map_err(|e| ContainerError::Io {
        path: e.path,
        source: e.source,
    })?;
    let Some(text) = text else { return Ok(None) };
    let pw = text.trim();
    if pw.is_empty() || !pw.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(io_err(&path)(io::Error::new(
            io::ErrorKind::InvalidData,
            "not an OdHive password",
        )));
    }
    Ok(Some(Password(pw.to_owned())))
}

/// The stored password of container `name`, generating and storing a new
/// one (mode `0600`) when there is none.
///
/// # Errors
/// [`ContainerError::Io`] on file errors or when no random numbers are available.
pub fn load_or_create_password(data_dir: &Path, name: &str) -> Result<Password, ContainerError> {
    if let Some(pw) = read_password(data_dir, name)? {
        return Ok(pw);
    }
    let path = password_path(data_dir, name);
    let mut bytes = [0u8; PASSWORD_BYTES];
    crate::token::fill_random(&mut bytes)
        .map_err(|e| io_err(&path)(io::Error::other(e.to_string())))?;
    let pw = crate::token::to_hex(&bytes);
    fsutil::write_private_atomic(&path, format!("{pw}\n").as_bytes()).map_err(|e| {
        ContainerError::Io {
            path: e.path,
            source: e.source,
        }
    })?;
    Ok(Password(pw))
}

/// Removes the files OdHive keeps for container `name`.
fn forget_password(data_dir: &Path, name: &str) -> Result<(), ContainerError> {
    let dir = state_dir(data_dir, name);
    match std::fs::remove_dir_all(&dir) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(io_err(&dir)(e)),
    }
}

/// Labels of OdHive PostgreSQL `name` running `major`.
#[must_use]
pub fn labels(name: &str, major: u16) -> BTreeMap<String, String> {
    let mut l = our_labels(ROLE_POSTGRES);
    l.insert(LABEL_NAME.to_owned(), name.to_owned());
    l.insert(LABEL_PG_MAJOR.to_owned(), major.to_string());
    l
}

fn is_our_postgres(labels: &BTreeMap<String, String>) -> bool {
    is_ours(labels) && labels.get(LABEL_ROLE).map(String::as_str) == Some(ROLE_POSTGRES)
}

/// What to create.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct CreateSpec {
    /// OdHive name (same rule as project names).
    pub name: String,
    /// PostgreSQL major version, one of [`IMAGES`].
    pub major: u16,
    /// Host port on `127.0.0.1`; unset = the first free one from [`FIRST_HOST_PORT`].
    #[serde(default)]
    pub port: Option<u16>,
}

/// Body of `POST /containers/create` for `spec` on `image`, published on
/// `127.0.0.1:port`.
#[must_use]
pub fn create_body(name: &str, image: &PgImage, password: &Password, port: u16) -> Value {
    let port_key = format!("{CONTAINER_PORT}/tcp");
    json!({
        "Image": image.reference(),
        "Env": [
            format!("POSTGRES_USER={PG_USER}"),
            format!("POSTGRES_PASSWORD={}", password.expose()),
            "POSTGRES_DB=postgres",
        ],
        "Labels": labels(name, image.major),
        "ExposedPorts": { port_key.clone(): {} },
        "HostConfig": {
            "PortBindings": {
                port_key: [{ "HostIp": "127.0.0.1", "HostPort": port.to_string() }],
            },
            "Mounts": [{
                "Type": "volume",
                "Source": volume_name(name),
                "Target": image.data_target,
            }],
            "RestartPolicy": { "Name": "no" },
        },
    })
}

/// An OdHive PostgreSQL container.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PgContainer {
    /// OdHive name.
    pub name: String,
    /// Engine id.
    pub id: String,
    /// PostgreSQL major version (from the labels).
    pub major: Option<u16>,
    /// Engine state: `created`, `running`, `exited`, …
    pub state: String,
    /// Host port on `127.0.0.1`, when published.
    pub port: Option<u16>,
    /// True when every published port is bound to `127.0.0.1` only.
    pub loopback_only: bool,
    /// Data volume.
    pub volume: String,
}

impl PgContainer {
    /// True while PostgreSQL runs.
    #[must_use]
    pub fn is_running(&self) -> bool {
        self.state == "running"
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawSummary {
    #[serde(default)]
    id: String,
    #[serde(default)]
    state: String,
    #[serde(default)]
    labels: Option<BTreeMap<String, String>>,
    #[serde(default)]
    ports: Option<Vec<RawPort>>,
}

#[derive(Deserialize)]
struct RawPort {
    #[serde(default, rename = "IP")]
    ip: Option<String>,
    #[serde(default, rename = "PrivatePort")]
    private_port: u16,
    #[serde(default, rename = "PublicPort")]
    public_port: Option<u16>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawInspect {
    #[serde(default)]
    id: String,
    #[serde(default)]
    state: Option<RawState>,
    #[serde(default)]
    config: Option<RawConfig>,
    #[serde(default)]
    host_config: Option<RawHostConfig>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawState {
    #[serde(default)]
    status: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawConfig {
    #[serde(default)]
    labels: Option<BTreeMap<String, String>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawHostConfig {
    #[serde(default)]
    port_bindings: Option<BTreeMap<String, Option<Vec<RawBinding>>>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawBinding {
    #[serde(default)]
    host_ip: String,
    #[serde(default)]
    host_port: String,
}

fn is_loopback(ip: &str) -> bool {
    ip == "127.0.0.1"
}

fn from_labels(
    id: String,
    state: String,
    labels: &BTreeMap<String, String>,
    port: Option<u16>,
    loopback_only: bool,
) -> PgContainer {
    let name = labels.get(LABEL_NAME).cloned().unwrap_or_default();
    PgContainer {
        volume: volume_name(&name),
        major: labels.get(LABEL_PG_MAJOR).and_then(|m| m.parse().ok()),
        name,
        id,
        state,
        port,
        loopback_only,
    }
}

/// Reads a `GET /containers/json` body, keeping OdHive PostgreSQL
/// containers only (the engine filter is not trusted alone).
///
/// # Errors
/// [`ContainerError::BadResponse`] for anything but a list.
pub fn parse_list(body: &[u8]) -> Result<Vec<PgContainer>, ContainerError> {
    let raw: Vec<RawSummary> =
        serde_json::from_slice(body).map_err(|e| ContainerError::BadResponse(e.to_string()))?;
    let mut out: Vec<PgContainer> = raw
        .into_iter()
        .filter_map(|c| {
            let labels = c.labels.unwrap_or_default();
            if !is_our_postgres(&labels) {
                return None;
            }
            let ports = c.ports.unwrap_or_default();
            let published: Vec<&RawPort> =
                ports.iter().filter(|p| p.public_port.is_some()).collect();
            let loopback_only = published
                .iter()
                .all(|p| p.ip.as_deref().is_some_and(is_loopback));
            let port = published
                .iter()
                .find(|p| p.private_port == CONTAINER_PORT)
                .and_then(|p| p.public_port);
            Some(from_labels(c.id, c.state, &labels, port, loopback_only))
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

/// Reads a `GET /containers/{id}/json` body; refuses a container that is not
/// an OdHive PostgreSQL.
///
/// # Errors
/// [`ContainerError::NotOurs`] or [`ContainerError::BadResponse`].
pub fn parse_inspect(what: &str, body: &[u8]) -> Result<PgContainer, ContainerError> {
    let raw: RawInspect =
        serde_json::from_slice(body).map_err(|e| ContainerError::BadResponse(e.to_string()))?;
    let labels = raw.config.and_then(|c| c.labels).unwrap_or_default();
    ensure_ours(what, &labels)?;
    if !is_our_postgres(&labels) {
        return Err(ContainerError::NotOurs(what.to_owned()));
    }
    let bindings: Vec<(String, RawBinding)> = raw
        .host_config
        .and_then(|h| h.port_bindings)
        .unwrap_or_default()
        .into_iter()
        .flat_map(|(k, v)| {
            v.unwrap_or_default()
                .into_iter()
                .map(move |b| (k.clone(), b))
        })
        .collect();
    let loopback_only = bindings.iter().all(|(_, b)| is_loopback(&b.host_ip));
    let key = format!("{CONTAINER_PORT}/tcp");
    let port = bindings
        .iter()
        .find(|(k, _)| *k == key)
        .and_then(|(_, b)| b.host_port.parse().ok());
    let state = raw.state.map(|s| s.status).unwrap_or_default();
    Ok(from_labels(raw.id, state, &labels, port, loopback_only))
}

/// Errors reported inside a `POST /images/create` progress stream (the
/// status stays `200`).
pub(crate) fn pull_error(body: &[u8]) -> Option<String> {
    #[derive(Deserialize)]
    struct Line {
        #[serde(default)]
        error: Option<String>,
    }
    serde_json::Deserializer::from_slice(body)
        .into_iter::<Line>()
        .filter_map(Result::ok)
        .find_map(|l| l.error)
}

fn check_name(name: &str) -> Result<(), ContainerError> {
    validate_project_name(name).map_err(|e| ContainerError::Invalid(e.to_string()))
}

fn not_found_to(err: ContainerError, name: &str) -> ContainerError {
    match err {
        ContainerError::Api { status: 404, .. } => ContainerError::NotFound(name.to_owned()),
        other => other,
    }
}

/// OdHive's PostgreSQL containers, by name.
///
/// # Errors
/// Engine errors.
pub async fn list(engine: &Engine) -> Result<Vec<PgContainer>, ContainerError> {
    let path = format!("/containers/json?all=1&filters={}", ours_filter());
    let r = engine.call(Method::Get, &path, None).await?;
    parse_list(&r.body)
}

/// OdHive PostgreSQL `name`; [`ContainerError::NotOurs`] when a container of
/// that name exists without OdHive's labels.
///
/// # Errors
/// Bad name, not found, not ours, or engine errors.
pub async fn get(engine: &Engine, name: &str) -> Result<PgContainer, ContainerError> {
    check_name(name)?;
    let cname = container_name(name);
    let r = engine
        .call(Method::Get, &format!("/containers/{cname}/json"), None)
        .await
        .map_err(|e| not_found_to(e, name))?;
    let c = parse_inspect(&cname, &r.body)?;
    if c.name != name {
        return Err(ContainerError::NotOurs(cname));
    }
    Ok(c)
}

/// Pulls `image` unless the engine has it.
///
/// # Errors
/// Engine errors, or the pull's own error.
pub async fn ensure_image(engine: &Engine, image: &PgImage) -> Result<(), ContainerError> {
    let reference = image.reference();
    match engine
        .call(Method::Get, &format!("/images/{reference}/json"), None)
        .await
    {
        Ok(_) => return Ok(()),
        Err(ContainerError::Api { status: 404, .. }) => {}
        Err(e) => return Err(e),
    }
    let path = format!(
        "/images/create?fromImage={}&tag={}",
        percent_encode(IMAGE_REPO),
        percent_encode(image.digest)
    );
    let r = engine
        .call_with_timeout(Method::Post, &path, None, PULL_TIMEOUT)
        .await?;
    match pull_error(&r.body) {
        Some(message) => Err(ContainerError::Api {
            status: r.status,
            message,
        }),
        None => Ok(()),
    }
}

/// Creates the data volume of `name`, or reuses it when it is OdHive's and
/// holds the same major version (data kept by an earlier remove); `true`
/// when it was created now.
async fn ensure_volume(engine: &Engine, name: &str, major: u16) -> Result<bool, ContainerError> {
    let vname = volume_name(name);
    match engine
        .call(Method::Get, &format!("/volumes/{vname}"), None)
        .await
    {
        Ok(r) => {
            let labels = volume_labels(&r.body)?;
            ensure_ours(&vname, &labels)?;
            let kept = labels
                .get(LABEL_PG_MAJOR)
                .and_then(|m| m.parse::<u16>().ok());
            if kept != Some(major) {
                return Err(ContainerError::Invalid(format!(
                    "volume {vname} holds PostgreSQL {} data; create {name} with that version, or remove it with its data first",
                    kept.map_or_else(|| "unknown".to_owned(), |m| m.to_string())
                )));
            }
            Ok(false)
        }
        Err(ContainerError::Api { status: 404, .. }) => {
            let body = json!({ "Name": vname, "Labels": labels(name, major) });
            engine
                .call(Method::Post, "/volumes/create", Some(&body))
                .await
                .map(|_| true)
        }
        Err(e) => Err(e),
    }
}

fn volume_labels(body: &[u8]) -> Result<BTreeMap<String, String>, ContainerError> {
    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct RawVolume {
        #[serde(default)]
        labels: Option<BTreeMap<String, String>>,
    }
    let v: RawVolume =
        serde_json::from_slice(body).map_err(|e| ContainerError::BadResponse(e.to_string()))?;
    Ok(v.labels.unwrap_or_default())
}

/// Reads a `GET /system/df` body: bytes used by each OdHive data volume
/// (volumes without OdHive's labels, or whose size the engine did not
/// compute, are left out).
///
/// # Errors
/// [`ContainerError::BadResponse`] for anything but a disk usage object.
pub fn parse_volume_sizes(body: &[u8]) -> Result<BTreeMap<String, u64>, ContainerError> {
    parse_volume_sizes_where(body, is_our_postgres)
}

/// [`parse_volume_sizes`] for the volumes whose labels `keep` accepts.
///
/// # Errors
/// See [`parse_volume_sizes`].
pub fn parse_volume_sizes_where(
    body: &[u8],
    keep: impl Fn(&BTreeMap<String, String>) -> bool,
) -> Result<BTreeMap<String, u64>, ContainerError> {
    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Df {
        #[serde(default)]
        volumes: Option<Vec<DfVolume>>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct DfVolume {
        #[serde(default)]
        name: String,
        #[serde(default)]
        labels: Option<BTreeMap<String, String>>,
        #[serde(default)]
        usage_data: Option<DfUsage>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct DfUsage {
        #[serde(default)]
        size: i64,
    }
    let df: Df =
        serde_json::from_slice(body).map_err(|e| ContainerError::BadResponse(e.to_string()))?;
    Ok(df
        .volumes
        .unwrap_or_default()
        .into_iter()
        .filter(|v| keep(&v.labels.clone().unwrap_or_default()))
        .filter_map(|v| {
            let size = u64::try_from(v.usage_data?.size).ok()?;
            Some((v.name, size))
        })
        .collect())
}

/// Bytes used by OdHive's data volumes, by volume name. The engine may take
/// a while (it walks the volumes), so callers treat a failure as "unknown".
///
/// # Errors
/// Engine errors.
pub async fn volume_sizes(engine: &Engine) -> Result<BTreeMap<String, u64>, ContainerError> {
    let r = engine
        .call(Method::Get, "/system/df?type=volume", None)
        .await?;
    parse_volume_sizes(&r.body)
}

/// Picks the host port: `wanted` when given (it must not be another OdHive
/// container's), otherwise the first port from [`FIRST_HOST_PORT`] that no
/// OdHive container uses and `is_free` accepts.
///
/// # Errors
/// [`ContainerError::Invalid`] when the port is taken or none is free.
pub fn pick_port(
    wanted: Option<u16>,
    taken: &[u16],
    is_free: impl Fn(u16) -> bool,
) -> Result<u16, ContainerError> {
    if let Some(p) = wanted {
        if p < crate::project::MIN_PORT {
            return Err(ContainerError::Invalid(format!(
                "port {p} is below {}",
                crate::project::MIN_PORT
            )));
        }
        if taken.contains(&p) || !is_free(p) {
            return Err(ContainerError::Invalid(format!("port {p} is in use")));
        }
        return Ok(p);
    }
    (FIRST_HOST_PORT..FIRST_HOST_PORT.saturating_add(PORT_SCAN))
        .find(|p| !taken.contains(p) && is_free(*p))
        .ok_or_else(|| {
            ContainerError::Invalid(format!(
                "no free port from {FIRST_HOST_PORT} to {}",
                FIRST_HOST_PORT.saturating_add(PORT_SCAN - 1)
            ))
        })
}

fn port_is_free(port: u16) -> bool {
    crate::ports::is_free(port).unwrap_or(false)
}

/// Creates OdHive PostgreSQL `spec.name`: pulls the pinned image if needed,
/// creates (or reuses) its data volume and the container. Does not start it.
///
/// # Errors
/// Bad name or version, name taken, port taken, file or engine errors.
pub async fn create(
    engine: &Engine,
    data_dir: &Path,
    spec: &CreateSpec,
) -> Result<PgContainer, ContainerError> {
    create_with(engine, data_dir, spec, port_is_free).await
}

async fn create_with(
    engine: &Engine,
    data_dir: &Path,
    spec: &CreateSpec,
    is_free: impl Fn(u16) -> bool,
) -> Result<PgContainer, ContainerError> {
    check_name(&spec.name)?;
    let image = image(spec.major).ok_or_else(|| {
        let known: Vec<String> = IMAGES.iter().map(|i| i.major.to_string()).collect();
        ContainerError::Invalid(format!(
            "PostgreSQL {} is not offered (choose {})",
            spec.major,
            known.join(", ")
        ))
    })?;
    let existing = list(engine).await?;
    if existing.iter().any(|c| c.name == spec.name) {
        return Err(ContainerError::Invalid(format!(
            "an OdHive PostgreSQL named {} already exists",
            spec.name
        )));
    }
    let cname = container_name(&spec.name);
    // Not in OdHive's list but the engine knows the name: someone else's.
    // Refused before anything (image, volume, password) is made.
    match engine
        .call(Method::Get, &format!("/containers/{cname}/json"), None)
        .await
    {
        Ok(_) => return Err(foreign_name(&cname)),
        Err(ContainerError::Api { status: 404, .. }) => {}
        Err(e) => return Err(e),
    }
    let taken: Vec<u16> = existing.iter().filter_map(|c| c.port).collect();
    let port = pick_port(spec.port, &taken, is_free)?;
    ensure_image(engine, image).await?;
    let made_volume = ensure_volume(engine, &spec.name, image.major).await?;
    let password = load_or_create_password(data_dir, &spec.name)?;
    let body = create_body(&spec.name, image, &password, port);
    let created = engine
        .call(
            Method::Post,
            &format!("/containers/create?name={cname}"),
            Some(&body),
        )
        .await;
    if let Err(e) = created {
        if made_volume {
            // Best effort: the error below is the one worth reporting.
            let _ = engine
                .call(
                    Method::Delete,
                    &format!("/volumes/{}", volume_name(&spec.name)),
                    None,
                )
                .await;
        }
        return Err(if is_name_conflict(&e) {
            foreign_name(&cname)
        } else {
            e
        });
    }
    get(engine, &spec.name).await
}

pub(crate) fn foreign_name(cname: &str) -> ContainerError {
    ContainerError::Invalid(format!(
        "a container named {cname} already exists and is not managed by OdHive"
    ))
}

/// Docker answers a taken container name with `409`; Podman's compatible
/// API with `500` and "already in use".
pub(crate) fn is_name_conflict(e: &ContainerError) -> bool {
    match e {
        ContainerError::Api { status: 409, .. } => true,
        ContainerError::Api {
            status: 500,
            message,
        } => message.contains("already in use"),
        _ => false,
    }
}

/// Starts OdHive PostgreSQL `name` (already running is fine). Refuses a
/// container whose ports are not published on `127.0.0.1` only.
///
/// # Errors
/// Not found, not ours, not loopback-only, or engine errors.
pub async fn start(engine: &Engine, name: &str) -> Result<PgContainer, ContainerError> {
    let c = get(engine, name).await?;
    if !c.loopback_only {
        return Err(ContainerError::Invalid(format!(
            "{} publishes a port beyond 127.0.0.1; remove it and create it again",
            container_name(name)
        )));
    }
    accept_not_modified(
        engine
            .call(Method::Post, &format!("/containers/{}/start", c.id), None)
            .await,
    )?;
    get(engine, name).await
}

/// Stops OdHive PostgreSQL `name` (already stopped is fine).
///
/// # Errors
/// Not found, not ours, or engine errors.
pub async fn stop(engine: &Engine, name: &str) -> Result<PgContainer, ContainerError> {
    let c = get(engine, name).await?;
    accept_not_modified(
        engine
            .call_with_timeout(
                Method::Post,
                &format!("/containers/{}/stop?t={STOP_GRACE_SECS}", c.id),
                None,
                Duration::from_secs(STOP_GRACE_SECS + 30),
            )
            .await,
    )?;
    get(engine, name).await
}

/// `304 Not Modified` (already started / stopped) is not an error.
pub(crate) fn accept_not_modified(
    r: Result<super::http::Response, ContainerError>,
) -> Result<(), ContainerError> {
    match r {
        Ok(_) | Err(ContainerError::Api { status: 304, .. }) => Ok(()),
        Err(e) => Err(e),
    }
}

/// Removes OdHive PostgreSQL `name`, stopping it first. With `keep_data` the
/// volume and the password stay so a later [`create`] picks the data up;
/// without it both go. Asking for a typed confirm is the caller's job.
///
/// # Errors
/// Not found, not ours (container or volume), file or engine errors.
pub async fn remove(
    engine: &Engine,
    data_dir: &Path,
    name: &str,
    keep_data: bool,
) -> Result<(), ContainerError> {
    let c = get(engine, name).await?;
    engine
        .call_with_timeout(
            Method::Delete,
            &format!("/containers/{}?force=1&v=0", c.id),
            None,
            Duration::from_secs(STOP_GRACE_SECS + 30),
        )
        .await?;
    if keep_data {
        return Ok(());
    }
    let vname = volume_name(name);
    match engine
        .call(Method::Get, &format!("/volumes/{vname}"), None)
        .await
    {
        Ok(r) => {
            ensure_ours(&vname, &volume_labels(&r.body)?)?;
            engine
                .call(Method::Delete, &format!("/volumes/{vname}"), None)
                .await?;
        }
        Err(ContainerError::Api { status: 404, .. }) => {}
        Err(e) => return Err(e),
    }
    forget_password(data_dir, name)
}

/// Host Odoo and OdHive connect to: the container's port is published there
/// only.
pub const HOST: &str = "127.0.0.1";

/// How to reach OdHive PostgreSQL `name` from this machine. The password is
/// masked in `Debug`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PgConnection {
    /// OdHive name.
    pub name: String,
    /// Engine id (for [`run_tool`]).
    pub id: String,
    /// PostgreSQL major version.
    pub major: Option<u16>,
    /// Host port on [`HOST`].
    pub port: u16,
    /// Role ([`PG_USER`]).
    pub user: String,
    /// Its password.
    pub password: Password,
}

impl PgConnection {
    /// `db_host`, `db_port`, `db_user` and `db_password` as Odoo options
    /// (they replace whatever `options` had).
    pub fn apply(&self, options: &mut crate::conf::OdooOptions) {
        for (k, v) in [
            ("db_host", HOST.to_owned()),
            ("db_port", self.port.to_string()),
            ("db_user", self.user.clone()),
            ("db_password", self.password.expose().to_owned()),
        ] {
            options.0.insert(k.to_owned(), v);
        }
    }
}

/// The connection for container `c` with its stored password. Refuses a
/// container that publishes no port or a port beyond `127.0.0.1`.
///
/// # Errors
/// [`ContainerError::Invalid`] or a password file error.
pub fn connection_for(c: &PgContainer, data_dir: &Path) -> Result<PgConnection, ContainerError> {
    if !c.loopback_only {
        return Err(ContainerError::Invalid(format!(
            "{} publishes a port beyond 127.0.0.1; remove it and create it again",
            container_name(&c.name)
        )));
    }
    let Some(port) = c.port else {
        return Err(ContainerError::Invalid(format!(
            "{} publishes no port; remove it and create it again",
            container_name(&c.name)
        )));
    };
    let Some(password) = read_password(data_dir, &c.name)? else {
        return Err(ContainerError::Invalid(format!(
            "the password of OdHive PostgreSQL {} is missing ({}); remove the container and create it again",
            c.name,
            password_path(data_dir, &c.name).display()
        )));
    };
    Ok(PgConnection {
        name: c.name.clone(),
        id: c.id.clone(),
        major: c.major,
        port,
        user: PG_USER.to_owned(),
        password,
    })
}

/// [`get`], then [`connection_for`].
///
/// # Errors
/// See both.
pub async fn connection(
    engine: &Engine,
    data_dir: &Path,
    name: &str,
) -> Result<PgConnection, ContainerError> {
    let c = get(engine, name).await?;
    connection_for(&c, data_dir)
}

/// PostgreSQL client programs OdHive may run inside its containers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PgTool {
    /// `pg_dump`
    PgDump,
    /// `pg_restore`
    PgRestore,
    /// `psql`
    Psql,
    /// `createdb`
    Createdb,
}

impl PgTool {
    /// Program name.
    #[must_use]
    pub fn program(self) -> &'static str {
        match self {
            Self::PgDump => "pg_dump",
            Self::PgRestore => "pg_restore",
            Self::Psql => "psql",
            Self::Createdb => "createdb",
        }
    }
}

/// The exec for `tool args…` inside an OdHive PostgreSQL container: run as
/// the image's `postgres` user, connecting over the container's own Unix
/// socket as [`PG_USER`] (the image trusts local socket logins, so the
/// password never goes on a command line).
#[must_use]
pub fn tool_spec(tool: PgTool, args: &[String]) -> super::exec::ExecSpec {
    let mut argv = vec![tool.program().to_owned()];
    argv.extend(args.iter().cloned());
    super::exec::ExecSpec {
        argv,
        env: vec![
            format!("PGUSER={PG_USER}"),
            "PGHOST=/var/run/postgresql".to_owned(),
        ],
        user: Some("postgres".to_owned()),
    }
}

/// Runs `tool args…` in OdHive PostgreSQL `conn` (see [`tool_spec`]), with
/// `stdin` fed to it and its output written to `stdout`.
///
/// # Errors
/// Engine errors, a container that is no longer OdHive's, or a timeout.
pub async fn run_tool<R, W>(
    engine: &Engine,
    conn: &PgConnection,
    tool: PgTool,
    args: &[String],
    stdin: Option<R>,
    stdout: &mut W,
    timeout: Duration,
) -> Result<super::exec::ExecOutput, ContainerError>
where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
    W: tokio::io::AsyncWrite + Unpin,
{
    // Read again: the id must still be OdHive's container of that name.
    let c = get(engine, &conn.name).await?;
    if c.id != conn.id {
        return Err(ContainerError::Invalid(format!(
            "OdHive PostgreSQL {} was replaced; try again",
            conn.name
        )));
    }
    super::exec::run(
        engine,
        &c.id,
        &tool_spec(tool, args),
        stdin,
        stdout,
        timeout,
    )
    .await
}

#[cfg(test)]
mod tests;
