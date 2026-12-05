//! The project's Odoo image and containers on the engine (18.3): build the
//! image, create, start, stop and remove instance and tool containers, and
//! the venv volume they share.
//!
//! Every call that changes something reads the container (or volume, or
//! image) first and refuses it unless it carries OdHive's labels for this
//! role **and** this project (and instance). A start also re-runs
//! [`check_safe`] on what the engine reports, so a container changed behind
//! OdHive's back is never started.

use std::collections::BTreeMap;
use std::time::Duration;

use serde::Serialize;
use serde_json::{Value, json};

use super::{Arch, HTTP_PORT};
use super::{
    IMAGE_REPO, LABEL_INSTANCE, LABEL_ODOO_MAJOR, LABEL_PROJECT, LABEL_PYTHON, NAME_PREFIX,
    OdooContainerSpec, ROLE_ODOO, ROLE_ODOO_IMAGE, build_context, check_safe, create_body, image,
    image_tag, instance_container_name, venv_volume_name,
};
use crate::container::http::{Method, TAR};
use crate::container::postgres::{accept_not_modified, foreign_name, is_name_conflict, pull_error};
use crate::container::{
    ContainerError, Engine, LABEL_ROLE, ensure_ours, is_ours, our_labels, ours_filter,
    percent_encode,
};
use crate::names::{validate_instance_id, validate_project_name};
use crate::version::OdooVersion;

use super::GEVENT_PORT;

/// How long an image build may take (apt, the `wkhtmltopdf` download, and
/// the base image pull on first use).
pub const BUILD_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// Seconds Odoo gets to stop before the engine kills it.
pub const STOP_GRACE_SECS: u64 = 30;

/// Name of the project's tool container (setup, requirements, auto-fix,
/// module actions). `_` cannot follow a project name in an instance
/// container's name (`<project>-<instance>`), so the two never meet.
#[must_use]
pub fn tool_container_name(project: &str) -> String {
    format!("{NAME_PREFIX}{project}_tool")
}

/// Container name for `project` (and `instance`, or the tool container),
/// after checking both names.
///
/// # Errors
/// [`ContainerError::Invalid`] for a bad project name or instance id.
pub fn container_name(project: &str, instance: Option<&str>) -> Result<String, ContainerError> {
    validate_project_name(project).map_err(|e| ContainerError::Invalid(e.to_string()))?;
    match instance {
        Some(i) => {
            validate_instance_id(i).map_err(|e| ContainerError::Invalid(e.to_string()))?;
            Ok(instance_container_name(project, i))
        }
        None => Ok(tool_container_name(project)),
    }
}

/// A tar archive (ustar) of `files`, as `/build` wants its context: regular
/// files, mode `0644`, owner `0:0`, time `0`, so the same context always
/// gives the same bytes.
///
/// # Panics
/// Never for OdHive's own context; names longer than 100 bytes would.
#[must_use]
pub fn context_tar(files: &[(&str, String)]) -> Vec<u8> {
    fn octal(field: &mut [u8], value: u64) {
        let digits = field.len() - 1;
        let s = format!("{value:0digits$o}");
        field[..digits].copy_from_slice(s.as_bytes());
        field[digits] = 0;
    }
    let mut out = Vec::new();
    for (name, content) in files {
        assert!(name.len() < 100, "tar name too long");
        let mut h = [0u8; 512];
        h[..name.len()].copy_from_slice(name.as_bytes());
        octal(&mut h[100..108], 0o644);
        octal(&mut h[108..116], 0);
        octal(&mut h[116..124], 0);
        octal(&mut h[124..136], content.len() as u64);
        octal(&mut h[136..148], 0);
        h[148..156].fill(b' ');
        h[156] = b'0';
        h[257..263].copy_from_slice(b"ustar\0");
        h[263..265].copy_from_slice(b"00");
        let sum: u32 = h.iter().map(|b| u32::from(*b)).sum();
        let s = format!("{sum:06o}");
        h[148..154].copy_from_slice(s.as_bytes());
        h[154] = 0;
        h[155] = b' ';
        out.extend_from_slice(&h);
        out.extend_from_slice(content.as_bytes());
        let pad = (512 - content.len() % 512) % 512;
        out.resize(out.len() + pad, 0);
    }
    out.resize(out.len() + 1024, 0);
    out
}

