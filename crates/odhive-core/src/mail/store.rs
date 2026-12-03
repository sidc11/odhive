//! Where caught messages are kept: one `.eml` file (`0600`) per message in
//! `<project>/mail/` (`0700`), named `<unix-ms>-<seq>.eml` by the service,
//! never from anything in the message.
//!
//! The envelope is kept in front of the message as `Return-Path` (the
//! `MAIL FROM` path) and one `Delivered-To` per `RCPT TO` path, so Bcc
//! recipients stay visible — the way a mailbox keeps them.
//!
//! An index of every message ([`StoredMail`]: id, time, size, headline) is
//! kept in memory, rebuilt from the files when the store is opened. The
//! [`Retention`] limits run when the store is opened and after each new
//! message: older than `max_age` first, then the oldest past `keep`, then the
//! oldest while the folder is bigger than `max_total_bytes` (the newest
//! message always stays).

use std::collections::BTreeMap;
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Serialize;

use super::MailSettings;
use super::listener::MailSink;
use super::parse::{self, Headline};
use super::smtp::Envelope;

/// Extension of a stored message.
pub const EML_EXT: &str = "eml";
const DIR_MODE: u32 = 0o700;
const FILE_MODE: u32 = 0o600;
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// One message in the index.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct StoredMail {
    /// `<unix-ms>-<seq>`, the file name without `.eml`.
    pub id: String,
    /// When it was caught, Unix milliseconds.
    pub received_ms: u64,
    /// File size in bytes.
    pub size: u64,
    /// Headers and preview.
    #[serde(flatten)]
    pub headline: Headline,
}

/// What a store keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Retention {
    /// Newest messages kept.
    pub keep: usize,
    /// Largest total size of the folder in bytes.
    pub max_total_bytes: u64,
    /// Messages older than this are dropped.
    pub max_age: Option<Duration>,
}

impl From<&MailSettings> for Retention {
    fn from(s: &MailSettings) -> Self {
        Self {
            keep: s.keep as usize,
            max_total_bytes: s.max_total_bytes(),
            max_age: s.max_age_days.map(|d| DAY * d),
        }
    }
}

impl Default for Retention {
    fn default() -> Self {
        Self::from(&MailSettings::default())
    }
}

/// Splits a message id into its sort key; only the exact form the store
/// writes (`<digits>-<digits>`, no leading zeros) is an id, so an id from a
/// request can never name anything but a message file.
#[must_use]
pub fn parse_id(id: &str) -> Option<(u64, u64)> {
    let (ms, seq) = id.split_once('-')?;
    let num = |s: &str| -> Option<u64> {
        if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let n: u64 = s.parse().ok()?;
        (n.to_string() == s).then_some(n)
    };
    Some((num(ms)?, num(seq)?))
}

type Key = (u64, u64);

#[derive(Debug, Default)]
struct Index {
    mails: BTreeMap<Key, StoredMail>,
    total: u64,
}

impl Index {
    fn insert(&mut self, key: Key, mail: StoredMail) {
        self.total += mail.size;
        if let Some(old) = self.mails.insert(key, mail) {
            self.total -= old.size;
        }
    }

    fn remove(&mut self, key: Key) -> Option<StoredMail> {
        let mail = self.mails.remove(&key)?;
        self.total -= mail.size;
        Some(mail)
    }
}

/// One project's caught messages.
#[derive(Debug)]
pub struct EmlStore {
    dir: PathBuf,
    seq: AtomicU64,
    retention: Mutex<Retention>,
    index: Mutex<Index>,
}

impl EmlStore {
    /// An empty store in `dir` (made on the first message), without reading
    /// what is already there; see [`EmlStore::open`].
    #[must_use]
    pub fn new(dir: PathBuf) -> Self {
        Self::with_retention(dir, Retention::default())
    }

    fn with_retention(dir: PathBuf, retention: Retention) -> Self {
        Self {
            dir,
            seq: AtomicU64::new(0),
            retention: Mutex::new(retention),
            index: Mutex::default(),
        }
    }

    /// Opens the store in `dir`: reads every message file into the index
    /// (other files are left alone) and applies `retention`. A missing
    /// folder is an empty store.
    ///
    /// # Errors
    /// The folder exists but cannot be read, or is not a folder.
    pub fn open(dir: PathBuf, retention: Retention) -> io::Result<Self> {
        let store = Self::with_retention(dir, retention);
        let entries = match fs::read_dir(&store.dir) {
            Ok(e) => e,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(store),
            Err(e) => return Err(e),
        };
        {
            let mut index = store.lock();
            for entry in entries {
                let entry = entry?;
                let name = entry.file_name();
                let Some(id) = name
                    .to_str()
                    .and_then(|n| n.strip_suffix(&format!(".{EML_EXT}")))
                else {
                    continue;
                };
                let Some(key) = parse_id(id) else { continue };
                let raw = match read_message(&entry.path()) {
                    Ok(raw) => raw,
                    Err(e) => {
                        tracing::warn!(file = %entry.path().display(), error = %e, "caught mail left out");
                        continue;
                    }
                };
                index.insert(key, stored(id, key, &raw));
            }
            // New names carry on after the highest sequence number, so a
            // message caught in the same millisecond as one already on disk
            // still sorts after it.
            let next = index
                .mails
                .keys()
                .map(|&(_, seq)| seq.saturating_add(1))
                .max()
                .unwrap_or(0);
            store.seq.store(next, Ordering::Relaxed);
        }
        store.prune()?;
        Ok(store)
    }

