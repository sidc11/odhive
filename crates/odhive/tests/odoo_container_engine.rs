//! A project with Odoo in a container (M18) against a real engine: the real
//! `odhive` binary builds the Odoo image, makes the venv in its volume, runs
//! the `fake-odoo-bin` fixture in an instance container, Smart Reloads it,
//! stops it, and removes everything again. On the way, mail sent from
//! inside the instance container where Odoo's `odoo.conf` says
//! (`host.containers.internal` on a rootful engine, the relay on the
//! container's own `127.0.0.1` on a rootless one) lands in the project's
//! inbox (24.2).
//!
//! Runs only when `ODHIVE_TEST_ENGINE` names the engine (`podman` or
//! `docker`); otherwise it returns at once, so a plain `cargo nextest run`
//! on a machine without an engine stays green. CI's `engine` job sets it
//! (see `.github/workflows/ci.yml`); `ODHIVE_TEST_ENGINE_SOCKET` names the
//! socket when it is not in a usual place.
//!
//! Ports 18980–18982 (see `cli.rs` for the other blocks).

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use odhive_core::container::exec::{self, ExecSpec};
use odhive_core::container::http::Method;
use odhive_core::container::odoo::{self, check_safe, venv_volume_name};
use odhive_core::container::{ContainerError, ContainerSettings, Engine, EngineChoice};
use odhive_core::project::ProjectConfig;
use rustix::process::{Pid, Signal, kill_process};

const PROJECT: &str = "ctr";
const SERVICE_PORT: &str = "18980";
const HTTP_PORT: u16 = 18_981;
const GEVENT_PORT: u16 = 18_982;
/// Starting a container (and a Smart Reload's new one) takes longer than
/// a native process, mostly on rootless Podman.
const WAIT: Duration = Duration::from_secs(120);

/// The engine named by `ODHIVE_TEST_ENGINE`, as OdHive's settings.
fn wanted() -> Option<ContainerSettings> {
    let engine = match std::env::var("ODHIVE_TEST_ENGINE").ok()?.as_str() {
        "podman" => EngineChoice::Podman,
        "docker" => EngineChoice::Docker,
        "" => return None,
        other => panic!("ODHIVE_TEST_ENGINE must be podman or docker, not {other:?}"),
    };
    Some(ContainerSettings {
        enabled: true,
        engine,
        socket: std::env::var_os("ODHIVE_TEST_ENGINE_SOCKET").map(PathBuf::from),
    })
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
}

/// Runs `f` against the engine.
fn with_engine<T>(settings: &ContainerSettings, f: impl AsyncFnOnce(&Engine) -> T) -> T {
    runtime().block_on(async {
        let engine = Engine::connect(settings).await.expect("engine");
        f(&engine).await
    })
}

/// A HOME with a registered fake Odoo 19 source and containers turned on.
struct Env {
    _tmp: tempfile::TempDir,
    home: PathBuf,
    settings: ContainerSettings,
}

impl Env {
    fn new(settings: ContainerSettings) -> Self {
        let tmp = tempfile::tempdir().expect("tempdir");
        let home = fs::canonicalize(tmp.path()).expect("canonicalize");
        // The container user (the host uid, or root mapped to it) reads the
        // source through a read-only mount.
        fs::set_permissions(&home, fs::Permissions::from_mode(0o755)).expect("chmod");
        let src = home.join("odoo-src");
        fs::create_dir_all(src.join("odoo")).expect("mkdir");
        fs::create_dir_all(src.join("addons")).expect("mkdir");
        let fixture =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/fake-odoo-bin");
        fs::copy(fixture, src.join("odoo-bin")).expect("copy fixture");
        fs::set_permissions(src.join("odoo-bin"), fs::Permissions::from_mode(0o755))
            .expect("chmod");
        fs::write(
            src.join("odoo/release.py"),
            "version_info = (19, 0, 0, FINAL, 0, '')\n",
        )
        .expect("write");
        fs::write(src.join("requirements.txt"), "").expect("write");
        let env = Self {
            _tmp: tmp,
            home,
            settings,
        };
        let out = env.ok(&["source", "add", src.to_str().expect("utf8")]);
        assert!(out.contains("odoo-19.0"), "{out}");
        let config = env.home.join(".config/odhive/config.toml");
        let base = fs::read_to_string(&config).expect("config");
        let engine = match env.settings.engine {
            EngineChoice::Docker => "docker",
            _ => "podman",
        };
        let mut extra = format!("\n[containers]\nenabled = true\nengine = \"{engine}\"\n");
        if let Some(s) = &env.settings.socket {
            extra.push_str(&format!("socket = \"{}\"\n", s.display()));
        }
        fs::write(&config, format!("{base}{extra}")).expect("write config");
        env
    }

