//! Client-safe databases: how far a restored or copied client database is
//! made safe to run on a developer's machine (Milestone 17).
//!
//! Every level starts with Odoo's own `odoo-bin neutralize` (mail servers,
//! crons, webhooks, fetchmail, payment providers, delivery carriers, IAP,
//! OAuth, cloud storage, e-invoicing proxies and more, per installed module).
//! OdHive adds its own steps on top: fixed SQL run in Rust over the
//! project's PostgreSQL connection, values passed as bound parameters, all
//! steps in one transaction (see the 17.1 decision in the roadmap).
//!
//! Development logins need a password Odoo accepts without updating `base`:
//! [`odoo_password_hash`] writes Odoo's own `pbkdf2_sha512` format.

use std::fmt;
use std::str::FromStr;

mod live;
#[cfg(test)]
mod schema_tests;
mod steps;
mod stored;
#[cfg(test)]
mod tests;

pub use live::{MAX_LISTED_PROVIDERS, ProductionCheck, is_local_host, production_check};
pub use steps::{
    DEV_PASSWORD_LEN, DevLogin, NEUTRALIZE_MAIL_HOST, PLACEHOLDER_BASE_URL, SAFETY_LEVEL_KEY,
    SAFETY_REPORT_KEY, SafetyError, SafetyPlan, SafetyReport, SafetyStep, SafetyStepReport, apply,
    random_uuid,
};
pub use stored::{DatabaseSafety, MAX_STORED_REPORT_BYTES, read as read_stored};

use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha512;

/// How far a database is made safe, lowest first. Each level includes the
/// ones before it.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Serialize,
    Deserialize,
    utoipa::ToSchema,
)]
#[serde(rename_all = "kebab-case")]
pub enum SafetyLevel {
    /// Odoo's neutralization plus OdHive's subscription, webhook and URL
    /// steps.
    Neutralize,
    /// Also: one local password for every active user, two-factor
    /// authentication off, API keys removed.
    DevLogins,
    /// Also: partners' emails, phones, street lines and bank account numbers
    /// replaced or cleared (names kept).
    Anonymize,
}

impl SafetyLevel {
    /// Every level, lowest first.
    pub const ALL: [Self; 3] = [Self::Neutralize, Self::DevLogins, Self::Anonymize];

    /// The name the API, the CLI and the stored report use.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Neutralize => "neutralize",
            Self::DevLogins => "dev-logins",
            Self::Anonymize => "anonymize",
        }
    }

    /// Whether this level includes the steps of `other`.
    #[must_use]
    pub fn includes(self, other: Self) -> bool {
        self >= other
    }
}

impl Default for SafetyLevel {
    /// Today's behaviour: neutralize only.
    fn default() -> Self {
        Self::Neutralize
    }
}

impl fmt::Display for SafetyLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A level name OdHive does not know.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown safety level (use neutralize, dev-logins or anonymize)")]
pub struct UnknownSafetyLevel;

impl FromStr for SafetyLevel {
    type Err = UnknownSafetyLevel;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|l| l.as_str() == s)
            .ok_or(UnknownSafetyLevel)
    }
}

/// Rounds for development passwords: Odoo 19 and 20 never use fewer
/// (`MIN_ROUNDS` in `res_users.py`), so a lower count would be rehashed on
/// the first login.
pub const DEV_PASSWORD_ROUNDS: u32 = 600_000;

/// Salt length, as Odoo's password library makes it.
pub const SALT_LEN: usize = 16;

/// `password` hashed the way Odoo stores it in `res_users.password`:
/// `$pbkdf2-sha512$<rounds>$<salt>$<checksum>`, PBKDF2-HMAC-SHA512 with a
/// 64-byte checksum, salt and checksum in the password library's base64
/// (`.` for `+`, no padding).
///
/// # Panics
/// Never for a `rounds` above zero (the HMAC takes keys of any length).
#[must_use]
pub fn odoo_password_hash(password: &str, salt: &[u8], rounds: u32) -> String {
    let checksum = pbkdf2_sha512_block(password.as_bytes(), salt, rounds.max(1));
    format!(
        "$pbkdf2-sha512${}${}${}",
        rounds.max(1),
        ab64(salt),
        ab64(&checksum)
    )
}

/// `password` hashed for Odoo with a fresh random salt and
/// [`DEV_PASSWORD_ROUNDS`].
///
/// # Errors
/// The system random source failed, as text.
pub fn hash_dev_password(password: &str) -> Result<String, String> {
    hash_with_random_salt(password, DEV_PASSWORD_ROUNDS)
}

pub(crate) fn hash_with_random_salt(password: &str, rounds: u32) -> Result<String, String> {
    let mut salt = [0u8; SALT_LEN];
    getrandom::fill(&mut salt).map_err(|e| format!("system random source: {e}"))?;
    Ok(odoo_password_hash(password, &salt, rounds))
}

