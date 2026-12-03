//! The module index: every module a project can load, with the manifest
//! fields the module browser shows.
//!
//! Folders are searched in the order Odoo searches them (`odoo/addons`, then
//! `addons_path` in order: Community `addons`, Enterprise, the project's own
//! folders), so the first copy of a name is the one Odoo loads and later
//! copies are listed as shadowed.
//!
//! Manifests are read with the literal-only parser of
//! [`crate::requirements::manifest`]: nothing in them is ever executed. A
//! parsed manifest is kept until its file changes (size, modification or
//! change time, inode), so a later scan of a large tree only lists folders
//! and looks at file metadata. The Smart Reload watcher also drops what it
//! saw change in a custom folder ([`ModuleIndex::forget_under`]).

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use serde::Serialize;

use crate::db::is_module_name;
use crate::requirements::manifest::{MANIFEST_FILE, ManifestError, Value, parse_literal};

/// Longest text field kept from a manifest (characters); longer ones are cut.
pub const MAX_FIELD_CHARS: usize = 500;

/// Most `depends` entries kept from one manifest.
pub const MAX_DEPENDS: usize = 500;

/// Where an addons folder comes from.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, serde::Deserialize, utoipa::ToSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum ModuleSource {
    /// One of the project's own module folders.
    Custom,
    /// The Odoo (Community) source tree.
    Odoo,
    /// The Enterprise tree.
    Enterprise,
}

/// One folder of the addons path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddonsFolder {
    /// The folder holding module folders.
    pub path: PathBuf,
    /// Where it comes from.
    pub source: ModuleSource,
}

/// The project's addons folders in the order Odoo searches them:
/// `odoo/addons` (`base`), Community `addons`, Enterprise, then `custom` in
/// the project's order. The same folder given twice is kept once.
#[must_use]
pub fn addons_folders(
    community: &Path,
    enterprise: Option<&Path>,
    custom: &[PathBuf],
) -> Vec<AddonsFolder> {
    let mut out: Vec<AddonsFolder> = Vec::new();
    let mut add = |path: PathBuf, source| {
        if !out.iter().any(|f| f.path == path) {
            out.push(AddonsFolder { path, source });
        }
    };
    add(community.join("odoo").join("addons"), ModuleSource::Odoo);
    add(community.join("addons"), ModuleSource::Odoo);
    if let Some(e) = enterprise {
        add(e.to_path_buf(), ModuleSource::Enterprise);
    }
    for c in custom {
        add(c.clone(), ModuleSource::Custom);
    }
    out
}

/// `auto_install`: a flag, or (Odoo 16+) the dependencies whose
/// installation installs the module.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize, utoipa::ToSchema)]
#[serde(untagged)]
pub enum AutoInstall {
    /// `True` / `False`.
    Flag(bool),
    /// Installed once all of these are installed.
    When(Vec<String>),
}

/// The manifest fields the index keeps, with Odoo's defaults for missing
/// ones.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct ManifestInfo {
    /// `name` (display name; the technical name when missing).
    pub name: String,
    /// `version` as written (default `1.0`).
    pub version: String,
    /// `summary` (default empty).
    pub summary: String,
    /// `category` (default `Uncategorized`).
    pub category: String,
    /// `depends`, in order.
    pub depends: Vec<String>,
    /// `license` (default `LGPL-3`).
    pub license: String,
    /// `auto_install` (default `False`).
    pub auto_install: AutoInstall,
    /// `application` (default `False`).
    pub application: bool,
    /// `installable` (default `True`).
    pub installable: bool,
}

/// One module of the index: the copy Odoo loads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct IndexedModule {
    /// Technical name (the folder name).
    pub technical_name: String,
    /// The module's folder.
    #[schema(value_type = String)]
    pub path: PathBuf,
    /// Where that folder comes from.
    pub source: ModuleSource,
    /// The manifest, when it could be read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub manifest: Option<ManifestInfo>,
    /// Why the manifest could not be read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Later copies of the same name, which Odoo does not load.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shadowed: Vec<ShadowedCopy>,
}

