//! Ports come from 31800–32650: away from the other test files' ranges
//! (tests/manager.rs holds 27000–29500, tests/reload.rs 31100–31700) and
//! below the Linux ephemeral range (32768–60999). Test processes run side
//! by side, so two files scanning the same block can take each other's
//! ports between the probe and the bind.

use std::io::{BufRead, BufReader, Write};
use std::net::{Ipv4Addr, TcpStream};

use super::*;
use crate::ports::is_free;

fn free_block(base: u16, len: u16) -> u16 {
    let mut start = base;
    while start < base + 250 {
        match (start..start + len).find(|p| !is_free(*p).expect("probe")) {
            None => return start,
            Some(busy) => start = busy + 1,
        }
    }
    panic!("no {len} free ports near {base}");
}

fn on() -> MailSettings {
    MailSettings {
        catch: true,
        ..MailSettings::default()
    }
}

/// Sends one message over plain SMTP (blocking; run on the blocking pool).
fn send(port: u16) -> Vec<String> {
    let s = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).expect("connect");
    let mut rd = BufReader::new(s.try_clone().expect("clone"));
    let mut wr = s;
    let mut replies = Vec::new();
    let mut line = String::new();
    rd.read_line(&mut line).expect("greeting");
    for cmd in [
        "HELO odoo\r\n",
        "MAIL FROM:<odoo@shop.test>\r\n",
        "RCPT TO:<a@x.test>\r\n",
        "DATA\r\n",
        "Subject: hi\r\n\r\nbody\r\n.\r\n",
        "QUIT\r\n",
    ] {
        wr.write_all(cmd.as_bytes()).expect("write");
        line.clear();
        rd.read_line(&mut line).expect("reply");
        replies.push(line.trim_end().to_owned());
    }
    replies
}

#[tokio::test]
async fn a_project_with_the_catcher_on_gets_a_listener_that_keeps_mail() {
    let base = free_block(31_800, 10);
    let tmp = tempfile::tempdir().expect("tmp");
    let catchers = Catchers::with_first_port(PortRegistry::new(), base);
    assert_eq!(
        catchers
            .ensure("shop", tmp.path(), &MailSettings::default())
            .await
            .expect("off"),
        None
    );
    let port = catchers
        .ensure("shop", tmp.path(), &on())
        .await
        .expect("on")
        .expect("port");
    assert_eq!(port, base);
    assert_eq!(catchers.port("shop").await, Some(port));
    // Same settings: the same listener.
    assert_eq!(
        catchers
            .ensure("shop", tmp.path(), &on())
            .await
            .expect("again"),
        Some(port)
    );

    let replies = tokio::task::spawn_blocking(move || send(port))
        .await
        .expect("send");
    assert!(replies[4].starts_with("250"), "{replies:?}");
    let files: Vec<_> = std::fs::read_dir(mail_dir(tmp.path()))
        .expect("store")
        .collect();
    assert_eq!(files.len(), 1);

    // Turned off: stopped and the port is free again.
    assert_eq!(
        catchers
            .ensure("shop", tmp.path(), &MailSettings::default())
            .await
            .expect("off"),
        None
    );
    assert_eq!(catchers.port("shop").await, None);
    assert!(TcpStream::connect((Ipv4Addr::LOCALHOST, port)).is_err());
}

#[tokio::test]
async fn changed_settings_restart_on_the_same_port_and_projects_get_their_own() {
    let base = free_block(31_900, 10);
    let tmp = tempfile::tempdir().expect("tmp");
    let catchers = Catchers::with_first_port(PortRegistry::new(), base);
    let shop = catchers
        .ensure("shop", &tmp.path().join("shop"), &on())
        .await
        .expect("shop")
        .expect("port");
    let other = catchers
        .ensure("crm", &tmp.path().join("crm"), &on())
        .await
        .expect("crm")
        .expect("port");
    assert_ne!(shop, other);

    let bigger = MailSettings {
        max_message_mb: 20,
        ..on()
    };
    let again = catchers
        .ensure("shop", &tmp.path().join("shop"), &bigger)
        .await
        .expect("restart")
        .expect("port");
    assert_eq!(again, shop);

    let pinned_port = free_block(base + 20, 1);
    let pinned = MailSettings {
        port: Some(pinned_port),
        ..on()
    };
    assert_eq!(
        catchers
            .ensure("shop", &tmp.path().join("shop"), &pinned)
            .await
            .expect("pinned"),
        Some(pinned_port)
    );

    catchers.stop_all().await;
    assert_eq!(catchers.port("crm").await, None);
    assert!(is_free(other).expect("probe"));
}

