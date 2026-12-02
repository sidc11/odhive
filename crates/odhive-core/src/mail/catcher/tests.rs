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
    let base = free_block(27_100, 10);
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
    let base = free_block(27_200, 10);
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
    let base = free_block(27_300, 10);
    let taken = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, base)).expect("bind");
    let tmp = tempfile::tempdir().expect("tmp");
    let catchers = Catchers::with_first_port(PortRegistry::new(), base);
    let err = catchers
        .ensure(
            "shop",
            tmp.path(),
            &MailSettings {
                port: Some(base),
                ..on()
            },
        )
        .await
        .expect_err("taken");
    assert!(err.to_string().contains("mail catcher of shop"), "{err}");
    assert_eq!(catchers.port("shop").await, None);
    drop(taken);
}
