//! Integration tests against a real container engine (Docker or Podman).
//!
//! They only run when `ODHIVE_TEST_ENGINE` names the engine to use
//! (`podman` or `docker`); otherwise each test returns at once, so a plain
//! `cargo nextest run` on a machine without an engine stays green. CI's
//! `engine` job sets it (see `.github/workflows/ci.yml`). The socket is found
//! the usual way ([`odhive_core::container::socket::candidates`]) unless
//! `ODHIVE_TEST_ENGINE_SOCKET` names one.
//!
//! Every test uses its own container name and host port, so they can run in
//! parallel, and removes what it made (also what an earlier, failed run left).

use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::time::Duration;

use odhive_core::container::http::Method;
use odhive_core::container::postgres::{self, CreateSpec, PgTool};
use odhive_core::container::{
    ContainerError, ContainerSettings, Engine, EngineChoice, EngineKind, LABEL_MANAGED,
};
use odhive_core::db::{ContainerTools, ToolInput, ToolOutput, exists};
use odhive_core::pgsource;
use odhive_core::project::ProjectConfig;
use serde_json::json;

const TIMEOUT: Duration = Duration::from_secs(10);

/// The engine named by `ODHIVE_TEST_ENGINE`, or `None` (test skipped).
fn wanted() -> Option<(EngineKind, ContainerSettings)> {
    let kind = match std::env::var("ODHIVE_TEST_ENGINE").ok()?.as_str() {
        "podman" => EngineKind::Podman,
        "docker" => EngineKind::Docker,
        "" => return None,
        other => panic!("ODHIVE_TEST_ENGINE must be podman or docker, not {other:?}"),
    };
    let settings = ContainerSettings {
        enabled: true,
        engine: match kind {
            EngineKind::Podman => EngineChoice::Podman,
            EngineKind::Docker => EngineChoice::Docker,
        },
        socket: std::env::var_os("ODHIVE_TEST_ENGINE_SOCKET").map(PathBuf::from),
    };
    Some((kind, settings))
}

/// Connects to the wanted engine and checks it is that engine.
async fn engine() -> Option<(Engine, ContainerSettings)> {
    let Some((kind, settings)) = wanted() else {
        eprintln!("ODHIVE_TEST_ENGINE not set: skipped");
        return None;
    };
    let engine = Engine::connect(&settings)
        .await
        .unwrap_or_else(|e| panic!("cannot reach {kind:?}: {e}"));
    let v = engine.version().await.expect("version");
    assert_eq!(
        v.kind,
        kind,
        "socket {} serves another engine",
        engine.socket().display()
    );
    assert!(
        odhive_core::container::api_supported(&v.api_version),
        "API {} too old",
        v.api_version
    );
    Some((engine, settings))
}

/// Removes OdHive PostgreSQL `name` with its data when an earlier run left it.
async fn clean(engine: &Engine, data_dir: &Path, name: &str) {
    match postgres::remove(engine, data_dir, name, false).await {
        Ok(()) | Err(ContainerError::NotFound(_)) => {}
        Err(e) => panic!("cannot clean up {name}: {e}"),
    }
    // A kept volume without its container.
    let vname = postgres::volume_name(name);
    match engine
        .call(Method::Delete, &format!("/volumes/{vname}"), None)
        .await
    {
        Ok(_) | Err(ContainerError::Api { status: 404, .. }) => {}
        Err(e) => panic!("cannot remove volume {vname}: {e}"),
    }
}

/// Removes a container by its engine name, whoever made it (test setup only).
async fn force_remove(engine: &Engine, cname: &str) {
    match engine
        .call(
            Method::Delete,
            &format!("/containers/{cname}?force=1&v=1"),
            None,
        )
        .await
    {
        Ok(_) | Err(ContainerError::Api { status: 404, .. }) => {}
        Err(e) => panic!("cannot remove {cname}: {e}"),
    }
}

