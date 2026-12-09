//! Project presets (M21): one file that describes how a project is set up,
//! so a teammate gets the same setup without copying anyone's machine.
//!
//! This module holds the decisions of task 21.1 as code, so export (21.2),
//! import (21.3), the wizard (21.4) and repository detection (21.5) build on
//! one place:
//!
//! - **File format:** TOML, file name [`PRESET_FILE`]
//!   (`odhive-preset.toml`), with `format = 1` ([`PRESET_FORMAT`]). A file
//!   with another format version is refused with its own error
//!   ([`PresetError::Format`]) before anything else is read, so an older
//!   OdHive says "upgrade" instead of a confusing field error.
//! - **What goes in** ([`Preset`]):
//!   - `[odoo]`: the Odoo version (19 or 20), Community or Enterprise, and
//!     where Odoo runs (`native` on this machine or in a `container`, M18).
//!     Never the Enterprise source itself: an Enterprise preset needs the
//!     teammate's own Enterprise source.
//!   - `python`: the Python `major.minor` (`3.12`), never an interpreter
//!     path; not allowed when Odoo runs in a container (it brings its own).
//!   - `[postgres]`: PostgreSQL on this machine (`local`) or an OdHive
//!     container with its major version (M16).
//!   - `[[repos]]`: the addons repositories, each a folder name inside the
//!     project, a git URL (`https://` or ssh only, never credentials, a
//!     query, a local path, `file://` or a loopback host, IPv4 only in its
//!     plain dotted form) and a branch.
//!   - `[options]` and `[sections.<name>]`: `odoo.conf` options minus
//!     secrets, paths and what belongs to one machine ([`exclusion`]).
//!   - `[dev]`: the Smart Reload mode and whether the mail catcher is on.
//! - **What never goes in:** passwords, tokens, `admin_passwd`, keys whose
//!   name looks like a secret, absolute or home paths (as option values,
//!   for `python`, for addons paths), connection settings of this machine's
//!   PostgreSQL (`db_host`, `db_port`, `db_user`), where Odoo listens or
//!   sends its logs and reports ([`REACH_KEYS`]), options OdHive sets
//!   itself, environment variables, instances' ports and databases, feature
//!   branches and database contents. Export drops these ([`exclusion`]
//!   tells it which); import refuses a file that has them, it does not
//!   silently drop them, so a hand-edited preset cannot smuggle a secret
//!   into a teammate's project unnoticed.
//! - **Not in format 1:** a default safety level (M17). Projects do not
//!   store one; every restore asks, with Neutralize preselected. A preset
//!   cannot lower that.
//! - **Untrusted input:** [`parse`] is strict. The file is at most
//!   [`MAX_PRESET_BYTES`], unknown keys are refused at every level, every
//!   string is checked ([`Preset::validate`]) and lists are bounded. Option
//!   names are checked for form here; import (21.3) also checks them
//!   against the option schema of the Odoo it sets up. A preset names no
//!   scripts, hooks, commands, packages or images, and nothing it names
//!   runs before the developer confirms the review screen (21.3).
//! - **Where presets live:** a file anywhere, or committed in an addons
//!   repository as [`REPO_PRESET_PATH`] (`.odhive/preset.toml`), which
//!   OdHive offers when that repository is registered or cloned (21.5).

use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::conf;
use crate::config::Edition;
use crate::container::postgres::IMAGES as PG_IMAGES;
use crate::feature::validate_branch;
use crate::names::validate_project_name;
use crate::project::ReloadMode;
use crate::schema::SECRET_KEYS;
use crate::version::OdooVersion;

pub mod export;
pub mod import;
pub mod repo;
pub mod review;

#[cfg(test)]
mod tests;