#[tokio::test]
async fn a_taken_pinned_port_is_an_error_and_nothing_runs() {
    let base = free_block(32_000, 10);
    // The port the system hands out is held from the start: probing a
    // port free and binding it later can lose it to a test running in
    // another process (CI run 47670224073).
    let taken = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind");
    let pinned = taken.local_addr().expect("addr").port();
    let tmp = tempfile::tempdir().expect("tmp");
    let catchers = Catchers::with_first_port(PortRegistry::new(), base);
    let err = catchers
        .ensure(
            "shop",
            tmp.path(),
            &MailSettings {
                port: Some(pinned),
                ..on()
            },
        )
        .await
        .expect_err("taken");
    assert!(err.to_string().contains("mail catcher of shop"), "{err}");
    assert_eq!(catchers.port("shop").await, None);
    drop(taken);
}

#[tokio::test]
async fn the_running_store_indexes_caught_mail_and_a_restart_applies_new_limits() {
    let base = free_block(32_100, 10);
    let tmp = tempfile::tempdir().expect("tmp");
    let catchers = Catchers::with_first_port(PortRegistry::new(), base);
    assert!(catchers.store("shop").await.is_none());
    let port = catchers
        .ensure("shop", tmp.path(), &on())
        .await
        .expect("on")
        .expect("port");
    for _ in 0..3 {
        let replies = tokio::task::spawn_blocking(move || send(port))
            .await
            .expect("send");
        assert!(replies[4].starts_with("250"), "{replies:?}");
    }
    let store = catchers.store("shop").await.expect("store");
    let list = store.list();
    assert_eq!(list.len(), 3);
    assert_eq!(list[0].headline.subject, "hi");
    assert_eq!(list[0].headline.envelope_to, ["a@x.test"]);

    // New limits: the store is opened again from the files and pruned.
    let keep_one = MailSettings { keep: 1, ..on() };
    catchers
        .ensure("shop", tmp.path(), &keep_one)
        .await
        .expect("restart");
    let store = catchers.store("shop").await.expect("store");
    assert_eq!(store.list(), vec![list[0].clone()]);
    assert_eq!(
        std::fs::read_dir(mail_dir(tmp.path())).expect("ls").count(),
        1
    );
    catchers.stop("shop").await;
    assert!(catchers.store("shop").await.is_none());
}

#[tokio::test]
async fn caught_mail_is_published_and_the_inbox_stays_readable_with_the_catcher_off() {
    let base = free_block(32_200, 10);
    let tmp = tempfile::tempdir().expect("tmp");
    let catchers = Catchers::with_first_port(PortRegistry::new(), base);

    // Off and never on: an empty inbox, opened on demand.
    let store = catchers
        .open("shop", tmp.path(), &MailSettings::default())
        .await
        .expect("open");
    assert!(store.list().is_empty());

    let mut events = catchers.subscribe();
    let port = catchers
        .ensure("shop", tmp.path(), &on())
        .await
        .expect("on")
        .expect("port");
    // The idle store became the running one.
    let running = catchers
        .open("shop", tmp.path(), &on())
        .await
        .expect("open");
    assert!(Arc::ptr_eq(&store, &running));
    tokio::task::spawn_blocking(move || send(port))
        .await
        .expect("send");
    let Some(crate::events::Delivery::Event(MailEvent::Caught { project, mail })) =
        events.recv().await
    else {
        panic!("no caught event");
    };
    assert_eq!(project, "shop");
    assert_eq!(mail.headline.subject, "hi");
    assert_eq!(running.list(), vec![mail.clone()]);

    // Off: no listener, the same mail still there; new limits apply.
    assert_eq!(
        catchers
            .ensure("shop", tmp.path(), &MailSettings::default())
            .await
            .expect("off"),
        None
    );
    let idle = catchers
        .open("shop", tmp.path(), &MailSettings::default())
        .await
        .expect("open");
    assert_eq!(idle.get(&mail.id), Some(mail.clone()));

    // A deleted project lets go of it; a fresh open reads the folder again.
    catchers.stop("shop").await;
    let again = catchers
        .open("shop", tmp.path(), &MailSettings::default())
        .await
        .expect("open");
    assert!(!Arc::ptr_eq(&idle, &again));
    assert_eq!(again.list(), vec![mail]);
}