fn project(container: &str) -> ProjectConfig {
    let mut p = ProjectConfig::new("engine-test", "odoo-19");
    p.postgres.container = Some(container.to_owned());
    p
}

/// `psql -tAc sql` in the container; its trimmed output.
async fn psql(engine: &Engine, conn: &postgres::PgConnection, sql: &str) -> String {
    let mut out = Vec::new();
    let done = postgres::run_tool(
        engine,
        conn,
        PgTool::Psql,
        &[
            "--dbname=postgres".to_owned(),
            "-v".to_owned(),
            "ON_ERROR_STOP=1".to_owned(),
            "-tAc".to_owned(),
            sql.to_owned(),
        ],
        None::<&'static [u8]>,
        &mut out,
        Duration::from_secs(60),
    )
    .await
    .expect("psql exec");
    assert!(done.success(), "psql failed: {}", done.stderr);
    String::from_utf8_lossy(&out).trim().to_owned()
}

/// An address of this machine other than loopback, if it has one (the
/// route to a public address; nothing is sent).
fn outside_ip() -> Option<IpAddr> {
    let s = UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("192.0.2.1:9").ok()?;
    let ip = s.local_addr().ok()?.ip();
    (!ip.is_loopback() && !ip.is_unspecified()).then_some(ip)
}

