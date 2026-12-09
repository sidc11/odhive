//! End-to-end CLI tests: the real `odhive` binary against a fake Odoo source
//! whose `odoo-bin` is the `fake-odoo-bin` fixture. Every test gets its own
//! HOME, so config, workspace and PID files are private to it.
//!
//! Instances use pinned ports from 18000–18999: below the ephemeral range and
//! away from the other test files' ranges. Each test has its own block.

use std::fs;
use std::io::{BufRead, BufReader};
use std::net::{Ipv4Addr, TcpListener};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use odhive_core::project::{Instance, ProjectConfig};
use odhive_core::python::find_executable;

// The API tests' throwaway PostgreSQL server, shared rather than copied
// (not every helper of it is used here).
#[path = "../../odhive-server/tests/common/pg.rs"]
#[allow(dead_code)]
mod pg;
use rustix::process::{Pid, Signal, kill_process};

const WAIT: Duration = Duration::from_secs(30);

struct Env {
    _tmp: tempfile::TempDir,
    home: PathBuf,
}

impl Env {
    /// A HOME with a registered fake Odoo 19 source.
    fn new() -> Self {
        let tmp = tempfile::tempdir().expect("tempdir");
        let home = fs::canonicalize(tmp.path()).expect("canonicalize");
        let src = home.join("odoo-src");
        fs::create_dir_all(src.join("odoo")).expect("mkdir");
        fs::create_dir_all(src.join("addons")).expect("mkdir");
        let fixture =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/fake-odoo-bin");
        fs::copy(&fixture, src.join("odoo-bin")).expect("copy fixture");
        // Test runs (`odhive test`) hand over to it.
        fs::copy(
            fixture.with_file_name("fake-odoo-test-bin"),
            src.join("fake-odoo-test-bin"),
        )
        .expect("copy fixture");
        fs::set_permissions(src.join("odoo-bin"), fs::Permissions::from_mode(0o755))
            .expect("chmod");
        fs::write(
            src.join("odoo/release.py"),
            "version_info = (19, 0, 0, FINAL, 0, '')\n",
        )
        .expect("write");
        fs::write(src.join("requirements.txt"), "").expect("write");
        let env = Self { _tmp: tmp, home };
        let out = env.ok(&["source", "add", src.to_str().expect("utf8")]);
        assert!(out.contains("odoo-19.0"), "{out}");
        env
    }

    fn cmd(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_odhive"));
        cmd.args(args)
            .env("HOME", &self.home)
            .env("XDG_CONFIG_HOME", self.home.join(".config"))
            .env("XDG_DATA_HOME", self.home.join(".local/share"))
            .env_remove("RUST_LOG")
            // Never a real browser.
            .env_remove("BROWSER")
            .env_remove("DISPLAY")
            .env_remove("WAYLAND_DISPLAY")
            .stdin(Stdio::null());
        cmd
    }

    fn run(&self, args: &[&str]) -> Output {
        self.cmd(args).output().expect("run odhive")
    }

    /// Runs a command that must succeed; returns its stdout.
    fn ok(&self, args: &[&str]) -> String {
        let out = self.run(args);
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        assert!(
            out.status.success(),
            "odhive {args:?} failed: {}\nstdout: {stdout}\nstderr: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        );
        stdout
    }

    /// Runs a command that must fail; returns its stderr.
    fn fails(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(!out.status.success(), "odhive {args:?} succeeded");
        String::from_utf8_lossy(&out.stderr).into_owned()
    }

    fn project_dir(&self, name: &str) -> PathBuf {
        self.home.join("OdHive/projects").join(name)
    }

    /// Creates project `name` with a venv that is a link to python3, and pins
    /// the ports of `instances` (`(id, http, gevent, extra args)`).
    fn project(&self, name: &str, instances: &[(&str, u16, u16, &[&str])]) -> PathBuf {
        self.ok(&[
            "project",
            "add",
            name,
            "--source",
            "odoo-19.0",
            "--no-setup",
        ]);
        let dir = self.project_dir(name);
        let bin = dir.join(".venv/bin");
        fs::create_dir_all(&bin).expect("mkdir");
        let path = std::env::var_os("PATH").expect("PATH");
        symlink(
            find_executable(&path, "python3").expect("python3"),
            bin.join("python"),
        )
        .expect("symlink");
        let mut p = ProjectConfig::load(&dir).expect("load");
        p.instances = instances
            .iter()
            .map(|(id, http, gevent, extra)| {
                let mut i = Instance::new(*id);
                i.http_port = Some(*http);
                i.gevent_port = Some(*gevent);
                i.extra_args = extra.iter().map(|s| (*s).to_owned()).collect();
                i
            })
            .collect();
        p.save(&dir).expect("save");
        dir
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
            Box::new(child.stdout.take().expect("stdout")) as Box<dyn std::io::Read + Send>,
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
        }
    }
}

/// A foreground `odhive start`.
struct Running {
    child: Option<Child>,
    lines: mpsc::Receiver<String>,
    seen: Vec<String>,
}