/// PBKDF2-HMAC-SHA512, first (and only) 64-byte block.
fn pbkdf2_sha512_block(password: &[u8], salt: &[u8], rounds: u32) -> [u8; 64] {
    let keyed =
        <Hmac<Sha512> as KeyInit>::new_from_slice(password).expect("HMAC takes any key length");
    let mut mac = keyed.clone();
    mac.update(salt);
    mac.update(&1u32.to_be_bytes());
    let mut u: [u8; 64] = mac.finalize().into_bytes().into();
    let mut out = u;
    for _ in 1..rounds {
        let mut mac = keyed.clone();
        mac.update(&u);
        u = mac.finalize().into_bytes().into();
        for (o, b) in out.iter_mut().zip(u.iter()) {
            *o ^= b;
        }
    }
    out
}

/// Standard base64 with `.` in place of `+` and no padding.
fn ab64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789./";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        let chars = chunk.len() + 1;
        for i in 0..chars {
            let idx = (n >> (18 - 6 * i)) & 0x3f;
            out.push(char::from(ALPHABET[idx as usize]));
        }
    }
    out
}

#[cfg(test)]
mod hash_tests {
    use super::*;

    #[test]
    fn level_names_round_trip_and_order() {
        for level in SafetyLevel::ALL {
            assert_eq!(level.as_str().parse::<SafetyLevel>(), Ok(level));
            assert_eq!(
                serde_json::to_string(&level).unwrap(),
                format!("\"{}\"", level.as_str())
            );
            assert_eq!(level.to_string(), level.as_str());
        }
        assert_eq!(SafetyLevel::default(), SafetyLevel::Neutralize);
        assert!(SafetyLevel::Anonymize.includes(SafetyLevel::DevLogins));
        assert!(SafetyLevel::DevLogins.includes(SafetyLevel::Neutralize));
        assert!(!SafetyLevel::Neutralize.includes(SafetyLevel::DevLogins));
    }

    #[test]
    fn unknown_levels_are_refused() {
        for bad in [
            "",
            "Neutralize",
            "dev_logins",
            "none",
            "anonymise",
            "anonymize ",
            "neutralize'; DROP TABLE res_users; --",
        ] {
            assert_eq!(bad.parse::<SafetyLevel>(), Err(UnknownSafetyLevel), "{bad}");
        }
        assert!(serde_json::from_str::<SafetyLevel>("\"off\"").is_err());
    }

    /// A PBKDF2 reference vector. They live in a fixture file, read at run
    /// time, so no password or salt is written into the code.
    #[derive(Deserialize)]
    struct Vector {
        password: String,
        salt_hex: String,
        rounds: u32,
        hash: String,
    }

    fn vectors() -> Vec<Vector> {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/pbkdf2-sha512.json"
        );
        let text = std::fs::read_to_string(path).expect("fixture");
        let v: Vec<Vector> = serde_json::from_str(&text).expect("fixture JSON");
        assert!(!v.is_empty());
        v
    }

    fn unhex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("hex"))
            .collect()
    }

    #[test]
    fn pbkdf2_matches_the_reference() {
        for v in vectors() {
            assert_eq!(
                odoo_password_hash(&v.password, &unhex(&v.salt_hex), v.rounds),
                v.hash
            );
        }
    }

    #[test]
    fn hash_has_odoos_shape() {
        // Odoo treats a stored password not matching this as plain text.
        let re = regex::Regex::new(r"^\$[^$]+\$[^$]+\$.").unwrap();
        let v = vectors().pop().unwrap();
        let salt = unhex(&v.salt_hex);
        assert_eq!(salt.len(), SALT_LEN);
        let h = odoo_password_hash(&v.password, &salt, 3);
        assert!(re.is_match(&h), "{h}");
        let parts: Vec<&str> = h.split('$').collect();
        assert_eq!(parts.len(), 5);
        assert_eq!(parts[1], "pbkdf2-sha512");
        assert_eq!(parts[2], "3");
        assert_eq!(parts[3].len(), 22);
        assert_eq!(parts[4].len(), 86);
        assert!(!h.contains('+') && !h.contains('='));
        // Zero rounds is never written.
        assert!(odoo_password_hash(&v.password, &salt, 0).starts_with("$pbkdf2-sha512$1$"));
    }

    #[test]
    fn ab64_lengths_and_alphabet() {
        assert_eq!(ab64(b""), "");
        assert_eq!(ab64(b"f"), "Zg");
        assert_eq!(ab64(b"fo"), "Zm8");
        assert_eq!(ab64(b"foo"), "Zm9v");
        assert_eq!(ab64(&[0xfb, 0xff]), "./8");
    }

    #[test]
    fn dev_password_uses_odoos_rounds_and_a_fresh_salt() {
        assert_eq!(DEV_PASSWORD_ROUNDS, 600_000);
        let v = vectors().pop().unwrap();
        // Fewer rounds here: 600 000 take seconds in a debug build.
        let a = hash_with_random_salt(&v.password, 10).unwrap();
        let b = hash_with_random_salt(&v.password, 10).unwrap();
        assert_ne!(a, b, "salts must differ");
        assert_eq!(a.split('$').nth(3).unwrap().len(), 22);
        // Same password and salt give the same hash again.
        let salt = unhex(&v.salt_hex);
        assert_eq!(
            odoo_password_hash(&v.password, &salt, 10),
            odoo_password_hash(&v.password, &salt, 10)
        );
    }
}