#[tokio::test]
async fn lifecycle_create_start_use_stop_remove() {
    let Some((engine, settings)) = engine().await else {
        return;
    };
    let dir = tempfile::tempdir().expect("tempdir");
    let data = dir.path();
    let name = "ci-life";
    let port = 25_432;
    clean(&engine, data, name).await;

    let spec = CreateSpec {
        name: name.to_owned(),
        major: postgres::DEFAULT_MAJOR,
        port: Some(port),
    };
    let c = postgres::create(&engine, data, &spec)
        .await
        .expect("create");
    assert_eq!(c.name, name);
    assert_eq!(c.major, Some(postgres::DEFAULT_MAJOR));
    assert_eq!(c.port, Some(port));
    assert!(c.loopback_only, "published beyond 127.0.0.1: {c:?}");
    assert!(!c.is_running(), "create must not start it");
    assert_eq!(c.volume, postgres::volume_name(name));
    assert!(postgres::read_password(data, name).expect("pw").is_some());

    // Listed with OdHive's filter; a second create of the name is refused.
    let listed = postgres::list(&engine).await.expect("list");
    assert!(listed.iter().any(|l| l.name == name));
    assert!(matches!(
        postgres::create(&engine, data, &spec).await,
        Err(ContainerError::Invalid(_))
    ));

    // Started and waited for, as an instance start does.
    let conn = pgsource::ensure_ready(&settings, data, &project(name), pgsource::READY_TIMEOUT)
        .await
        .expect("ready")
        .expect("a container connection");
    assert_eq!(conn.port, port);
    assert!(
        postgres::get(&engine, name)
            .await
            .expect("get")
            .is_running()
    );

    // OdHive's own client logs in over 127.0.0.1 with the stored password.
    let target = pgsource::target(&settings, data, &project(name))
        .await
        .expect("target");
    assert!(exists(&target, "postgres", TIMEOUT).await.expect("exists"));
    assert!(!exists(&target, "nope", TIMEOUT).await.expect("exists"));

    // Tools run inside the container with an argument vector.
    assert_eq!(psql(&engine, &conn, "SELECT 1").await, "1");
    psql(&engine, &conn, "CREATE DATABASE kept").await;
    assert!(exists(&target, "kept", TIMEOUT).await.expect("exists"));
    let mut dump = Vec::new();
    let done = postgres::run_tool(
        &engine,
        &conn,
        PgTool::PgDump,
        &["--format=custom".to_owned(), "--dbname=kept".to_owned()],
        None::<&'static [u8]>,
        &mut dump,
        Duration::from_secs(60),
    )
    .await
    .expect("pg_dump");
    assert!(done.success(), "pg_dump: {}", done.stderr);
    assert!(dump.starts_with(b"PGDMP"), "not a custom-format dump");
    // A dump streamed back in on stdin.
    psql(&engine, &conn, "CREATE DATABASE copy").await;
    let mut out = Vec::new();
    let done = postgres::run_tool(
        &engine,
        &conn,
        PgTool::PgRestore,
        &["--no-owner".to_owned(), "--dbname=copy".to_owned()],
        Some(std::io::Cursor::new(dump)),
        &mut out,
        Duration::from_secs(60),
    )
    .await
    .expect("pg_restore");
    assert!(done.success(), "pg_restore: {}", done.stderr);

    // The server's log comes from the engine's log stream.
    let lines = odhive_core::container::logs::read(&engine, name, None, 200)
        .await
        .expect("logs");
    assert!(
        lines
            .iter()
            .any(|l| l.text.contains("ready to accept connections")),
        "no start-up line in {} log lines",
        lines.len()
    );

    // Stop, start again (already running / stopped is fine).
    let stopped = postgres::stop(&engine, name).await.expect("stop");
    assert!(!stopped.is_running());
    postgres::stop(&engine, name).await.expect("stop again");
    postgres::start(&engine, name).await.expect("start");
    postgres::start(&engine, name).await.expect("start again");

    // Removed keeping the data: a new create picks the database up.
    postgres::remove(&engine, data, name, true)
        .await
        .expect("remove, keep data");
    assert!(matches!(
        postgres::get(&engine, name).await,
        Err(ContainerError::NotFound(_))
    ));
    assert!(postgres::read_password(data, name).expect("pw").is_some());
    let other_major = postgres::IMAGES
        .iter()
        .map(|i| i.major)
        .find(|m| *m != postgres::DEFAULT_MAJOR)
        .expect("a second version");
    assert!(
        matches!(
            postgres::create(
                &engine,
                data,
                &CreateSpec {
                    major: other_major,
                    ..spec.clone()
                }
            )
            .await,
            Err(ContainerError::Invalid(_))
        ),
        "kept data of another major must not be reused"
    );
    postgres::create(&engine, data, &spec)
        .await
        .expect("re-create");
    let conn = pgsource::ensure_ready(&settings, data, &project(name), pgsource::READY_TIMEOUT)
        .await
        .expect("ready")
        .expect("conn");
    assert_eq!(
        psql(
            &engine,
            &conn,
            "SELECT datname FROM pg_database WHERE datname = 'kept'"
        )
        .await,
        "kept"
    );

    // Removed with the data: container, volume and password go.
    postgres::remove(&engine, data, name, false)
        .await
        .expect("remove with data");
    let vname = postgres::volume_name(name);
    assert!(matches!(
        engine
            .call(Method::Get, &format!("/volumes/{vname}"), None)
            .await,
        Err(ContainerError::Api { status: 404, .. })
    ));
    assert!(postgres::read_password(data, name).expect("pw").is_none());
}

#[tokio::test]
async fn port_is_published_on_loopback_only() {
    let Some((engine, settings)) = engine().await else {
        return;
    };
    let dir = tempfile::tempdir().expect("tempdir");
    let data = dir.path();
    let name = "ci-loopback";
    let port = 25_433;
    clean(&engine, data, name).await;
    postgres::create(
        &engine,
        data,
        &CreateSpec {
            name: name.to_owned(),
            major: postgres::DEFAULT_MAJOR,
            port: Some(port),
        },
    )
    .await
    .expect("create");
    pgsource::ensure_ready(&settings, data, &project(name), pgsource::READY_TIMEOUT)
        .await
        .expect("ready");

    // The engine reports a 127.0.0.1 binding only.
    let r = engine
        .call(
            Method::Get,
            &format!("/containers/{}/json", postgres::container_name(name)),
            None,
        )
        .await
        .expect("inspect");
    let v: serde_json::Value = serde_json::from_slice(&r.body).expect("json");
    let bindings = &v["HostConfig"]["PortBindings"]["5432/tcp"];
    assert_eq!(bindings.as_array().map(Vec::len), Some(1), "{bindings}");
    assert_eq!(bindings[0]["HostIp"], "127.0.0.1");

    let loopback = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
    assert!(TcpStream::connect_timeout(&loopback, TIMEOUT).is_ok());
    if let Some(ip) = outside_ip() {
        assert!(
            TcpStream::connect_timeout(&SocketAddr::new(ip, port), Duration::from_secs(3)).is_err(),
            "port {port} answers on {ip}"
        );
    }
    clean(&engine, data, name).await;
}

