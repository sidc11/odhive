//! Mail catcher settings: the `[mail]` section of `odhive.toml`.
//!
//! Every mail a local Odoo sends goes to a small SMTP listener inside the
//! service instead of the internet (milestone 14):
//!
//! - one listener per project with the catcher on, on `127.0.0.1`, its
//!   port pinned here or scanned from [`DEFAULT_SMTP_PORT`]; for Odoo in a
//!   container also on the rootful engine's bridge gateway, open to the
//!   containers' networks only ([`gateway`]);
//! - every accepted message is kept as one `.eml` file (`0600`) in
//!   `<project>/mail/` ([`MAIL_DIR`], `0700`), named by the service, never
//!   from anything in the message;
//! - nothing is ever relayed, and the limits below cap what is kept.
//!
//! ```toml
//! [mail]
//! catch = true          # off by default for projects made before the catcher
//! port = 2525           # optional; left out = first free port from 2525
//! max_message_mb = 10   # bigger messages are refused (SMTP 552)
//! keep = 500            # newest messages kept
//! max_total_mb = 200    # oldest dropped first past this
//! max_age_days = 30     # optional; older messages are dropped
//! ```

use std::path::{Path, PathBuf};

pub mod catcher;
pub mod gateway;
pub mod listener;
pub mod parse;
pub mod smtp;
pub mod store;

use serde::{Deserialize, Serialize};

/// Folder under the project folder that holds the caught messages.
pub const MAIL_DIR: &str = "mail";
/// First port tried for a listener without a pinned port.
pub const DEFAULT_SMTP_PORT: u16 = 2525;
/// Default and largest message size in MiB.
pub const DEFAULT_MAX_MESSAGE_MB: u32 = 10;
/// Largest `max_message_mb`.
pub const MAX_MESSAGE_MB: u32 = 50;
/// Default and largest number of messages kept per project.
pub const DEFAULT_KEEP: u32 = 500;
/// Largest `keep`.
pub const MAX_KEEP: u32 = 10_000;
/// Default and largest total size of a project's store in MiB.
pub const DEFAULT_MAX_TOTAL_MB: u32 = 200;
/// Largest `max_total_mb`.
pub const MAX_TOTAL_MB: u32 = 4096;
/// Largest `max_age_days`.
pub const MAX_AGE_DAYS: u32 = 3650;
/// Recipients accepted per message.
pub const MAX_RECIPIENTS: usize = 100;
/// Connections handled at once per listener; more wait for a free slot.
pub const MAX_CONNECTIONS: usize = 16;
/// Seconds a connection may stay silent before it is closed.
pub const IDLE_TIMEOUT_SECS: u64 = 60;

const MIB: u64 = 1024 * 1024;

fn default_max_message_mb() -> u32 {
    DEFAULT_MAX_MESSAGE_MB
}
fn default_keep() -> u32 {
    DEFAULT_KEEP
}
fn default_max_total_mb() -> u32 {
    DEFAULT_MAX_TOTAL_MB
}

/// The `[mail]` section.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct MailSettings {
    /// Whether the project's instances send their mail to the catcher.
    #[serde(default)]
    pub catch: bool,
    /// Pinned listener port; `None` = first free port from
    /// [`DEFAULT_SMTP_PORT`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    /// Largest message accepted, in MiB (1–[`MAX_MESSAGE_MB`]).
    #[serde(default = "default_max_message_mb")]
    pub max_message_mb: u32,
    /// Newest messages kept (1–[`MAX_KEEP`]).
    #[serde(default = "default_keep")]
    pub keep: u32,
    /// Largest total size of the store in MiB (1–[`MAX_TOTAL_MB`]), oldest
    /// messages dropped first; at least `max_message_mb`.
    #[serde(default = "default_max_total_mb")]
    pub max_total_mb: u32,
    /// Messages older than this many days are dropped; `None` = no age limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_age_days: Option<u32>,
}

impl Default for MailSettings {
    fn default() -> Self {
        Self {
            catch: false,
            port: None,
            max_message_mb: DEFAULT_MAX_MESSAGE_MB,
            keep: DEFAULT_KEEP,
            max_total_mb: DEFAULT_MAX_TOTAL_MB,
            max_age_days: None,
        }
    }
}

