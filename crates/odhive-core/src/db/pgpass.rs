//! The password file libpq reads (`~/.pgpass`, or `PGPASSFILE`), for
//! OdHive's own connections.
//!
//! Odoo, `pg_dump` and the other client tools read it through libpq; OdHive
//! connects with its own client, so it reads the file the same way when no
//! password is set: lines `host:port:database:user:password`, `*` matching
//! anything, `\` escaping `:` and `\`, `#` comments, first match wins. Like
//! libpq, a file others may read or write (mode not `0600` or stricter), or
//! one that is not a plain file, is ignored — never changed. A Unix socket
//! connection matches the host `localhost` (or the socket folder itself).

use std::fs::File;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use super::target::SOCKET_DIRS;

/// Largest password file read.
const MAX_LEN: u64 = 1024 * 1024;

/// Where a connection goes, as the password file names it.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Host<'a> {
    /// A Unix socket in this folder.
    Socket(&'a Path),
    /// A TCP host name or address.
    Tcp(&'a str),
}

/// The password file: `PGPASSFILE` (from the project or this process) when
/// set, else `~/.pgpass`.
pub(crate) fn file(passfile: Option<&Path>) -> Option<PathBuf> {
    match passfile {
        Some(p) => Some(p.to_path_buf()),
        None => std::env::var_os("HOME")
            .filter(|h| !h.is_empty())
            .map(|h| PathBuf::from(h).join(".pgpass")),
    }
}

/// The password for `user` on `database` at `host:port` from password file
/// `path`; `None` when the file is missing, unsafe or has no matching line.
pub(crate) fn lookup(
    path: &Path,
    host: Host<'_>,
    port: u16,
    database: &str,
    user: &str,
) -> Option<String> {
    let text = read(path)?;
    find(&text, host, port, database, user)
}

/// The file's text when it is a plain file only its owner may read.
fn read(path: &Path) -> Option<String> {
    use rustix::fs::{Mode, OFlags};
    // NONBLOCK: a FIFO does not hang the open.
    let fd = rustix::fs::open(
        path,
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .ok()?;
    let file = File::from(fd);
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.permissions().mode() & 0o077 != 0 || meta.len() > MAX_LEN {
        return None;
    }
    let mut text = String::new();
    file.take(MAX_LEN).read_to_string(&mut text).ok()?;
    Some(text)
}

/// The first line of `text` matching the connection.
fn find(text: &str, host: Host<'_>, port: u16, database: &str, user: &str) -> Option<String> {
    let hosts: Vec<String> = match host {
        Host::Tcp(h) => vec![h.to_owned()],
        Host::Socket(dir) => {
            let dir = dir.to_string_lossy().into_owned();
            if SOCKET_DIRS.contains(&dir.as_str()) {
                vec!["localhost".to_owned(), dir]
            } else {
                vec![dir]
            }
        }
    };
    let port = port.to_string();
    text.lines().find_map(|line| {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line.starts_with('#') || line.trim().is_empty() {
            return None;
        }
        let fields = split(line)?;
        let [h, p, d, u, password] = fields.as_slice() else {
            return None;
        };
        let any = |f: &Field| f.any;
        let is = |f: &Field, v: &str| any(f) || f.text == v;
        let host_ok = any(h) || hosts.contains(&h.text);
        (host_ok && is(p, &port) && is(d, database) && is(u, user)).then(|| password.text.clone())
    })
}

/// One field of a line: its text (escapes removed) and whether it was a
/// bare `*`.
struct Field {
    text: String,
    any: bool,
}

/// The five fields of `line`; `None` with fewer. Text after a fifth `:`
/// belongs to the password, as in libpq.
fn split(line: &str) -> Option<Vec<Field>> {
    let mut fields = Vec::with_capacity(5);
    let mut text = String::new();
    let mut raw = String::new();
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                if let Some(next) = chars.next() {
                    text.push(next);
                    raw.push('\\');
                    raw.push(next);
                }
            }
            ':' if fields.len() < 4 => {
                fields.push(Field {
                    any: raw == "*",
                    text: std::mem::take(&mut text),
                });
                raw.clear();
            }
            c => {
                text.push(c);
                raw.push(c);
            }
        }
    }
    if fields.len() < 4 {
        return None;
    }
    fields.push(Field { any: false, text });
    Some(fields)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::symlink;

    fn sock() -> Host<'static> {
        Host::Socket(Path::new("/run/postgresql"))
    }

    #[test]
    fn first_matching_line_wins_with_wildcards() {
        let text = "# comment\n\
                    db.example:5432:shop:odoo:remote\n\
                    localhost:5432:shop:odoo:first\n\
                    *:*:*:odoo:any\n\
                    *:*:*:*:last\n";
        assert_eq!(
            find(text, sock(), 5432, "shop", "odoo").as_deref(),
            Some("first")
        );
        assert_eq!(
            find(text, Host::Tcp("db.example"), 5432, "shop", "odoo").as_deref(),
            Some("remote")
        );
        assert_eq!(
            find(text, sock(), 5433, "shop", "odoo").as_deref(),
            Some("any")
        );
        assert_eq!(
            find(text, sock(), 5432, "shop", "sid").as_deref(),
            Some("last")
        );
        assert_eq!(
            find(
                "localhost:5432:shop:odoo:x\n",
                sock(),
                5432,
                "other",
                "odoo"
            ),
            None
        );
    }

    #[test]
    fn sockets_outside_the_usual_folders_match_their_path_only() {
        let text = "localhost:*:*:*:local\n/srv/pg:*:*:*:mine\n";
        let own = Host::Socket(Path::new("/srv/pg"));
        assert_eq!(find(text, own, 5432, "d", "u").as_deref(), Some("mine"));
        assert_eq!(find(text, sock(), 5432, "d", "u").as_deref(), Some("local"));
        assert_eq!(find("localhost:*:*:*:x\n", own, 5432, "d", "u"), None);
    }

    #[test]
    fn escapes_and_short_lines() {
        let text = "bad:line\nlocalhost:5432:a\\:b:u:p\\:w\\\\d:extra\n";
        assert_eq!(
            find(text, sock(), 5432, "a:b", "u").as_deref(),
            Some("p:w\\d:extra")
        );
        // An escaped `*` is a literal star, not a wildcard.
        assert_eq!(find("\\*:*:*:*:p\n", sock(), 5432, "d", "u"), None);
        assert_eq!(
            find("localhost:5432:d:u:p\r\n", sock(), 5432, "d", "u").as_deref(),
            Some("p")
        );
    }

    #[test]
    fn unsafe_files_are_ignored_and_left_alone() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("pgpass");
        fs::write(&path, "*:*:*:*:secret\n").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(lookup(&path, sock(), 5432, "d", "u"), None);
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o644
        );
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(
            lookup(&path, sock(), 5432, "d", "u").as_deref(),
            Some("secret")
        );
        // A folder, a FIFO, a missing file: nothing.
        assert_eq!(lookup(tmp.path(), sock(), 5432, "d", "u"), None);
        let fifo = tmp.path().join("fifo");
        rustix::fs::mkfifoat(
            rustix::fs::CWD,
            &fifo,
            rustix::fs::Mode::from_raw_mode(0o600),
        )
        .unwrap();
        assert_eq!(lookup(&fifo, sock(), 5432, "d", "u"), None);
        assert_eq!(
            lookup(&tmp.path().join("none"), sock(), 5432, "d", "u"),
            None
        );
        // A link to a private file is followed, as libpq does.
        let link = tmp.path().join("link");
        symlink(&path, &link).unwrap();
        assert_eq!(
            lookup(&link, sock(), 5432, "d", "u").as_deref(),
            Some("secret")
        );
    }

    #[test]
    fn pgpassfile_wins_over_home() {
        assert_eq!(
            file(Some(Path::new("/x/pass"))),
            Some(PathBuf::from("/x/pass"))
        );
    }
}
