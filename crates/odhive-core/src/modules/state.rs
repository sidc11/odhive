//! A module's state in one database next to what the project's folders
//! hold: "needs update" when the manifest's version is newer than the one
//! installed, compared the way Odoo's *Update Apps List* does
//! (`adapt_version`, then `parse_version`).

use serde::{Deserialize, Serialize};

use super::index::IndexedModule;
use crate::db::{DatabaseModules, ModuleState};

/// A module of the index in one database.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct ModuleDbState {
    /// Its state; `None` when the database doesn't know the module yet
    /// (added since Odoo last updated its apps list).
    pub state: Option<ModuleState>,
    /// The version last installed or updated.
    pub installed_version: Option<String>,
    /// Installed, and the manifest's version is newer than the installed
    /// one: `-u` would run its migrations.
    pub needs_update: bool,
}

/// `module`'s state in the database `db` describes.
#[must_use]
pub fn state_in(module: &IndexedModule, db: &DatabaseModules) -> ModuleDbState {
    let Some(row) = db.get(&module.technical_name) else {
        return ModuleDbState {
            state: None,
            installed_version: None,
            needs_update: false,
        };
    };
    let needs_update = row.state == ModuleState::Installed
        && match (&module.manifest, &row.installed_version, &db.series) {
            (Some(manifest), Some(installed), Some(series)) => {
                needs_update(&manifest.version, installed, series)
            }
            _ => false,
        };
    ModuleDbState {
        state: Some(row.state),
        installed_version: row.installed_version.clone(),
        needs_update,
    }
}

/// Whether a manifest `version` is newer than the `installed` one, for an
/// Odoo `series` such as `19.0`. A version Odoo would refuse never is.
#[must_use]
pub fn needs_update(version: &str, installed: &str, series: &str) -> bool {
    adapt_version(version, series).is_some_and(|v| parse_version(&v) > parse_version(installed))
}

/// Odoo's `adapt_version`: `1.2` → `19.0.1.2`, `19.0.1.2` stays. `None`
/// when what follows the series isn't `x.y` or `x.y.z` (Odoo refuses it).
#[must_use]
pub fn adapt_version(version: &str, series: &str) -> Option<String> {
    let prefix = format!("{series}.");
    let (full, own) = match version.strip_prefix(&prefix) {
        Some(own) if version != series => (version.to_owned(), own),
        _ => (format!("{series}.{version}"), version),
    };
    let parts: Vec<&str> = own.split('.').collect();
    let numeric = |p: &&str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
    ((2..=3).contains(&parts.len()) && parts.iter().all(numeric)).then_some(full)
}

/// Odoo's `parse_version` (`odoo/tools/parse_version.py`, after the old
/// `pkg_resources`): a key that sorts versions the way Odoo does.
#[must_use]
pub fn parse_version(version: &str) -> Vec<String> {
    let mut parts: Vec<String> = Vec::new();
    for part in version_parts(&version.to_lowercase()) {
        if part.starts_with('*') {
            if part.as_str() < "*final" {
                while parts.last().is_some_and(|p| p == "*final-") {
                    parts.pop();
                }
            }
            while parts.last().is_some_and(|p| p == "00000000") {
                parts.pop();
            }
        }
        parts.push(part);
    }
    parts
}

/// `_parse_version_parts`: runs of digits (zero-padded to 8), runs of
/// letters and other text as `*`-tagged words, then `*final`.
fn version_parts(s: &str) -> Vec<String> {
    #[derive(PartialEq, Clone, Copy)]
    enum Kind {
        Digit,
        Alpha,
        Other,
    }
    let kind = |c: char| {
        if c.is_ascii_digit() {
            Kind::Digit
        } else if c.is_ascii_lowercase() {
            Kind::Alpha
        } else {
            Kind::Other
        }
    };
    // Python's `re.split` with the pattern `(\d+|[a-z]+|\.|-)`: matched
    // pieces and the text between them, in order.
    let mut pieces: Vec<String> = Vec::new();
    let mut between = String::new();
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match kind(c) {
            Kind::Other if c != '.' && c != '-' => between.push(c),
            k => {
                if !between.is_empty() {
                    pieces.push(std::mem::take(&mut between));
                }
                let mut run = c.to_string();
                if k != Kind::Other {
                    while let Some(&n) = chars.peek().filter(|&&n| kind(n) == k) {
                        run.push(n);
                        chars.next();
                    }
                }
                pieces.push(run);
            }
        }
    }
    if !between.is_empty() {
        pieces.push(between);
    }
    let mut out = Vec::new();
    for piece in pieces {
        let piece = match piece.as_str() {
            "pre" | "preview" | "rc" => "c".to_owned(),
            "-" => "final-".to_owned(),
            "dev" => "@".to_owned(),
            _ => piece,
        };
        if piece == "." {
            continue;
        }
        if piece.starts_with(|c: char| c.is_ascii_digit()) {
            out.push(format!("{piece:0>8}"));
        } else {
            out.push(format!("*{piece}"));
        }
    }
    out.push("*final".to_owned());
    out
}

#[cfg(test)]
mod tests;
