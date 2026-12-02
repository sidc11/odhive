use std::os::unix::fs::symlink;

use super::*;

fn message() -> Envelope {
    Envelope {
        from: "odoo@shop.test".into(),
        to: vec!["a@x.test".into(), "bcc@y.test".into()],
        data: b"Subject: hi\r\n\r\nbody\r\n".to_vec(),
    }
}

fn with_subject(subject: &str, body_len: usize) -> Envelope {
    Envelope {
        from: "odoo@shop.test".into(),
        to: vec!["a@x.test".into()],
        data: format!("Subject: {subject}\r\n\r\n{}\r\n", "x".repeat(body_len)).into_bytes(),
    }
}

fn mode(p: &Path) -> u32 {
    fs::metadata(p).expect("meta").permissions().mode() & 0o777
}

fn subjects(store: &EmlStore) -> Vec<String> {
    store
        .list()
        .into_iter()
        .map(|m| m.headline.subject)
        .collect()
}

#[test]
fn each_message_gets_its_own_private_file() {
    let tmp = tempfile::tempdir().expect("tmp");
    let store = EmlStore::new(tmp.path().join("shop/mail"));
    let a = store.write(&message()).expect("write");
    let b = store.write(&message()).expect("write");
    assert_ne!(a.id, b.id);
    let path = store.dir().join(format!("{}.{EML_EXT}", a.id));
    let text = fs::read_to_string(&path).expect("read");
    assert_eq!(
        text,
        "Return-Path: <odoo@shop.test>\r\nDelivered-To: a@x.test\r\n\
         Delivered-To: bcc@y.test\r\nSubject: hi\r\n\r\nbody\r\n"
    );
    assert_eq!(a.size, text.len() as u64);
    assert_eq!(a.headline.subject, "hi");
    assert_eq!(a.headline.envelope_to, ["a@x.test", "bcc@y.test"]);
    assert_eq!(mode(&path), 0o600);
    assert_eq!(mode(store.dir()), 0o700);
    assert_eq!(store.usage(), (2, 2 * a.size));
}

#[test]
fn an_open_folder_is_closed_and_the_null_sender_kept() {
    let tmp = tempfile::tempdir().expect("tmp");
    let dir = tmp.path().join("mail");
    fs::create_dir(&dir).expect("dir");
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).expect("chmod");
    let store = EmlStore::new(dir.clone());
    let mut m = message();
    m.from = String::new();
    m.to = vec!["a\u{7}@x.test".into()];
    store.deliver(m).expect("deliver");
    assert_eq!(mode(&dir), 0o700);
    let id = &store.list()[0].id;
    let raw = store.raw(id).expect("read").expect("there");
    assert!(raw.starts_with(b"Return-Path: <>\r\nDelivered-To: a@x.test\r\n"));
}

#[test]
fn a_file_in_place_of_the_folder_is_an_error() {
    let tmp = tempfile::tempdir().expect("tmp");
    let dir = tmp.path().join("mail");
    fs::write(&dir, "x").expect("file");
    assert!(EmlStore::new(dir.clone()).write(&message()).is_err());
    assert!(EmlStore::open(dir, Retention::default()).is_err());
}

#[test]
fn ids_are_only_what_the_store_writes() {
    assert_eq!(parse_id("1764669600000-0"), Some((1_764_669_600_000, 0)));
    assert_eq!(parse_id("5-12"), Some((5, 12)));
    for bad in [
        "",
        "-",
        "1-",
        "-1",
        "01-1",
        "1-01",
        "+1-1",
        "1-1-1",
        "1_1",
        "../1-1",
        "1-1.eml",
        "1 -1",
        "99999999999999999999-1",
    ] {
        assert_eq!(parse_id(bad), None, "{bad:?}");
    }
    let tmp = tempfile::tempdir().expect("tmp");
    let store = EmlStore::new(tmp.path().join("mail"));
    store.write(&message()).expect("write");
    assert!(store.get("../mail").is_none());
    assert!(store.raw("../../etc/passwd").expect("no error").is_none());
    assert!(!store.delete("x").expect("no error"));
}

#[test]
fn the_index_is_rebuilt_from_the_files_newest_first() {
    let tmp = tempfile::tempdir().expect("tmp");
    let dir = tmp.path().join("mail");
    let store = EmlStore::new(dir.clone());
    for s in ["one", "two", "three"] {
        store.write(&with_subject(s, 1)).expect("write");
    }
    let before = store.list();
    assert_eq!(subjects(&store), ["three", "two", "one"]);
    // Other files, a folder and a link are left alone.
    fs::write(dir.join("notes.txt"), "x").expect("other");
    fs::write(dir.join("01-1.eml"), "Subject: odd\r\n\r\n").expect("odd name");
    fs::create_dir(dir.join("9-9.eml")).expect("folder");
    let outside = tmp.path().join("secret");
    fs::write(&outside, "Subject: secret\r\n\r\n").expect("secret");
    symlink(&outside, dir.join("8-8.eml")).expect("link");
    let reopened = EmlStore::open(dir.clone(), Retention::default()).expect("open");
    assert_eq!(reopened.list(), before);
    assert!(outside.exists() && dir.join("notes.txt").exists());
    // New messages after a reopen sort after the old ones.
    reopened.write(&with_subject("four", 1)).expect("write");
    assert_eq!(subjects(&reopened)[0], "four");
}

