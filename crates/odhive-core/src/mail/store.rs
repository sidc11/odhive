//! Where caught messages are written: one `.eml` file (`0600`) per message
//! in `<project>/mail/` (`0700`), named `<unix-ms>-<seq>.eml` by the
//! service, never from anything in the message.
//!
//! The envelope is kept in front of the message as `Return-Path` (the
//! `MAIL FROM` path) and one `Delivered-To` per `RCPT TO` path, so Bcc
//! recipients stay visible — the way a mailbox keeps them.

use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use super::listener::MailSink;
use super::smtp::Envelope;

/// Extension of a stored message.
pub const EML_EXT: &str = "eml";
const DIR_MODE: u32 = 0o700;
const FILE_MODE: u32 = 0o600;

/// Writes each message to its own file in one folder.
#[derive(Debug)]
pub struct EmlStore {
    dir: PathBuf,
    seq: AtomicU64,
}

impl EmlStore {
    /// A store in `dir` (made on the first message).
    #[must_use]
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            seq: AtomicU64::new(0),
        }
    }

    /// The folder.
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Writes `message` and returns its file.
    ///
    /// # Errors
    /// The folder or the file could not be made or written; a half-written
    /// file is removed.
    pub fn write(&self, message: &Envelope) -> io::Result<PathBuf> {
        DirBuilder::new()
            .recursive(true)
            .mode(DIR_MODE)
            .create(&self.dir)?;
        // A folder that already existed keeps no group/other access either.
        let meta = fs::symlink_metadata(&self.dir)?;
        if !meta.is_dir() {
            return Err(io::Error::other(format!(
                "{} is not a folder",
                self.dir.display()
            )));
        }
        if meta.permissions().mode() & 0o077 != 0 {
            fs::set_permissions(&self.dir, fs::Permissions::from_mode(DIR_MODE))?;
        }
        let ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis());
        loop {
            let seq = self.seq.fetch_add(1, Ordering::Relaxed);
            let path = self.dir.join(format!("{ms}-{seq}.{EML_EXT}"));
            let file = OpenOptions::new()
                .write(true)
                .create_new(true)
                // `create_new` (O_EXCL) also refuses a link planted at the name.
                .mode(FILE_MODE)
                .open(&path);
            let mut file = match file {
                Ok(f) => f,
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            };
            let written = file
                .write_all(&envelope_headers(message))
                .and_then(|()| file.write_all(&message.data))
                .and_then(|()| file.sync_all());
            return match written {
                Ok(()) => Ok(path),
                Err(e) => {
                    let _ = fs::remove_file(&path);
                    Err(e)
                }
            };
        }
    }
}

impl MailSink for EmlStore {
    fn deliver(&self, message: Envelope) -> io::Result<()> {
        self.write(&message).map(drop)
    }
}

/// `Return-Path` and `Delivered-To` lines for the envelope. Control
/// characters in a path (the SMTP conversation never passes a line break)
/// are dropped.
fn envelope_headers(message: &Envelope) -> Vec<u8> {
    let clean = |s: &str| s.chars().filter(|c| !c.is_control()).collect::<String>();
    let mut out = format!("Return-Path: <{}>\r\n", clean(&message.from));
    for to in &message.to {
        out.push_str(&format!("Delivered-To: {}\r\n", clean(to)));
    }
    out.into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message() -> Envelope {
        Envelope {
            from: "odoo@shop.test".into(),
            to: vec!["a@x.test".into(), "bcc@y.test".into()],
            data: b"Subject: hi\r\n\r\nbody\r\n".to_vec(),
        }
    }

    #[test]
    fn each_message_gets_its_own_private_file() {
        let tmp = tempfile::tempdir().expect("tmp");
        let store = EmlStore::new(tmp.path().join("shop/mail"));
        let a = store.write(&message()).expect("write");
        let b = store.write(&message()).expect("write");
        assert_ne!(a, b);
        assert_eq!(a.extension().and_then(|e| e.to_str()), Some(EML_EXT));
        let text = fs::read_to_string(&a).expect("read");
        assert_eq!(
            text,
            "Return-Path: <odoo@shop.test>\r\nDelivered-To: a@x.test\r\n\
             Delivered-To: bcc@y.test\r\nSubject: hi\r\n\r\nbody\r\n"
        );
        let mode = |p: &Path| fs::metadata(p).expect("meta").permissions().mode() & 0o777;
        assert_eq!(mode(&a), 0o600);
        assert_eq!(mode(store.dir()), 0o700);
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
        assert_eq!(
            fs::metadata(&dir).expect("meta").permissions().mode() & 0o777,
            0o700
        );
        let file = fs::read_dir(&dir)
            .expect("ls")
            .next()
            .expect("one")
            .expect("entry");
        let text = fs::read_to_string(file.path()).expect("read");
        assert!(text.starts_with("Return-Path: <>\r\nDelivered-To: a@x.test\r\n"));
    }

    #[test]
    fn a_file_in_place_of_the_folder_is_an_error() {
        let tmp = tempfile::tempdir().expect("tmp");
        let dir = tmp.path().join("mail");
        fs::write(&dir, "x").expect("file");
        assert!(EmlStore::new(dir).write(&message()).is_err());
    }
}