/// Format version written by this build.
pub const PRESET_FORMAT: u32 = 1;
/// Default file name of an exported preset.
pub const PRESET_FILE: &str = "odhive-preset.toml";
/// Where a preset committed in an addons repository lives, relative to the
/// repository's root.
pub const REPO_PRESET_PATH: &str = ".odhive/preset.toml";
/// Larger files are refused before they are parsed.
pub const MAX_PRESET_BYTES: usize = 64 * 1024;
/// Most addons repositories in one preset.
pub const MAX_REPOS: usize = 32;
/// Most `odoo.conf` options, over `[options]` and every section.
pub const MAX_OPTIONS: usize = 400;
/// Most extra `odoo.conf` sections.
pub const MAX_SECTIONS: usize = 32;
/// Longest option value.
pub const MAX_VALUE_LEN: usize = 1024;
/// Longest repository URL.
pub const MAX_URL_LEN: usize = 512;
/// Longest repository folder name.
pub const MAX_REPO_NAME_LEN: usize = 64;
/// Longest description, in characters.
pub const MAX_DESCRIPTION_CHARS: usize = 500;

/// `odoo.conf` options whose value is a file or folder on one machine.
pub const PATH_KEYS: &[&str] = &[
    "addons_path",
    "config",
    "data_dir",
    "geoip_city_db",
    "geoip_country_db",
    "geoip_database",
    "logfile",
    "pidfile",
    "pre_upgrade_scripts",
    "screencasts",
    "screenshots",
    "smtp_ssl_certificate_filename",
    "smtp_ssl_private_key_filename",
    "upgrade_path",
];

/// `odoo.conf` options that describe one machine's PostgreSQL or a person's
/// mail login, not the project.
pub const MACHINE_KEYS: &[&str] = &[
    "db_host",
    "db_port",
    "db_user",
    "db_replica_host",
    "db_replica_port",
    "smtp_user",
];

/// `odoo.conf` options that decide which other machines this machine's
/// Odoo answers or sends its data to: the interface it listens on (`0.0.0.0`
/// opens a development Odoo, with Odoo's default master password, to the
/// network), the database its log records are written to (a
/// `postgresql://` URI reaches any server) and where its weekly
/// publisher-warranty report goes. A preset cannot set them: a teammate's
/// project stays on their machine unless they change it themselves.
pub const REACH_KEYS: &[&str] = &["http_interface", "log_db", "publisher_warranty_url"];

/// Parts of an option name that mark it as a secret, beyond [`SECRET_KEYS`]
/// (third-party sections name theirs freely).
pub const SECRET_KEY_PARTS: &[&str] = &[
    "passw",
    "pwd",
    "secret",
    "token",
    "api_key",
    "apikey",
    "private",
    "credential",
];

/// Folder names a repository may not take: the project's own folders.
pub const RESERVED_REPO_NAMES: &[&str] = &["data", "logs", "backups", "mail", "venv"];

/// Errors returned while reading, checking or writing a preset.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum PresetError {
    /// The file is larger than [`MAX_PRESET_BYTES`].
    #[error("the preset is {0} bytes; a preset is at most {MAX_PRESET_BYTES} bytes")]
    TooLarge(usize),
    /// Not TOML, or not a preset (unknown keys included).
    #[error("not a valid preset: {0}")]
    Parse(String),
    /// A format version this build does not read.
    #[error(
        "preset format {0} is not supported (this OdHive reads format {PRESET_FORMAT}); upgrade OdHive"
    )]
    Format(u32),
    /// A field holds a value that is refused.
    #[error("{field}: {reason}")]
    Invalid {
        /// The field, e.g. `repos[0].url` or `options.db_password`.
        field: String,
        /// Why it was refused.
        reason: String,
    },
    /// The preset could not be written.
    #[error("could not write the preset: {0}")]
    Serialize(String),
}

fn invalid(field: impl Into<String>, reason: impl Into<String>) -> PresetError {
    PresetError::Invalid {
        field: field.into(),
        reason: reason.into(),
    }
}

/// Where the project's Odoo runs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum OdooRun {
    /// On this machine with the project's own venv.
    #[default]
    Native,
    /// In a container OdHive manages (M18).
    Container,
}

