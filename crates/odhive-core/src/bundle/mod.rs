//! Debug bundles: a zip a developer can attach to a bug report — the
//! project's `odhive.toml` and `odoo.conf`, chosen instance logs, the
//! PostgreSQL server log and a versions/environment report.
//!
//! Nothing in a bundle is copied as is: every text goes through a
//! [`Redactor`] first. It masks
//! - the secret values the project itself holds (Odoo secrets such as
//!   `admin_passwd` / `db_password`, environment variables with secret-like
//!   names), wherever they appear;
//! - `key = value` / `key: value` / `"key": "value"` pairs whose key looks
//!   secret (`password`, `token`, `secret`, `api_key`, …);
//! - `Bearer …` / `Basic …` credentials, passwords in URLs
//!   (`scheme://user:password@host`) and Odoo password hashes.
//!
//! Odoo's SQL query lines (`odoo.sql_db` at DEBUG) carry parameter values,
//! so instance logs leave them out unless asked ([`instance_log`]).

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::io::{self, Seek, Write};
use std::path::Path;
use std::sync::LazyLock;

use regex::{Captures, Regex};
use zip::write::SimpleFileOptions;

use crate::conf::{self, MASK};
use crate::logs::parse::{Level, header_of};
use crate::logs::{self};
use crate::project::{EnvVars, ProjectConfig};

#[cfg(test)]
mod tests;

/// Lines of one instance's log put in a bundle (newest, across rotated
/// files).
pub const LOG_LINES: usize = 20_000;

/// Logger of Odoo's SQL query lines.
pub const SQL_LOGGER: &str = "odoo.sql_db";

/// Secret values shorter than this are not searched for in free text: a
/// two-letter password would mask every word it appears in. Their own
/// `key = value` places are still masked.
pub const MIN_SECRET_LEN: usize = 4;

/// Parts of a key name that make its value a secret.
const SECRET_NAME_PARTS: &[&str] = &[
    "passw",
    "secret",
    "token",
    "apikey",
    "api_key",
    "api-key",
    "private_key",
    "private-key",
    "access_key",
    "access-key",
    "credential",
    "authorization",
    "session_id",
];

/// Whether a configuration key or variable name holds a secret: one of
/// Odoo's secret options or a name containing `passw`, `secret`, `token`,
/// `api_key`, … (any case).
#[must_use]
pub fn is_secret_name(name: &str) -> bool {
    if conf::is_secret(name) {
        return true;
    }
    let lower = name.to_ascii_lowercase();
    SECRET_NAME_PARTS.iter().any(|p| lower.contains(p))
}

/// `key = value`, `key: value`, `"key": "value"`, `key=value&…` with a
/// secret-looking key. Group 1 = key and separator, 2 = value.
static KEY_VALUE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)(\b[a-z0-9_.-]*(?:passw|secret|token|api[_-]?key|private[_-]key|access[_-]key|credential|authorization|session_id)[a-z0-9_.-]*\b["']?\s*[:=]\s*["']?)((?:(?:bearer|basic|token)\s+)?[^\s"',;&)]+)"#,
    )
    .expect("valid regex")
});

/// `Bearer <token>` / `Basic <credentials>`.
static AUTH_SCHEME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(\b(?:bearer|basic)\s+)([a-z0-9._~+/=-]{8,})").expect("valid regex")
});

/// The password of `scheme://user:password@host`.
static URL_PASSWORD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(\b[a-z][a-z0-9+.-]*://[^\s/:@]+:)([^\s/@]+)(@)").expect("valid regex")
});

/// Odoo's (passlib) password hashes, e.g. `$pbkdf2-sha512$600000$…`.
static PASSWORD_HASH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\$(?:pbkdf2-[a-z0-9]+|2[aby]|argon2id?|scrypt)\$[^\s'\x22,;)]+")
        .expect("valid regex")
});

/// Masks secrets in text put into a bundle (see the module docs).
#[derive(Default)]
pub struct Redactor {
    /// Known secret values, longest first (so a value containing another is
    /// masked whole).
    values: Vec<String>,
}

impl std::fmt::Debug for Redactor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Redactor")
            .field("values", &self.values.len())
            .finish()
    }
}

