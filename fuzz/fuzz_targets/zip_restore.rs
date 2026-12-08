//! Fuzzes the Odoo backup zip reader used by restore and upload: any bytes
//! must be refused or unpacked without panicking, and what is unpacked must
//! stay inside the destination (only `dump.sql`, `manifest.json` and
//! `filestore/…`, plain files and folders, no link), within the byte limit,
//! and match what the reader reports. The cheap upload check must refuse
//! everything the extraction refuses for its entries.
#![no_main]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use libfuzzer_sys::fuzz_target;
use odhive_core::db::archive::{
    ArchiveError, DUMP_SQL, DumpFormat, ExtractLimits, FILESTORE_DIR, MANIFEST_JSON,
    check_odoo_zip, detect, extract_odoo_zip,
};

const LIMITS: ExtractLimits = ExtractLimits {
    max_bytes: 1024 * 1024,
    max_ratio: 200,
    max_entries: 64,
};

fuzz_target!(|data: &[u8]| {
    let work = std::env::temp_dir().join(format!("odhive-fuzz-zip-{}", std::process::id()));
    let _ = fs::remove_dir_all(&work);
    fs::create_dir_all(&work).expect("work dir");
    let zip = work.join("in.zip");
    fs::write(&zip, data).expect("write input");
    let dest = work.join("out");

    match detect(&zip) {
        Ok(DumpFormat::Zip) => assert!(data.starts_with(b"PK")),
        Ok(_) => {}
        Err(ArchiveError::Empty) => assert!(data.is_empty()),
        Err(_) => {}
    }

    let checked = check_odoo_zip(&zip, LIMITS);
    let extracted = extract_odoo_zip(&zip, &dest, LIMITS, &AtomicBool::new(false));
    if let Ok(ext) = extracted {
        assert!(checked.is_ok(), "checked {checked:?} but unpacked");
        assert!(ext.bytes <= LIMITS.max_bytes);
        assert_eq!(ext.dump_sql, dest.join(DUMP_SQL));
        assert!(ext.dump_sql.symlink_metadata().expect("dump.sql").is_file());
        let mut files = Vec::new();
        walk(&dest, &mut files);
        let mut total = 0;
        let mut in_filestore = 0;
        for (path, len) in &files {
            let rel = path.strip_prefix(&dest).expect("inside the destination");
            assert!(
                rel == Path::new(DUMP_SQL)
                    || rel == Path::new(MANIFEST_JSON)
                    || rel.starts_with(FILESTORE_DIR),
                "unexpected file {rel:?}"
            );
            total += len;
            in_filestore += u64::from(rel.starts_with(FILESTORE_DIR));
        }
        assert_eq!(total, ext.bytes);
        assert_eq!(in_filestore, ext.filestore_files);
        assert_eq!(ext.filestore.is_some(), dest.join(FILESTORE_DIR).is_dir());
    }
    let _ = fs::remove_dir_all(&work);
});

/// Every file below `dir`, with its size; panics on anything but plain
/// files and folders.
fn walk(dir: &Path, out: &mut Vec<(PathBuf, u64)>) {
    for entry in fs::read_dir(dir).expect("read_dir") {
        let entry = entry.expect("entry");
        let meta = entry.path().symlink_metadata().expect("metadata");
        if meta.is_dir() {
            walk(&entry.path(), out);
        } else {
            assert!(meta.is_file(), "not a plain file: {:?}", entry.path());
            out.push((entry.path(), meta.len()));
        }
    }
}