/// Which PostgreSQL the project uses.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum PostgresRun {
    /// PostgreSQL on this machine.
    #[default]
    Local,
    /// An OdHive PostgreSQL container (M16).
    Container,
}

/// The `[odoo]` table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PresetOdoo {
    /// Odoo series (`19.0`, `20.0`, `saas~19.2`); only 19 and 20 parse.
    pub version: OdooVersion,
    /// Community, or Community plus Enterprise.
    pub edition: Edition,
    /// Where Odoo runs.
    #[serde(default)]
    pub run: OdooRun,
}

/// The `[postgres]` table.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PresetPostgres {
    /// This machine's PostgreSQL or an OdHive container.
    #[serde(default)]
    pub run: PostgresRun,
    /// PostgreSQL major version of the container; only with `container`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub major: Option<u16>,
}

impl PresetPostgres {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// One `[[repos]]` entry: an addons repository cloned into the project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PresetRepo {
    /// Folder inside the project the repository is cloned into; it becomes
    /// one of the project's addons paths.
    pub name: String,
    /// Clone URL: `https://host/path` or ssh (`ssh://user@host/path`,
    /// `user@host:path`).
    pub url: String,
    /// Branch checked out after the clone.
    pub branch: String,
}

/// The `[dev]` table: how the project behaves while developing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PresetDev {
    /// Smart Reload mode of every instance.
    #[serde(default)]
    pub reload: ReloadMode,
    /// Whether the mail catcher is on.
    #[serde(default)]
    pub mail_catcher: bool,
}

impl PresetDev {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// Contents of a preset file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Preset {
    /// Format version, see [`PRESET_FORMAT`].
    pub format: u32,
    /// Suggested project name; the developer can change it on import.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Plain text shown on the review screen (never rendered as HTML).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Python `major.minor`; `None` = the one OdHive picks for the Odoo
    /// version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub python: Option<String>,
    /// Odoo version, edition and run mode.
    pub odoo: PresetOdoo,
    /// PostgreSQL.
    #[serde(default, skip_serializing_if = "PresetPostgres::is_default")]
    pub postgres: PresetPostgres,
    /// Reload mode and mail catcher.
    #[serde(default, skip_serializing_if = "PresetDev::is_default")]
    pub dev: PresetDev,
    /// Addons repositories, in addons path order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repos: Vec<PresetRepo>,
    /// `odoo.conf` `[options]`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub options: BTreeMap<String, String>,
    /// Extra `odoo.conf` sections read by third-party modules.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub sections: BTreeMap<String, BTreeMap<String, String>>,
}

impl Preset {
    /// A preset of the current format for `version` and `edition`, with
    /// everything else at its default.
    #[must_use]
    pub fn new(version: OdooVersion, edition: Edition) -> Self {
        Self {
            format: PRESET_FORMAT,
            name: None,
            description: None,
            python: None,
            odoo: PresetOdoo {
                version,
                edition,
                run: OdooRun::Native,
            },
            postgres: PresetPostgres::default(),
            dev: PresetDev::default(),
            repos: Vec::new(),
            options: BTreeMap::new(),
            sections: BTreeMap::new(),
        }
    }

    /// Checks every field; see the module documentation for the rules.
    ///
    /// # Errors
    /// The first refused field, as [`PresetError::Format`] or
    /// [`PresetError::Invalid`].
    pub fn validate(&self) -> Result<(), PresetError> {
        if self.format != PRESET_FORMAT {
            return Err(PresetError::Format(self.format));
        }
        if let Some(name) = &self.name {
            validate_project_name(name).map_err(|e| invalid("name", e.to_string()))?;
        }
        if let Some(text) = &self.description {
            validate_description(text)?;
        }
        if let Some(python) = &self.python {
            if self.odoo.run == OdooRun::Container {
                return Err(invalid(
                    "python",
                    "Odoo runs in a container, which brings its own Python; remove python",
                ));
            }
            validate_python(python)?;
        }
        self.validate_postgres()?;
        self.validate_repos()?;
        self.validate_options()
    }