impl Redactor {
    /// A redactor knowing no secret values yet (patterns only).
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// A redactor knowing the secrets `project` holds: its secret Odoo
    /// options (every section) and its and its instances' environment
    /// variables with secret-like names.
    #[must_use]
    pub fn for_project(project: &ProjectConfig) -> Self {
        let mut r = Self::new();
        let options = std::iter::once(&project.odoo_options).chain(project.odoo_sections.values());
        for opts in options {
            for (k, v) in &opts.0 {
                if is_secret_name(k) {
                    r.add_secret(v);
                }
            }
        }
        let envs = std::iter::once(&project.env).chain(project.instances.iter().map(|i| &i.env));
        for env in envs {
            for (k, v) in &env.0 {
                if is_secret_name(k) {
                    r.add_secret(v);
                }
            }
        }
        r
    }

    /// Masks `value` wherever it appears from now on. Values shorter than
    /// [`MIN_SECRET_LEN`] (after trimming) and Odoo's `False` are ignored.
    pub fn add_secret(&mut self, value: &str) {
        let v = value.trim();
        if v.chars().count() < MIN_SECRET_LEN || v == "False" || v == MASK {
            return;
        }
        if !self.values.iter().any(|x| x == v) {
            self.values.push(v.to_owned());
            self.values
                .sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        }
    }

    /// The secret values of an `odoo.conf` text: those of secret-like keys.
    pub fn add_conf_secrets(&mut self, conf_text: &str) {
        for line in conf_text.lines() {
            if let Some((key, value)) = ini_pair(line)
                && is_secret_name(key)
            {
                self.add_secret(value);
            }
        }
    }

    /// `text` with every secret masked as [`MASK`].
    #[must_use]
    pub fn redact<'a>(&self, text: &'a str) -> Cow<'a, str> {
        let mut out = Cow::Borrowed(text);
        for v in &self.values {
            if out.contains(v.as_str()) {
                out = Cow::Owned(out.replace(v.as_str(), MASK));
            }
        }
        let mask_group2 = |c: &Captures<'_>| format!("{}{MASK}", &c[1]);
        for re in [&*KEY_VALUE, &*AUTH_SCHEME] {
            if let Cow::Owned(s) = re.replace_all(&out, mask_group2) {
                out = Cow::Owned(s);
            }
        }
        if let Cow::Owned(s) =
            URL_PASSWORD.replace_all(&out, |c: &Captures<'_>| format!("{}{MASK}{}", &c[1], &c[3]))
        {
            out = Cow::Owned(s);
        }
        if let Cow::Owned(s) = PASSWORD_HASH.replace_all(&out, MASK) {
            out = Cow::Owned(s);
        }
        out
    }

    /// An `odoo.conf` text with every secret-like key's whole value masked
    /// (values may hold spaces), then [`Self::redact`]ed.
    #[must_use]
    pub fn redact_conf(&self, conf_text: &str) -> String {
        let mut out = String::with_capacity(conf_text.len());
        for line in conf_text.split_inclusive('\n') {
            let body = line.trim_end_matches(['\n', '\r']);
            match ini_pair(body) {
                Some((key, value)) if is_secret_name(key) && !value.is_empty() => {
                    let indent = &body[..body.len() - body.trim_start().len()];
                    out.push_str(indent);
                    out.push_str(key);
                    out.push_str(" = ");
                    out.push_str(MASK);
                    out.push_str(&line[body.len()..]);
                }
                _ => out.push_str(&self.redact(line)),
            }
        }
        out
    }

    /// `odhive.toml` of `project` with secret Odoo options and secret-like
    /// environment variables masked, then [`Self::redact`]ed.
    ///
    /// # Errors
    /// The project cannot be written as TOML.
    pub fn redact_project(
        &self,
        project: &ProjectConfig,
    ) -> Result<String, crate::project::ProjectError> {
        let mut p = project.clone();
        let mask_opts = |opts: &mut conf::OdooOptions| {
            for (k, v) in &mut opts.0 {
                if is_secret_name(k) {
                    MASK.clone_into(v);
                }
            }
        };
        mask_opts(&mut p.odoo_options);
        p.odoo_sections.values_mut().for_each(mask_opts);
        let mask_env = |env: &mut EnvVars| {
            for (k, v) in &mut env.0 {
                if is_secret_name(k) {
                    MASK.clone_into(v);
                }
            }
        };
        mask_env(&mut p.env);
        for i in &mut p.instances {
            mask_env(&mut i.env);
        }
        Ok(self.redact(&p.to_toml()?).into_owned())
    }
}

