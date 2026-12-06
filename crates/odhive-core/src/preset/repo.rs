//! Repository presets (21.5): a preset committed in an addons repository as
//! [`REPO_PRESET_PATH`] (`.odhive/preset.toml`), offered to whoever has that
//! repository in a project.
//!
//! The repository is someone else's work, so the file is untrusted exactly
//! like a preset someone sends: it is only **read** here — never run, never
//! imported. Offering it means handing its text to the normal review
//! ([`super::review`]) and import (fingerprint of a confirmed review), so
//! nothing a repository holds can start anything by itself.
//!
//! Reading is careful because the file sits in a folder anyone with push
//! rights controls:
//!
//! - `.odhive` and `preset.toml` are opened without following symbolic
//!   links (a link could point at `~/.ssh` or a device), so a link is
//!   reported, not read;
//! - only a regular file is read, opened non-blocking (a FIFO cannot hang
//!   the service), and at most [`MAX_PRESET_BYTES`] + 1 bytes are read, so
//!   an oversize file is refused without reading it whole;
//! - the text must be UTF-8 and pass [`parse`]; a refused file is listed
//!   with the reason instead of its text.

use std::fs::File;
use std::io::Read;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};

use rustix::fs::{FileType, Mode, OFlags};
use rustix::io::Errno;
use serde::{Deserialize, Serialize};

use super::{MAX_PRESET_BYTES, REPO_PRESET_PATH, parse};
use crate::git;

/// Folder of a repository preset, inside the repository.
const PRESET_DIR: &str = ".odhive";
/// File name of a repository preset, inside [`PRESET_DIR`].
const PRESET_NAME: &str = "preset.toml";

/// A preset found in one of a project's addons repositories.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct RepoPreset {
    /// Working tree folder of the repository.
    pub repo: String,
    /// Last part of [`Self::repo`], for display.
    pub repo_name: String,
    /// The preset file, relative to the repository (`.odhive/preset.toml`).
    pub file: String,
    /// The preset's text when it reads and parses; untrusted, review it
    /// before importing. `None` when [`Self::problem`] is set.
    pub content: Option<String>,
    /// The preset's suggested project name, when it has one.
    pub preset_name: Option<String>,
    /// Odoo series the preset sets up (`19.0`).
    pub odoo_version: Option<String>,
    /// Why the file cannot be offered (a link, too large, not UTF-8, a
    /// refused preset). `None` when it can.
    pub problem: Option<String>,
}

/// Reads `<root>/.odhive/preset.toml`. `Ok(None)` when there is none.
///
/// # Errors
/// A plain reason when the file is there but cannot be offered: `.odhive`
/// or the file is a symbolic link or not a plain file / folder, the file
/// is larger than [`MAX_PRESET_BYTES`], not UTF-8, or unreadable.
pub fn read(root: &Path) -> Result<Option<String>, String> {
    let dir = match open_nofollow(&root.join(PRESET_DIR), OFlags::DIRECTORY) {
        Ok(fd) => fd,
        Err(Errno::NOENT) => return Ok(None),
        Err(Errno::LOOP | Errno::NOTDIR) => {
            return Err(format!(
                "`{PRESET_DIR}` is a link or not a folder; a repository preset must be a plain file"
            ));
        }
        Err(e) => return Err(format!("`{PRESET_DIR}` cannot be read: {e}")),
    };
    let fd = match rustix::fs::openat(
        &dir,
        PRESET_NAME,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOCTTY,
        Mode::empty(),
    ) {
        Ok(fd) => fd,
        Err(Errno::NOENT) => return Ok(None),
        Err(Errno::LOOP) => {
            return Err(format!(
                "`{REPO_PRESET_PATH}` is a symbolic link; a repository preset must be a plain file"
            ));
        }
        Err(e) => return Err(format!("`{REPO_PRESET_PATH}` cannot be read: {e}")),
    };
    let stat = rustix::fs::fstat(&fd).map_err(|e| format!("`{REPO_PRESET_PATH}`: {e}"))?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
        return Err(format!("`{REPO_PRESET_PATH}` is not a plain file"));
    }
    let limit = u64::try_from(MAX_PRESET_BYTES).unwrap_or(u64::MAX);
    let mut bytes = Vec::new();
    File::from(fd)
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("`{REPO_PRESET_PATH}` cannot be read: {e}"))?;
    if bytes.len() > MAX_PRESET_BYTES {
        return Err(format!(
            "`{REPO_PRESET_PATH}` is larger than a preset can be ({MAX_PRESET_BYTES} bytes)"
        ));
    }
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|_| format!("`{REPO_PRESET_PATH}` is not UTF-8 text"))
}