/// Reads the CPU architecture from a `GET /version` body.
///
/// # Errors
/// [`ContainerError::BadResponse`] for a body that is not a version, or
/// [`ContainerError::Invalid`] for an architecture OdHive builds no image for.
pub fn parse_arch(body: &[u8]) -> Result<Arch, ContainerError> {
    let v: Value =
        serde_json::from_slice(body).map_err(|e| ContainerError::BadResponse(e.to_string()))?;
    let arch = v["Arch"].as_str().unwrap_or_default();
    Arch::from_engine(arch).ok_or_else(|| {
        ContainerError::Invalid(format!(
            "Odoo in a container needs an amd64 or arm64 engine (this one is {})",
            if arch.is_empty() { "unknown" } else { arch }
        ))
    })
}

pub(super) fn labels_of(v: &Value) -> BTreeMap<String, String> {
    v.as_object()
        .map(|o| {
            o.iter()
                .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned())))
                .collect()
        })
        .unwrap_or_default()
}

pub(super) fn role_is(labels: &BTreeMap<String, String>, role: &str) -> bool {
    is_ours(labels) && labels.get(LABEL_ROLE).map(String::as_str) == Some(role)
}

pub(super) fn read_json(body: &[u8]) -> Result<Value, ContainerError> {
    serde_json::from_slice(body).map_err(|e| ContainerError::BadResponse(e.to_string()))
}

/// An image OdHive built, as the engine reports it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BuiltImage {
    /// Local tag ([`image_tag`]).
    pub tag: String,
    /// Odoo major version it is for.
    pub odoo_major: u8,
    /// Python `major.minor` inside.
    pub python: String,
}

/// Reads a `GET /images/{tag}/json` body; refuses an image without OdHive's
/// image labels.
///
/// # Errors
/// [`ContainerError::NotOurs`] or [`ContainerError::BadResponse`].
pub fn parse_image(tag: &str, body: &[u8]) -> Result<BuiltImage, ContainerError> {
    let v = read_json(body)?;
    let labels = labels_of(&v["Config"]["Labels"]);
    if !role_is(&labels, ROLE_ODOO_IMAGE) {
        return Err(ContainerError::NotOurs(tag.to_owned()));
    }
    let odoo_major = labels
        .get(LABEL_ODOO_MAJOR)
        .and_then(|m| m.parse().ok())
        .ok_or_else(|| ContainerError::BadResponse(format!("{tag} has no Odoo version label")))?;
    let python = labels
        .get(LABEL_PYTHON)
        .cloned()
        .ok_or_else(|| ContainerError::BadResponse(format!("{tag} has no Python label")))?;
    Ok(BuiltImage {
        tag: tag.to_owned(),
        odoo_major,
        python,
    })
}

async fn inspect_image(engine: &Engine, tag: &str) -> Result<Option<BuiltImage>, ContainerError> {
    match engine
        .call(Method::Get, &format!("/images/{tag}/json"), None)
        .await
    {
        Ok(r) => parse_image(tag, &r.body).map(Some),
        Err(ContainerError::Api { status: 404, .. }) => Ok(None),
        Err(e) => Err(e),
    }
}

/// The image for Odoo `version` on this engine: reused when the engine has
/// it (and it carries OdHive's labels), otherwise built through `/build`
/// from OdHive's embedded context ([`build_context`]).
///
/// # Errors
/// No image for that version, an architecture without one, an image of that
/// tag that is not OdHive's, the build's own error, or engine errors.
pub async fn ensure_image(
    engine: &Engine,
    version: OdooVersion,
) -> Result<BuiltImage, ContainerError> {
    image_for(engine, version, false).await
}

/// Builds the image for Odoo `version` again from OdHive's embedded context
/// without the engine's build cache, so the system packages are fetched
/// fresh. The tag then names the new image; containers made from the old
/// one keep it until they are removed. A tag that is there but is not
/// OdHive's is refused, never built over.
///
/// # Errors
/// As [`ensure_image`].
pub async fn rebuild_image(
    engine: &Engine,
    version: OdooVersion,
) -> Result<BuiltImage, ContainerError> {
    image_for(engine, version, true).await
}

/// `/build` path for `tag`; `no_cache` adds `nocache=1`.
#[must_use]
pub fn build_path(tag: &str, no_cache: bool) -> String {
    let mut path = format!("/build?t={}&q=1&rm=1&forcerm=1", percent_encode(tag));
    if no_cache {
        path.push_str("&nocache=1");
    }
    path
}