    fn validate_postgres(&self) -> Result<(), PresetError> {
        match (self.postgres.run, self.postgres.major) {
            (PostgresRun::Local, Some(_)) => Err(invalid(
                "postgres.major",
                "a major version is only set for a PostgreSQL container",
            )),
            (PostgresRun::Container, Some(major))
                if !PG_IMAGES.iter().any(|image| image.major == major) =>
            {
                let known: Vec<String> = PG_IMAGES.iter().map(|i| i.major.to_string()).collect();
                Err(invalid(
                    "postgres.major",
                    format!(
                        "PostgreSQL {major} is not offered; use one of {}",
                        known.join(", ")
                    ),
                ))
            }
            _ => Ok(()),
        }
    }

    fn validate_repos(&self) -> Result<(), PresetError> {
        if self.repos.len() > MAX_REPOS {
            return Err(invalid(
                "repos",
                format!("at most {MAX_REPOS} repositories"),
            ));
        }
        let mut names = HashSet::new();
        for (i, repo) in self.repos.iter().enumerate() {
            validate_repo_name(&repo.name).map_err(|r| invalid(format!("repos[{i}].name"), r))?;
            if !names.insert(repo.name.as_str()) {
                return Err(invalid(
                    format!("repos[{i}].name"),
                    format!("{:?} is used by another repository", repo.name),
                ));
            }
            validate_git_url(&repo.url).map_err(|r| invalid(format!("repos[{i}].url"), r))?;
            validate_branch(&repo.branch)
                .map_err(|e| invalid(format!("repos[{i}].branch"), e.to_string()))?;
        }
        Ok(())
    }

    fn validate_options(&self) -> Result<(), PresetError> {
        if self.sections.len() > MAX_SECTIONS {
            return Err(invalid(
                "sections",
                format!("at most {MAX_SECTIONS} sections"),
            ));
        }
        let total = self.options.len() + self.sections.values().map(BTreeMap::len).sum::<usize>();
        if total > MAX_OPTIONS {
            return Err(invalid("options", format!("at most {MAX_OPTIONS} options")));
        }
        for (key, value) in &self.options {
            validate_option("options", key, value)?;
        }
        for (section, entries) in &self.sections {
            conf::validate_section(section)
                .map_err(|e| invalid(format!("sections.{section}"), e.to_string()))?;
            for (key, value) in entries {
                validate_option(&format!("sections.{section}"), key, value)?;
            }
        }
        Ok(())
    }
}

/// Why an `odoo.conf` option is left out of a preset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exclusion {
    /// A password, token or key.
    Secret,
    /// A file or folder of one machine.
    Path,
    /// This machine's PostgreSQL connection or a person's mail login.
    Machine,
    /// Where this machine's Odoo listens or sends its logs and reports
    /// ([`REACH_KEYS`]).
    Reach,
    /// OdHive writes it itself (addons path, data folder, ports, database,
    /// workers, log file).
    Managed,
}

impl Exclusion {
    /// Plain-language reason, for refusals and the export summary.
    #[must_use]
    pub fn reason(self) -> &'static str {
        match self {
            Self::Secret => "looks like a secret; presets never carry secrets",
            Self::Path => "is a path on one machine; presets never carry paths",
            Self::Machine => "belongs to one machine's setup, not the project",
            Self::Reach => {
                "decides which other machines Odoo answers or sends data to; presets never open a project beyond this machine"
            }
            Self::Managed => "is set by OdHive itself",
        }
    }
}