impl MailSettings {
    /// Whether every value is the default (the section is then not written).
    #[must_use]
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// Largest message accepted, in bytes.
    #[must_use]
    pub fn max_message_bytes(&self) -> u64 {
        u64::from(self.max_message_mb) * MIB
    }

    /// Largest total size of the store, in bytes.
    #[must_use]
    pub fn max_total_bytes(&self) -> u64 {
        u64::from(self.max_total_mb) * MIB
    }

    /// Checks every value is in range.
    ///
    /// # Errors
    /// A plain message naming the first value out of range.
    pub fn validate(&self) -> Result<(), String> {
        if let Some(port) = self.port
            && port < crate::project::MIN_PORT
        {
            return Err(format!(
                "port {port} is privileged; use {} or higher",
                crate::project::MIN_PORT
            ));
        }
        let range = |name: &str, v: u32, max: u32| {
            if v == 0 || v > max {
                Err(format!("{name} must be between 1 and {max}, got {v}"))
            } else {
                Ok(())
            }
        };
        range("max_message_mb", self.max_message_mb, MAX_MESSAGE_MB)?;
        range("keep", self.keep, MAX_KEEP)?;
        range("max_total_mb", self.max_total_mb, MAX_TOTAL_MB)?;
        if let Some(days) = self.max_age_days {
            range("max_age_days", days, MAX_AGE_DAYS)?;
        }
        if self.max_total_mb < self.max_message_mb {
            return Err(format!(
                "max_total_mb ({}) must be at least max_message_mb ({})",
                self.max_total_mb, self.max_message_mb
            ));
        }
        Ok(())
    }
}

/// The folder holding a project's caught messages.
#[must_use]
pub fn mail_dir(project_dir: &Path) -> PathBuf {
    project_dir.join(MAIL_DIR)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_off_and_in_range() {
        let s = MailSettings::default();
        assert!(!s.catch && s.port.is_none() && s.max_age_days.is_none());
        assert!(s.is_default());
        s.validate().expect("defaults valid");
        assert_eq!(s.max_message_bytes(), 10 * 1024 * 1024);
        assert_eq!(s.max_total_bytes(), 200 * 1024 * 1024);
    }

    #[test]
    fn missing_fields_take_defaults() {
        let s: MailSettings = toml::from_str("catch = true").expect("parse");
        assert_eq!(
            s,
            MailSettings {
                catch: true,
                ..MailSettings::default()
            }
        );
        assert!(toml::from_str::<MailSettings>("relay = true").is_err());
    }

    #[test]
    fn out_of_range_values_are_refused() {
        let bad = [
            MailSettings {
                port: Some(25),
                ..MailSettings::default()
            },
            MailSettings {
                max_message_mb: 0,
                ..MailSettings::default()
            },
            MailSettings {
                max_message_mb: MAX_MESSAGE_MB + 1,
                max_total_mb: MAX_TOTAL_MB,
                ..MailSettings::default()
            },
            MailSettings {
                keep: 0,
                ..MailSettings::default()
            },
            MailSettings {
                keep: MAX_KEEP + 1,
                ..MailSettings::default()
            },
            MailSettings {
                max_total_mb: MAX_TOTAL_MB + 1,
                ..MailSettings::default()
            },
            MailSettings {
                max_age_days: Some(0),
                ..MailSettings::default()
            },
            MailSettings {
                max_message_mb: 20,
                max_total_mb: 10,
                ..MailSettings::default()
            },
        ];
        for s in bad {
            assert!(s.validate().is_err(), "{s:?}");
        }
        let edge = MailSettings {
            catch: true,
            port: Some(crate::project::MIN_PORT),
            max_message_mb: MAX_MESSAGE_MB,
            keep: MAX_KEEP,
            max_total_mb: MAX_MESSAGE_MB,
            max_age_days: Some(MAX_AGE_DAYS),
        };
        edge.validate().expect("edge values valid");
    }

    #[test]
    fn store_lives_under_the_project_folder() {
        assert_eq!(mail_dir(Path::new("/w/shop")), Path::new("/w/shop/mail"));
    }
}