#[tokio::test]
async fn refuses_containers_without_odhive_labels() {
    let Some((engine, _settings)) = engine().await else {
        return;
    };
    let dir = tempfile::tempdir().expect("tempdir");
    let data = dir.path();
    let image = postgres::image(postgres::DEFAULT_MAJOR).expect("image");
    postgres::ensure_image(&engine, image).await.expect("pull");

    // A container with OdHive's name pattern but none of its labels.
    let name = "ci-foreign";
    let cname = postgres::container_name(name);
    force_remove(&engine, &cname).await;
    engine
        .call(
            Method::Post,
            &format!("/containers/create?name={cname}"),
            Some(&json!({
                "Image": image.reference(),
                "Env": ["POSTGRES_PASSWORD=x"],
                "Labels": { "io.example.owner": "someone-else" },
            })),
        )
        .await
        .expect("create foreign");
    // Only the call's name goes into the message (never the result).
    for (call, result) in [
        ("get", postgres::get(&engine, name).await.map(|_| ())),
        ("start", postgres::start(&engine, name).await.map(|_| ())),
        ("stop", postgres::stop(&engine, name).await.map(|_| ())),
        ("remove", postgres::remove(&engine, data, name, false).await),
    ] {
        assert!(
            matches!(result, Err(ContainerError::NotOurs(_))),
            "{call} did not refuse a foreign container"
        );
    }
    assert!(
        !postgres::list(&engine)
            .await
            .expect("list")
            .iter()
            .any(|c| c.name == name)
    );
    // Creating over its name is refused and leaves it alone.
    let clash = postgres::create(
        &engine,
        data,
        &CreateSpec {
            name: name.to_owned(),
            major: postgres::DEFAULT_MAJOR,
            port: Some(25_434),
        },
    )
    .await;
    assert!(
        matches!(clash, Err(ContainerError::Invalid(_))),
        "create over a foreign container was not refused"
    );
    // Nothing made for it: no volume, no password.
    assert!(matches!(
        engine
            .call(
                Method::Get,
                &format!("/volumes/{}", postgres::volume_name(name)),
                None
            )
            .await,
        Err(ContainerError::Api { status: 404, .. })
    ));
    assert!(postgres::read_password(data, name).expect("pw").is_none());
    let r = engine
        .call(Method::Get, &format!("/containers/{cname}/json"), None)
        .await
        .expect("still there");
    let v: serde_json::Value = serde_json::from_slice(&r.body).expect("json");
    assert!(v["Config"]["Labels"].get(LABEL_MANAGED).is_none());
    force_remove(&engine, &cname).await;
    clean(&engine, data, name).await;

    // A volume with OdHive's name but not its labels is never reused.
    let name = "ci-foreign-vol";
    clean(&engine, data, name).await;
    let vname = postgres::volume_name(name);
    engine
        .call(
            Method::Post,
            "/volumes/create",
            Some(&json!({ "Name": vname })),
        )
        .await
        .expect("foreign volume");
    let reused = postgres::create(
        &engine,
        data,
        &CreateSpec {
            name: name.to_owned(),
            major: postgres::DEFAULT_MAJOR,
            port: Some(25_435),
        },
    )
    .await;
    assert!(reused.is_err(), "foreign volume reused");
    force_remove(&engine, &postgres::container_name(name)).await;
    engine
        .call(Method::Delete, &format!("/volumes/{vname}"), None)
        .await
        .expect("remove foreign volume");
}