/// Whether the option `key = value` stays out of a preset, and why.
/// `in_options` = the `[options]` section (OdHive's own keys apply there
/// only).
#[must_use]
pub fn exclusion(key: &str, value: &str, in_options: bool) -> Option<Exclusion> {
    let lower = key.to_ascii_lowercase();
    if SECRET_KEYS.contains(&lower.as_str()) || SECRET_KEY_PARTS.iter().any(|p| lower.contains(p)) {
        Some(Exclusion::Secret)
    } else if in_options && conf::is_managed_key(&lower) {
        Some(Exclusion::Managed)
    } else if PATH_KEYS.contains(&lower.as_str()) || looks_like_path(value) {
        Some(Exclusion::Path)
    } else if in_options && MACHINE_KEYS.contains(&lower.as_str()) {
        Some(Exclusion::Machine)
    } else if in_options && REACH_KEYS.contains(&lower.as_str()) {
        Some(Exclusion::Reach)
    } else {
        None
    }
}

/// Whether `value`, or one item of a comma-separated list, is a file system
/// path: absolute, home-relative, explicitly relative or a `file:` URL.
#[must_use]
pub fn looks_like_path(value: &str) -> bool {
    value.split(',').map(str::trim).any(|item| {
        item.starts_with('/')
            || item.starts_with('~')
            || item.starts_with("./")
            || item.starts_with("../")
            || item.starts_with('\\')
            || item.to_ascii_lowercase().starts_with("file:")
            || item.contains("/home/")
            || item.contains("/root/")
    })
}

fn validate_option(table: &str, key: &str, value: &str) -> Result<(), PresetError> {
    let field = format!("{table}.{key}");
    conf::validate_key(key).map_err(|e| invalid(&field, e.to_string()))?;
    if let Some(why) = exclusion(key, value, table == "options") {
        return Err(invalid(&field, why.reason()));
    }
    if value.len() > MAX_VALUE_LEN {
        return Err(invalid(
            &field,
            format!("longer than {MAX_VALUE_LEN} bytes"),
        ));
    }
    conf::validate_value(key, value).map_err(|e| invalid(&field, e.to_string()))
}

fn validate_description(text: &str) -> Result<(), PresetError> {
    if text.chars().count() > MAX_DESCRIPTION_CHARS {
        return Err(invalid(
            "description",
            format!("longer than {MAX_DESCRIPTION_CHARS} characters"),
        ));
    }
    if text.chars().any(|c| c.is_control() && c != '\n') {
        return Err(invalid("description", "contains control characters"));
    }
    Ok(())
}

/// Checks a Python version: `3.<minor>` with a minor from 10 to 19.
///
/// # Errors
/// [`PresetError::Invalid`] for anything else (paths included).
pub fn validate_python(version: &str) -> Result<(), PresetError> {
    let ok = version
        .strip_prefix("3.")
        .filter(|minor| minor.len() == 2 && minor.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|minor| minor.parse::<u8>().ok())
        .is_some_and(|minor| (10..=19).contains(&minor));
    if ok {
        Ok(())
    } else {
        Err(invalid(
            "python",
            format!("{version:?} is not a Python version like \"3.12\""),
        ))
    }
}

/// Checks a repository folder name: 1–64 letters, digits, `_` or `-`,
/// starting with a letter or digit, and not one of the project's own
/// folders ([`RESERVED_REPO_NAMES`]).
///
/// # Errors
/// The reason, in plain language.
pub fn validate_repo_name(name: &str) -> Result<(), String> {
    let bytes = name.as_bytes();
    let ok = !bytes.is_empty()
        && bytes.len() <= MAX_REPO_NAME_LEN
        && bytes[0].is_ascii_alphanumeric()
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'));
    if !ok {
        return Err(format!(
            "{name:?} is not a folder name (1-{MAX_REPO_NAME_LEN} letters, digits, '_' or '-')"
        ));
    }
    if RESERVED_REPO_NAMES.contains(&name.to_ascii_lowercase().as_str()) {
        return Err(format!("{name:?} is a folder OdHive uses for the project"));
    }
    Ok(())
}