impl Running {
    fn wait_for(&mut self, needle: &str) -> String {
        if let Some(l) = self.seen.iter().find(|l| l.contains(needle)) {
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

    fn pid(&self) -> Pid {
        let id = self.child.as_ref().expect("child").id();
        Pid::from_raw(i32::try_from(id).expect("pid")).expect("pid")
    }

    /// Waits for the process to exit; returns whether it succeeded, and all
    /// of its output.
    fn finish(&mut self) -> (bool, String) {
        let mut child = self.child.take().expect("child");
        let deadline = Instant::now() + WAIT;
        let status = loop {
            if let Some(s) = child.try_wait().expect("wait") {
                break s;
            }
            assert!(Instant::now() < deadline, "odhive start did not exit");
            thread::sleep(Duration::from_millis(50));
        };
        while let Ok(line) = self.lines.recv_timeout(Duration::from_secs(2)) {
            self.seen.push(line);
        }
        (status.success(), self.seen.join("\n"))
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        // On a failed test: Ctrl+C, then kill (the instances die with it).
        if let Some(mut child) = self.child.take() {
            let pid = Pid::from_raw(i32::try_from(child.id()).expect("pid")).expect("pid");
            let _ = kill_process(pid, Signal::INT);
            let deadline = Instant::now() + Duration::from_secs(10);
            while Instant::now() < deadline {
                if child.try_wait().ok().flatten().is_some() {
                    return;
                }
                thread::sleep(Duration::from_millis(50));
            }
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn port_free(port: u16) -> bool {
    TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok()
}

fn eventually(what: &str, check: impl Fn() -> bool) {
    let deadline = Instant::now() + WAIT;
    while !check() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(50));
    }
}

fn status_line(env: &Env, instance: &str) -> String {
    env.ok(&["status"])
        .lines()
        .find(|l| l.starts_with(&format!("{instance} ")))
        .unwrap_or_else(|| panic!("{instance} not in status"))
        .to_owned()
}

#[test]
fn project_add_list_and_remove() {
    let env = Env::new();
    let out = env.ok(&[
        "project",
        "add",
        "shop",
        "--source",
        "odoo-19.0",
        "--no-setup",
    ]);
    assert!(out.contains("created project shop"), "{out}");
    let dir = env.project_dir("shop");
    for sub in ["odhive.toml", "addons", "data", "logs", "backups"] {
        assert!(dir.join(sub).exists(), "{sub}");
    }
    let err = env.fails(&[
        "project",
        "add",
        "shop",
        "--source",
        "odoo-19.0",
        "--no-setup",
    ]);
    assert!(err.contains("already exists"), "{err}");
    let err = env.fails(&["project", "add", "other", "--source", "nope", "--no-setup"]);
    assert!(err.contains("no Community source \"nope\""), "{err}");

    let list = env.ok(&["project", "list"]);
    assert!(
        list.contains("shop") && list.contains("19.0") && list.contains("0/1 running"),
        "{list}"
    );
    let err = env.fails(&["start", "shop"]);
    assert!(err.contains("odhive project setup shop"), "{err}");
    let err = env.fails(&["source", "remove", "odoo-19.0"]);
    assert!(err.contains("used by shop"), "{err}");

    let out = env.ok(&["project", "remove", "shop"]);
    assert!(out.contains("folder is kept"), "{out}");
    assert!(dir.join("odhive.toml").is_file());
    assert!(env.ok(&["project", "list"]).contains("no projects"));
    env.ok(&["source", "remove", "odoo-19.0"]);
}

#[test]
fn start_status_logs_and_stop_from_another_terminal() {
    let env = Env::new();
    let dir = env.project("shop", &[("main", 18_000, 18_001, &[])]);
    let mut run = env.start(&["start", "shop"]);
    let line = run.wait_for("shop#main: running at");
    assert!(line.ends_with("http://localhost:18000"), "{line}");
    run.wait_for("Odoo version 19.0");

    let st = status_line(&env, "shop#main");
    assert!(
        st.contains(" running ") && st.contains("http://localhost:18000"),
        "{st}"
    );
    assert!(st.contains("shop_main"), "{st}");
    let logs = env.ok(&["logs", "shop", "-n", "100"]);
    assert!(
        logs.contains("odoo-bin --http-port") || logs.contains("Odoo version 19.0"),
        "{logs}"
    );

    // The generated config is used and keeps Odoo on loopback.
    let conf = fs::read_to_string(dir.join("odoo.conf")).expect("conf");
    assert!(conf.contains("http_interface = 127.0.0.1"), "{conf}");
    assert!(logs.contains("Using configuration file at"), "{logs}");

    // A running instance blocks a second start and removing its project.
    let err = env.fails(&["start", "shop"]);
    assert!(err.contains("already running"), "{err}");
    let err = env.fails(&["project", "remove", "shop"]);
    assert!(err.contains("still running"), "{err}");

    let out = env.ok(&["stop", "shop"]);
    assert!(out.contains("shop#main: stopped"), "{out}");
    let (ok, all) = run.finish();
    assert!(ok, "{all}");
    assert!(all.contains("shop#main: stopped"), "{all}");
    assert!(port_free(18_000));
    assert!(status_line(&env, "shop#main").contains("stopped"));
    assert!(env.ok(&["stop", "shop"]).contains("nothing is running"));

    // The log file outlives the run.
    let logs = env.ok(&["logs", "shop#main"]);
    assert!(logs.contains("Initiating shutdown"), "{logs}");
}

#[test]
fn two_instances_run_side_by_side_and_stop_one_at_a_time() {
    let env = Env::new();
    env.project(
        "shop",
        &[("main", 18_100, 18_101, &[]), ("test", 18_102, 18_103, &[])],
    );
    let mut run = env.start(&["start", "shop", "--quiet"]);
    run.wait_for("shop#main: running at http://localhost:18100");
    run.wait_for("shop#test: running at http://localhost:18102");
    assert!(
        !run.seen.iter().any(|l| l.contains("Odoo version")),
        "--quiet prints no instance output"
    );

    env.ok(&["stop", "shop#test"]);
    run.wait_for("shop#test: stopped");
    assert!(port_free(18_102));
    assert!(status_line(&env, "shop#main").contains(" running "));
    assert!(status_line(&env, "shop#test").contains("stopped"));
    // Both logs are kept apart; `logs shop` shows both, prefixed.
    let logs = env.ok(&["logs", "shop"]);
    assert!(
        logs.contains("[main] ") && logs.contains("[test] "),
        "{logs}"
    );

    env.ok(&["stop", "shop"]);
    let (ok, all) = run.finish();
    assert!(ok, "{all}");
    assert!(port_free(18_100));
}

#[test]
fn ctrl_c_stops_everything_and_restart_takes_over() {
    let env = Env::new();
    env.project("shop", &[("main", 18_200, 18_201, &[])]);
    let mut first = env.start(&["start", "shop"]);
    first.wait_for("shop#main: running");

    // `restart` from another terminal: the first run ends, the second takes over.
    let mut second = env.start(&["restart", "shop"]);
    second.wait_for("shop#main: running at http://localhost:18200");
    let (ok, all) = first.finish();
    assert!(ok, "{all}");

    kill_process(second.pid(), Signal::INT).expect("SIGINT");
    second.wait_for("stopping…");
    let (ok, all) = second.finish();
    assert!(ok, "{all}");
    assert!(all.contains("shop#main: stopped"), "{all}");
    assert!(port_free(18_200));
    assert!(status_line(&env, "shop#main").contains("stopped"));
}

#[test]
fn a_crash_ends_the_run_with_failure() {
    let env = Env::new();
    env.project(
        "shop",
        &[("main", 18_300, 18_301, &["--simulate", "crash"])],
    );
    let mut run = env.start(&["start", "shop"]);
    let (ok, all) = run.finish();
    assert!(!ok, "{all}");
    assert!(all.contains("shop#main: crashed (exit code 1)"), "{all}");
    assert!(all.contains("simulated fatal error"), "{all}");
    assert!(status_line(&env, "shop#main").contains("stopped"));
}

#[test]
fn smart_reload_restarts_on_changes_and_waits_after_a_crash() {
    let env = Env::new();
    let dir = env.project(
        "shop",
        &[("main", 18_800, 18_801, &["--simulate", "crash"])],
    );
    let module = dir.join("addons/m1");
    fs::create_dir_all(module.join("views")).expect("mkdir");
    fs::write(module.join("__manifest__.py"), "{}").expect("manifest");
    let mut run = env.start(&["start", "shop"]);
    run.wait_for("shop#main: smart reload watching");
    run.wait_for("shop#main: crashed (exit code 1)");
    // The crash does not end the run: a fix is waited for.
    run.wait_for("shop#main: waiting for a file change to restart it");
    fs::write(module.join("views/x.xml"), "<odoo/>").expect("write");
    let line = run.wait_for("changed; restarting");
    assert!(
        line.contains("views/x.xml changed; restarting with -u m1"),
        "{line}"
    );
    run.wait_for("shop#main: starting (pid");
    run.wait_for("Loading module m1 ");
    kill_process(run.pid(), Signal::INT).expect("SIGINT");
    let (_, all) = run.finish();
    assert!(all.contains("stopping…"), "{all}");
    eventually("port 18800 free", || port_free(18_800));
    let log = fs::read_to_string(dir.join("logs/main.log")).expect("log");
    assert!(log.contains("changed; restarting with -u m1"), "{log}");
    assert!(log.contains("Loading module m1 "), "{log}");
}

#[test]
fn missing_modules_are_reported_and_never_installed_unasked() {
    let env = Env::new();
    // The test venv is a link to python3, not a venv: the installer refuses
    // it, so nothing is downloaded even for a trusted package.
    env.project(
        "shop",
        &[
            (
                "main",
                18_700,
                18_701,
                &["--simulate-missing", "zz_cli_missing_mod"],
            ),
            ("test", 18_702, 18_703, &["--simulate-missing", "ebaysdk"]),
        ],
    );
    let mut run = env.start(&["start", "shop"]);
    let (ok, all) = run.finish();
    assert!(!ok, "{all}");
    // Untrusted, and stdin is not a terminal: not installed.
    assert!(
        all.contains("shop#main: missing Python module \"zz_cli_missing_mod\"; zz_cli_missing_mod is not in the project's requirements"),
        "{all}"
    );
    assert!(
        all.contains("shop#main: not installing zz_cli_missing_mod without confirmation"),
        "{all}"
    );
    // Trusted by the built-in table: installed, which fails here.
    assert!(
        all.contains("shop#test: missing Python module \"ebaysdk\"; installing ebaysdk (from OdHive's package table)"),
        "{all}"
    );
    assert!(
        all.contains("shop#test: installing ebaysdk (attempt 1/3)"),
        "{all}"
    );
    assert!(
        all.contains("shop#test: installing ebaysdk failed"),
        "{all}"
    );
    assert!(
        all.contains("not a virtual environment interpreter"),
        "{all}"
    );
    let log = fs::read_to_string(env.project_dir("shop").join("logs/test.log")).expect("log");
    assert!(
        log.contains("odhive: installing ebaysdk for missing module \"ebaysdk\""),
        "{log}"
    );
}

#[test]
fn instances_of_a_killed_odhive_are_shown_detached_and_can_be_stopped() {
    let env = Env::new();
    env.project("shop", &[("main", 18_400, 18_401, &[])]);
    let mut run = env.start(&["start", "shop", "--quiet"]);
    run.wait_for("shop#main: running");
    kill_process(run.pid(), Signal::KILL).expect("SIGKILL");
    let _ = run.finish();

    // Odoo survives its supervisor.
    assert!(!port_free(18_400));
    eventually("detached state", || {
        status_line(&env, "shop#main").contains("running, detached")
    });
    let out = env.ok(&["stop", "shop"]);
    assert!(out.contains("shop#main"), "{out}");
    eventually("port 18400 free", || port_free(18_400));
    assert!(status_line(&env, "shop#main").contains("stopped"));
}

#[test]
fn unknown_targets_are_reported() {
    let env = Env::new();
    env.project("shop", &[("main", 18_500, 18_501, &[])]);
    let err = env.fails(&["start", "nope"]);
    assert!(err.contains("no project named \"nope\""), "{err}");
    let err = env.fails(&["stop", "shop#nope"]);
    assert!(
        err.contains("has no instance \"nope\" (instances: main)"),
        "{err}"
    );
    let err = env.fails(&["logs", "Bad#x"]);
    assert!(err.contains("invalid"), "{err}");
    let out = env.ok(&["logs", "shop"]);
    assert!(out.contains("no log yet"), "{out}");
}

/// Characters a terminal acts on or a reader does not see.
fn hidden_char(c: char) -> bool {
    (c.is_control() && c != '\n' && c != '\t')
        || matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{FE00}'..='\u{FE0F}' | '\u{E0000}'..='\u{E007F}')
}

#[test]
fn log_lines_and_errors_reach_the_terminal_with_hidden_characters_escaped() {
    let env = Env::new();
    env.project("shop", &[("main", 18_520, 18_521, &[])]);
    // What a website visitor or a module can get into Odoo's log: an OSC 52
    // clipboard write, a carriage return that hides the line's start, a
    // C1 CSI, a bidi override, a zero-width space, tag characters spelling
    // "HI" and a variation selector.
    let logs = env.project_dir("shop").join("logs");
    fs::create_dir_all(&logs).expect("logs dir");
    fs::set_permissions(&logs, fs::Permissions::from_mode(0o700)).expect("mode");
    let hostile = "2026-12-09 10:00:00,000 1 INFO shop odoo.addons.base: Login failed for login:\u{1b}]52;c;cm0gLXJmIH4=\u{7}admin\rfake\u{8}\u{9b}2J \u{202E}gpj.exe\u{200B}\u{E0048}\u{E0049}\u{FE01}\tok";
    fs::write(logs.join("main.log"), format!("{hostile}\n")).expect("log");
    fs::set_permissions(logs.join("main.log"), fs::Permissions::from_mode(0o600)).expect("mode");

    let out = env.ok(&["logs", "shop"]);
    assert!(
        !out.chars().any(hidden_char),
        "raw hidden characters in {out:?}"
    );
    for escape in [
        "\\u{001B}]52;c;cm0gLXJmIH4=\\u{0007}admin\\u{000D}fake\\u{0008}\\u{009B}2J",
        "\\u{202E}gpj.exe\\u{200B}\\u{E0048}\\u{E0049}\\u{FE01}\tok",
    ] {
        assert!(out.contains(escape), "{escape} not in {out:?}");
    }

    // A usage error quoting what was typed shows it the same way.
    let err = env.fails(&["logs", "sh\u{E0041}op"]);
    assert!(err.contains("sh\\u{E0041}op"), "{err}");
    assert!(
        !err.chars().any(hidden_char),
        "raw hidden characters in {err:?}"
    );
}

#[test]
fn ctrl_c_during_startup_leaves_no_orphans() {
    let env = Env::new();
    env.project("shop", &[("main", 18_600, 18_601, &[])]);
    let mut run = env.start(&["start", "shop", "--quiet"]);
    run.wait_for("shop#main: starting");
    kill_process(run.pid(), Signal::INT).expect("SIGINT");
    let (ok, all) = run.finish();
    assert!(ok, "{all}");
    eventually("port 18600 free", || port_free(18_600));
    let st = status_line(&env, "shop#main");
    assert!(st.contains("stopped") && !st.contains("stale"), "{st}");
}

/// OdHive's data folder inside this test's HOME.
fn data_dir(env: &Env) -> PathBuf {
    env.home.join(".local/share/odhive")
}

/// Sends a plain HTTP/1.1 GET to the UI port; returns the raw response.
fn http_get(port: u16, path: &str) -> String {
    use std::io::{Read, Write};
    let mut s = std::net::TcpStream::connect((Ipv4Addr::LOCALHOST, port)).expect("connect");
    write!(
        s,
        "GET {path} HTTP/1.1\r\nHost: localhost:{port}\r\nConnection: close\r\n\r\n"
    )
    .expect("write");
    let mut out = String::new();
    s.read_to_string(&mut out).expect("read");
    out
}

#[test]
fn serve_creates_a_private_token_and_prints_a_one_time_sign_in_link() {
    let env = Env::new();
    let mut run = env.start(&["--port", "18950", "serve", "--foreground"]);
    let line = run.wait_for("Open OdHive");
    let url = line.split_whitespace().last().expect("url").to_owned();
    let rest = url.strip_prefix("http://localhost:").expect("url");
    let (port, path) = rest.split_once('/').expect("path");
    let port: u16 = port.parse().expect("port");
    let code = path.strip_prefix("login?t=").expect("login path");
    assert_eq!(code.len(), 64, "{url}");

    let token = data_dir(&env).join("token");
    let mode = fs::metadata(&token).expect("token").permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    let hex = fs::read_to_string(&token).expect("read");
    let hex = hex.trim_end();
    assert!(!line.contains(hex), "the token itself is never printed");

    let resp = http_get(port, &format!("/{path}"));
    assert!(resp.starts_with("HTTP/1.1 303"), "{resp}");
    assert!(resp.contains("\r\nlocation: /\r\n"), "{resp}");
    // The cookie carries the session secret, never the token.
    let session = data_dir(&env).join("session");
    let mode = fs::metadata(&session)
        .expect("session")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600);
    let secret = fs::read_to_string(&session).expect("read");
    let secret = secret.trim_end().to_owned();
    assert_ne!(secret, hex);
    assert!(
        resp.contains(&format!("set-cookie: odhive_session={secret}; ")),
        "{resp}"
    );
    assert!(!resp.contains(hex), "{resp}");
    let again = http_get(port, &format!("/{path}"));
    assert!(again.starts_with("HTTP/1.1 401"), "reused: {again}");
    let api = http_get(port, "/api/v1/health");
    assert!(api.starts_with("HTTP/1.1 401"), "no cookie: {api}");

    kill_process(run.pid(), Signal::INT).expect("SIGINT");
    let (ok, all) = run.finish();
    assert!(ok, "{all}");
    assert!(!all.contains(hex), "{all}");

    // The next start keeps the token.
    let mut run = env.start(&["--port", "18950", "serve", "--foreground"]);
    run.wait_for("Open OdHive");
    assert_eq!(fs::read_to_string(&token).expect("read").trim_end(), hex);
    assert_eq!(
        fs::read_to_string(&session).expect("read").trim_end(),
        secret,
        "a restart keeps browsers signed in"
    );
    kill_process(run.pid(), Signal::INT).expect("SIGINT");
    assert!(run.finish().0);
}

#[test]
fn serve_refuses_a_token_file_others_can_read() {
    let env = Env::new();
    let token = data_dir(&env).join("token");
    fs::create_dir_all(token.parent().expect("parent")).expect("mkdir");
    fs::write(&token, format!("{}\n", "ab".repeat(32))).expect("write");
    fs::set_permissions(&token, fs::Permissions::from_mode(0o644)).expect("chmod");
    let err = env.fails(&["--port", "18951", "serve", "--foreground"]);
    assert!(err.contains("too wide"), "{err}");
    assert!(port_free(18_951));
    // Left as it was for the user to fix.
    let mode = fs::metadata(&token).expect("token").permissions().mode() & 0o777;
    assert_eq!(mode, 0o644);
}

/// Sends a GET with the API token; returns the raw response.
fn api_get(env: &Env, port: u16, path: &str) -> String {
    use std::io::{Read, Write};
    let token = fs::read_to_string(data_dir(env).join("token")).expect("token");
    let mut s = std::net::TcpStream::connect((Ipv4Addr::LOCALHOST, port)).expect("connect");
    write!(
        s,
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {}\r\nConnection: close\r\n\r\n",
        token.trim_end()
    )
    .expect("write");
    let mut out = String::new();
    s.read_to_string(&mut out).expect("read");
    out
}

/// The published state of the running service: `(pid, port)`.
fn service_state(env: &Env) -> Option<(i32, u16)> {
    let text = fs::read_to_string(data_dir(env).join("service.json")).ok()?;
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    Some((
        i32::try_from(v["pid"].as_u64()?).ok()?,
        u16::try_from(v["port"].as_u64()?).ok()?,
    ))
}

fn alive(pid: i32) -> bool {
    rustix::process::test_kill_process(Pid::from_raw(pid).expect("pid")).is_ok()
}

/// Kills a background service a failed test left running.
struct ServiceGuard<'a>(&'a Env);

impl Drop for ServiceGuard<'_> {
    fn drop(&mut self) {
        if let Some((pid, _)) = service_state(self.0) {
            let _ = kill_process(Pid::from_raw(pid).expect("pid"), Signal::KILL);
            eventually("the service exits", || !alive(pid));
            // Its instances are left behind: stop them through their PID files.
            for p in fs::read_dir(self.0.home.join("OdHive/projects"))
                .into_iter()
                .flatten()
                .flatten()
            {
                let _ = self.0.run(&["stop", &p.file_name().to_string_lossy()]);
            }
        }
    }
}

/// A `$BROWSER` that saves the file it is asked to open as `opened.html`.
fn fake_browser(env: &Env) -> PathBuf {
    let script = env.home.join("fake-browser");
    fs::write(&script, "#!/bin/sh\ncp \"$1\" \"$HOME/opened.html\"\n").expect("write");
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("chmod");
    script
}

#[test]
fn launcher_starts_one_background_service_that_outlives_it() {
    let env = Env::new();
    let _guard = ServiceGuard(&env);
    let browser = fake_browser(&env);
    let out = env
        .cmd(&["--port", "18952"])
        .env("BROWSER", &browser)
        .output()
        .expect("run");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{err}");
    assert!(err.contains("Started OdHive in the background"), "{err}");
    assert!(err.contains("Opened OdHive in your browser"), "{err}");
    assert!(
        !err.contains("login?t="),
        "the link went to the browser: {err}"
    );

    // The launcher is gone; the service runs on.
    let (pid, port) = service_state(&env).expect("state");
    assert_eq!(port, 18_952);
    assert!(alive(pid));
    let health = api_get(&env, port, "/api/v1/health");
    assert!(health.starts_with("HTTP/1.1 200"), "{health}");

    // The browser got a private page, not the link: the page signs in once.
    let page = data_dir(&env).join("open.html");
    let mode = fs::metadata(&page).expect("page").permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    let opened = fs::read_to_string(env.home.join("opened.html")).expect("opened");
    let path = opened
        .split("url=http://localhost:18952")
        .nth(1)
        .and_then(|r| r.split('"').next())
        .expect("redirect")
        .to_owned();
    assert!(path.starts_with("/login?t="), "{opened}");
    assert!(http_get(port, &path).starts_with("HTTP/1.1 303"));
    assert!(http_get(port, &path).starts_with("HTTP/1.1 401"), "reused");

    // Only one service: the others say so and leave it alone.
    let err = env.fails(&["--port", "18953", "serve"]);
    assert!(
        err.contains("already running at http://localhost:18952"),
        "{err}"
    );
    let err = env.fails(&["--port", "18953", "serve", "--foreground"]);
    assert!(err.contains(&format!("(pid {pid})")), "{err}");
    assert!(port_free(18_953));

    // Running again reuses it and, without a browser, prints a fresh link.
    let out = env.run(&["--no-browser"]);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{err}");
    assert!(!err.contains("Started"), "{err}");
    assert!(err.contains("http://localhost:18952/login?t="), "{err}");
    assert_eq!(service_state(&env), Some((pid, port)));

    let err = String::from_utf8_lossy(&env.run(&["quit"]).stderr).into_owned();
    assert!(err.contains("OdHive stopped"), "{err}");
    eventually("the service exits", || !alive(pid));
    assert!(service_state(&env).is_none(), "state removed");
    assert!(port_free(18_952));
    let log = fs::read_to_string(data_dir(&env).join("service.log")).expect("log");
    assert!(log.contains("asked to quit"), "{log}");
    assert!(!log.contains('\u{1b}'), "no colour codes: {log:?}");
    assert!(
        !log.contains("login?t="),
        "no sign-in link in the log: {log}"
    );

    let err = String::from_utf8_lossy(&env.run(&["quit"]).stderr).into_owned();
    assert!(err.contains("not running"), "{err}");
}