#[tokio::test]
async fn refuses_to_start_a_container_published_beyond_loopback() {
    let Some((engine, settings)) = engine().await else {
        return;
    };
    let dir = tempfile::tempdir().expect("tempdir");
    let data = dir.path();
    let image = postgres::image(postgres::DEFAULT_MAJOR).expect("image");
    postgres::ensure_image(&engine, image).await.expect("pull");

    // OdHive's labels, but its port on every address (not something OdHive
    // makes; e.g. edited by hand).
    let name = "ci-wide";
    clean(&engine, data, name).await;
    let cname = postgres::container_name(name);
    force_remove(&engine, &cname).await;
    engine
        .call(
            Method::Post,
            &format!("/containers/create?name={cname}"),
            Some(&json!({
                "Image": image.reference(),
                "Env": ["POSTGRES_PASSWORD=x"],
                "Labels": postgres::labels(name, image.major),
                "ExposedPorts": { "5432/tcp": {} },
                "HostConfig": {
                    "PortBindings": { "5432/tcp": [{ "HostIp": "0.0.0.0", "HostPort": "25436" }] },
                },
            })),
        )
        .await
        .expect("create wide");
    let c = postgres::get(&engine, name).await.expect("ours by labels");
    assert!(!c.loopback_only);
    assert!(matches!(
        postgres::start(&engine, name).await,
        Err(ContainerError::Invalid(_))
    ));
    assert!(
        !postgres::get(&engine, name)
            .await
            .expect("get")
            .is_running()
    );
    assert!(
        pgsource::ensure_ready(&settings, data, &project(name), Duration::from_secs(5))
            .await
            .is_err()
    );
    force_remove(&engine, &cname).await;
}