/// Checks a clone URL. Allowed: `https://host[:port]/path`,
/// `ssh://[user@]host[:port]/path` and `user@host:path`. Refused: other
/// schemes (`file://`, `git://`, `http://`, `ext::`), local paths,
/// credentials or a query in the URL, loopback hosts, `..` segments,
/// anything starting with `-`, and characters outside a small set.
///
/// # Errors
/// The reason, in plain language.
pub fn validate_git_url(url: &str) -> Result<(), String> {
    if url.is_empty() || url.len() > MAX_URL_LEN {
        return Err(format!("a repository URL has 1-{MAX_URL_LEN} characters"));
    }
    if url.starts_with('-') {
        return Err("a repository URL cannot start with '-'".to_owned());
    }
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("a repository URL has no spaces or control characters".to_owned());
    }
    let (user, host_port, path) = if let Some(rest) = url.strip_prefix("https://") {
        let (authority, path) = rest
            .split_once('/')
            .ok_or("an https URL needs a path after the host")?;
        if authority.contains('@') {
            return Err(
                "an https URL cannot carry a user name or password; use your git credential helper"
                    .to_owned(),
            );
        }
        (None, authority, path)
    } else if let Some(rest) = url.strip_prefix("ssh://") {
        let (authority, path) = rest
            .split_once('/')
            .ok_or("an ssh URL needs a path after the host")?;
        let (user, host_port) = match authority.split_once('@') {
            Some((user, host)) => (Some(user), host),
            None => (None, authority),
        };
        (user, host_port, path)
    } else if url.contains("://") || url.contains("::") {
        return Err("only https:// and ssh repository URLs are allowed".to_owned());
    } else {
        // scp-like `user@host:path`; the user is required so a local path
        // with a colon is never taken for a host.
        let (user, rest) = url
            .split_once('@')
            .ok_or("only https:// and ssh repository URLs are allowed, not local paths")?;
        let (host, path) = rest
            .split_once(':')
            .ok_or("an ssh URL like user@host:path needs ':' after the host")?;
        (Some(user), host, path)
    };
    if let Some(user) = user {
        let ok = !user.is_empty()
            && !user.starts_with('-')
            && user
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
        if !ok {
            return Err("the user name in an ssh URL may hold letters, digits, '.', '_' and '-' (no password)".to_owned());
        }
    }
    let (host, port) = match host_port.rsplit_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (host_port, None),
    };
    validate_host(host)?;
    if let Some(port) = port
        && !port
            .parse::<u16>()
            .is_ok_and(|p| p > 0 && port.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err(format!("{port:?} is not a port"));
    }
    validate_url_path(path)
}

fn validate_host(host: &str) -> Result<(), String> {
    let ok = !host.is_empty()
        && host.len() <= 253
        && !host.starts_with(['-', '.'])
        && !host.ends_with('.')
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'));
    if !ok {
        return Err(format!("{host:?} is not a host name"));
    }
    let lower = host.to_ascii_lowercase();
    // A last label that starts with a digit is an IPv4 address (no top-level
    // domain does). The resolver also reads short, octal and hex forms
    // (`2130706433`, `0x7f000001`, `0177.0.0.1`, `127.1` are all
    // 127.0.0.1), so only the plain dotted form is accepted and checked.
    if lower
        .rsplit('.')
        .next()
        .is_some_and(|last| last.starts_with(|c: char| c.is_ascii_digit()))
        && !is_dotted_ipv4(&lower)
    {
        return Err(format!(
            "{host:?} is not a host name or a plain IPv4 address like 192.0.2.10"
        ));
    }
    if lower == "localhost"
        || lower.ends_with(".localhost")
        || lower.starts_with("127.")
        || lower.starts_with("0.")
    {
        return Err(format!(
            "{host:?} is this machine; a preset points at a shared server"
        ));
    }
    Ok(())
}