async fn image_for(
    engine: &Engine,
    version: OdooVersion,
    rebuild: bool,
) -> Result<BuiltImage, ContainerError> {
    let base = image(version).ok_or_else(|| {
        ContainerError::Invalid(format!(
            "OdHive has no container image for Odoo {}.{}",
            version.major, version.minor
        ))
    })?;
    let r = engine.call(Method::Get, "/version", None).await?;
    let arch = parse_arch(&r.body)?;
    let tag = image_tag(base, arch);
    let found = inspect_image(engine, &tag).await?;
    if !rebuild && let Some(found) = found {
        return Ok(found);
    }
    let tar = context_tar(&build_context(base, arch));
    let path = build_path(&tag, rebuild);
    let r = engine
        .call_raw(Method::Post, &path, Some(&tar), TAR, BUILD_TIMEOUT)
        .await?;
    if let Some(message) = pull_error(&r.body) {
        return Err(ContainerError::Api {
            status: r.status,
            message,
        });
    }
    inspect_image(engine, &tag)
        .await?
        .ok_or(ContainerError::OdooNotFound(tag))
}

/// An OdHive Odoo container (instance or tool).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OdooContainer {
    /// Container name.
    pub name: String,
    /// Engine id.
    pub id: String,
    /// Project (from the labels).
    pub project: String,
    /// Instance id; `None` for the tool container.
    pub instance: Option<String>,
    /// Odoo major version (from the labels).
    pub odoo_major: Option<u8>,
    /// Image it was created from.
    pub image: String,
    /// Engine state: `created`, `running`, `exited`, …
    pub state: String,
    /// Host port of Odoo's HTTP port on `127.0.0.1`, when published.
    pub http_port: Option<u16>,
    /// Host port of Odoo's gevent port on `127.0.0.1`, when published.
    pub gevent_port: Option<u16>,
    /// True when every published port is bound to `127.0.0.1` only.
    pub loopback_only: bool,
}

impl OdooContainer {
    /// True while the container runs.
    #[must_use]
    pub fn is_running(&self) -> bool {
        self.state == "running"
    }

    fn from_parts(
        name: String,
        id: String,
        state: String,
        image: String,
        labels: &BTreeMap<String, String>,
        ports: &[(u16, String, Option<u16>)],
    ) -> Self {
        let published: Vec<_> = ports.iter().filter(|(_, _, p)| p.is_some()).collect();
        let port = |inside: u16| {
            published
                .iter()
                .find(|(i, _, _)| *i == inside)
                .and_then(|(_, _, p)| *p)
        };
        Self {
            name,
            id,
            project: labels.get(LABEL_PROJECT).cloned().unwrap_or_default(),
            instance: labels.get(LABEL_INSTANCE).cloned(),
            odoo_major: labels.get(LABEL_ODOO_MAJOR).and_then(|m| m.parse().ok()),
            image,
            state,
            http_port: port(HTTP_PORT),
            gevent_port: port(GEVENT_PORT),
            loopback_only: published.iter().all(|(_, ip, _)| ip == "127.0.0.1"),
        }
    }
}

/// Reads a `GET /containers/{id}/json` body; refuses a container that is not
/// an OdHive Odoo container.
///
/// # Errors
/// [`ContainerError::NotOurs`] or [`ContainerError::BadResponse`].
pub fn parse_inspect(what: &str, body: &[u8]) -> Result<OdooContainer, ContainerError> {
    let v = read_json(body)?;
    inspect_value(what, &v)
}

fn inspect_value(what: &str, v: &Value) -> Result<OdooContainer, ContainerError> {
    let labels = labels_of(&v["Config"]["Labels"]);
    ensure_ours(what, &labels)?;
    if !role_is(&labels, ROLE_ODOO) {
        return Err(ContainerError::NotOurs(what.to_owned()));
    }
    let mut ports = Vec::new();
    for (key, bindings) in v["HostConfig"]["PortBindings"]
        .as_object()
        .into_iter()
        .flatten()
    {
        let inside = key
            .split('/')
            .next()
            .and_then(|p| p.parse().ok())
            .unwrap_or(0);
        for b in bindings.as_array().into_iter().flatten() {
            ports.push((
                inside,
                b["HostIp"].as_str().unwrap_or_default().to_owned(),
                b["HostPort"].as_str().and_then(|p| p.parse().ok()),
            ));
        }
    }
    let name = v["Name"]
        .as_str()
        .unwrap_or(what)
        .trim_start_matches('/')
        .to_owned();
    Ok(OdooContainer::from_parts(
        name,
        v["Id"].as_str().unwrap_or_default().to_owned(),
        v["State"]["Status"].as_str().unwrap_or_default().to_owned(),
        v["Config"]["Image"].as_str().unwrap_or_default().to_owned(),
        &labels,
        &ports,
    ))
}