    /// The folder.
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn lock(&self) -> MutexGuard<'_, Index> {
        self.index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn retention(&self) -> Retention {
        *self
            .retention
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Changes the limits and applies them.
    ///
    /// # Errors
    /// A message file could not be removed.
    pub fn set_retention(&self, retention: Retention) -> io::Result<usize> {
        *self
            .retention
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = retention;
        self.prune()
    }

    /// Writes `message`, adds it to the index, applies the limits and
    /// returns it.
    ///
    /// # Errors
    /// The folder or the file could not be made or written; a half-written
    /// file is removed.
    pub fn write(&self, message: &Envelope) -> io::Result<StoredMail> {
        self.ensure_dir()?;
        let mut raw = envelope_headers(message);
        raw.extend_from_slice(&message.data);
        let ms = u64::try_from(now_ms()).unwrap_or(u64::MAX);
        let mut index = self.lock();
        loop {
            let seq = self.seq.fetch_add(1, Ordering::Relaxed);
            let id = format!("{ms}-{seq}");
            let path = self.path((ms, seq));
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
            if let Err(e) = file.write_all(&raw).and_then(|()| file.sync_all()) {
                let _ = fs::remove_file(&path);
                return Err(e);
            }
            let mail = stored(&id, (ms, seq), &raw);
            index.insert((ms, seq), mail.clone());
            drop(index);
            self.prune()?;
            return Ok(mail);
        }
    }

    fn ensure_dir(&self) -> io::Result<()> {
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
        Ok(())
    }

    fn path(&self, (ms, seq): Key) -> PathBuf {
        self.dir.join(format!("{ms}-{seq}.{EML_EXT}"))
    }

    /// Every message, newest first.
    #[must_use]
    pub fn list(&self) -> Vec<StoredMail> {
        self.lock().mails.values().rev().cloned().collect()
    }

    /// Number of messages and their total size in bytes.
    #[must_use]
    pub fn usage(&self) -> (usize, u64) {
        let index = self.lock();
        (index.mails.len(), index.total)
    }

    /// The index entry of message `id`.
    #[must_use]
    pub fn get(&self, id: &str) -> Option<StoredMail> {
        let key = parse_id(id)?;
        self.lock().mails.get(&key).cloned()
    }

    /// The stored bytes of message `id` (envelope headers included);
    /// `None` when there is no such message.
    ///
    /// # Errors
    /// The file is in the index but could not be read.
    pub fn raw(&self, id: &str) -> io::Result<Option<Vec<u8>>> {
        let Some(key) = parse_id(id) else {
            return Ok(None);
        };
        if !self.lock().mails.contains_key(&key) {
            return Ok(None);
        }
        match read_message(&self.path(key)) {
            Ok(raw) => Ok(Some(raw)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                // Removed behind the store's back.
                self.lock().remove(key);
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }

    /// Deletes message `id`; `false` when there was no such message.
    ///
    /// # Errors
    /// The file could not be removed (it stays in the index then).
    pub fn delete(&self, id: &str) -> io::Result<bool> {
        let Some(key) = parse_id(id) else {
            return Ok(false);
        };
        let mut index = self.lock();
        if !index.mails.contains_key(&key) {
            return Ok(false);
        }
        self.remove_file(&mut index, key)?;
        Ok(true)
    }

    /// Deletes every message and returns how many there were.
    ///
    /// # Errors
    /// A file could not be removed; the ones before it are gone.
    pub fn clear(&self) -> io::Result<usize> {
        let mut index = self.lock();
        let keys: Vec<Key> = index.mails.keys().copied().collect();
        for &key in &keys {
            self.remove_file(&mut index, key)?;
        }
        Ok(keys.len())
    }

    fn remove_file(&self, index: &mut Index, key: Key) -> io::Result<()> {
        match fs::remove_file(self.path(key)) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        index.remove(key);
        Ok(())
    }

    /// Applies the limits now and returns how many messages were dropped.
    ///
    /// # Errors
    /// A file could not be removed.
    pub fn prune(&self) -> io::Result<usize> {
        let retention = self.retention();
        let mut index = self.lock();
        let mut dropped = 0;
        if let Some(age) = retention.max_age {
            let cutoff = u64::try_from(now_ms().saturating_sub(age.as_millis())).unwrap_or(0);
            let old: Vec<Key> = index
                .mails
                .iter()
                .take_while(|(_, m)| m.received_ms < cutoff)
                .map(|(k, _)| *k)
                .collect();
            for key in old {
                self.remove_file(&mut index, key)?;
                dropped += 1;
            }
        }
        while index.mails.len() > retention.keep.max(1)
            || (index.mails.len() > 1 && index.total > retention.max_total_bytes)
        {
            let Some(&oldest) = index.mails.keys().next() else {
                break;
            };
            self.remove_file(&mut index, oldest)?;
            dropped += 1;
        }
        if dropped > 0 {
            tracing::debug!(dir = %self.dir.display(), dropped, "caught mail pruned");
        }
        Ok(dropped)
    }
}

impl MailSink for EmlStore {
    fn deliver(&self, message: Envelope) -> io::Result<()> {
        self.write(&message).map(drop)
    }
}

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis())
}

fn stored(id: &str, (ms, _): Key, raw: &[u8]) -> StoredMail {
    StoredMail {
        id: id.to_owned(),
        received_ms: ms,
        size: raw.len() as u64,
        headline: parse::headline(raw),
    }
}

/// Reads a message file, refusing anything but a plain file (a link put in
/// the folder is never followed).
fn read_message(path: &Path) -> io::Result<Vec<u8>> {
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("not a file"));
    }
    let mut raw = Vec::new();
    file.read_to_end(&mut raw)?;
    Ok(raw)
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
mod tests;