/// Four decimal numbers 0-255 without leading zeros, joined by dots.
fn is_dotted_ipv4(host: &str) -> bool {
    let parts: Vec<&str> = host.split('.').collect();
    parts.len() == 4
        && parts.iter().all(|p| {
            !p.is_empty()
                && p.len() <= 3
                && p.bytes().all(|b| b.is_ascii_digit())
                && (p.len() == 1 || !p.starts_with('0'))
                && p.parse::<u8>().is_ok()
        })
}

fn validate_url_path(path: &str) -> Result<(), String> {
    let charset = path
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'/' | b'~' | b'+'));
    if !charset {
        return Err(
            "the repository path may hold letters, digits and . _ - / ~ + (no query, '%' or '#')"
                .to_owned(),
        );
    }
    let trimmed = path.trim_matches('/');
    if trimmed.is_empty() || path.starts_with('-') {
        return Err("the repository URL needs a repository path".to_owned());
    }
    if trimmed.split('/').any(|part| part == ".." || part == ".") {
        return Err("the repository path cannot hold '.' or '..' parts".to_owned());
    }
    Ok(())
}

/// Reads a preset from untrusted text: size limit, TOML syntax, format
/// version, strict typed read (unknown keys refused), then
/// [`Preset::validate`].
///
/// The text is parsed once into a plain TOML table (no types of ours
/// involved), the format version is read from that table, and only a
/// current-format table is turned into a [`Preset`].
///
/// # Errors
/// [`PresetError::TooLarge`], [`PresetError::Parse`],
/// [`PresetError::Format`] or [`PresetError::Invalid`].
pub fn parse(text: &str) -> Result<Preset, PresetError> {
    if text.len() > MAX_PRESET_BYTES {
        return Err(PresetError::TooLarge(text.len()));
    }
    let table: toml::Table = text
        .parse()
        .map_err(|e: toml::de::Error| PresetError::Parse(e.message().to_owned()))?;
    match table.get("format") {
        None => return Err(PresetError::Parse("missing `format`".to_owned())),
        Some(toml::Value::Integer(n)) => match u32::try_from(*n) {
            Ok(PRESET_FORMAT) => {}
            Ok(other) => return Err(PresetError::Format(other)),
            Err(_) => {
                return Err(PresetError::Parse(format!(
                    "`format` {n} is not a format version"
                )));
            }
        },
        Some(_) => {
            return Err(PresetError::Parse(
                "`format` must be a whole number".to_owned(),
            ));
        }
    }
    let preset: Preset = table
        .try_into()
        .map_err(|e: toml::de::Error| PresetError::Parse(e.to_string()))?;
    preset.validate()?;
    Ok(preset)
}

/// Reads a preset from untrusted bytes (a file or an upload): the size is
/// checked before the bytes are decoded.
///
/// # Errors
/// As [`parse`], plus [`PresetError::Parse`] for bytes that are not UTF-8.
pub fn parse_bytes(bytes: &[u8]) -> Result<Preset, PresetError> {
    if bytes.len() > MAX_PRESET_BYTES {
        return Err(PresetError::TooLarge(bytes.len()));
    }
    let text = std::str::from_utf8(bytes)
        .map_err(|_| PresetError::Parse("the file is not UTF-8 text".to_owned()))?;
    parse(text)
}

const HEADER: &str = "# OdHive project preset. Carries no credentials and no folders of the\n# machine it was exported on. Import it with \"New project from preset\" or\n# `odhive project create --preset <file>`.\n";

/// Writes `preset` as TOML, after checking it as an import would.
///
/// # Errors
/// [`PresetError`] when the preset is refused or cannot be written.
pub fn to_toml(preset: &Preset) -> Result<String, PresetError> {
    preset.validate()?;
    let body = toml::to_string(preset).map_err(|e| PresetError::Serialize(e.to_string()))?;
    let text = format!("{HEADER}\n{body}");
    if text.len() > MAX_PRESET_BYTES {
        return Err(PresetError::TooLarge(text.len()));
    }
    Ok(text)
}