/// A dump of a real-sized database (tens of MB) streamed through exec into a
/// file, as a dump-format backup does, and back in on stdin as a restore does.
#[tokio::test]
async fn large_dump_streams_through_exec_into_a_file_and_back() {
    let Some((engine, settings)) = engine().await else {
        return;
    };
    let dir = tempfile::tempdir().expect("tempdir");
    let data = dir.path();
    let name = "ci-big";
    clean(&engine, data, name).await;
    let spec = CreateSpec {
        name: name.to_owned(),
        // The newest major, as the real-Odoo run on a container uses.
        major: 18,
        port: Some(25_437),
    };
    postgres::create(&engine, data, &spec)
        .await
        .expect("create");
    let conn = pgsource::ensure_ready(&settings, data, &project(name), pgsource::READY_TIMEOUT)
        .await
        .expect("ready")
        .expect("a container connection");

    psql(&engine, &conn, "CREATE DATABASE big").await;
    let mut out = Vec::new();
    let done = postgres::run_tool(
        &engine,
        &conn,
        PgTool::Psql,
        &[
            "--dbname=big".to_owned(),
            "-v".to_owned(),
            "ON_ERROR_STOP=1".to_owned(),
            "-c".to_owned(),
            "CREATE TABLE t AS SELECT g, md5(g::text) || md5((g * 7)::text) AS v \
             FROM generate_series(1, 600000) g"
                .to_owned(),
        ],
        None::<&'static [u8]>,
        &mut out,
        Duration::from_secs(120),
    )
    .await
    .expect("fill");
    assert!(done.success(), "fill: {}", done.stderr);

    let tools = ContainerTools::new(engine.clone(), conn.clone()).await;
    assert!(tools.psql_version.is_some(), "psql --version through exec");
    let file = data.join("big.dump");
    let done = tools
        .run(
            PgTool::PgDump,
            &[
                "--format=custom".to_owned(),
                "--compress=0".to_owned(),
                "--dbname=big".to_owned(),
            ],
            ToolInput::None,
            ToolOutput::File(&file),
            &mut |_| {},
        )
        .await
        .expect("pg_dump into a file");
    assert_eq!(done.code, Some(0), "pg_dump: {}", done.tail);
    let size = std::fs::metadata(&file).expect("dump").len();
    assert!(size > 30 << 20, "dump only {size} bytes");

    // The backup's check: `pg_restore --list` reads only the table of
    // contents and exits with most of its stdin unread. Its exit code is the
    // whole answer (the backup discards the listing): on rootless Podman
    // conmon then closes its attach socket with our input unread, Linux
    // reports that reset to Podman before the output still queued on the
    // socket, and Podman sends its "connection reset by peer" in place of
    // the listing. Run many times, as that only happens now and then.
    for round in 0..10 {
        let done = tools
            .run(
                PgTool::PgRestore,
                &["--list".to_owned()],
                ToolInput::File(&file),
                ToolOutput::Discard,
                &mut |_| {},
            )
            .await
            .unwrap_or_else(|e| panic!("pg_restore --list round {round}: {e}"));
        assert_eq!(
            done.code,
            Some(0),
            "pg_restore --list round {round}: {}",
            done.tail
        );
    }
    // The listing itself, from a program that reads all its stdin: the
    // table of contents of a dump without the large table's data.
    let small = data.join("toc.dump");
    let done = tools
        .run(
            PgTool::PgDump,
            &[
                "--format=custom".to_owned(),
                "--schema-only".to_owned(),
                "--dbname=big".to_owned(),
            ],
            ToolInput::None,
            ToolOutput::File(&small),
            &mut |_| {},
        )
        .await
        .expect("pg_dump --schema-only");
    assert_eq!(done.code, Some(0), "pg_dump --schema-only: {}", done.tail);
    let done = tools
        .run(
            PgTool::PgRestore,
            &["--list".to_owned()],
            ToolInput::File(&small),
            ToolOutput::Lines,
            &mut |_| {},
        )
        .await
        .expect("pg_restore --list of a small dump");
    assert_eq!(done.code, Some(0), "pg_restore --list: {}", done.tail);
    assert!(done.tail.contains("TABLE public t"), "{}", done.tail);

    psql(&engine, &conn, "CREATE DATABASE big_copy").await;
    let done = tools
        .run(
            PgTool::PgRestore,
            &["--no-owner".to_owned(), "--dbname=big_copy".to_owned()],
            ToolInput::File(&file),
            ToolOutput::Lines,
            &mut |_| {},
        )
        .await
        .expect("pg_restore from a file");
    assert_eq!(done.code, Some(0), "pg_restore: {}", done.tail);
    let mut out = Vec::new();
    let done = postgres::run_tool(
        &engine,
        &conn,
        PgTool::Psql,
        &[
            "--dbname=big_copy".to_owned(),
            "-tAc".to_owned(),
            "SELECT count(*) FROM t".to_owned(),
        ],
        None::<&'static [u8]>,
        &mut out,
        Duration::from_secs(60),
    )
    .await
    .expect("count");
    assert!(done.success(), "count: {}", done.stderr);
    assert_eq!(String::from_utf8_lossy(&out).trim(), "600000");

    // The backup's own call, again and again: exec attach must not race.
    for round in 0..30 {
        let file = data.join(format!("again-{round}.dump"));
        let done = tools
            .run(
                PgTool::PgDump,
                &[
                    "--no-owner".to_owned(),
                    "--format=custom".to_owned(),
                    "--dbname=postgres".to_owned(),
                ],
                ToolInput::None,
                ToolOutput::File(&file),
                &mut |_| {},
            )
            .await
            .unwrap_or_else(|e| panic!("pg_dump round {round}: {e}"));
        assert_eq!(done.code, Some(0), "pg_dump round {round}: {}", done.tail);
    }

    postgres::remove(&engine, data, name, false)
        .await
        .expect("remove with data");
}