/// Reads a `GET /containers/json` body, keeping OdHive Odoo containers only
/// (the engine filter is not trusted alone), sorted by name.
///
/// # Errors
/// [`ContainerError::BadResponse`] for anything but a list.
pub fn parse_list(body: &[u8]) -> Result<Vec<OdooContainer>, ContainerError> {
    let v = read_json(body)?;
    let items = v
        .as_array()
        .ok_or_else(|| ContainerError::BadResponse("not a list".into()))?;
    let mut out: Vec<OdooContainer> = items
        .iter()
        .filter_map(|c| {
            let labels = labels_of(&c["Labels"]);
            if !role_is(&labels, ROLE_ODOO) {
                return None;
            }
            let ports: Vec<_> = c["Ports"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|p| {
                    (
                        p["PrivatePort"]
                            .as_u64()
                            .and_then(|n| u16::try_from(n).ok())
                            .unwrap_or(0),
                        p["IP"].as_str().unwrap_or_default().to_owned(),
                        p["PublicPort"].as_u64().and_then(|n| u16::try_from(n).ok()),
                    )
                })
                .collect();
            let name = c["Names"][0]
                .as_str()
                .unwrap_or_default()
                .trim_start_matches('/')
                .to_owned();
            Some(OdooContainer::from_parts(
                name,
                c["Id"].as_str().unwrap_or_default().to_owned(),
                c["State"].as_str().unwrap_or_default().to_owned(),
                c["Image"].as_str().unwrap_or_default().to_owned(),
                &labels,
                &ports,
            ))
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

/// OdHive's Odoo containers, all projects.
///
/// # Errors
/// Engine errors.
pub async fn list(engine: &Engine) -> Result<Vec<OdooContainer>, ContainerError> {
    let path = format!("/containers/json?all=1&filters={}", ours_filter());
    let r = engine.call(Method::Get, &path, None).await?;
    parse_list(&r.body)
}

/// OdHive's Odoo containers of `project`.
///
/// # Errors
/// Bad project name or engine errors.
pub async fn list_project(
    engine: &Engine,
    project: &str,
) -> Result<Vec<OdooContainer>, ContainerError> {
    validate_project_name(project).map_err(|e| ContainerError::Invalid(e.to_string()))?;
    Ok(list(engine)
        .await?
        .into_iter()
        .filter(|c| c.project == project)
        .collect())
}

/// Reads the container and its raw inspect body; refuses one that is not
/// this project's (and instance's) OdHive Odoo container.
pub(super) async fn inspect(
    engine: &Engine,
    project: &str,
    instance: Option<&str>,
) -> Result<(OdooContainer, Value), ContainerError> {
    let cname = container_name(project, instance)?;
    let r = engine
        .call(Method::Get, &format!("/containers/{cname}/json"), None)
        .await
        .map_err(|e| match e {
            ContainerError::Api { status: 404, .. } => ContainerError::OdooNotFound(cname.clone()),
            other => other,
        })?;
    let v = read_json(&r.body)?;
    let c = inspect_value(&cname, &v)?;
    if c.project != project || c.instance.as_deref() != instance {
        return Err(ContainerError::NotOurs(cname));
    }
    Ok((c, v))
}

/// The Odoo container of `project` and `instance` (`None` = tool container).
///
/// # Errors
/// Bad names, not found, not ours, or engine errors.
pub async fn get(
    engine: &Engine,
    project: &str,
    instance: Option<&str>,
) -> Result<OdooContainer, ContainerError> {
    inspect(engine, project, instance).await.map(|(c, _)| c)
}

fn venv_labels(project: &str, odoo_major: u8, python: &str) -> BTreeMap<String, String> {
    let mut l = our_labels(ROLE_ODOO);
    l.insert(LABEL_PROJECT.into(), project.to_owned());
    l.insert(LABEL_ODOO_MAJOR.into(), odoo_major.to_string());
    l.insert(LABEL_PYTHON.into(), python.to_owned());
    l
}

/// Checks a venv volume's labels: OdHive's, this project's, this Python.
fn check_venv(
    vname: &str,
    labels: &BTreeMap<String, String>,
    project: &str,
    python: &str,
) -> Result<(), ContainerError> {
    if !role_is(labels, ROLE_ODOO) || labels.get(LABEL_PROJECT).map(String::as_str) != Some(project)
    {
        return Err(ContainerError::NotOurs(vname.to_owned()));
    }
    let kept = labels.get(LABEL_PYTHON).map_or("unknown", String::as_str);
    if kept != python {
        return Err(ContainerError::Invalid(format!(
            "volume {vname} holds a venv for Python {kept}; remove the project's Odoo containers and its venv to switch to Python {python}"
        )));
    }
    Ok(())
}

/// Whether the project's venv volume exists (made by setup, see
/// [`super::tool::ToolEnv::ensure_venv`]); one that exists must be OdHive's,
/// this project's and for `python`.
///
/// # Errors
/// A volume of that name that is not OdHive's or holds another Python, or
/// engine errors.
pub async fn has_venv(
    engine: &Engine,
    project: &str,
    python: &str,
) -> Result<bool, ContainerError> {
    let vname = venv_volume_name(project);
    match engine
        .call(Method::Get, &format!("/volumes/{vname}"), None)
        .await
    {
        Ok(r) => {
            let v = read_json(&r.body)?;
            check_venv(&vname, &labels_of(&v["Labels"]), project, python)?;
            Ok(true)
        }
        Err(ContainerError::Api { status: 404, .. }) => Ok(false),
        Err(e) => Err(e),
    }
}

/// Creates the project's venv volume, or reuses it when it is OdHive's, this
/// project's and for the same Python; `true` when it was created now.
async fn ensure_venv_volume(
    engine: &Engine,
    project: &str,
    odoo_major: u8,
    python: &str,
) -> Result<bool, ContainerError> {
    let vname = venv_volume_name(project);
    match engine
        .call(Method::Get, &format!("/volumes/{vname}"), None)
        .await
    {
        Ok(r) => {
            let v = read_json(&r.body)?;
            check_venv(&vname, &labels_of(&v["Labels"]), project, python)?;
            Ok(false)
        }
        Err(ContainerError::Api { status: 404, .. }) => {
            let body = json!({
                "Name": vname,
                "Labels": venv_labels(project, odoo_major, python),
            });
            engine
                .call(Method::Post, "/volumes/create", Some(&body))
                .await
                .map(|_| true)
        }
        Err(e) => Err(e),
    }
}

/// Creates the container `spec` describes (not started): checks the names,
/// that the image is one OdHive built for this Odoo version, the body
/// against [`check_safe`], that the name is free, and creates (or reuses)
/// the project's venv volume. A volume made here goes again if the create
/// fails.
///
/// # Errors
/// Bad names or image, an unsafe body, the name taken, or engine errors.
pub async fn create(
    engine: &Engine,
    spec: &OdooContainerSpec,
) -> Result<OdooContainer, ContainerError> {
    let cname = container_name(&spec.project, spec.instance.as_deref())?;
    if !spec.image.starts_with(&format!("{IMAGE_REPO}:")) {
        return Err(ContainerError::Invalid(format!(
            "{} is not an image OdHive built",
            spec.image
        )));
    }
    let built = inspect_image(engine, &spec.image)
        .await?
        .ok_or_else(|| ContainerError::OdooNotFound(spec.image.clone()))?;
    if built.odoo_major != spec.odoo_major {
        return Err(ContainerError::Invalid(format!(
            "{} is for Odoo {}, not {}",
            spec.image, built.odoo_major, spec.odoo_major
        )));
    }
    let body = create_body(spec)?;
    check_safe(&body)?;
    match engine
        .call(Method::Get, &format!("/containers/{cname}/json"), None)
        .await
    {
        Ok(r) => {
            return Err(match parse_inspect(&cname, &r.body) {
                Ok(c) if c.project == spec.project && c.instance == spec.instance => {
                    ContainerError::Invalid(format!("{cname} already exists"))
                }
                _ => foreign_name(&cname),
            });
        }
        Err(ContainerError::Api { status: 404, .. }) => {}
        Err(e) => return Err(e),
    }
    let made_volume =
        ensure_venv_volume(engine, &spec.project, spec.odoo_major, &built.python).await?;
    let created = engine
        .call(
            Method::Post,
            &format!("/containers/create?name={cname}"),
            Some(&body),
        )
        .await;
    if let Err(e) = created {
        if made_volume {
            // Best effort: the create error is the one worth reporting.
            let _ = engine
                .call(
                    Method::Delete,
                    &format!("/volumes/{}", venv_volume_name(&spec.project)),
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
    get(engine, &spec.project, spec.instance.as_deref()).await
}

/// Starts the container (already running is fine). Refused unless it is
/// this project's OdHive Odoo container, runs an image OdHive built, and
/// what the engine reports still passes [`check_safe`].
///
/// # Errors
/// Bad names, not found, not ours, unsafe, or engine errors.
pub async fn start(
    engine: &Engine,
    project: &str,
    instance: Option<&str>,
) -> Result<OdooContainer, ContainerError> {
    let (c, raw) = inspect(engine, project, instance).await?;
    if !c.image.starts_with(&format!("{IMAGE_REPO}:")) {
        return Err(ContainerError::Invalid(format!(
            "{} runs {}, not an image OdHive built; remove it and create it again",
            c.name, c.image
        )));
    }
    check_safe(&raw)?;
    accept_not_modified(
        engine
            .call(Method::Post, &format!("/containers/{}/start", c.id), None)
            .await,
    )?;
    get(engine, project, instance).await
}

/// Stops the container (already stopped is fine): `SIGTERM`, then a kill
/// after [`STOP_GRACE_SECS`].
///
/// # Errors
/// Bad names, not found, not ours, or engine errors.
pub async fn stop(
    engine: &Engine,
    project: &str,
    instance: Option<&str>,
) -> Result<OdooContainer, ContainerError> {
    stop_within(engine, project, instance, STOP_GRACE_SECS).await
}

/// [`stop`] with a kill after `grace_secs` seconds.
///
/// # Errors
/// See [`stop`].
pub async fn stop_within(
    engine: &Engine,
    project: &str,
    instance: Option<&str>,
    grace_secs: u64,
) -> Result<OdooContainer, ContainerError> {
    let c = get(engine, project, instance).await?;
    accept_not_modified(
        engine
            .call_with_timeout(
                Method::Post,
                &format!("/containers/{}/stop?t={grace_secs}", c.id),
                None,
                Duration::from_secs(grace_secs + 30),
            )
            .await,
    )?;
    get(engine, project, instance).await
}

/// Removes the container, stopping it first. The venv volume stays (other
/// containers of the project share it); see [`remove_venv`].
///
/// # Errors
/// Bad names, not found, not ours, or engine errors.
pub async fn remove(
    engine: &Engine,
    project: &str,
    instance: Option<&str>,
) -> Result<(), ContainerError> {
    let c = get(engine, project, instance).await?;
    if c.is_running() {
        stop(engine, project, instance).await?;
    }
    match engine
        .call(Method::Delete, &format!("/containers/{}", c.id), None)
        .await
    {
        Ok(_) | Err(ContainerError::Api { status: 404, .. }) => Ok(()),
        Err(e) => Err(e),
    }
}

/// Removes the project's venv volume. Refused while any Odoo container of
/// the project exists, and unless the volume is OdHive's for this project.
///
/// # Errors
/// Containers left, not found, not ours, or engine errors.
pub async fn remove_venv(engine: &Engine, project: &str) -> Result<(), ContainerError> {
    let left = list_project(engine, project).await?;
    if !left.is_empty() {
        let names: Vec<&str> = left.iter().map(|c| c.name.as_str()).collect();
        return Err(ContainerError::Invalid(format!(
            "remove the project's Odoo containers first ({})",
            names.join(", ")
        )));
    }
    let vname = venv_volume_name(project);
    let r = engine
        .call(Method::Get, &format!("/volumes/{vname}"), None)
        .await
        .map_err(|e| match e {
            ContainerError::Api { status: 404, .. } => ContainerError::OdooNotFound(vname.clone()),
            other => other,
        })?;
    let labels = labels_of(&read_json(&r.body)?["Labels"]);
    if !role_is(&labels, ROLE_ODOO)
        || labels.get(LABEL_PROJECT).map(String::as_str) != Some(project)
    {
        return Err(ContainerError::NotOurs(vname));
    }
    engine
        .call(Method::Delete, &format!("/volumes/{vname}"), None)
        .await
        .map(drop)
}

#[cfg(test)]
mod tests;