    fn cmd(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_odhive"));
        cmd.arg("--port")
            .arg(SERVICE_PORT)
            .args(args)
            .env("HOME", &self.home)
            .env("XDG_CONFIG_HOME", self.home.join(".config"))
            .env("XDG_DATA_HOME", self.home.join(".local/share"))
            .env_remove("RUST_LOG")
            .env_remove("BROWSER")
            .env_remove("DISPLAY")
            .env_remove("WAYLAND_DISPLAY")
            .stdin(Stdio::null());
        cmd
    }

    fn run(&self, args: &[&str]) -> Output {
        self.cmd(args).output().expect("run odhive")
    }

    /// Runs a command that must succeed; returns its stdout and stderr.
    fn ok(&self, args: &[&str]) -> String {
        let out = self.run(args);
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(
            out.status.success(),
            "odhive {args:?} failed: {}\nstdout: {stdout}\nstderr: {stderr}",
            out.status
        );
        format!("{stdout}{stderr}")
    }

    fn project_dir(&self) -> PathBuf {
        self.home.join("OdHive/projects").join(PROJECT)
    }

    fn start(&self, args: &[&str]) -> Running {
        let mut child = self
            .cmd(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn");
        let (tx, lines) = mpsc::channel();
        for stream in [
            Box::new(child.stdout.take().expect("stdout")) as Box<dyn Read + Send>,
            Box::new(child.stderr.take().expect("stderr")),
        ] {
            let tx = tx.clone();
            thread::spawn(move || {
                for line in BufReader::new(stream).lines() {
                    let Ok(line) = line else { break };
                    if tx.send(line).is_err() {
                        break;
                    }
                }
            });
        }
        Running {
            child: Some(child),
            lines,
            seen: Vec::new(),
            from: 0,
        }
    }
}

impl Drop for Env {
    /// Leaves nothing of the project on the engine, also after a failure
    /// (the image stays, as OdHive keeps it).
    fn drop(&mut self) {
        let _ = self.cmd(&["quit"]).output();
        let removed = with_engine(&self.settings, async |e| {
            odoo::overview::remove_project(e, PROJECT).await
        });
        if let Err(e) = removed {
            eprintln!("cleanup of {PROJECT}: {e}");
        }
    }
}

/// A foreground `odhive start`.
struct Running {
    child: Option<Child>,
    lines: mpsc::Receiver<String>,
    seen: Vec<String>,
    from: usize,
}

impl Running {
    /// Only lines from now on count for [`Running::wait_for`].
    fn mark(&mut self) {
        while let Ok(line) = self.lines.try_recv() {
            self.seen.push(line);
        }
        self.from = self.seen.len();
    }

    /// Waits for a line with `needle` since the last [`Running::mark`]
    /// (OdHive's own lines and the container's log may come in any order).
    fn wait_for(&mut self, needle: &str) -> String {
        if let Some(l) = self.seen[self.from..].iter().find(|l| l.contains(needle)) {
            return l.clone();
        }
        let deadline = Instant::now() + WAIT;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.lines.recv_timeout(left) {
                Ok(line) => {
                    self.seen.push(line.clone());
                    if line.contains(needle) {
                        return line;
                    }
                }
                Err(_) => panic!(
                    "no line with {needle:?}; output so far:\n{}",
                    self.seen.join("\n")
                ),
            }
        }
    }