#[tokio::test]
async fn container_reach_is_kept_across_restarts_and_dropped_with_the_project() {
    use crate::mail::gateway::{ContainerReach, Subnet};
    let base = free_block(32_300, 10);
    let tmp = tempfile::tempdir().expect("tmp");
    let catchers = Catchers::with_first_port(PortRegistry::new(), base);
    let reach = ContainerReach {
        // TEST-NET-2: on no interface here, so nothing is bound; the
        // catcher keeps working on loopback.
        binds: vec![Ipv4Addr::new(198, 51, 100, 7)],
        peers: vec![Subnet::parse("198.51.100.0/24").expect("subnet")],
        socket: None,
    };
    // Off: remembered, nothing listened on.
    assert!(catchers.reach_containers("shop", &reach).await.is_empty());
    let port = catchers
        .ensure("shop", tmp.path(), &on())
        .await
        .expect("on")
        .expect("port");
    assert!(catchers.reach_containers("shop", &reach).await.is_empty());
    assert_eq!(
        catchers.reach.lock().await.get("shop"),
        Some(&reach),
        "asked twice, kept once"
    );
    // A restart (new limits) applies it again and still serves loopback.
    let mut bigger = on();
    bigger.keep += 1;
    let again = catchers
        .ensure("shop", tmp.path(), &bigger)
        .await
        .expect("restart")
        .expect("port");
    assert_eq!(again, port);
    let replies = tokio::task::spawn_blocking(move || send(port))
        .await
        .expect("send");
    assert!(replies[4].starts_with("250"), "{replies:?}");
    catchers.stop("shop").await;
    assert!(catchers.reach.lock().await.get("shop").is_none());
}

#[tokio::test]
async fn a_rootless_reach_listens_on_the_socket_across_restarts() {
    use crate::mail::gateway::{ContainerReach, MAIL_SOCKET};
    let base = free_block(32_400, 10);
    let tmp = tempfile::tempdir().expect("tmp");
    let path = tmp.path().join(MAIL_SOCKET);
    let catchers = Catchers::with_first_port(PortRegistry::new(), base);
    let reach = ContainerReach {
        socket: Some(path.clone()),
        ..ContainerReach::default()
    };
    // Asked before the catcher runs: applied when it starts.
    catchers.reach_containers("shop", &reach).await;
    assert_eq!(catchers.socket("shop").await, None);
    catchers
        .ensure("shop", tmp.path(), &on())
        .await
        .expect("on")
        .expect("port");
    assert_eq!(catchers.socket("shop").await, Some(path.clone()));
    // A restart closes the old socket and listens on it again.
    let mut bigger = on();
    bigger.keep += 1;
    catchers
        .ensure("shop", tmp.path(), &bigger)
        .await
        .expect("restart")
        .expect("port");
    assert_eq!(catchers.socket("shop").await, Some(path.clone()));
    assert!(std::os::unix::net::UnixStream::connect(&path).is_ok());
    catchers.stop("shop").await;
    assert!(!path.exists(), "removed with the catcher");
}