/// A copy of a module that another folder wins over.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct ShadowedCopy {
    /// The copy's folder.
    #[schema(value_type = String)]
    pub path: PathBuf,
    /// Where it comes from.
    pub source: ModuleSource,
}

/// What identifies one version of a manifest file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Stamp {
    len: u64,
    mtime: (i64, i64),
    ctime: (i64, i64),
    ino: u64,
    dev: u64,
}

impl Stamp {
    fn of(meta: &fs::Metadata) -> Self {
        Self {
            len: meta.len(),
            mtime: (meta.mtime(), meta.mtime_nsec()),
            ctime: (meta.ctime(), meta.ctime_nsec()),
            ino: meta.ino(),
            dev: meta.dev(),
        }
    }
}

#[derive(Debug, Clone)]
struct Cached {
    stamp: Stamp,
    manifest: Result<ManifestInfo, String>,
}

/// Parsed manifests of every folder scanned so far, reused while their files
/// stay the same. Shared by all projects (folders are keyed by path).
#[derive(Debug, Default)]
pub struct ModuleIndex {
    /// Addons folder (as scanned) → module name → its manifest.
    folders: Mutex<HashMap<PathBuf, HashMap<String, Cached>>>,
}

impl ModuleIndex {
    /// An empty index.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The modules in `folders` (in Odoo's search order, see
    /// [`addons_folders`]): one entry per technical name, the first copy
    /// found, sorted by name. Folders that can't be read count as empty.
    /// Blocking: reads the file system.
    pub fn scan(&self, folders: &[AddonsFolder]) -> Vec<IndexedModule> {
        let mut out: BTreeMap<String, IndexedModule> = BTreeMap::new();
        for folder in folders {
            for (name, path, manifest) in self.scan_folder(&folder.path) {
                if let Some(first) = out.get_mut(&name) {
                    first.shadowed.push(ShadowedCopy {
                        path,
                        source: folder.source,
                    });
                    continue;
                }
                let (manifest, error) = match manifest {
                    Ok(m) => (Some(m), None),
                    Err(e) => (None, Some(e)),
                };
                out.insert(
                    name.clone(),
                    IndexedModule {
                        technical_name: name,
                        path,
                        source: folder.source,
                        manifest,
                        error,
                        shadowed: Vec::new(),
                    },
                );
            }
        }
        out.into_values().collect()
    }

    /// Drops what is kept for folders at or under `root` and for the folders
    /// `root` is inside of (a module folder given as root), so their next
    /// scan reads every manifest again.
    pub fn forget_under(&self, root: &Path) {
        let canonical = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        self.lock().retain(|folder, _| {
            let f = fs::canonicalize(folder).unwrap_or_else(|_| folder.clone());
            !(f.starts_with(&canonical) || canonical.starts_with(&f))
        });
    }