    /// `GET /web/health` on the instance's port until it answers; on a
    /// timeout, panics with the output and what the engine says about the
    /// instance container's network.
    fn answer(&mut self, settings: &ContainerSettings) -> String {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if let Some(a) = http_get(HTTP_PORT, "/web/health").filter(|a| a.contains("200")) {
                return a;
            }
            if Instant::now() >= deadline {
                while let Ok(line) = self.lines.try_recv() {
                    self.seen.push(line);
                }
                let inspected = inspect_instance(settings, "main");
                panic!(
                    "no answer on 127.0.0.1:{HTTP_PORT}\nNetworkSettings: {:#}\nHostConfig.PortBindings: {:#}\noutput:\n{}",
                    inspected["NetworkSettings"],
                    inspected["HostConfig"]["PortBindings"],
                    self.seen.join("\n")
                );
            }
            thread::sleep(Duration::from_millis(200));
        }
    }

    fn interrupt(&self) {
        let id = self.child.as_ref().expect("child").id();
        let pid = Pid::from_raw(i32::try_from(id).expect("pid")).expect("pid");
        kill_process(pid, Signal::INT).expect("SIGINT");
    }

    /// Waits for the process to exit; whether it succeeded and its output.
    fn finish(&mut self) -> (bool, String) {
        let mut child = self.child.take().expect("child");
        let deadline = Instant::now() + WAIT;
        let status = loop {
            if let Some(s) = child.try_wait().expect("wait") {
                break s;
            }
            assert!(Instant::now() < deadline, "odhive start did not exit");
            thread::sleep(Duration::from_millis(100));
        };
        while let Ok(line) = self.lines.recv_timeout(Duration::from_secs(2)) {
            self.seen.push(line);
        }
        (status.success(), self.seen.join("\n"))
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let pid = Pid::from_raw(i32::try_from(child.id()).expect("pid")).expect("pid");
            let _ = kill_process(pid, Signal::INT);
            let deadline = Instant::now() + Duration::from_secs(30);
            while Instant::now() < deadline {
                if child.try_wait().ok().flatten().is_some() {
                    return;
                }
                thread::sleep(Duration::from_millis(100));
            }
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// `GET path` on `127.0.0.1:port`; the whole answer, or `None`.
fn http_get(port: u16, path: &str) -> Option<String> {
    let mut s = TcpStream::connect(("127.0.0.1", port)).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    write!(s, "GET {path} HTTP/1.0\r\nHost: localhost\r\n\r\n").ok()?;
    let mut out = String::new();
    s.read_to_string(&mut out).ok()?;
    Some(out)
}

/// The project's containers on the engine (instance id or `None` for the
/// tool container, state), and whether its venv volume is there.
fn on_engine(settings: &ContainerSettings) -> (Vec<(Option<String>, String)>, bool) {
    with_engine(settings, async |e| {
        let all = odoo::list(e).await.expect("list");
        let mine = all
            .into_iter()
            .filter(|c| c.project == PROJECT)
            .map(|c| (c.instance, c.state))
            .collect();
        let volume = match e
            .call(
                Method::Get,
                &format!("/volumes/{}", venv_volume_name(PROJECT)),
                None,
            )
            .await
        {
            Ok(_) => true,
            Err(ContainerError::Api { status: 404, .. }) => false,
            Err(err) => panic!("volume inspect: {err}"),
        };
        (mine, volume)
    })
}

/// The running instance container as the engine reports it.
fn inspect_instance(settings: &ContainerSettings, instance: &str) -> serde_json::Value {
    with_engine(settings, async |e| {
        let name = odoo::container_name(PROJECT, Some(instance)).expect("name");
        let r = e
            .call(Method::Get, &format!("/containers/{name}/json"), None)
            .await
            .expect("inspect");
        serde_json::from_slice(&r.body).expect("json")
    })
}

fn pin_ports(dir: &Path) {
    let mut p = ProjectConfig::load(dir).expect("load");
    assert!(p.odoo.container, "created to run in a container");
    let i = p.instances.first_mut().expect("an instance");
    i.http_port = Some(HTTP_PORT);
    i.gevent_port = Some(GEVENT_PORT);
    p.mail.catch = true;
    p.save(dir).expect("save");
}

/// Sends one message from inside the container to `smtp_server` /
/// `smtp_port` as Odoo would; prints what the host name resolves to.
/// Retries for a few seconds: the relay of a rootless engine starts just
/// after the container.
const SEND_MAIL: &str = r#"
import smtplib, socket, sys, time
host, port = sys.argv[1], int(sys.argv[2])
try:
    print("host", host, socket.gethostbyname(host))
except OSError as e:
    print("host", host, "unresolved", e)
for attempt in range(20):
    try:
        with smtplib.SMTP(host, port, timeout=20) as s:
            s.sendmail("odoo@ctr.test", ["someone@ctr.test"],
                       "Subject: container mail\r\n\r\nhello\r\n")
        print("sent")
        break
    except (OSError, smtplib.SMTPException) as e:
        print("send failed", type(e).__name__, e)
        time.sleep(0.5)
else:
    sys.exit(3)
"#;

/// [`SEND_MAIL`] is valid Python with no raw control characters (it is
/// only run on an engine, so a broken script would show up there first).
#[test]
fn the_send_mail_script_is_valid_python() {
    assert!(
        !SEND_MAIL.contains(['\r', '\0']),
        "control characters in the script"
    );
    let out = Command::new("python3")
        .args([
            "-c",
            "import sys; compile(sys.argv[1], 'send_mail', 'exec')",
            SEND_MAIL,
        ])
        .output();
    match out {
        Ok(o) => assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr)),
        Err(e) => eprintln!("python3 not found ({e}): skipped"),
    }
}