/// `key = value` of an ini line (`;`/`#` comments and `[section]` lines are
/// not pairs).
fn ini_pair(line: &str) -> Option<(&str, &str)> {
    let t = line.trim_start();
    if t.starts_with([';', '#', '[']) {
        return None;
    }
    let (k, v) = t.split_once('=')?;
    let k = k.trim();
    (!k.is_empty()).then(|| (k, v.trim()))
}

/// What [`instance_log`] read.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct LogText {
    /// The lines kept, `\n`-terminated.
    pub text: String,
    /// Lines read (before leaving SQL lines out).
    pub lines: usize,
    /// SQL query lines left out.
    pub sql_lines_dropped: usize,
}

/// The newest [`LOG_LINES`] lines of `instance`'s log file in `logs_dir`
/// (continuing into rotated files), not redacted. Without `include_sql`,
/// Odoo's SQL query records (logger [`SQL_LOGGER`] at DEBUG, with their
/// continuation lines) are left out. A missing file reads as empty.
///
/// # Errors
/// An invalid instance id or an I/O error.
pub fn instance_log(logs_dir: &Path, instance: &str, include_sql: bool) -> io::Result<LogText> {
    let path = logs::log_path(logs_dir, instance)?;
    let lines = logs::read_tail(&path, LOG_LINES)?;
    Ok(filter_sql(&lines, include_sql))
}

/// `lines` joined, without SQL query records unless `include_sql`.
#[must_use]
pub fn filter_sql(lines: &[String], include_sql: bool) -> LogText {
    let mut out = LogText {
        lines: lines.len(),
        ..LogText::default()
    };
    let mut in_sql = false;
    for line in lines {
        if let Some(h) = header_of(line) {
            in_sql = !include_sql && h.level == Level::Debug && h.logger == SQL_LOGGER;
        }
        if in_sql {
            out.sql_lines_dropped += 1;
        } else {
            out.text.push_str(line);
            out.text.push('\n');
        }
    }
    out
}

/// One file of a bundle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundleFile {
    /// Path inside the zip (`/`-separated, relative, no `..`).
    pub name: String,
    /// Contents (already redacted).
    pub text: String,
}

/// Whether `name` may be a path inside a bundle: relative, `/`-separated
/// parts of letters, digits, `.`, `_`, `-` (no `.`/`..` parts).
#[must_use]
pub fn valid_entry_name(name: &str) -> bool {
    !name.is_empty()
        && name.split('/').all(|part| {
            !part.is_empty()
                && part != "."
                && part != ".."
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        })
}

/// Writes `files` as a deflated zip below the folder `root` (e.g.
/// `odhive-debug-shop`). Entries are written in the order given.
///
/// # Errors
/// An invalid entry name or `root`, a duplicate name, or a write error.
pub fn write_zip<W: Write + Seek>(out: W, root: &str, files: &[BundleFile]) -> io::Result<W> {
    let invalid = |m: String| io::Error::new(io::ErrorKind::InvalidInput, m);
    if root.contains('/') || !valid_entry_name(root) {
        return Err(invalid(format!("invalid bundle folder {root:?}")));
    }
    let mut seen = BTreeSet::new();
    let mut zip = zip::ZipWriter::new(out);
    let options = SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .unix_permissions(0o600);
    for f in files {
        if !valid_entry_name(&f.name) || !seen.insert(f.name.as_str()) {
            return Err(invalid(format!(
                "invalid or repeated bundle entry {:?}",
                f.name
            )));
        }
        zip.start_file(format!("{root}/{}", f.name), options)
            .map_err(io::Error::other)?;
        zip.write_all(f.text.as_bytes())?;
    }
    zip.finish().map_err(io::Error::other)
}

/// One parsed entry as text: `<RFC 3339 time> <pid> <LEVEL> <db|?>
/// <logger>: <message>`, or the message alone for text without a header.
/// Ends with `\n`.
#[must_use]
pub fn entry_text(entry: &crate::logs::parse::Entry) -> String {
    let mut s = match &entry.header {
        Some(h) => format!(
            "{} {} {} {} {}: {}",
            h.timestamp.to_rfc3339(),
            h.pid,
            h.level.as_str(),
            h.db.as_deref().unwrap_or("?"),
            h.logger,
            entry.message
        ),
        None => entry.message.clone(),
    };
    s.push('\n');
    s
}