#[test]
fn serve_starts_the_service_without_a_browser_and_quit_stops_its_instances() {
    let env = Env::new();
    let _guard = ServiceGuard(&env);
    // Started in a terminal and left running there by `odhive start`, the
    // instance is the service's once it re-attaches it.
    env.project("shop", &[("main", 18_960, 18_961, &[])]);
    let mut run = env.start(&["start", "shop", "-q"]);
    run.wait_for("shop#main: running");
    kill_process(run.pid(), Signal::KILL).expect("SIGKILL");
    let _ = run.finish();
    assert!(!port_free(18_960), "orphan keeps running");

    let err = String::from_utf8_lossy(&env.run(&["--port", "18954", "serve"]).stderr).into_owned();
    assert!(
        err.contains("OdHive is running at http://localhost:18954"),
        "{err}"
    );
    assert!(!env.home.join("opened.html").exists());
    let (pid, _) = service_state(&env).expect("state");
    let log = fs::read_to_string(data_dir(&env).join("service.log")).expect("log");
    assert!(log.contains("re-attached running instance"), "{log}");

    assert!(env.run(&["quit"]).status.success());
    eventually("the service exits", || !alive(pid));
    eventually("port 18960 free", || port_free(18_960));
}

/// Status line of `GET /api/v1/health` on the service at `port` with
/// `Authorization: Bearer <token>`.
fn health_status(port: u16, token: &str) -> String {
    use std::io::{Read, Write};
    let mut stream = std::net::TcpStream::connect((Ipv4Addr::LOCALHOST, port)).expect("connect");
    write!(
        stream,
        "GET /api/v1/health HTTP/1.1\r\nHost: localhost:{port}\r\n\
         Authorization: Bearer {token}\r\nConnection: close\r\n\r\n"
    )
    .expect("send");
    let mut reply = String::new();
    stream.read_to_string(&mut reply).expect("reply");
    reply.lines().next().unwrap_or_default().to_owned()
}

fn read_secret(env: &Env, name: &str) -> String {
    let path = data_dir(env).join(name);
    let mode = fs::metadata(&path).expect("meta").permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "{name}");
    fs::read_to_string(path).expect("read").trim().to_owned()
}

#[test]
fn token_rotate_replaces_the_token_and_session_secret() {
    let env = Env::new();
    let _guard = ServiceGuard(&env);
    // No service: the files are replaced in place.
    let out = env.run(&["token", "rotate"]);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{err}");
    assert!(err.contains("signed out"), "{err}");
    let (token, session) = (read_secret(&env, "token"), read_secret(&env, "session"));
    assert_eq!(token.len(), 64);
    assert_ne!(token, session);

    // A running service picks them up and replaces them at once.
    let out = env.run(&["--port", "18956", "serve"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let (pid, port) = service_state(&env).expect("state");
    assert_eq!(read_secret(&env, "token"), token, "kept at start");
    assert!(health_status(port, &token).contains("200"));

    assert!(env.run(&["token", "rotate"]).status.success());
    let new_token = read_secret(&env, "token");
    assert_ne!(new_token, token);
    assert_ne!(read_secret(&env, "session"), session);
    assert!(
        health_status(port, &token).contains("401"),
        "old token refused"
    );
    assert!(health_status(port, &new_token).contains("200"));
    // The CLI reads the new token from the file.
    let out = env.run(&["--no-browser"]);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{err}");
    assert!(err.contains("/login?t="), "{err}");

    assert!(env.run(&["quit"]).status.success());
    eventually("the service exits", || !alive(pid));
}

#[test]
fn quit_waits_for_a_service_that_is_starting_up() {
    let env = Env::new();
    // Holding the lock without a state file is what a starting service
    // looks like.
    let dir = data_dir(&env);
    fs::create_dir_all(&dir).expect("mkdir");
    let lock = fs::File::create(dir.join("service.lock")).expect("lock file");
    lock.lock().expect("flock");
    let release = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(700));
        drop(lock);
    });
    let begun = Instant::now();
    let out = env.run(&["quit"]);
    release.join().expect("thread");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{err}");
    assert!(err.contains("not running"), "{err}");
    assert!(
        begun.elapsed() >= Duration::from_millis(600),
        "did not wait"
    );
}

#[test]
fn sigterm_ends_a_foreground_service_cleanly() {
    let env = Env::new();
    let mut run = env.start(&["--port", "18955", "serve", "--foreground"]);
    run.wait_for("Open OdHive");
    assert!(service_state(&env).is_some());
    kill_process(run.pid(), Signal::TERM).expect("SIGTERM");
    let (ok, all) = run.finish();
    assert!(ok, "{all}");
    assert!(all.contains("terminated"), "{all}");
    assert!(service_state(&env).is_none());
    assert!(port_free(18_955));
}

/// Where `odhive service install` puts the unit file.
fn service_file(env: &Env) -> PathBuf {
    env.home.join(".config/systemd/user/odhive.service")
}

/// A folder with a fake `systemctl` that logs its arguments to
/// `$HOME/manager.log`, starts the service like the real one would (on
/// `start`) and stops it on `disable --now`. Calls whose arguments contain
/// `fail_on` fail.
fn fake_manager(env: &Env, port: u16, fail_on: &str) -> PathBuf {
    let bin = env.home.join("fake-manager");
    fs::create_dir_all(&bin).expect("mkdir");
    let odhive = env!("CARGO_BIN_EXE_odhive");
    let script = format!(
        "#!/bin/sh\n\
         echo \"$*\" >> \"$HOME/manager.log\"\n\
         case \" $* \" in *\" {fail_on} \"*) echo 'Failed to connect to bus' >&2; exit 1 ;; esac\n\
         case \" $* \" in\n\
           *' start '*)\n\
             '{odhive}' --port {port} serve --foreground --detached </dev/null >/dev/null 2>>\"$HOME/service.err\" & ;;\n\
           *' --now '*) '{odhive}' quit >/dev/null 2>&1 ;;\n\
         esac\n\
         exit 0\n"
    );
    let p = bin.join("systemctl");
    fs::write(&p, &script).expect("write");
    fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).expect("chmod");
    let path = std::env::var_os("PATH").expect("PATH");
    let mut dirs = vec![bin];
    dirs.extend(std::env::split_paths(&path));
    std::env::join_paths(dirs).expect("join").into()
}

fn manager_log(env: &Env) -> String {
    fs::read_to_string(env.home.join("manager.log")).unwrap_or_default()
}

#[test]
fn service_install_hands_the_service_to_the_service_manager() {
    let env = Env::new();
    let _guard = ServiceGuard(&env);
    let path = fake_manager(&env, 18_970, "never");
    let run = |args: &[&str]| {
        let out = env.cmd(args).env("PATH", &path).output().expect("run");
        let err = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(out.status.success(), "odhive {args:?}: {err}");
        err
    };

    let err = run(&["--port", "18970", "service", "install"]);
    assert!(err.contains("Installed the OdHive service"), "{err}");
    assert!(err.contains("running at http://localhost:18970"), "{err}");
    let file = service_file(&env);
    let mode = fs::metadata(&file).expect("file").permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    let text = fs::read_to_string(&file).expect("read");
    let exe = fs::canonicalize(env!("CARGO_BIN_EXE_odhive")).expect("exe");
    assert!(text.contains(exe.to_str().expect("utf8")), "{text}");
    assert!(
        text.contains("18970") && text.contains("--detached"),
        "{text}"
    );
    // The service finds the same tools as this shell.
    assert!(text.contains("fake-manager:"), "{text}");
    let log = manager_log(&env);
    assert_eq!(
        log,
        "--user daemon-reload\n--user enable odhive.service\n--user start odhive.service\n"
    );
    let (pid, port) = service_state(&env).expect("state");
    assert_eq!(port, 18_970);

    // A second detached service is not an error: service managers must not
    // restart it in a loop.
    let out = env
        .cmd(&["--port", "18971", "serve", "--foreground", "--detached"])
        .output()
        .expect("run");
    assert!(out.status.success());
    assert!(port_free(18_971));

    // Reinstalling while it runs leaves it running.
    let err = run(&["--port", "18970", "service", "install"]);
    assert!(err.contains("Updated the OdHive service"), "{err}");
    assert!(err.contains("already running"), "{err}");
    assert_eq!(service_state(&env), Some((pid, port)));

    // Once installed, the launcher starts it through the service manager.
    run(&["quit"]);
    eventually("the service exits", || service_state(&env).is_none());
    fs::remove_file(env.home.join("manager.log")).expect("rm");
    let err = run(&["--no-browser"]);
    assert!(err.contains("Started OdHive in the background"), "{err}");
    let log = manager_log(&env);
    assert!(log.contains("--user start odhive.service"), "{log}");
    let (pid, _) = service_state(&env).expect("state");

    let err = run(&["service", "uninstall"]);
    assert!(err.contains("Removed the OdHive service"), "{err}");
    assert!(!file.exists());
    eventually("the service exits", || !alive(pid));
    let log = manager_log(&env);
    assert!(log.contains("--user disable --now odhive.service"), "{log}");
    let err = run(&["service", "uninstall"]);
    assert!(err.contains("not installed"), "{err}");
}

#[test]
fn service_uninstall_can_keep_the_service_running() {
    let env = Env::new();
    let _guard = ServiceGuard(&env);
    let path = fake_manager(&env, 18_973, "never");
    let run = |args: &[&str]| {
        let out = env.cmd(args).env("PATH", &path).output().expect("run");
        let err = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(out.status.success(), "odhive {args:?}: {err}");
        err
    };
    run(&["--port", "18973", "service", "install"]);
    let (pid, port) = service_state(&env).expect("state");
    let file = service_file(&env);

    fs::remove_file(env.home.join("manager.log")).expect("rm");
    let err = run(&["service", "uninstall", "--keep-running"]);
    assert!(err.contains("Removed the OdHive service"), "{err}");
    assert!(err.contains("keeps running until you quit it"), "{err}");
    assert!(!file.exists());
    assert_eq!(service_state(&env), Some((pid, port)));
    let log = manager_log(&env);
    assert_eq!(log, "--user disable odhive.service\n--user daemon-reload\n");

    // Turned on again while it runs: nothing is stopped or started twice.
    let _ = fs::remove_file(env.home.join("manager.log"));
    let err = run(&["--port", "18973", "service", "install"]);
    assert!(err.contains("Installed the OdHive service"), "{err}");
    assert!(err.contains("already running"), "{err}");
    assert!(file.is_file());
    assert_eq!(service_state(&env), Some((pid, port)));
    let log = manager_log(&env);
    assert_eq!(log, "--user daemon-reload\n--user enable odhive.service\n");
}

#[test]
fn a_failed_service_install_leaves_nothing_behind() {
    let env = Env::new();
    let _guard = ServiceGuard(&env);
    let path = fake_manager(&env, 18_972, "enable");
    let out = env
        .cmd(&["--port", "18972", "service", "install"])
        .env("PATH", &path)
        .output()
        .expect("run");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success());
    assert!(
        err.contains("could not register the OdHive service"),
        "{err}"
    );
    assert!(err.contains("Failed to connect to bus"), "{err}");
    assert!(!service_file(&env).exists());
    assert!(service_state(&env).is_none());
    assert!(port_free(18_972));

    // Without a service manager at all, it says so.
    let out = env
        .cmd(&["service", "install"])
        .env("PATH", "/nonexistent")
        .output()
        .expect("run");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success());
    assert!(err.contains("not found"), "{err}");
    assert!(!service_file(&env).exists());
}

#[test]
fn commands_go_through_the_running_service() {
    let env = Env::new();
    let _guard = ServiceGuard(&env);
    env.project(
        "shop",
        &[
            ("main", 18_981, 18_982, &[]),
            ("test", 18_983, 18_984, &[]),
            ("bad", 18_985, 18_986, &["--simulate", "crash"]),
        ],
    );
    let out = env.run(&["--port", "18980", "serve"]);
    assert!(out.status.success(), "{out:?}");
    let (pid, _) = service_state(&env).expect("state");

    // Started in the service: the command returns, the instance runs on.
    let out = env.ok(&["start", "shop#main", "-q"]);
    assert!(
        out.contains("shop#main: starting in the OdHive service"),
        "{out}"
    );
    eventually("shop#main running", || {
        status_line(&env, "shop#main").contains(" running ")
    });
    let st = status_line(&env, "shop#main");
    assert!(st.contains("http://localhost:18981"), "{st}");
    let log = fs::read_to_string(data_dir(&env).join("service.log")).expect("log");
    assert!(!log.contains("shop#main"), "nothing else started it: {log}");
    eventually("shop#main log", || {
        env.ok(&["logs", "shop#main", "-n", "100"])
            .contains("Odoo version 19.0")
    });
    assert!(env.ok(&["project", "list"]).contains("1/3 running"));
    let err = env.fails(&["project", "remove", "shop"]);
    assert!(err.contains("still running"), "{err}");

    // `start` shows the output until the instance ends: here it is stopped
    // from another terminal.
    let mut run = env.start(&["start", "shop#test"]);
    let line = run.wait_for("shop#test: running at");
    assert!(line.ends_with("http://localhost:18983"), "{line}");
    run.wait_for("Odoo version 19.0");
    let mut follow = env.start(&["logs", "shop#test", "-f", "-n", "1"]);
    follow.wait_for("Registry loaded");
    let out = env.ok(&["stop", "shop#test"]);
    assert!(out.contains("shop#test: stopped"), "{out}");
    let (ok, all) = run.finish();
    assert!(ok, "{all}");
    assert!(all.contains("shop#test: stopped"), "{all}");
    follow.wait_for("Initiating shutdown");
    kill_process(follow.pid(), Signal::INT).expect("SIGINT");
    assert!(follow.finish().0);
    assert!(port_free(18_983));

    // Ctrl+C only stops watching.
    let mut run = env.start(&["start", "shop#test"]);
    run.wait_for("shop#test: running at");
    kill_process(run.pid(), Signal::INT).expect("SIGINT");
    let (ok, all) = run.finish();
    assert!(ok, "{all}");
    assert!(all.contains("keeps running in the OdHive service"), "{all}");
    assert!(!port_free(18_983));
    assert!(status_line(&env, "shop#test").contains(" running "));

    // A crash ends the watch with failure.
    let mut run = env.start(&["start", "shop#bad"]);
    let (ok, all) = run.finish();
    assert!(!ok, "{all}");
    assert!(all.contains("shop#bad: crashed (exit code 1)"), "{all}");
    assert!(status_line(&env, "shop#bad").contains("crashed"));
    env.ok(&["stop", "shop#bad"]);
    assert!(status_line(&env, "shop#bad").contains("stopped"));

    // Projects and sources are edited by the service too.
    let out = env.ok(&[
        "project",
        "add",
        "web",
        "--source",
        "odoo-19.0",
        "--no-setup",
    ]);
    assert!(out.contains("created project web (Odoo 19.0)"), "{out}");
    assert!(env.ok(&["project", "list"]).contains("web "));
    let out = env.ok(&["project", "setup", "web", "--no-requirements"]);
    assert!(
        out.contains("venv ready") && out.contains("ready: `odhive start web`"),
        "{out}"
    );
    assert!(env.project_dir("web").join(".venv/bin/python").exists());
    let err = env.fails(&["source", "remove", "odoo-19.0"]);
    assert!(err.contains("shop"), "{err}");
    assert!(env.ok(&["source", "list"]).contains("odoo-19.0"));
    let err = env.fails(&["source", "remove", "../x"]);
    assert!(err.contains("no source"), "{err}");
    let out = env.ok(&["project", "remove", "web"]);
    assert!(out.contains("removed project web"), "{out}");
    let err = env.fails(&["start", "shop#nope"]);
    assert!(err.contains("no instance"), "{err}");

    // Quitting stops what the service runs; then commands work locally.
    assert!(env.run(&["quit"]).status.success());
    eventually("the service exits", || !alive(pid));
    assert!(port_free(18_981) && port_free(18_983));
    assert!(status_line(&env, "shop#main").contains("stopped"));
    let logs = env.ok(&["logs", "shop#main"]);
    assert!(logs.contains("Initiating shutdown"), "{logs}");
}

