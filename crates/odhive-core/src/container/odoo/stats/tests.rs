use serde_json::{Value, json};

use super::*;
use crate::container::fake::{engine_with, step};
use crate::container::odoo::instance::tests::{INSPECT, inspected};

const STATS: &str = "GET /v1.41/containers/c0ffee/stats?stream=false&one-shot=true";

/// `inspected` with a start time.
fn running_since(at: &str) -> String {
    let mut v: Value = serde_json::from_str(&inspected("running")).unwrap();
    v["State"]["StartedAt"] = json!(at);
    v.to_string()
}

fn docker_v2() -> String {
    json!({
        "read": "2026-12-05T10:00:02.5Z",
        "preread": "0001-01-01T00:00:00Z",
        "pids_stats": { "current": 4 },
        "cpu_stats": { "cpu_usage": { "total_usage": 7_000_000_000_u64 }, "online_cpus": 8 },
        "precpu_stats": { "cpu_usage": { "total_usage": 0 } },
        "memory_stats": {
            "usage": 400_000_000_u64,
            "stats": { "inactive_file": 100_000_000_u64 },
            "limit": 16_000_000_000_u64
        }
    })
    .to_string()
}

#[test]
fn docker_cgroup_v2_stats_leave_the_file_cache_out() {
    let s = parse_stats("c0ffee", 42, docker_v2().as_bytes()).unwrap();
    assert_eq!(
        s,
        ContainerSample {
            id: "c0ffee".into(),
            read_nanos: 1_796_464_802_500_000_000,
            cpu_total_nanos: 7_000_000_000,
            memory_bytes: 300_000_000,
            processes: 4,
            started_at: 42,
        }
    );
}

#[test]
fn cgroup_v1_and_podman_forms_are_read() {
    let v1 = json!({
        "read": "2026-12-05T10:00:00+00:00",
        "cpu_stats": { "cpu_usage": { "total_usage": 5 } },
        "memory_stats": { "usage": 1000, "stats": { "total_inactive_file": 300 } },
        "pids_stats": { "current": 2 }
    });
    let s = parse_stats("a", 0, v1.to_string().as_bytes()).unwrap();
    assert_eq!(
        (s.cpu_total_nanos, s.memory_bytes, s.processes),
        (5, 700, 2)
    );
    // Podman: no cache figure, fractions trimmed; no pid count → at least 1.
    let podman = json!({
        "read": "2026-12-05T10:00:00.12345Z",
        "cpu_stats": { "cpu_usage": { "total_usage": 9 } },
        "memory_stats": { "usage": 2048 }
    });
    let s = parse_stats("b", 0, podman.to_string().as_bytes()).unwrap();
    assert_eq!((s.memory_bytes, s.processes), (2048, 1));
    assert_eq!(s.read_nanos % 1_000_000_000, 123_450_000);
    // Cache larger than usage (racing counters) is 0, not a wrap.
    let odd = json!({ "memory_stats": { "usage": 1, "stats": { "inactive_file": 5 } } });
    let s = parse_stats("c", 0, odd.to_string().as_bytes()).unwrap();
    assert_eq!(s.memory_bytes, 0);
    // No readable `read`: the local clock.
    assert!(s.read_nanos > 1_700_000_000_000_000_000);
}

#[test]
fn bad_stats_are_refused() {
    for body in [&b"not json"[..], b"[]", b"null"] {
        assert!(
            matches!(
                parse_stats("c", 0, body),
                Err(ContainerError::BadResponse(_))
            ),
            "{}",
            String::from_utf8_lossy(body)
        );
    }
}

#[test]
fn start_time_comes_from_the_inspect_body() {
    let v = json!({ "State": { "StartedAt": "2026-12-05T09:00:00.987654321Z" } });
    assert_eq!(started_at(&v), 1_796_461_200);
    assert_eq!(
        started_at(&json!({ "State": { "StartedAt": "0001-01-01T00:00:00Z" } })),
        0
    );
    assert_eq!(started_at(&json!({})), 0);
}

#[tokio::test]
async fn a_running_instance_is_sampled_after_its_labels_are_checked() {
    let (_dir, engine, server) = engine_with(vec![
        step(INSPECT, "200 OK", &running_since("2026-12-05T09:00:00Z")),
        step(STATS, "200 OK", &docker_v2()),
    ]);
    let s = instance_stats(&engine, "shop", "main")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(s.id, "c0ffee");
    assert_eq!(s.started_at, 1_796_461_200);
    assert_eq!(s.memory_bytes, 300_000_000);
    let seen = server.await.unwrap();
    assert_eq!(seen.len(), 2);
}

#[tokio::test]
async fn no_container_or_a_stopped_one_has_no_sample() {
    let (_dir, engine, server) = engine_with(vec![
        step(
            INSPECT,
            "404 Not Found",
            r#"{"message":"no such container"}"#,
        ),
        step(INSPECT, "200 OK", &inspected("exited")),
        step(INSPECT, "200 OK", &inspected("running")),
        step(STATS, "404 Not Found", r#"{"message":"no such container"}"#),
    ]);
    for _ in 0..3 {
        assert_eq!(instance_stats(&engine, "shop", "main").await.unwrap(), None);
    }
    // A stopped container is never asked for stats.
    assert_eq!(server.await.unwrap().len(), 4);
}

#[tokio::test]
async fn a_container_that_is_not_ours_is_refused_and_not_sampled() {
    let foreign = json!({
        "Id": "f0re1gn", "Name": "/odhive-odoo-shop-main",
        "State": { "Status": "running" },
        "Config": { "Labels": { "com.example": "x" } }
    })
    .to_string();
    let (_dir, engine, server) = engine_with(vec![step(INSPECT, "200 OK", &foreign)]);
    let err = instance_stats(&engine, "shop", "main").await.unwrap_err();
    assert!(matches!(err, ContainerError::NotOurs(_)), "{err:?}");
    assert_eq!(server.await.unwrap().len(), 1);
    // Bad names never reach the engine.
    let (_dir, engine, server) = engine_with(vec![]);
    assert!(instance_stats(&engine, "shop", "../x").await.is_err());
    assert!(server.await.unwrap().is_empty());
}

#[tokio::test]
async fn one_failing_instance_does_not_hide_the_others() {
    let other = INSPECT.replace("shop-main", "shop-test");
    let (_dir, engine, server) = engine_with(vec![
        step(&other, "500 Internal Server Error", r#"{"message":"boom"}"#),
        step(INSPECT, "200 OK", &running_since("2026-12-05T09:00:00Z")),
        step(STATS, "200 OK", &docker_v2()),
    ]);
    let out = sample_instances(
        &engine,
        &[
            ("shop".into(), "test".into()),
            ("shop".into(), "main".into()),
        ],
    )
    .await;
    assert_eq!(out.len(), 1);
    assert_eq!(out[&("shop".to_owned(), "main".to_owned())].processes, 4);
    server.await.unwrap();
}