    /// Whether parsed manifests of `folder` (as scanned) are kept.
    #[must_use]
    pub fn holds(&self, folder: &Path) -> bool {
        self.lock().contains_key(folder)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<PathBuf, HashMap<String, Cached>>> {
        // Plain values only, so valid after a panic.
        self.folders.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The modules of one folder, sorted by name.
    fn scan_folder(&self, dir: &Path) -> Vec<(String, PathBuf, Result<ManifestInfo, String>)> {
        let Ok(entries) = fs::read_dir(dir) else {
            self.lock().remove(dir);
            return Vec::new();
        };
        let mut found: Vec<(String, PathBuf, Stamp)> = Vec::new();
        for entry in entries.flatten() {
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if !is_module_name(&name) {
                continue;
            }
            let module = entry.path();
            // Followed like Odoo follows it: a linked module folder counts.
            match fs::metadata(module.join(MANIFEST_FILE)) {
                Ok(meta) if meta.is_file() => found.push((name, module, Stamp::of(&meta))),
                _ => {}
            }
        }
        found.sort_by(|a, b| a.0.cmp(&b.0));

        let old = self.lock().remove(dir).unwrap_or_default();
        let mut kept: HashMap<String, Cached> = HashMap::with_capacity(found.len());
        let mut out = Vec::with_capacity(found.len());
        for (name, module, stamp) in found {
            let cached = match old.get(&name) {
                Some(c) if c.stamp == stamp => c.clone(),
                _ => Cached {
                    stamp,
                    manifest: read_info(&module.join(MANIFEST_FILE), &name),
                },
            };
            out.push((name.clone(), module, cached.manifest.clone()));
            kept.insert(name, cached);
        }
        self.lock().insert(dir.to_path_buf(), kept);
        out
    }
}

/// Reads one manifest into [`ManifestInfo`]; the error is a short message
/// without the path (the module's path is listed next to it).
fn read_info(path: &Path, technical_name: &str) -> Result<ManifestInfo, String> {
    let value = read_value(path).map_err(|e| match e {
        ManifestError::Io { source, .. } => source.to_string(),
        ManifestError::TooLarge(_) => e.to_string(),
        ManifestError::Syntax {
            line, col, message, ..
        } => format!("line {line}, column {col}: {message}"),
        ManifestError::Shape { message, .. } => message,
    })?;
    manifest_info(&value, technical_name)
}

fn read_value(path: &Path) -> Result<Value, ManifestError> {
    let text = crate::requirements::manifest::read_text(path)?;
    parse_literal(&text).map_err(|e| ManifestError::Syntax {
        path: path.to_path_buf(),
        line: e.line,
        col: e.col,
        message: e.message,
    })
}

/// The [`ManifestInfo`] of a parsed manifest literal.
///
/// # Errors
/// A message when the value is not a dict or a field has a type Odoo
/// would not accept.
pub fn manifest_info(value: &Value, technical_name: &str) -> Result<ManifestInfo, String> {
    if !matches!(value, Value::Dict(_)) {
        return Err("manifest is not a dict".into());
    }
    let text = |key: &str, default: &str| -> Result<String, String> {
        match value.get(key) {
            None | Some(Value::None) => Ok(default.to_owned()),
            Some(Value::Str(s)) => Ok(cut(s)),
            // `'version': 1.0` happens; Odoo turns it into a string too.
            Some(Value::Int(i)) if key == "version" => Ok(i.to_string()),
            Some(Value::Float(f)) if key == "version" => Ok(format!("{f:?}")),
            Some(_) => Err(format!("'{key}' is not a string")),
        }
    };
    let names = |key: &str, items: &[Value]| -> Result<Vec<String>, String> {
        if items.len() > MAX_DEPENDS {
            return Err(format!("'{key}' has more than {MAX_DEPENDS} entries"));
        }
        items
            .iter()
            .map(|v| match v {
                Value::Str(s) => Ok(cut(s)),
                _ => Err(format!("'{key}' holds a non-string")),
            })
            .collect()
    };
    let flag = |key: &str, default: bool| match value.get(key) {
        None => default,
        Some(v) => v.truthy(),
    };
    let depends = match value.get("depends") {
        None | Some(Value::None) => Vec::new(),
        Some(Value::List(items) | Value::Tuple(items)) => names("depends", items)?,
        Some(_) => return Err("'depends' is not a list".into()),
    };
    let auto_install = match value.get("auto_install") {
        None | Some(Value::None) => AutoInstall::Flag(false),
        Some(Value::List(items) | Value::Tuple(items)) => {
            AutoInstall::When(names("auto_install", items)?)
        }
        Some(v) => AutoInstall::Flag(v.truthy()),
    };
    let name = text("name", technical_name)?;
    Ok(ManifestInfo {
        name: if name.trim().is_empty() {
            technical_name.to_owned()
        } else {
            name
        },
        version: text("version", "1.0")?,
        summary: text("summary", "")?,
        category: text("category", "Uncategorized")?,
        depends,
        license: text("license", "LGPL-3")?,
        auto_install,
        application: flag("application", false),
        installable: flag("installable", true),
    })
}

/// `s` cut to [`MAX_FIELD_CHARS`] characters.
fn cut(s: &str) -> String {
    match s.char_indices().nth(MAX_FIELD_CHARS) {
        Some((at, _)) => format!("{}…", &s[..at]),
        None => s.to_owned(),
    }
}

#[cfg(test)]
mod tests;