#[test]
fn service_only_commands_start_the_service_and_check_names_first() {
    let env = Env::new();
    let _guard = ServiceGuard(&env);
    env.project(
        "shop",
        &[("main", 18_990, 18_991, &[]), ("test", 18_992, 18_993, &[])],
    );
    assert!(service_state(&env).is_none());

    // A debug bundle starts the service, then is saved privately and never
    // over an existing file.
    let out = env
        .cmd(&["--port", "18994", "debug-bundle", "shop", "-o"])
        .arg(env.home.join("b.zip"))
        .output()
        .expect("run");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{err}");
    assert!(err.contains("Started OdHive in the background"), "{err}");
    let zip = fs::read(env.home.join("b.zip")).expect("zip");
    assert!(zip.starts_with(b"PK"), "not a zip");
    let mode = fs::metadata(env.home.join("b.zip"))
        .expect("meta")
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
    let out = env
        .cmd(&["debug-bundle", "shop", "-o"])
        .arg(env.home.join("b.zip"))
        .output()
        .expect("run");
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("exists"));
    assert_eq!(fs::read(env.home.join("b.zip")).expect("zip"), zip);
    let leftovers: Vec<_> = fs::read_dir(&env.home)
        .expect("ls")
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().ends_with(".part"))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
    let err = env.fails(&["debug-bundle", "nope"]);
    assert!(err.contains("no project named \"nope\""), "{err}");

    // A preset is a valid preset file, printed with `-o -`, never written
    // over an existing file.
    let out = env
        .cmd(&["preset", "export", "shop", "-o"])
        .arg(env.home.join("team.toml"))
        .output()
        .expect("run");
    assert!(out.status.success(), "{out:?}");
    let text = fs::read_to_string(env.home.join("team.toml")).expect("preset");
    let preset = odhive_core::preset::parse(&text).expect("valid preset");
    assert_eq!(preset.name.as_deref(), Some("shop"));
    assert!(!text.contains(&env.home.display().to_string()), "{text}");
    let printed = env.ok(&["preset", "export", "shop", "-o", "-"]);
    assert_eq!(printed, text);
    let out = env
        .cmd(&["preset", "export", "shop", "-o"])
        .arg(env.home.join("team.toml"))
        .output()
        .expect("run");
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("exists"));
    let err = env.fails(&["preset", "export", "nope"]);
    assert!(err.contains("no project named \"nope\""), "{err}");

    // Names are checked as the API checks them, before anything is sent.
    let err = env.fails(&["db", "backup", "shop", "--", "-bad"]);
    assert!(err.contains("invalid database name"), "{err}");
    let err = env.fails(&["db", "restore", "shop", "/nonexistent.zip", "--name", "a/b"]);
    assert!(err.contains("a/b"), "{err}");
    let err = env.fails(&["db", "snapshot", "delete", "shop", "shop_main", "--yes"]);
    assert!(err.contains("shop_main"), "{err}");
    let err = env.fails(&[
        "db",
        "restore",
        "shop",
        "/nonexistent.zip",
        "--name",
        "copy",
    ]);
    assert!(err.contains("cannot open /nonexistent.zip"), "{err}");

    // A delete needs the typed name, or --yes where nobody can type.
    let err = env.fails(&["db", "delete", "shop", "shop_main"]);
    assert!(err.contains("add --yes"), "{err}");
    let err = env.fails(&[
        "db",
        "snapshot",
        "restore",
        "shop",
        "shop_main__snap_20261202101500",
    ]);
    assert!(err.contains("add --yes"), "{err}");

    // Module updates: one instance, valid and known modules.
    let err = env.fails(&["update", "shop", "sale"]);
    assert!(err.contains("has 2 instances; name one"), "{err}");
    let err = env.fails(&["update", "shop#main", "Bad-Name"]);
    assert!(err.contains("\"Bad-Name\""), "{err}");
    let err = env.fails(&["update", "shop#main", "sale"]);
    assert!(err.contains("sale"), "{err}");
    assert!(port_free(18_990), "an unknown module started the instance");

    assert!(env.run(&["quit"]).status.success());
}

/// Sends one message to the SMTP catcher on `port`.
fn send_mail(port: u16, rcpt: &[&str], message: &str) {
    use std::io::Write;
    let stream = std::net::TcpStream::connect((Ipv4Addr::LOCALHOST, port)).expect("connect");
    stream.set_read_timeout(Some(WAIT)).expect("timeout");
    let mut reader = BufReader::new(stream.try_clone().expect("clone"));
    let mut w = stream;
    let mut expect = |code: &str| loop {
        let mut line = String::new();
        reader.read_line(&mut line).expect("read");
        assert!(line.starts_with(code), "wanted {code}, got {line:?}");
        if line.as_bytes().get(3) != Some(&b'-') {
            break;
        }
    };
    expect("220");
    w.write_all(b"EHLO test\r\n").expect("write");
    expect("250");
    w.write_all(b"MAIL FROM:<noreply@example.com>\r\n")
        .expect("write");
    expect("250");
    for r in rcpt {
        write!(w, "RCPT TO:<{r}>\r\n").expect("write");
        expect("250");
    }
    w.write_all(b"DATA\r\n").expect("write");
    expect("354");
    write!(w, "{message}\r\n.\r\n").expect("write");
    expect("250");
    w.write_all(b"QUIT\r\n").expect("write");
}

#[test]
fn mail_commands_list_show_and_clear_the_caught_mail() {
    let env = Env::new();
    let _guard = ServiceGuard(&env);
    let dir = env.project("shop", &[("main", 18_942, 18_943, &[])]);
    let mut p = ProjectConfig::load(&dir).expect("load");
    p.mail.catch = true;
    p.mail.port = Some(18_941);
    p.save(&dir).expect("save");

    // The service is started for it; an empty inbox says where mail goes.
    let out = env.ok(&["--port", "18940", "mail", "list", "shop"]);
    assert!(out.contains("no mail caught for shop"), "{out}");
    assert!(out.contains("listens on 127.0.0.1:18941"), "{out}");
    let err = env.fails(&["mail", "show", "shop"]);
    assert!(err.contains("no mail caught for shop"), "{err}");

    send_mail(
        18_941,
        &["admin@example.com"],
        "From: My Company <noreply@example.com>\r\nTo: admin@example.com\r\nSubject: Welcome\r\n\r\nHello",
    );
    send_mail(
        18_941,
        &["admin@example.com", "audit@example.com"],
        "From: noreply@example.com\r\nTo: admin@example.com\r\nSubject: Password reset \x1b[31mnow\r\n\r\nReset at http://localhost:8069/web/reset\x1b]0;pwned\x07",
    );

    let out = env.ok(&["mail", "list", "shop"]);
    let lines: Vec<&str> = out.lines().collect();
    assert!(lines[0].starts_with("ID "), "{out}");
    assert!(lines[1].contains("Password reset [31mnow"), "{out}");
    assert!(lines[2].contains("Welcome"), "{out}");
    assert!(out.contains("2 of 2"), "{out}");
    assert!(!out.contains('\x1b'), "{out:?}");
    let welcome_id = lines[2].split_whitespace().next().expect("id").to_owned();

    let out = env.ok(&["mail", "list", "shop", "-s", "WELCOME"]);
    assert!(out.contains("1 of 1 matching, 2 in the inbox"), "{out}");
    let out = env.ok(&["mail", "list", "shop", "-n", "1"]);
    assert!(
        out.contains("1 of 2") && out.contains("-n shows more"),
        "{out}"
    );
    let out = env.ok(&["mail", "list", "shop", "-s", "nothing&q=x"]);
    assert!(out.contains("no mail of shop matches"), "{out}");

    // The newest without an id; control characters never reach the terminal.
    let out = env.ok(&["mail", "show", "shop"]);
    assert!(out.contains("Bcc:      audit@example.com"), "{out}");
    assert!(
        out.contains("Reset at http://localhost:8069/web/reset�]0;pwned�"),
        "{out}"
    );
    assert!(!out.contains('\x1b') && !out.contains('\x07'), "{out:?}");
    let out = env.ok(&["mail", "show", "shop", &welcome_id]);
    assert!(
        out.contains("From:     My Company <noreply@example.com>") && out.ends_with("Hello\n"),
        "{out}"
    );
    // Into a pipe, --raw gives the message as stored.
    let out = env.ok(&["mail", "show", "shop", &welcome_id, "--raw"]);
    assert!(
        out.starts_with("Return-Path: <noreply@example.com>\r\n"),
        "{out}"
    );
    assert!(out.contains("Subject: Welcome\r\n"), "{out}");
    let err = env.fails(&["mail", "show", "shop", "../x"]);
    assert!(err.contains("invalid mail id"), "{err}");
    let err = env.fails(&["mail", "show", "shop", "1-1"]);
    assert!(err.contains("no message 1-1"), "{err}");
    let err = env.fails(&["mail", "list", "nope"]);
    assert!(err.contains("no project named \"nope\""), "{err}");

    // Clearing asks first, or takes --yes where nobody can type.
    let err = env.fails(&["mail", "clear", "shop"]);
    assert!(err.contains("add --yes"), "{err}");
    let out = env.ok(&["mail", "clear", "shop", "--yes"]);
    assert!(out.contains("deleted 2 mails of shop"), "{out}");
    let out = env.ok(&["mail", "list", "shop"]);
    assert!(out.contains("no mail caught for shop"), "{out}");

    assert!(env.run(&["quit"]).status.success());
}

#[test]
fn modules_commands_list_and_show_the_module_index() {
    let env = Env::new();
    let _guard = ServiceGuard(&env);
    let dir = env.project("shop", &[("main", 18_931, 18_932, &[])]);
    let manifest = |module: PathBuf, text: &str| {
        fs::create_dir_all(&module).expect("mkdir");
        fs::write(module.join("__manifest__.py"), text).expect("manifest");
    };
    let src = env.home.join("odoo-src");
    manifest(src.join("odoo/addons/base"), "{}");
    manifest(
        src.join("addons/sale"),
        "{'name': 'Sales', 'category': 'Sales/Sales', 'application': True}",
    );
    let addons = dir.join("addons");
    manifest(
        addons.join("shop_custom"),
        "{'name': 'Shop \\x1b[2J custom', 'version': '1.1', 'depends': ['sale', 'website']}",
    );
    manifest(addons.join("shop_extra"), "{'depends': ['shop_custom']}");
    // Code in a manifest is never run.
    manifest(
        addons.join("evil"),
        "{'name': __import__('os').system('touch pwned')}",
    );

    // The service is started for it; custom modules by default.
    let out = env.ok(&["--port", "18930", "modules", "list", "shop"]);
    let lines: Vec<&str> = out.lines().collect();
    assert!(lines[0].starts_with("MODULE "), "{out}");
    assert!(
        lines[1].starts_with("evil ") && lines[1].contains("manifest error"),
        "{out}"
    );
    assert!(
        lines[2].contains("Shop �[2J custom") && lines[2].contains("dependency problem"),
        "{out}"
    );
    assert!(lines[3].starts_with("shop_extra "), "{out}");
    assert!(out.contains("3 of 5 modules (custom only"), "{out}");
    // No PostgreSQL here: the instance's database is reported, not read.
    assert!(
        out.contains("states of database shop_main not read"),
        "{out}"
    );
    assert!(!out.contains('\x1b'), "{out:?}");
    assert!(!dir.join("pwned").exists() && !env.home.join("pwned").exists());

    let out = env.ok(&["modules", "list", "shop", "--all", "-s", "SALE"]);
    assert!(out.contains("sale ") && out.contains("app"), "{out}");
    assert!(out.contains("1 of 5 modules match"), "{out}");
    let out = env.ok(&["modules", "list", "shop", "--source", "odoo", "-c", "sales"]);
    assert!(out.contains("1 of 5 modules match"), "{out}");
    let out = env.ok(&["modules", "list", "shop", "--state", "problems"]);
    assert!(out.contains("3 of 5 modules match (custom only"), "{out}");
    let out = env.ok(&["modules", "list", "shop", "-s", "nothing&q=x"]);
    assert!(out.contains("no module of shop matches"), "{out}");
    let err = env.fails(&["modules", "list", "shop", "-d", "other_db"]);
    assert!(err.contains("other_db"), "{err}");

    let out = env.ok(&["modules", "show", "shop", "shop_custom"]);
    assert!(out.contains("Version:      1.1"), "{out}");
    assert!(out.contains("Depends on:  sale, website"), "{out}");
    assert!(out.contains("Used by:     shop_extra"), "{out}");
    assert!(out.contains("Problem:     website is missing"), "{out}");
    assert!(
        out.contains("├─ sale\n│  └─ base\n└─ website (missing)"),
        "{out}"
    );
    assert!(out.contains("  shop_main  not read:"), "{out}");
    assert!(!out.contains('\x1b'), "{out:?}");

    let err = env.fails(&["modules", "show", "shop", "../base"]);
    assert!(err.contains("invalid module name"), "{err}");
    let err = env.fails(&["modules", "show", "shop", "website"]);
    assert!(err.contains("not in the project's module folders"), "{err}");
    let err = env.fails(&["modules", "list", "nope"]);
    assert!(err.contains("no project named \"nope\""), "{err}");

    assert!(env.run(&["quit"]).status.success());
}