fn open_nofollow(path: &Path, extra: OFlags) -> Result<OwnedFd, Errno> {
    rustix::fs::open(
        path,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | extra,
        Mode::empty(),
    )
}

/// The presets in the repositories `dirs` are in (each repository once, in
/// `dirs` order). Repositories without a preset are left out; a preset that
/// cannot be offered is listed with its [`RepoPreset::problem`].
#[must_use]
pub fn find(dirs: &[PathBuf]) -> Vec<RepoPreset> {
    let mut roots: Vec<PathBuf> = Vec::new();
    for head in dirs.iter().filter_map(|d| git::head(d)) {
        let root = PathBuf::from(head.repo);
        if !roots.contains(&root) {
            roots.push(root);
        }
    }
    roots.iter().filter_map(|root| at(root)).collect()
}

/// The preset of the repository at `root`, if it holds one.
#[must_use]
pub fn at(root: &Path) -> Option<RepoPreset> {
    let found = |content, preset_name, odoo_version, problem| RepoPreset {
        repo: root.display().to_string(),
        repo_name: root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        file: REPO_PRESET_PATH.to_owned(),
        content,
        preset_name,
        odoo_version,
        problem,
    };
    match read(root) {
        Ok(None) => None,
        Err(problem) => Some(found(None, None, None, Some(problem))),
        Ok(Some(text)) => Some(match parse(&text) {
            Ok(preset) => found(
                Some(text),
                preset.name,
                Some(preset.odoo.version.to_string()),
                None,
            ),
            Err(e) => found(None, None, None, Some(e.to_string())),
        }),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;

    use super::*;

    const GOOD: &str =
        "format = 1\nname = \"acme\"\n\n[odoo]\nversion = \"19.0\"\nedition = \"community\"\n";

    fn repo(dir: &Path, name: &str) -> PathBuf {
        let root = dir.join(name);
        fs::create_dir_all(root.join(".git")).expect("git dir");
        fs::write(root.join(".git/HEAD"), "ref: refs/heads/main\n").expect("HEAD");
        root
    }

    fn put(root: &Path, text: &[u8]) {
        fs::create_dir_all(root.join(PRESET_DIR)).expect("dir");
        fs::write(root.join(REPO_PRESET_PATH), text).expect("write");
    }

    #[test]
    fn a_good_preset_is_offered_with_its_text() {
        let tmp = tempfile::tempdir().expect("tmp");
        let root = repo(tmp.path(), "acme-addons");
        put(&root, GOOD.as_bytes());
        let found = at(&root).expect("found");
        assert_eq!(found.repo_name, "acme-addons");
        assert_eq!(found.file, ".odhive/preset.toml");
        assert_eq!(found.content.as_deref(), Some(GOOD));
        assert_eq!(found.preset_name.as_deref(), Some("acme"));
        assert_eq!(found.odoo_version.as_deref(), Some("19.0"));
        assert_eq!(found.problem, None);
    }

    #[test]
    fn no_preset_means_nothing_offered() {
        let tmp = tempfile::tempdir().expect("tmp");
        let root = repo(tmp.path(), "plain");
        assert_eq!(read(&root), Ok(None));
        fs::create_dir(root.join(PRESET_DIR)).expect("dir");
        assert_eq!(at(&root), None);
    }

    #[test]
    fn links_are_reported_not_followed() {
        let tmp = tempfile::tempdir().expect("tmp");
        let secret = tmp.path().join("id_ed25519");
        fs::write(&secret, GOOD).expect("target");

        let root = repo(tmp.path(), "file-link");
        fs::create_dir(root.join(PRESET_DIR)).expect("dir");
        symlink(&secret, root.join(REPO_PRESET_PATH)).expect("link");
        let found = at(&root).expect("listed");
        assert_eq!(found.content, None);
        assert!(found.problem.expect("problem").contains("symbolic link"));

        let elsewhere = tmp.path().join("elsewhere");
        fs::create_dir(&elsewhere).expect("dir");
        fs::write(elsewhere.join(PRESET_NAME), GOOD).expect("write");
        let root = repo(tmp.path(), "dir-link");
        symlink(&elsewhere, root.join(PRESET_DIR)).expect("link");
        let found = at(&root).expect("listed");
        assert_eq!(found.content, None);
        assert!(found.problem.expect("problem").contains("link"));
    }

    #[test]
    fn odd_files_are_refused_without_reading_them_whole() {
        let tmp = tempfile::tempdir().expect("tmp");

        let root = repo(tmp.path(), "big");
        let mut big = GOOD.as_bytes().to_vec();
        big.resize(MAX_PRESET_BYTES + 1, b'#');
        put(&root, &big);
        assert!(read(&root).expect_err("too large").contains("larger"));

        let root = repo(tmp.path(), "at-limit");
        let mut fits = format!("{GOOD}#").into_bytes();
        fits.resize(MAX_PRESET_BYTES, b'#');
        put(&root, &fits);
        assert!(read(&root).expect("read").is_some());

        let root = repo(tmp.path(), "binary");
        put(&root, &[0xff, 0xfe, 0x00]);
        assert!(read(&root).expect_err("binary").contains("UTF-8"));

        let root = repo(tmp.path(), "folder");
        fs::create_dir_all(root.join(REPO_PRESET_PATH)).expect("dir");
        assert!(
            read(&root)
                .expect_err("folder")
                .contains("not a plain file")
        );

        let root = repo(tmp.path(), "fifo");
        fs::create_dir(root.join(PRESET_DIR)).expect("dir");
        rustix::fs::mknodat(
            rustix::fs::CWD,
            root.join(REPO_PRESET_PATH),
            FileType::Fifo,
            Mode::RUSR | Mode::WUSR,
            0,
        )
        .expect("fifo");
        assert!(read(&root).expect_err("fifo").contains("not a plain file"));

        let root = repo(tmp.path(), "dot-file");
        fs::write(root.join(PRESET_DIR), "not a folder").expect("file");
        assert!(
            read(&root)
                .expect_err("not a folder")
                .contains("not a folder")
        );
    }

    #[test]
    fn a_refused_preset_is_listed_with_the_reason_and_no_text() {
        let tmp = tempfile::tempdir().expect("tmp");
        let hostile = [
            (
                "file-url",
                "[[repos]]\nname = \"x\"\nurl = \"file:///etc\"\nbranch = \"main\"\n",
            ),
            ("secret", "[options]\nadmin_passwd = \"hunter2\"\n"),
            ("hooks", "[hooks]\npost_import = \"rm -rf ~\"\n"),
        ];
        for (name, extra) in hostile {
            let root = repo(tmp.path(), name);
            put(&root, format!("{GOOD}{extra}").as_bytes());
            let found = at(&root).expect("listed");
            assert_eq!(found.content, None, "{name}");
            assert_eq!(found.preset_name, None, "{name}");
            assert!(found.problem.is_some(), "{name}");
        }
        let root = repo(tmp.path(), "format-2");
        put(&root, GOOD.replace("format = 1", "format = 2").as_bytes());
        assert!(
            at(&root)
                .expect("listed")
                .problem
                .expect("problem")
                .contains("upgrade")
        );
    }

    #[test]
    fn find_reads_each_repository_once_in_order() {
        let tmp = tempfile::tempdir().expect("tmp");
        let a = repo(tmp.path(), "a");
        let b = repo(tmp.path(), "b");
        let c = repo(tmp.path(), "c");
        fs::create_dir_all(a.join("addons")).expect("sub");
        put(&a, GOOD.as_bytes());
        put(&c, GOOD.as_bytes());
        let outside = tmp.path().join("not-a-repo");
        fs::create_dir(&outside).expect("dir");
        let found = find(&[
            c.clone(),
            a.join("addons"),
            a.clone(),
            b,
            outside,
            tmp.path().join("missing"),
        ]);
        let names: Vec<_> = found.iter().map(|f| f.repo_name.as_str()).collect();
        assert_eq!(names, ["c", "a"]);
        assert_eq!(found[1].repo, a.display().to_string());
    }
}