#[test]
fn a_missing_folder_is_an_empty_store() {
    let tmp = tempfile::tempdir().expect("tmp");
    let store = EmlStore::open(tmp.path().join("nope"), Retention::default()).expect("open");
    assert!(store.list().is_empty());
    assert_eq!(store.clear().expect("clear"), 0);
    assert!(!tmp.path().join("nope").exists());
}

#[test]
fn delete_one_and_clear_all() {
    let tmp = tempfile::tempdir().expect("tmp");
    let store = EmlStore::new(tmp.path().join("mail"));
    let a = store.write(&with_subject("a", 1)).expect("write");
    let b = store.write(&with_subject("b", 1)).expect("write");
    let c = store.write(&with_subject("c", 1)).expect("write");
    assert!(store.delete(&b.id).expect("delete"));
    assert!(!store.delete(&b.id).expect("again"));
    assert!(store.get(&b.id).is_none());
    assert_eq!(subjects(&store), ["c", "a"]);
    assert_eq!(store.usage(), (2, a.size + c.size));
    // A file removed behind the store's back is simply gone.
    fs::remove_file(store.dir().join(format!("{}.eml", a.id))).expect("rm");
    assert!(store.raw(&a.id).expect("read").is_none());
    assert_eq!(store.clear().expect("clear"), 1);
    assert!(store.list().is_empty());
    assert_eq!(store.usage(), (0, 0));
    assert_eq!(fs::read_dir(store.dir()).expect("ls").count(), 0);
}

#[test]
fn keep_drops_the_oldest() {
    let tmp = tempfile::tempdir().expect("tmp");
    let retention = Retention {
        keep: 2,
        ..Retention::default()
    };
    let store = EmlStore::open(tmp.path().join("mail"), retention).expect("open");
    for s in ["one", "two", "three"] {
        store.write(&with_subject(s, 1)).expect("write");
    }
    assert_eq!(subjects(&store), ["three", "two"]);
    assert_eq!(fs::read_dir(store.dir()).expect("ls").count(), 2);
    assert_eq!(
        store
            .set_retention(Retention {
                keep: 1,
                ..retention
            })
            .expect("set"),
        1
    );
    assert_eq!(subjects(&store), ["three"]);
}

#[test]
fn the_total_size_drops_the_oldest_but_never_the_newest() {
    let tmp = tempfile::tempdir().expect("tmp");
    let store = EmlStore::open(
        tmp.path().join("mail"),
        Retention {
            keep: 100,
            max_total_bytes: 1000,
            max_age: None,
        },
    )
    .expect("open");
    for s in ["a", "b", "c", "d"] {
        store.write(&with_subject(s, 300)).expect("write");
    }
    let (count, total) = store.usage();
    assert!(total <= 1000, "{total}");
    assert_eq!(count, 2);
    assert_eq!(subjects(&store), ["d", "c"]);
    store.write(&with_subject("big", 2000)).expect("write");
    assert_eq!(subjects(&store), ["big"]);
}

#[test]
fn old_messages_go_at_open_and_after_each_write() {
    let tmp = tempfile::tempdir().expect("tmp");
    let dir = tmp.path().join("mail");
    fs::create_dir(&dir).expect("dir");
    fs::write(dir.join("1000-0.eml"), "Subject: ancient\r\n\r\n").expect("old");
    let recent = u64::try_from(now_ms()).expect("ms") - 60_000;
    fs::write(
        dir.join(format!("{recent}-0.eml")),
        "Subject: recent\r\n\r\n",
    )
    .expect("recent");
    let no_age = EmlStore::open(dir.clone(), Retention::default()).expect("open");
    assert_eq!(subjects(&no_age), ["recent", "ancient"]);
    let store = EmlStore::open(
        dir.clone(),
        Retention {
            max_age: Some(DAY),
            ..Retention::default()
        },
    )
    .expect("open");
    assert_eq!(subjects(&store), ["recent"]);
    assert!(!dir.join("1000-0.eml").exists());
    fs::write(dir.join("2000-0.eml"), "Subject: planted\r\n\r\n").expect("old");
    let store = EmlStore::open(dir.clone(), Retention::default()).expect("open");
    store
        .set_retention(Retention {
            max_age: Some(DAY),
            ..Retention::default()
        })
        .expect("set");
    assert_eq!(subjects(&store), ["recent"]);
}

#[test]
fn retention_follows_the_settings() {
    let s = MailSettings {
        keep: 7,
        max_total_mb: 3,
        max_age_days: Some(2),
        ..MailSettings::default()
    };
    assert_eq!(
        Retention::from(&s),
        Retention {
            keep: 7,
            max_total_bytes: 3 * 1024 * 1024,
            max_age: Some(Duration::from_secs(2 * 86_400)),
        }
    );
    assert_eq!(Retention::default().keep, 500);
}