/// A fake Docker / Podman API on a unix socket holding OdHive container
/// `pg17` (stopped, port 15432) and a foreign container; records request
/// lines.
struct FakeEngine {
    lines: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
}

impl FakeEngine {
    fn serve(listener: std::os::unix::net::UnixListener) -> Self {
        use std::io::{Read, Write};
        use std::sync::{Arc, Mutex};
        let lines = Arc::new(Mutex::new(Vec::new()));
        let seen = lines.clone();
        thread::spawn(move || {
            let mut running = false;
            let mut exists = true;
            for stream in listener.incoming() {
                let Ok(mut s) = stream else { return };
                let mut got = Vec::new();
                let mut buf = [0u8; 8192];
                let head_end = loop {
                    let n = s.read(&mut buf).unwrap_or(0);
                    if n == 0 {
                        break None;
                    }
                    got.extend_from_slice(&buf[..n]);
                    if let Some(i) = got.windows(4).position(|w| w == b"\r\n\r\n") {
                        break Some(i + 4);
                    }
                };
                let Some(head_end) = head_end else { continue };
                let head = String::from_utf8_lossy(&got[..head_end]).to_string();
                let len: usize = head
                    .lines()
                    .find_map(|l| l.strip_prefix("Content-Length: "))
                    .map_or(0, |v| v.trim().parse().expect("length"));
                while got.len() < head_end + len {
                    let n = s.read(&mut buf).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    got.extend_from_slice(&buf[..n]);
                }
                let line = head.lines().next().unwrap_or_default().to_owned();
                seen.lock().expect("lock").push(line.clone());
                let req = line.split(' ').take(2).collect::<Vec<_>>().join(" ");
                let labels = odhive_core::container::postgres::labels("pg17", 17);
                let status = if running { "running" } else { "exited" };
                let ok = |v: serde_json::Value| (200, v.to_string());
                let (code, body) = match req.as_str() {
                    "GET /v1.41/_ping" => (200, "OK".to_owned()),
                    "GET /v1.41/version" => ok(serde_json::json!({
                        "Version": "5.3.1", "ApiVersion": "1.41",
                        "Components": [{ "Name": "Podman Engine" }]
                    })),
                    "GET /v1.41/info" => ok(serde_json::json!({
                        "SecurityOptions": ["name=seccomp", "name=rootless"]
                    })),
                    "GET /v1.41/system/df?type=volume" => ok(serde_json::json!({ "Volumes": [
                        { "Name": "odhive-pg-pg17-data", "Labels": labels,
                          "UsageData": { "Size": 52_428_800 } }
                    ] })),
                    "GET /v1.41/containers/odhive-pg-pg17/json" if exists => {
                        ok(serde_json::json!({
                            "Id": "c0ffee",
                            "State": { "Status": status },
                            "Config": { "Labels": labels },
                            "HostConfig": { "PortBindings": {
                                "5432/tcp": [{ "HostIp": "127.0.0.1", "HostPort": "15432" }]
                            } }
                        }))
                    }
                    "POST /v1.41/containers/c0ffee/start" => {
                        running = true;
                        (204, String::new())
                    }
                    "POST /v1.41/containers/c0ffee/stop?t=30" => {
                        running = false;
                        (204, String::new())
                    }
                    "DELETE /v1.41/containers/c0ffee?force=1&v=0" => {
                        exists = false;
                        running = false;
                        (204, String::new())
                    }
                    "GET /v1.41/volumes/odhive-pg-pg17-data" => ok(serde_json::json!({
                        "Name": "odhive-pg-pg17-data", "Labels": labels
                    })),
                    "DELETE /v1.41/volumes/odhive-pg-pg17-data" => (204, String::new()),
                    r if r.starts_with("GET /v1.41/containers/json?") => {
                        let mut list = vec![serde_json::json!({
                            "Id": "f0re1gn", "State": "running", "Labels": { "com.example": "x" },
                            "Ports": [{ "IP": "0.0.0.0", "PrivatePort": 5432, "PublicPort": 5432 }]
                        })];
                        if exists {
                            list.push(serde_json::json!({
                                "Id": "c0ffee", "State": status, "Labels": labels,
                                "Ports": [{ "IP": "127.0.0.1", "PrivatePort": 5432, "PublicPort": 15432 }]
                            }));
                        }
                        ok(serde_json::Value::Array(list))
                    }
                    _ => (404, r#"{"message":"no such object"}"#.to_owned()),
                };
                let _ = write!(
                    s,
                    "HTTP/1.1 {code} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        Self { lines }
    }

    fn lines(&self) -> Vec<String> {
        self.lines.lock().expect("lock").clone()
    }
}

#[test]
fn pg_commands_manage_odhives_containers_through_the_service() {
    let env = Env::new();
    let _guard = ServiceGuard(&env);
    let socket = env.home.join("engine.sock");
    let listener = std::os::unix::net::UnixListener::bind(&socket).expect("bind");
    let config = env.home.join(".config/odhive/config.toml");
    let base = fs::read_to_string(&config).expect("config");

    // Off by default: said so, changes refused, the socket never touched.
    fs::write(
        &config,
        format!("{base}\n[containers]\nsocket = \"{}\"\n", socket.display()),
    )
    .expect("write");
    let out = env.ok(&["--port", "18965", "pg", "list"]);
    assert!(out.contains("PostgreSQL in a container is off"), "{out}");
    let err = env.fails(&["pg", "start", "pg17"]);
    assert!(err.contains("turned off"), "{err}");
    let err = env.fails(&["pg", "remove", "pg17"]);
    assert!(err.contains("is off"), "{err}");
    listener.set_nonblocking(true).expect("nonblocking");
    assert!(listener.accept().is_err(), "the engine socket was used");
    listener.set_nonblocking(false).expect("blocking");

    // Names and versions are checked before anything is sent.
    let err = env.fails(&["pg", "create", "Bad Name"]);
    assert!(err.contains("invalid container name"), "{err}");
    let err = env.fails(&["pg", "create", "pg9", "--version", "9"]);
    assert!(err.contains("PostgreSQL 9 is not offered"), "{err}");

    // On: only OdHive's container is listed.
    fs::write(
        &config,
        format!(
            "{base}\n[containers]\nenabled = true\nsocket = \"{}\"\n",
            socket.display()
        ),
    )
    .expect("write");
    let engine = FakeEngine::serve(listener);
    let out = env.run(&["pg", "list"]);
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stderr}");
    assert!(stderr.contains("Podman 5.3.1"), "{stderr}");
    assert!(stdout.starts_with("NAME"), "{stdout}");
    assert!(
        stdout.contains("pg17  exited  17          127.0.0.1:15432  50.0 MB  -"),
        "{stdout}"
    );
    assert!(!stdout.contains("f0re1gn"), "{stdout}");

    let out = env.ok(&["pg", "start", "pg17"]);
    assert!(out.contains("pg17 running on 127.0.0.1:15432"), "{out}");
    let out = env.ok(&["pg", "stop", "pg17"]);
    assert!(out.contains("pg17 stopped"), "{out}");
    let err = env.fails(&["pg", "start", "nope"]);
    assert!(err.contains("nope"), "{err}");

    // Deleting the data needs the typed name, or --yes where nobody can type.
    let err = env.fails(&["pg", "remove", "pg17", "--delete-data"]);
    assert!(err.contains("add --yes"), "{err}");
    assert!(
        engine.lines().iter().all(|l| !l.starts_with("DELETE")),
        "{:?}",
        engine.lines()
    );
    let out = env.ok(&["pg", "remove", "pg17", "--delete-data", "--yes"]);
    assert!(out.contains("removed pg17 and its data"), "{out}");
    let seen = engine.lines();
    assert!(
        seen.iter()
            .any(|l| l.starts_with("DELETE /v1.41/volumes/odhive-pg-pg17-data ")),
        "{seen:?}"
    );
    assert!(seen.iter().all(|l| !l.contains("f0re1gn")), "{seen:?}");
    let out = env.ok(&["pg", "list"]);
    assert!(out.contains("no PostgreSQL containers"), "{out}");

    assert!(env.run(&["quit"]).status.success());
}

/// `odhive logs` of `target` once it contains `needle`.
fn eventually_logs(env: &Env, target: &str, needle: &str) -> String {
    let deadline = Instant::now() + WAIT;
    loop {
        let logs = env.ok(&["logs", target, "-n", "400"]);
        if logs.contains(needle) {
            return logs;
        }
        assert!(
            Instant::now() < deadline,
            "no {needle:?} in the log of {target}: {logs}"
        );
        thread::sleep(Duration::from_millis(100));
    }
}

/// Runs a command with `input` on its stdin; returns its output.
fn with_stdin(env: &Env, args: &[&str], input: &str) -> Output {
    use std::io::Write;
    let mut child = env
        .cmd(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("run odhive");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(input.as_bytes())
        .expect("write stdin");
    child.wait_with_output().expect("wait")
}

fn manifest(dir: &std::path::Path, text: &str) {
    fs::create_dir_all(dir).expect("mkdir");
    fs::write(dir.join("__manifest__.py"), text).expect("manifest");
}

#[test]
fn db_create_and_install_run_against_a_real_database() {
    let Some(pg) = pg::TempPg::start() else {
        eprintln!("no PostgreSQL server binaries: skipped");
        return;
    };
    let env = Env::new();
    let _guard = ServiceGuard(&env);
    let dir = env.project("shop", &[("main", 18_911, 18_912, &[])]);
    let src = env.home.join("odoo-src");
    manifest(&src.join("odoo/addons/base"), "{}");
    manifest(&src.join("addons/sale"), "{'depends': ['base']}");
    manifest(&dir.join("addons/shop_extra"), "{'depends': ['sale']}");
    // The project's Odoo and its tools use the throwaway server.
    let socket = pg.socket_dir.to_str().expect("utf-8").to_owned();
    let bin = pg.bin.to_str().expect("utf-8").to_owned();
    let mut p = ProjectConfig::load(&dir).expect("load");
    for (k, v) in [
        ("PGHOST", &socket),
        ("PGPORT", &"5432".to_owned()),
        ("FAKE_PG_BIN", &bin),
    ] {
        p.env.0.insert(k.into(), v.clone());
    }
    for (k, v) in [
        ("db_host", &socket),
        ("db_port", &"5432".to_owned()),
        ("pg_path", &bin),
    ] {
        p.odoo_options.0.insert(k.into(), v.clone());
    }
    p.save(&dir).expect("save");
    assert!(env.run(&["--port", "18910", "serve"]).status.success());
    let exists = |db: &str| {
        !pg.psql(
            "postgres",
            &format!("SELECT 1 FROM pg_database WHERE datname = '{db}'"),
        )
        .is_empty()
    };

    // Refused before a password is asked for or anything runs.
    let err = env.fails(&["db", "create", "shop", "bad name"]);
    assert!(err.contains("database name"), "{err}");
    let err = env.fails(&["db", "create", "shop", "shop_main", "--country", "Belgium"]);
    assert!(err.contains("two-letter country code"), "{err}");
    let err = env.fails(&["db", "create", "shop", "shop_main", "-i", "Not-A-Module"]);
    assert!(err.contains("Not-A-Module"), "{err}");
    // No terminal to ask on, and never an argument.
    let err = env.fails(&["db", "create", "shop", "shop_main"]);
    assert!(err.contains("--password-stdin"), "{err}");
    let out = with_stdin(
        &env,
        &["db", "create", "shop", "shop_main", "--password-stdin"],
        "\n",
    );
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("empty"),
        "{out:?}"
    );
    assert!(!exists("shop_main"));

    // Created through the service's job, with a module and the password
    // from stdin.
    let args = [
        "db",
        "create",
        "shop",
        "shop_main",
        "-i",
        "sale",
        "--country",
        "be",
        "--password-stdin",
    ];
    let out = with_stdin(&env, &args, "s3cret pass\n");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{out:?}");
    assert!(
        stdout.contains("created database shop_main (en_US, BE, with sale), admin login admin"),
        "{stdout}"
    );
    assert_eq!(
        pg.psql(
            "shop_main",
            "SELECT state FROM ir_module_module WHERE name = 'sale'"
        ),
        ["installed"]
    );
    assert_eq!(
        pg.psql(
            "shop_main",
            "SELECT value FROM odhive_fake WHERE key = 'password'"
        ),
        ["s3cret pass"]
    );
    let log = fs::read_to_string(data_dir(&env).join("service.log")).expect("log");
    assert!(!log.contains("s3cret"), "the password never reaches a log");
    assert!(env.ok(&["db", "list", "shop"]).contains("shop_main"));
    let out = with_stdin(&env, &args, "again\n");
    assert!(!out.status.success(), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("exists"),
        "{out:?}"
    );

    // Install: `all` and bad names are refused here, unknown modules by
    // the service, before any restart.
    let err = env.fails(&["install", "shop#main", "all"]);
    assert!(err.contains("only works for an update"), "{err}");
    let err = env.fails(&["install", "shop#main", "nope_mod"]);
    assert!(err.contains("nope_mod"), "{err}");
    assert!(status_line(&env, "shop#main").contains("stopped"));

    // Installed by a restart with -i, output shown until Ctrl+C.
    env.ok(&["start", "shop#main", "-q"]);
    eventually("shop#main running", || {
        status_line(&env, "shop#main").contains(" running ")
    });
    let mut run = env.start(&["install", "shop#main", "shop_extra"]);
    run.wait_for("Installing module shop_extra");
    run.wait_for("Registry loaded");
    kill_process(run.pid(), Signal::INT).expect("SIGINT");
    let (ok, all) = run.finish();
    assert!(ok, "{all}");
    assert!(all.contains("installing shop_extra on shop#main"), "{all}");
    eventually("shop#main running again", || {
        status_line(&env, "shop#main").contains(" running ")
    });
    // Only that restart: the next run has no -i (`logs` shows the current
    // run).
    let before = status_line(&env, "shop#main");
    env.ok(&["restart", "shop#main", "-q"]);
    eventually("a new run", || {
        let now = status_line(&env, "shop#main");
        now != before && now.contains(" running ")
    });
    let logs = eventually_logs(&env, "shop#main", "Registry loaded");
    assert!(!logs.contains("Installing module"), "{logs}");
    env.ok(&["stop", "shop#main"]);
}

/// Sets `[env]` `key` of project `name` (the fake `odoo-bin` reads it).
fn set_env(env: &Env, name: &str, key: &str, value: &str) {
    let dir = env.project_dir(name);
    let mut p = ProjectConfig::load(&dir).expect("load");
    p.env.0.insert(key.into(), value.into());
    p.save(&dir).expect("save");
}

fn report_schema() -> jsonschema::Validator {
    let schema: serde_json::Value =
        serde_json::from_str(odhive_core::testrun::report::REPORT_SCHEMA).expect("schema");
    jsonschema::validator_for(&schema).expect("valid schema")
}

/// Checks `xml` is well-formed, and valid against the JUnit schema when
/// `xmllint` is installed.
fn check_junit(home: &std::path::Path, xml: &str) {
    roxmltree::Document::parse(xml).expect("well-formed XML");
    let xsd = home.join("junit.xsd");
    let file = home.join("check.xml");
    fs::write(&xsd, odhive_core::testrun::report::JUNIT_SCHEMA).expect("write");
    fs::write(&file, xml).expect("write");
    match Command::new("xmllint")
        .arg("--noout")
        .arg("--schema")
        .arg(&xsd)
        .arg(&file)
        .output()
    {
        Ok(out) => assert!(
            out.status.success(),
            "{}\n{xml}",
            String::from_utf8_lossy(&out.stderr)
        ),
        Err(e) => eprintln!("xmllint not run: {e}"),
    }
}

#[test]
fn test_command_runs_tests_with_exit_codes_json_and_junit() {
    let Some(pg) = pg::TempPg::start() else {
        eprintln!("no PostgreSQL server binaries: skipped");
        return;
    };
    let env = Env::new();
    let _guard = ServiceGuard(&env);
    let dir = env.project("shop", &[("main", 18_921, 18_922, &[])]);
    let src = env.home.join("odoo-src");
    manifest(&src.join("odoo/addons/base"), "{}");
    manifest(&src.join("addons/sale"), "{}");
    manifest(&dir.join("addons/shop_custom"), "{'depends': ['sale']}");
    let socket = pg.socket_dir.to_str().expect("utf-8").to_owned();
    let bin = pg.bin.to_str().expect("utf-8").to_owned();
    let mut p = ProjectConfig::load(&dir).expect("load");
    for (k, v) in [
        ("PGHOST", &socket),
        ("PGPORT", &"5432".to_owned()),
        ("FAKE_PG_BIN", &bin),
        ("FAKE_TEST_MODE", &"pass".to_owned()),
    ] {
        p.env.0.insert(k.into(), v.clone());
    }
    for (k, v) in [
        ("db_host", &socket),
        ("db_port", &"5432".to_owned()),
        ("pg_path", &bin),
    ] {
        p.odoo_options.0.insert(k.into(), v.clone());
    }
    p.save(&dir).expect("save");
    // A developer database the runs must never touch.
    pg.psql("postgres", "CREATE DATABASE shop_main");
    pg.psql(
        "shop_main",
        "CREATE TABLE mine (v int); INSERT INTO mine VALUES (7)",
    );
    assert!(env.run(&["--port", "18920", "serve"]).status.success());
    let code = |out: &Output| out.status.code().expect("exit code");
    let schema = report_schema();

    // Watch mode: off by default, switched on and off.
    assert!(
        env.ok(&["test-watch", "shop"])
            .contains("test watch mode of shop is off")
    );
    assert!(env.ok(&["test-watch", "shop", "on"]).contains("is on"));
    assert!(env.ok(&["test-watch", "shop"]).contains("is on"));
    assert!(env.ok(&["test-watch", "shop", "off"]).contains("is off"));
    assert!(
        env.fails(&["test-watch", "shop", "maybe"])
            .contains("maybe")
    );

    // Refused before anything runs: exit 2, no run recorded.
    for (args, needle) in [
        (&["test", "shop", "-m", "../etc"][..], "module name"),
        (
            &["test", "shop", "--tags", "/shop_custom --dev=all"][..],
            "tag spec",
        ),
        (
            &["test", "shop", "-m", "not_in_addons"][..],
            "not_in_addons",
        ),
        (&["test", "nope", "-m", "shop_custom"][..], "nope"),
    ] {
        let out = env.run(args);
        assert_eq!(code(&out), 2, "{args:?}: {out:?}");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains(needle), "{args:?}: {err}");
    }
    assert!(
        !dir.join("test-runs").exists()
            || fs::read_dir(dir.join("test-runs"))
                .expect("dir")
                .next()
                .is_none()
    );
    // Clap's own refusals are exit 2 too.
    assert_eq!(code(&env.run(&["test", "shop"])), 2);

    // All pass: exit 0, a JSON report valid against its schema on stdout.
    let out = env.run(&["test", "shop", "-m", "shop_custom", "--json"]);
    assert_eq!(code(&out), 0, "{out:?}");
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).expect("stdout is JSON");
    let errors: Vec<String> = schema.iter_errors(&report).map(|e| e.to_string()).collect();
    assert!(errors.is_empty(), "{errors:?}\n{report:#}");
    assert_eq!(report["outcome"], "passed");
    assert_eq!(report["run"]["status"], "passed");
    assert_eq!(report["results"]["counts"]["failed"], 0);
    assert!(String::from_utf8_lossy(&out.stderr).contains("running the tests"));

    // A failure: exit 1, the text outcome, and a JUnit file.
    set_env(&env, "shop", "FAKE_TEST_MODE", "fail");
    let junit = env.home.join("reports/junit.xml");
    fs::create_dir_all(junit.parent().expect("parent")).expect("mkdir");
    let junit_arg = junit.to_str().expect("utf-8");
    let out = env.run(&[
        "test",
        "shop",
        "--module",
        "shop_custom",
        "--junit",
        junit_arg,
    ]);
    assert_eq!(code(&out), 1, "{out:?}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains(" failed in "), "{stdout}");
    assert!(
        stdout.contains("FAIL  shop_custom.TestBasic.test_fail"),
        "{stdout}"
    );
    assert!(stdout.contains("odhive test shop --failed"), "{stdout}");
    let xml = fs::read_to_string(&junit).expect("junit written");
    check_junit(&env.home, &xml);
    assert!(xml.contains("<failure "), "{xml}");
    assert!(xml.contains("classname=\"shop_custom.TestBasic\""), "{xml}");

    // Re-run only what failed, with the JSON report naming the run it re-ran.
    let args_file = env.home.join("args.txt");
    set_env(
        &env,
        "shop",
        "FAKE_ARGS_FILE",
        args_file.to_str().expect("utf-8"),
    );
    let out = env.run(&["test", "shop", "--failed", "--json"]);
    assert_eq!(code(&out), 1, "{out:?}");
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).expect("JSON");
    assert!(schema.is_valid(&report), "{report:#}");
    assert_eq!(report["outcome"], "failed");
    assert_eq!(report["run"]["scope"]["kind"], "failed");
    let args = fs::read_to_string(&args_file).expect("args");
    assert!(
        args.lines()
            .any(|l| l == "--test-tags=/shop_custom:TestBasic.test_fail"),
        "{args}"
    );

    // Odoo crashes: exit 2, the report still printed and valid.
    set_env(&env, "shop", "FAKE_TEST_MODE", "crash");
    let out = env.run(&["test", "shop", "-m", "shop_custom", "--json"]);
    assert_eq!(code(&out), 2, "{out:?}");
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).expect("JSON");
    assert!(schema.is_valid(&report), "{report:#}");
    assert_eq!(report["outcome"], "error");

    // The developer's database is untouched and no run copy is left.
    assert_eq!(pg.psql("shop_main", "SELECT v FROM mine"), ["7"]);
    let left = pg.psql(
        "postgres",
        "SELECT datname FROM pg_database WHERE datname LIKE 'odhive_test_%'",
    );
    assert!(left.is_empty(), "{left:?}");
}

/// Runs git in `dir` with a fixed identity and no user configuration.
fn git(dir: &std::path::Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args([
            "-c",
            "user.name=OdHive Test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("run git");
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

#[test]
fn feature_commands_make_switch_and_finish_features_through_the_service() {
    let Some(pg) = pg::TempPg::start() else {
        eprintln!("no PostgreSQL server binaries: skipped");
        return;
    };
    let env = Env::new();
    let _guard = ServiceGuard(&env);
    let dir = env.project("shop", &[("main", 18_901, 18_902, &[])]);
    let src = env.home.join("odoo-src");
    manifest(&src.join("odoo/addons/base"), "{}");
    // An addons repository on `main` with two modules.
    let addons = dir.join("addons");
    manifest(&addons.join("sale_x"), "{}");
    manifest(&addons.join("stock_y"), "{}");
    fs::write(addons.join("sale_x/models.py"), "a = 1\n").expect("write");
    fs::write(addons.join("stock_y/models.py"), "b = 1\n").expect("write");
    git(&addons, &["init", "-q", "-b", "main"]);
    git(&addons, &["add", "."]);
    git(&addons, &["commit", "-q", "-m", "init"]);
    let socket = pg.socket_dir.to_str().expect("utf-8").to_owned();
    let bin = pg.bin.to_str().expect("utf-8").to_owned();
    let mut p = ProjectConfig::load(&dir).expect("load");
    p.addons_paths = vec![PathBuf::from("addons")];
    for (k, v) in [
        ("PGHOST", &socket),
        ("PGPORT", &"5432".to_owned()),
        ("FAKE_PG_BIN", &bin),
    ] {
        p.env.0.insert(k.into(), v.clone());
    }
    for (k, v) in [
        ("db_host", &socket),
        ("db_port", &"5432".to_owned()),
        ("pg_path", &bin),
    ] {
        p.odoo_options.0.insert(k.into(), v.clone());
    }
    p.save(&dir).expect("save");
    pg.psql("postgres", "CREATE DATABASE shop_main");
    pg.psql(
        "shop_main",
        "CREATE TABLE ir_module_module (name text PRIMARY KEY, state text, \
             latest_version text, write_date timestamp DEFAULT now()); \
         INSERT INTO ir_module_module (name, state, latest_version) \
             VALUES ('base', 'installed', '19.0.1.3'); \
         CREATE TABLE ir_config_parameter (key text PRIMARY KEY, value text)",
    );
    let has_db = |db: &str| {
        !pg.psql(
            "postgres",
            &format!("SELECT 1 FROM pg_database WHERE datname = '{db}'"),
        )
        .is_empty()
    };
    let branch = || git(&addons, &["branch", "--show-current"]);
    assert!(env.run(&["--port", "18900", "serve"]).status.success());

    // Bad names are refused before anything is sent (principle 12).
    for (args, needle) in [
        (&["feature", "new", "shop", "QR"][..], "feature name"),
        (
            &["feature", "new", "shop", "qr", "--base=--orphan"][..],
            "base branch",
        ),
        (
            &["feature", "new", "shop", "qr", "--branch", "-D"][..],
            "-D",
        ),
        (
            &["feature", "switch", "shop", "--", "--force"][..],
            "feature name",
        ),
        (&["feature", "finish", "shop", "../qr"][..], "feature name"),
        (&["feature", "list", "../shop"][..], "project name"),
    ] {
        let err = env.fails(args);
        assert!(err.contains(needle), "{args:?}: {err}");
    }
    assert!(
        env.ok(&["feature", "list", "shop"])
            .contains("no features; `odhive feature new shop <name>` makes one")
    );

    // Made from the branch checked out, with a copy of the database.
    let out = env.run(&["feature", "new", "shop", "qr"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("starting from main"),
        "{out:?}"
    );
    assert!(
        stdout.contains("made feature qr: branch feature/qr from main"),
        "{stdout}"
    );
    assert!(
        stdout.contains("database shop_main_qr copied from shop_main"),
        "{stdout}"
    );
    assert!(has_db("shop_main_qr"));
    assert_eq!(branch(), "main", "making a feature does not switch");
    let err = env.fails(&["feature", "new", "shop", "qr"]);
    assert!(err.contains("qr"), "{err}");

    // Work on the feature's branch changes `sale_x`.
    git(&addons, &["switch", "-q", "feature/qr"]);
    fs::write(addons.join("sale_x/models.py"), "a = 2\n").expect("write");
    git(&addons, &["commit", "-q", "-am", "qr"]);
    git(&addons, &["switch", "-q", "main"]);

    // Uncommitted work refuses the switch before anything stops.
    fs::write(addons.join("stock_y/models.py"), "b = 2\n").expect("write");
    let err = env.fails(&["feature", "switch", "shop", "qr"]);
    assert!(err.contains("1 uncommitted file(s) in"), "{err}");
    assert!(err.contains(" M stock_y/models.py"), "{err}");
    assert!(err.contains("not switched: uncommitted changes"), "{err}");
    assert_eq!(branch(), "main");

    // Stashed: the branch, the database and `-u` of what changed.
    let out = env.ok(&["feature", "switch", "shop", "qr", "--stash"]);
    assert!(
        out.contains("shop is on feature qr (branch feature/qr)"),
        "{out}"
    );
    assert!(out.contains("work left on main in"), "{out}");
    assert!(out.contains("updated: sale_x, stock_y"), "{out}");
    assert_eq!(branch(), "feature/qr");
    assert_eq!(
        fs::read_to_string(addons.join("stock_y/models.py")).expect("read"),
        "b = 1\n"
    );
    let list = env.ok(&["feature", "list", "shop"]);
    assert!(list.contains("current feature: qr"), "{list}");
    assert!(list.contains("*  qr"), "{list}");
    assert!(list.contains("not merged"), "{list}");
    let json: serde_json::Value =
        serde_json::from_str(&env.ok(&["feature", "list", "shop", "--json"])).expect("json");
    assert_eq!(json["current"], "qr", "{json}");
    assert_eq!(json["features"][0]["database"], "shop_main_qr", "{json}");

    // Back to the base branch: the stashed work is there again.
    let out = env.ok(&["feature", "switch", "shop", "--base"]);
    assert!(
        out.contains("shop is back on the base branch main"),
        "{out}"
    );
    assert!(out.contains("restored"), "{out}");
    assert_eq!(branch(), "main");
    assert_eq!(
        fs::read_to_string(addons.join("stock_y/models.py")).expect("read"),
        "b = 2\n"
    );

    // Finished only once merged; the database is dropped only with its
    // name (no terminal here: `--yes`).
    let err = env.fails(&["feature", "finish", "shop", "qr"]);
    assert!(err.contains("merged"), "{err}");
    assert!(git(&addons, &["branch", "--list"]).contains("feature/qr"));
    git(&addons, &["merge", "-q", "--ff-only", "feature/qr"]);
    let err = env.fails(&["feature", "finish", "shop", "qr", "--drop-database"]);
    assert!(err.contains("--yes"), "{err}");
    assert!(has_db("shop_main_qr"));
    let out = env.ok(&[
        "feature",
        "finish",
        "shop",
        "qr",
        "--drop-database",
        "--yes",
    ]);
    assert!(out.contains("finished qr: branch deleted in"), "{out}");
    assert!(out.contains("database shop_main_qr dropped"), "{out}");
    assert!(!has_db("shop_main_qr"));
    assert!(has_db("shop_main"), "the instance's database stays");
    assert!(!git(&addons, &["branch", "--list"]).contains("feature/qr"));
    assert!(env.ok(&["feature", "list", "shop"]).contains("no features"));
    env.ok(&["stop", "shop#main"]);
}

const TEAM_PRESET: &str = r#"format = 1
name = "teamshop"
description = "Team shop setup"

[odoo]
version = "19.0"
edition = "community"

[dev]
reload = "restart"
mail_catcher = true

[options]
limit_time_cpu = "120"
"#;

#[test]
fn project_create_from_a_preset_reviews_first_and_imports_once_confirmed() {
    let env = Env::new();
    let _guard = ServiceGuard(&env);
    let file = env.home.join("team.toml");
    fs::write(&file, TEAM_PRESET).expect("write");
    let file = file.to_str().expect("utf8");

    // A blocker stops it after the review; nothing is made.
    let blocked = env.home.join("blocked.toml");
    fs::write(
        &blocked,
        TEAM_PRESET.replace("edition = \"community\"", "edition = \"enterprise\""),
    )
    .expect("write");
    let out = env.run(&[
        "--port",
        "18995",
        "project",
        "create",
        "--preset",
        blocked.to_str().expect("utf8"),
        "--yes",
    ]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(!out.status.success(), "{stdout}");
    assert!(stdout.contains("fix first:"), "{stdout}");
    assert!(stdout.contains("Enterprise source first"), "{stdout}");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("nothing was done"),
        "{out:?}"
    );
    assert!(!env.project_dir("teamshop").exists());

    // Without a terminal to confirm on and without --yes: the review is
    // printed and nothing runs.
    let out = env.run(&["project", "create", "--preset", file]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(!out.status.success(), "{stdout}");
    assert!(stdout.contains("preset: teamshop"), "{stdout}");
    assert!(stdout.contains("description: Team shop setup"), "{stdout}");
    assert!(stdout.contains("1. create project teamshop in"), "{stdout}");
    assert!(stdout.contains("write 1 odoo.conf option(s)"), "{stdout}");
    assert!(
        stdout.contains("Smart Reload restart, mail catcher on"),
        "{stdout}"
    );
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("add --yes"),
        "{out:?}"
    );
    assert!(!env.project_dir("teamshop").exists());
    assert!(!env.ok(&["project", "list"]).contains("teamshop"));

    // Confirmed with --yes, under another name, without setup.
    let out = env.ok(&[
        "project",
        "create",
        "shop2",
        "--preset",
        file,
        "--yes",
        "--no-setup",
    ]);
    assert!(out.contains("preset: shop2"), "{out}");
    assert!(out.contains("(skipped: --no-setup)"), "{out}");
    assert!(out.contains("created project shop2 in"), "{out}");
    assert!(out.contains("next: `odhive project setup shop2`"), "{out}");
    let dir = env.project_dir("shop2");
    let p = ProjectConfig::load(&dir).expect("load");
    assert_eq!(
        p.odoo_options.0.get("limit_time_cpu").map(String::as_str),
        Some("120")
    );
    assert!(p.mail.catch);
    assert!(env.ok(&["project", "list"]).contains("shop2"));

    // The same import again is blocked: the project exists.
    let err = env.fails(&[
        "project",
        "create",
        "shop2",
        "--preset",
        file,
        "--yes",
        "--no-setup",
    ]);
    assert!(err.contains("nothing was done"), "{err}");
}

/// Runs `odhive mcp` with `lines` on its stdin; returns its stdout lines,
/// parsed, and its stderr.
fn mcp_session(env: &Env, lines: &[String]) -> (Vec<serde_json::Value>, String) {
    use std::io::Write;
    let mut child = env
        .cmd(&["mcp"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn odhive mcp");
    let mut stdin = child.stdin.take().expect("stdin");
    for l in lines {
        writeln!(stdin, "{l}").expect("write");
    }
    drop(stdin);
    let out = child.wait_with_output().expect("wait");
    assert!(out.status.success(), "{out:?}");
    let stdout = String::from_utf8(out.stdout).expect("utf-8");
    let parsed = stdout
        .lines()
        .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("not JSON-RPC: {l:?}: {e}")))
        .collect();
    (parsed, String::from_utf8_lossy(&out.stderr).into_owned())
}

fn mcp_lines(calls: &[(&str, serde_json::Value)]) -> Vec<String> {
    let mut lines = vec![
        serde_json::json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": {"name": "e2e", "version": "1"}}})
        .to_string(),
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#.to_owned(),
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#.to_owned(),
    ];
    for (i, (tool, args)) in calls.iter().enumerate() {
        lines.push(
            serde_json::json!({"jsonrpc": "2.0", "id": i + 2, "method": "tools/call",
                               "params": {"name": tool, "arguments": args}})
            .to_string(),
        );
    }
    lines
}

#[test]
fn mcp_reads_through_the_running_service_and_never_starts_it() {
    let env = Env::new();
    env.ok(&[
        "project",
        "add",
        "shop",
        "--source",
        "odoo-19.0",
        "--no-setup",
    ]);
    let calls = [
        ("list_projects", serde_json::json!({})),
        ("project_status", serde_json::json!({"project": "shop"})),
        ("project_status", serde_json::json!({"project": "../x"})),
    ];

    // No service: every tool says so, and none is started.
    let (out, _) = mcp_session(&env, &mcp_lines(&calls));
    assert_eq!(out.len(), 5, "{out:?}");
    assert_eq!(out[0]["result"]["serverInfo"]["name"], "odhive");
    assert_eq!(out[1]["result"]["tools"].as_array().map(Vec::len), Some(11));
    assert_eq!(out[2]["result"]["isError"], true, "{}", out[2]);
    assert!(
        out[2]["result"]["content"][0]["text"]
            .as_str()
            .is_some_and(|t| t.contains("not running")),
        "{}",
        out[2]
    );
    assert!(
        service_state(&env).is_none(),
        "odhive mcp started the service"
    );

    // With the service: answers come from its API.
    let mut run = env.start(&["--port", "18990", "serve", "--foreground"]);
    run.wait_for("Open OdHive");
    let (out, _) = mcp_session(&env, &mcp_lines(&calls));
    assert_eq!(out[2]["result"]["isError"], false, "{}", out[2]);
    let text = out[2]["result"]["content"][0]["text"]
        .as_str()
        .expect("text");
    assert!(text.contains("\"shop\""), "{text}");
    assert_eq!(out[3]["result"]["isError"], false, "{}", out[3]);
    assert_eq!(out[4]["result"]["isError"], true, "{}", out[4]);

    // Resources: listed from the API, odoo.conf read with secrets masked.
    let mut lines = mcp_lines(&[]);
    for (id, method, params) in [
        (10, "resources/list", serde_json::json!({})),
        (
            11,
            "resources/read",
            serde_json::json!({"uri": "odhive://projects/shop/odoo.conf"}),
        ),
        (
            12,
            "resources/read",
            serde_json::json!({"uri": "odhive://projects/shop/../../etc/passwd"}),
        ),
    ] {
        lines.push(
            serde_json::json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
                .to_string(),
        );
    }
    let (out, _) = mcp_session(&env, &lines);
    assert!(
        out[2]["result"]["resources"]
            .to_string()
            .contains("odhive://projects/shop/odoo.conf"),
        "{}",
        out[2]
    );
    let conf = out[3]["result"]["contents"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("{}", out[3]));
    assert!(conf.contains("[options]"), "{conf}");
    assert!(out[4]["error"].is_object(), "{}", out[4]);

    // Every call is on the AI activity page, newest first.
    let raw = api_get(&env, 18990, "/api/v1/mcp/activity?limit=500");
    let activity = raw
        .split_once("\r\n\r\n")
        .map(|(_, b)| b)
        .unwrap_or_default()
        .lines()
        .find_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .unwrap_or_default();
    let seen: Vec<(String, String)> = activity
        .as_array()
        .unwrap_or_else(|| panic!("{raw}"))
        .iter()
        .rev()
        .map(|e| {
            (
                e["name"].as_str().unwrap_or_default().to_owned(),
                e["outcome"].as_str().unwrap_or_default().to_owned(),
            )
        })
        .collect();
    let pairs = |v: &[(&str, &str)]| {
        v.iter()
            .map(|(a, b)| ((*a).to_owned(), (*b).to_owned()))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        seen,
        pairs(&[
            ("list_projects", "done"),
            ("project_status", "done"),
            ("project_status", "invalid"),
            ("odoo_conf", "done"),
            ("unknown", "invalid"),
        ]),
        "calls made while OdHive was stopped can't be recorded: {activity}"
    );
    assert!(
        activity
            .as_array()
            .is_some_and(|a| a.iter().all(|e| e["client"] == "e2e"))
    );

    // Disconnect all (the page's button) applies to the next call, without
    // a restart.
    let (status, body) = api_post(
        &env,
        18990,
        "/api/v1/mcp/access/disconnect",
        &serde_json::json!({}),
    );
    assert_eq!(status, 200, "{body}");
    let (out, _) = mcp_session(&env, &mcp_lines(&calls[..1]));
    assert_eq!(out[1]["result"]["tools"], serde_json::json!([]));
    assert_eq!(out[2]["result"]["isError"], true, "{}", out[2]);

    kill_process(run.pid(), Signal::INT).expect("SIGINT");
    assert!(run.finish().0);
}

/// Sends a POST with the API token and a JSON body; returns the status code
/// and the body.
fn api_post(env: &Env, port: u16, path: &str, body: &serde_json::Value) -> (u16, String) {
    use std::io::{Read, Write};
    let token = fs::read_to_string(data_dir(env).join("token")).expect("token");
    let body = body.to_string();
    let mut s = std::net::TcpStream::connect((Ipv4Addr::LOCALHOST, port)).expect("connect");
    write!(
        s,
        "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {}\r\n\
         X-OdHive: 1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
         Connection: close\r\n\r\n{body}",
        token.trim_end(),
        body.len()
    )
    .expect("write");
    let mut out = String::new();
    s.read_to_string(&mut out).expect("read");
    let status = out
        .split(' ')
        .nth(1)
        .and_then(|c| c.parse().ok())
        .unwrap_or_default();
    let body = out
        .split_once("\r\n\r\n")
        .map(|(_, b)| b)
        .unwrap_or_default();
    (status, body.to_owned())
}

/// The id of the one MCP question waiting in the service.
fn waiting_ask(env: &Env, port: u16) -> String {
    let id = std::cell::RefCell::new(String::new());
    eventually("a question waits in OdHive", || {
        let raw = api_get(env, port, "/api/v1/mcp/confirmations");
        let body = raw
            .split_once("\r\n\r\n")
            .map(|(_, b)| b)
            .unwrap_or_default();
        // The body may be chunked; the JSON array is on its own line.
        let list = body
            .lines()
            .find_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
            .unwrap_or_default();
        match list[0]["id"].as_str() {
            Some(found) => {
                *id.borrow_mut() = found.to_owned();
                assert_eq!(list[0]["client"], "e2e");
                assert_eq!(list[0]["tool"], "delete_database");
                true
            }
            None => false,
        }
    });
    id.into_inner()
}

#[test]
fn mcp_asks_the_developer_in_odhive_when_the_client_has_no_form() {
    use std::io::{BufRead, BufReader, Write};

    let env = Env::new();
    env.ok(&[
        "project",
        "add",
        "shop",
        "--source",
        "odoo-19.0",
        "--no-setup",
    ]);
    let config = env.home.join(".config/odhive/config.toml");
    let mut text = fs::read_to_string(&config).expect("config");
    text.push_str("\n[mcp]\nlevel = \"delete\"\n");
    fs::write(&config, text).expect("write");
    let port = 18_991;
    let mut run = env.start(&["--port", "18991", "serve", "--foreground"]);
    run.wait_for("Open OdHive");

    let mut child = env
        .cmd(&["mcp"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn odhive mcp");
    let mut stdin = child.stdin.take().expect("stdin");
    let mut stdout = BufReader::new(child.stdout.take().expect("stdout")).lines();
    let mut next = || -> serde_json::Value {
        serde_json::from_str(&stdout.next().expect("line").expect("read")).expect("json")
    };
    // No elicitation capability: the question goes to OdHive.
    for line in &mcp_lines(&[])[..2] {
        writeln!(stdin, "{line}").expect("write");
    }
    assert_eq!(next()["id"], 0);
    let delete = |id: u32| {
        serde_json::json!({"jsonrpc": "2.0", "id": id, "method": "tools/call",
            "params": {"name": "delete_database",
                       "arguments": {"project": "shop", "database": "shop_gone"}}})
        .to_string()
    };

    // The developer says no in OdHive: nothing runs.
    writeln!(stdin, "{}", delete(1)).expect("write");
    let id = waiting_ask(&env, port);
    let answer = format!("/api/v1/mcp/confirmations/{id}/answer");
    let (status, body) = api_post(&env, port, &answer, &serde_json::json!({"allow": false}));
    assert_eq!(status, 200, "{body}");
    let out = next();
    assert_eq!(out["id"], 1);
    assert_eq!(out["result"]["isError"], true, "{out}");
    let said = out["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default();
    assert!(said.contains("did not allow"), "{out}");

    // A yes: the call is made (the API's own answer comes back).
    writeln!(stdin, "{}", delete(2)).expect("write");
    let id = waiting_ask(&env, port);
    let answer = format!("/api/v1/mcp/confirmations/{id}/answer");
    let (status, body) = api_post(&env, port, &answer, &serde_json::json!({"allow": true}));
    assert_eq!(status, 200, "{body}");
    let out = next();
    assert_eq!(out["id"], 2);
    let said = out["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default();
    assert!(
        !said.contains("did not allow") && !said.contains("could not ask"),
        "the call was made: {out}"
    );

    drop(stdin);
    assert!(child.wait().expect("wait").success());
    kill_process(run.pid(), Signal::INT).expect("SIGINT");
    assert!(run.finish().0);
}

#[test]
fn json_output_prints_the_service_api_answer_with_nothing_raw_for_the_terminal() {
    let env = Env::new();
    let _guard = ServiceGuard(&env);
    let dir = env.project("shop", &[("main", 18_976, 18_977, &[])]);
    let mut p = ProjectConfig::load(&dir).expect("load");
    p.mail.catch = true;
    p.mail.port = Some(18_978);
    p.save(&dir).expect("save");
    let json = |args: &[&str]| -> serde_json::Value {
        let out = env.ok(args);
        serde_json::from_str(&out).unwrap_or_else(|e| panic!("{args:?}: {e}: {out}"))
    };

    // `--json` on a list the CLI can read itself still asks the service
    // (started for it), so the schema is the API's.
    let projects = json(&["--port", "18975", "project", "list", "--json"]);
    assert!(service_state(&env).is_some(), "the service was started");
    assert_eq!(projects[0]["name"], "shop", "{projects}");
    assert_eq!(projects[0]["instances"][0]["id"], "main", "{projects}");
    let sources = json(&["source", "list", "--json"]);
    assert_eq!(sources[0]["id"], "odoo-19.0", "{sources}");
    let status = json(&["status", "--json"]);
    assert_eq!(status[0]["name"], "shop", "{status}");
    let status = json(&["status", "shop#main", "--json"]);
    assert_eq!(status.as_array().map(Vec::len), Some(1), "{status}");
    assert_eq!(status[0]["instances"].as_array().map(Vec::len), Some(1));
    let err = env.fails(&["status", "shop#nope", "--json"]);
    assert!(err.contains("no instance"), "{err}");
    // Text stays text.
    assert!(env.ok(&["status"]).contains("INSTANCE"));

    // Text written by others reaches the terminal escaped, and reads back
    // the same.
    send_mail(
        18_978,
        &["admin@example.com"],
        "From: noreply@example.com\r\nTo: admin@example.com\r\nSubject: pay \u{202e}fdp.exe \x1b[31mnow\r\n\r\nHello\u{200b}there",
    );
    let out = env.ok(&["mail", "list", "shop", "--json"]);
    assert!(
        !out.contains('\u{202e}') && !out.contains('\x1b') && out.contains("\\u202e"),
        "{out:?}"
    );
    let page: serde_json::Value = serde_json::from_str(&out).expect("json");
    assert_eq!(page["total"], 1, "{page}");
    let subject = page["mails"][0]["subject"].as_str().expect("subject");
    assert!(subject.contains("\u{202e}fdp.exe"), "{subject:?}");
    let id = page["mails"][0]["id"].as_str().expect("id").to_owned();
    let out = env.ok(&["mail", "show", "shop", &id, "--json"]);
    assert!(!out.contains('\u{200b}'), "{out:?}");
    let mail: serde_json::Value = serde_json::from_str(&out).expect("json");
    assert!(
        mail["text"]
            .as_str()
            .is_some_and(|t| t.contains("Hello\u{200b}there")),
        "{mail}"
    );
    let err = env.fails(&["mail", "show", "shop", &id, "--json", "--raw"]);
    assert!(err.contains("cannot be used with"), "{err}");

    // Every other list answers JSON too.
    assert_eq!(json(&["pg", "list", "--json"])["enabled"], false);
    assert_eq!(
        json(&["odoo-container", "list", "--json"])["enabled"],
        false
    );
    assert_eq!(
        json(&["db", "snapshot", "list", "shop", "--json"]),
        serde_json::json!([])
    );
    assert_eq!(json(&["test-watch", "shop", "--json"])["enabled"], false);

    assert!(env.run(&["quit"]).status.success());
}

/// The text of tool answer `out`.
fn tool_text(out: &serde_json::Value) -> String {
    out["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("not a tool answer: {out}"))
        .to_owned()
}

#[test]
fn mcp_says_what_is_wrong_when_the_service_token_is_missing_or_unreadable() {
    let env = Env::new();
    let mut run = env.start(&["--port", "18996", "serve", "--foreground"]);
    run.wait_for("Open OdHive");
    let token_file = data_dir(&env).join("token");
    let token = fs::read_to_string(&token_file).expect("token");
    let token = token.trim();
    assert!(!token.is_empty());
    let calls = [("list_projects", serde_json::json!({}))];
    let refused = |what: &str, needle: &str| {
        let (out, err) = mcp_session(&env, &mcp_lines(&calls));
        assert_eq!(out[2]["result"]["isError"], true, "{what}: {}", out[2]);
        let text = tool_text(&out[2]);
        assert!(text.contains("could not be reached"), "{what}: {text}");
        assert!(text.contains(needle), "{what}: {text}");
        assert!(
            !text.contains(token) && !err.contains(token),
            "{what}: the token was shown"
        );
    };

    let (out, _) = mcp_session(&env, &mcp_lines(&calls));
    assert_eq!(out[2]["result"]["isError"], false, "{}", out[2]);

    // Missing.
    let kept = token_file.with_file_name("token.kept");
    fs::rename(&token_file, &kept).expect("move");
    refused("missing", "no API token");
    fs::rename(&kept, &token_file).expect("move back");

    // Readable by others: never used.
    fs::set_permissions(&token_file, fs::Permissions::from_mode(0o644)).expect("chmod");
    refused("too wide", "0644");

    // Unreadable (root reads it anyway, so only checked as a user).
    fs::set_permissions(&token_file, fs::Permissions::from_mode(0o000)).expect("chmod");
    if fs::read(&token_file).is_err() {
        refused("unreadable", "token");
    }

    fs::set_permissions(&token_file, fs::Permissions::from_mode(0o600)).expect("chmod");
    let (out, _) = mcp_session(&env, &mcp_lines(&calls));
    assert_eq!(out[2]["result"]["isError"], false, "{}", out[2]);

    kill_process(run.pid(), Signal::INT).expect("SIGINT");
    assert!(run.finish().0);
}

/// The inodes of the sockets process `pid` has open.
fn socket_inodes(pid: u32) -> Vec<String> {
    fs::read_dir(format!("/proc/{pid}/fd"))
        .expect("fd dir")
        .filter_map(|e| fs::read_link(e.ok()?.path()).ok())
        .filter_map(|l| {
            let l = l.to_string_lossy().into_owned();
            Some(l.strip_prefix("socket:[")?.strip_suffix(']')?.to_owned())
        })
        .collect()
}

/// The inodes of every listening TCP and Unix socket on this machine.
fn listening_inodes() -> Vec<String> {
    let mut found = Vec::new();
    for table in ["/proc/net/tcp", "/proc/net/tcp6"] {
        let text = fs::read_to_string(table).unwrap_or_default();
        for line in text.lines().skip(1) {
            let f: Vec<&str> = line.split_whitespace().collect();
            // State 0A is LISTEN; the inode is the tenth field.
            if f.get(3) == Some(&"0A")
                && let Some(inode) = f.get(9)
            {
                found.push((*inode).to_owned());
            }
        }
    }
    let text = fs::read_to_string("/proc/net/unix").unwrap_or_default();
    for line in text.lines().skip(1) {
        let f: Vec<&str> = line.split_whitespace().collect();
        // Flag __SO_ACCEPTCON (0x10000) marks a listening socket.
        let listening = f
            .get(3)
            .and_then(|flags| u32::from_str_radix(flags, 16).ok())
            .is_some_and(|flags| flags & 0x1_0000 != 0);
        if listening && let Some(inode) = f.get(6) {
            found.push((*inode).to_owned());
        }
    }
    found
}

/// An AI tool's whole session through `odhive mcp`: start an instance,
/// read its last traceback, run a module's tests, read their results and
/// stop it. `odhive mcp` itself never listens on any socket.
#[test]
fn mcp_session_starts_reads_the_traceback_runs_tests_and_stops() {
    use odhive_core::mcp::data::unmark;
    use std::io::Write;

    let Some(pg) = pg::TempPg::start() else {
        eprintln!("no PostgreSQL server binaries: skipped");
        return;
    };
    let env = Env::new();
    let _guard = ServiceGuard(&env);
    let dir = env.project(
        "shop",
        &[("main", 18_987, 18_988, &["--simulate", "traceback"])],
    );
    let src = env.home.join("odoo-src");
    manifest(&src.join("odoo/addons/base"), "{}");
    manifest(&src.join("addons/sale"), "{}");
    manifest(&dir.join("addons/shop_custom"), "{'depends': ['sale']}");
    let socket = pg.socket_dir.to_str().expect("utf-8").to_owned();
    let bin = pg.bin.to_str().expect("utf-8").to_owned();
    let mut p = ProjectConfig::load(&dir).expect("load");
    for (k, v) in [
        ("PGHOST", &socket),
        ("PGPORT", &"5432".to_owned()),
        ("FAKE_PG_BIN", &bin),
        ("FAKE_TEST_MODE", &"pass".to_owned()),
    ] {
        p.env.0.insert(k.into(), v.clone());
    }
    for (k, v) in [
        ("db_host", &socket),
        ("db_port", &"5432".to_owned()),
        ("pg_path", &bin),
    ] {
        p.odoo_options.0.insert(k.into(), v.clone());
    }
    p.save(&dir).expect("save");
    let config = env.home.join(".config/odhive/config.toml");
    let mut text = fs::read_to_string(&config).expect("config");
    text.push_str("\n[mcp]\nlevel = \"run\"\n");
    fs::write(&config, text).expect("write");
    assert!(env.run(&["--port", "18997", "serve"]).status.success());

    let mut child = env
        .cmd(&["mcp"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn odhive mcp");
    let mcp_pid = child.id();
    let mut stdin = child.stdin.take().expect("stdin");
    let mut stdout = BufReader::new(child.stdout.take().expect("stdout")).lines();
    for line in &mcp_lines(&[])[..2] {
        writeln!(stdin, "{line}").expect("write");
    }
    let init: serde_json::Value =
        serde_json::from_str(&stdout.next().expect("line").expect("read")).expect("json");
    assert_eq!(init["id"], 0);
    let mut id = 0;
    let mut call = |tool: &str, args: serde_json::Value| -> serde_json::Value {
        id += 1;
        let line = serde_json::json!({"jsonrpc": "2.0", "id": id, "method": "tools/call",
                                      "params": {"name": tool, "arguments": args}});
        writeln!(stdin, "{line}").expect("write");
        let out: serde_json::Value =
            serde_json::from_str(&stdout.next().expect("line").expect("read")).expect("json");
        assert_eq!(out["id"], id, "{out}");
        assert_eq!(out["result"]["isError"], false, "{tool}: {out}");
        let text = tool_text(&out);
        let data = unmark(&text).unwrap_or_else(|| panic!("{tool}: not marked as data: {text}"));
        serde_json::from_str(data).unwrap_or_else(|e| panic!("{tool}: {e}: {data}"))
    };
    let instance = serde_json::json!({"project": "shop", "instance": "main"});

    // Start.
    call("start_instance", instance.clone());

    // Its last traceback, as the log tool gives it.
    let deadline = Instant::now() + WAIT;
    let traceback = loop {
        let logs = call("read_logs", instance.clone());
        let found = logs.to_string();
        if found.contains("Traceback (most recent call last)") {
            break found;
        }
        assert!(Instant::now() < deadline, "no traceback in the log: {logs}");
        thread::sleep(Duration::from_millis(200));
    };
    assert!(
        traceback.contains("Expected singleton: res.partner(1, 2)"),
        "{traceback}"
    );

    // No listening socket of its own, mid-session.
    let listening = listening_inodes();
    let own = socket_inodes(mcp_pid);
    assert!(
        own.iter().all(|i| !listening.contains(i)),
        "odhive mcp listens: {own:?}"
    );

    // A module's tests, followed through the job to their results.
    let job = call(
        "run_tests",
        serde_json::json!({"project": "shop",
                           "scope": {"kind": "module", "module": "shop_custom"}}),
    );
    let job_id = job["id"]
        .as_u64()
        .unwrap_or_else(|| panic!("no job id: {job}"));
    let deadline = Instant::now() + Duration::from_secs(120);
    let done = loop {
        let now = call("job_status", serde_json::json!({ "job": job_id }));
        if now["state"] != "running" {
            break now;
        }
        assert!(Instant::now() < deadline, "the test run never ended: {now}");
        thread::sleep(Duration::from_millis(200));
    };
    assert_eq!(done["state"], "succeeded", "{done}");
    assert_eq!(done["result"]["kind"], "test_run", "{done}");
    let run_id = done["result"]["run"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("no run id: {done}"))
        .to_owned();
    let results = call(
        "test_results",
        serde_json::json!({"project": "shop", "run": run_id}),
    );
    assert_eq!(results["counts"]["failed"], 0, "{results}");
    assert!(
        results["counts"]["passed"].as_u64().is_some_and(|n| n > 0),
        "{results}"
    );

    // Stop.
    call("stop_instance", instance);
    eventually("the instance stops", || port_free(18_987));
    let status = call("project_status", serde_json::json!({"project": "shop"}));
    assert_eq!(status["instances"][0]["id"], "main", "{status}");
    assert!(
        status["instances"][0]["live"].is_null(),
        "still running: {status}"
    );

    drop(stdin);
    assert!(child.wait().expect("wait").success());
    assert!(env.run(&["quit"]).status.success());
}
