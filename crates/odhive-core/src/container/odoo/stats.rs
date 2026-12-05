//! CPU and memory use of instances whose Odoo runs in a container (18.5).
//!
//! A container instance has no host process OdHive started (its pid is 0),
//! so its use comes from the engine: [`instance_stats`] checks the
//! container is this instance's OdHive Odoo container, then reads one
//! sample from `GET /containers/{id}/stats?stream=false&one-shot=true`.
//! One-shot answers at once with no "previous" CPU figures, so CPU use is
//! worked out between two samples by [`crate::usage::UsageMonitor`], as for
//! host processes (the first sample reports 0 %).

use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;

use super::lifecycle::inspect;
use crate::container::http::Method;
use crate::container::logs::parse_time;
use crate::container::{ContainerError, Engine};

/// One engine sample of a running instance container.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContainerSample {
    /// Engine id of the container (CPU use is tracked per id, so a new
    /// container of the same instance starts again at 0 %).
    pub id: String,
    /// When the engine took the sample, in nanoseconds since the Unix epoch.
    pub read_nanos: u128,
    /// CPU time the container used since it started, in nanoseconds.
    pub cpu_total_nanos: u64,
    /// Memory in use, page cache that can be dropped left out (as `docker
    /// stats` shows it), in bytes.
    pub memory_bytes: u64,
    /// Processes in the container.
    pub processes: u32,
    /// When the container started, in seconds since the Unix epoch.
    pub started_at: u64,
}

/// The stats path for container `id`: one sample, answered at once.
#[must_use]
pub fn stats_path(id: &str) -> String {
    format!("/containers/{id}/stats?stream=false&one-shot=true")
}

fn nanos_of(t: Option<crate::container::logs::LogTime>) -> Option<u128> {
    let t = t?;
    let secs = u128::try_from(t.secs).ok()?;
    Some(secs * 1_000_000_000 + u128::from(t.nanos))
}

fn now_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos())
}

/// Reads a `GET /containers/{id}/stats?stream=false` body (Docker's and
/// Podman's compatible form). `started_at` comes from the inspect body.
///
/// Memory is `memory_stats.usage` less the inactive file cache
/// (`inactive_file` on cgroup v2, `total_inactive_file` on v1), as `docker
/// stats` computes it; Podman gives the usage alone.
///
/// # Errors
/// [`ContainerError::BadResponse`] when the body is not a stats object.
pub fn parse_stats(
    id: &str,
    started_at: u64,
    body: &[u8],
) -> Result<ContainerSample, ContainerError> {
    let v: Value = serde_json::from_slice(body)
        .map_err(|e| ContainerError::BadResponse(format!("container stats: {e}")))?;
    if !v.is_object() {
        return Err(ContainerError::BadResponse(
            "container stats: not an object".into(),
        ));
    }
    let n = |v: &Value| v.as_u64().unwrap_or(0);
    let mem = &v["memory_stats"];
    let cache = mem["stats"]["inactive_file"]
        .as_u64()
        .or_else(|| mem["stats"]["total_inactive_file"].as_u64())
        .unwrap_or(0);
    let read_nanos = v["read"]
        .as_str()
        .and_then(|s| nanos_of(parse_time(s)))
        .filter(|&t| t > 0)
        .unwrap_or_else(now_nanos);
    Ok(ContainerSample {
        id: id.to_owned(),
        read_nanos,
        cpu_total_nanos: n(&v["cpu_stats"]["cpu_usage"]["total_usage"]),
        memory_bytes: n(&mem["usage"]).saturating_sub(cache),
        processes: u32::try_from(n(&v["pids_stats"]["current"]))
            .unwrap_or(u32::MAX)
            .max(1),
        started_at,
    })
}

/// When a container started, from its inspect body (`State.StartedAt`), in
/// seconds since the Unix epoch; 0 when unknown.
#[must_use]
pub fn started_at(inspect: &Value) -> u64 {
    inspect["State"]["StartedAt"]
        .as_str()
        .and_then(parse_time)
        .and_then(|t| u64::try_from(t.secs).ok())
        .unwrap_or(0)
}

/// One sample of instance `instance` of `project`, when its container runs.
/// `Ok(None)` when it has no container or the container does not run (an
/// instance still being created, or one that just ended).
///
/// # Errors
/// Bad names, a container of that name that is not OdHive's (or another
/// instance's), or engine errors.
pub async fn instance_stats(
    engine: &Engine,
    project: &str,
    instance: &str,
) -> Result<Option<ContainerSample>, ContainerError> {
    let (c, v) = match inspect(engine, project, Some(instance)).await {
        Ok(found) => found,
        Err(ContainerError::OdooNotFound(_)) => return Ok(None),
        Err(e) => return Err(e),
    };
    if !c.is_running() {
        return Ok(None);
    }
    let r = match engine.call(Method::Get, &stats_path(&c.id), None).await {
        Ok(r) => r,
        // Gone between the two calls.
        Err(ContainerError::Api { status: 404, .. }) => return Ok(None),
        Err(e) => return Err(e),
    };
    parse_stats(&c.id, started_at(&v), &r.body).map(Some)
}

/// Samples every `(project, instance)` in `instances` one after the other.
/// An instance without a running container is left out; one whose sample
/// fails is left out too (logged), so one bad container does not hide the
/// others' use.
pub async fn sample_instances(
    engine: &Engine,
    instances: &[(String, String)],
) -> HashMap<(String, String), ContainerSample> {
    let mut out = HashMap::with_capacity(instances.len());
    for (project, instance) in instances {
        match instance_stats(engine, project, instance).await {
            Ok(Some(s)) => {
                out.insert((project.clone(), instance.clone()), s);
            }
            Ok(None) => {}
            Err(e) => {
                tracing::debug!(%project, %instance, "container stats: {e}");
            }
        }
    }
    out
}

#[cfg(test)]
mod tests;