/// The value of `key` in an `odoo.conf`.
fn conf_value(conf: &str, key: &str) -> Option<String> {
    conf.lines().find_map(|l| {
        let (k, v) = l.split_once('=')?;
        (k.trim() == key).then(|| v.trim().to_owned())
    })
}

/// Runs [`SEND_MAIL`] in the running instance container; its exit code
/// and output.
fn send_mail_inside(settings: &ContainerSettings, host: &str, port: &str) -> (Option<i64>, String) {
    with_engine(settings, async |e| {
        let name = odoo::container_name(PROJECT, Some("main")).expect("name");
        let spec = ExecSpec {
            argv: vec![
                "python3".into(),
                "-c".into(),
                SEND_MAIL.into(),
                host.into(),
                port.into(),
            ],
            env: Vec::new(),
            user: None,
        };
        let mut out = Vec::new();
        let done = exec::run(
            e,
            &name,
            &spec,
            None::<tokio::io::Empty>,
            &mut out,
            Duration::from_secs(90),
        )
        .await
        .expect("exec");
        (
            done.exit_code,
            format!("{}{}", String::from_utf8_lossy(&out), done.stderr),
        )
    })
}

/// Caught messages in the project's store.
fn caught(dir: &Path) -> usize {
    fs::read_dir(dir.join("mail"))
        .map(|d| {
            d.filter_map(Result::ok)
                .filter(|e| e.path().extension().is_some_and(|x| x == "eml"))
                .count()
        })
        .unwrap_or(0)
}

#[test]
fn a_container_project_runs_the_fake_odoo_bin_in_its_container() {
    let Some(settings) = wanted() else {
        eprintln!("ODHIVE_TEST_ENGINE not set: skipped");
        return;
    };
    let env = Env::new(settings.clone());

    // Create: builds the image (first time) and the venv in its volume.
    let out = env.ok(&[
        "project",
        "add",
        PROJECT,
        "--source",
        "odoo-19.0",
        "--odoo-in-container",
    ]);
    assert!(
        out.contains(&format!("ready: `odhive start {PROJECT}`")),
        "{out}"
    );
    let (containers, volume) = on_engine(&settings);
    assert!(volume, "venv volume made");
    assert!(
        containers.iter().all(|(_, state)| state != "running"),
        "no tool container left running: {containers:?}"
    );
    let dir = env.project_dir();
    assert!(!dir.join(".venv").exists(), "no host venv");
    pin_ports(&dir);
    let module = dir.join("addons/m1");
    fs::create_dir_all(module.join("views")).expect("mkdir");
    fs::write(module.join("__manifest__.py"), "{}").expect("manifest");

    // Start: the instance runs in its container, reached on loopback.
    let mut run = env.start(&["start", PROJECT]);
    run.wait_for(&format!("{PROJECT}#main: smart reload watching"));
    run.wait_for("Using configuration file at /odhive/odoo.conf");
    run.wait_for("HTTP service (werkzeug) running on");
    // OdHive's own readiness: an answer from behind the publish.
    run.wait_for(&format!("{PROJECT}#main: running at"));
    let answer = run.answer(&settings);
    assert!(answer.contains("server_version"), "{answer}");

    // Mail from inside the instance container, sent where its odoo.conf
    // says, lands in the project's inbox. Rootful engine: the catcher also
    // listens on the bridge gateway. Rootless engine: a relay on the
    // container's own loopback forwards to the catcher's socket in the
    // mounted data folder.
    let conf = fs::read_to_string(dir.join("odoo.container.conf")).expect("container conf");
    let smtp_host = conf_value(&conf, "smtp_server").expect("smtp_server");
    let smtp_port = conf_value(&conf, "smtp_port").expect("smtp_port");
    let rootless = with_engine(&settings, async |e| e.info().await.expect("info").rootless);
    if rootless {
        assert_eq!(smtp_host, "127.0.0.1", "{conf}");
        assert_eq!(smtp_port, "8025", "{conf}");
        let line = run.wait_for("mail catcher also on");
        assert!(line.contains("odhive-mail.sock"), "{line}");
    } else {
        assert_eq!(smtp_host, odoo::HOST_ALIAS, "{conf}");
        run.wait_for("mail catcher also on");
    }
    let (code, said) = send_mail_inside(&settings, &smtp_host, &smtp_port);
    eprintln!("mail from the container (rootless = {rootless}): {said}");
    assert_eq!(code, Some(0), "{said}");
    assert!(said.contains("sent"), "{said}");
    let deadline = Instant::now() + Duration::from_secs(10);
    while caught(&dir) == 0 && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(caught(&dir), 1, "{said}");
    let out = env.ok(&["mail", "list", PROJECT]);
    assert!(out.contains("container mail"), "{out}");

    // What the engine reports passes the hardening rules (as at start).
    let inspected = inspect_instance(&settings, "main");
    check_safe(&inspected).unwrap_or_else(|e| panic!("{e}: {inspected:#}"));
    assert_eq!(inspected["HostConfig"]["Privileged"], false);
    assert_eq!(inspected["HostConfig"]["ReadonlyRootfs"], true);
    let mounts = inspected["Mounts"].as_array().expect("mounts");
    assert!(
        mounts
            .iter()
            .filter(|m| m["Type"] == "bind")
            .all(|m| !m["Source"].as_str().unwrap_or("").ends_with(".sock")),
        "{mounts:?}"
    );

    // Smart Reload: a view change runs a new container with `-u m1`.
    run.mark();
    fs::write(module.join("views/x.xml"), "<odoo/>").expect("write");
    let line = run.wait_for("changed; restarting");
    assert!(
        line.contains("views/x.xml changed; restarting with -u m1"),
        "{line}"
    );
    run.wait_for("HTTP service (werkzeug) running on");
    run.wait_for(&format!("{PROJECT}#main: running at"));
    run.answer(&settings);
    let restarted = inspect_instance(&settings, "main");
    let cmd: Vec<&str> = restarted["Config"]["Cmd"]
        .as_array()
        .expect("cmd")
        .iter()
        .filter_map(serde_json::Value::as_str)
        .collect();
    assert!(cmd.windows(2).any(|w| w == ["-u", "m1"]), "{cmd:?}");

    // Ctrl+C stops it; the instance container goes with it.
    run.interrupt();
    let (ok, all) = run.finish();
    assert!(ok, "{all}");
    assert!(all.contains("stopping…"), "{all}");
    let (containers, volume) = on_engine(&settings);
    assert!(
        containers.iter().all(|(i, _)| i.is_none()),
        "instance container left: {containers:?}"
    );
    assert!(volume, "venv volume kept for the next start");
    assert!(http_get(HTTP_PORT, "/").is_none(), "port still answers");

    // Listed by the service, then removed through it.
    let out = env.ok(&["odoo-container", "list"]);
    assert!(out.contains(PROJECT), "{out}");
    let out = env.ok(&["odoo-container", "remove", PROJECT, "--yes"]);
    assert!(
        out.contains(&format!("the venv volume of {PROJECT}")),
        "{out}"
    );
    let (containers, volume) = on_engine(&settings);
    assert!(containers.is_empty(), "{containers:?}");
    assert!(!volume, "venv volume removed");
}
