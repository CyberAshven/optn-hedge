// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! Copies of the database on a timer. A failed run never removes an older copy.
//! Copy the directory to another machine as well.

use crate::store::Store;
use optn_core::oracle::iso_time;
use optn_core::{Error, Result};
use std::path::{Path, PathBuf};

const PREFIX: &str = "optn-hedge-";
const SUFFIX: &str = ".db";

/// `optn-hedge-20261212T081500Z.db`: names sort by time.
fn file_name(now_ms: i64) -> String {
    let stamp = iso_time(now_ms.div_euclid(1_000)).replace(".000", "");
    format!("{PREFIX}{}{SUFFIX}", stamp.replace(['-', ':'], ""))
}

/// Writes one copy and deletes the oldest ones beyond `keep`.
pub fn run(store: &Store, dir: &Path, keep: usize, now_ms: i64) -> Result<PathBuf> {
    let failed = |error: std::io::Error| Error::new(format!("Backup in {dir:?}: {error}"));
    std::fs::create_dir_all(dir).map_err(failed)?;
    let target = dir.join(file_name(now_ms));
    let partial = target.with_extension("db.partial");
    if partial.exists() {
        std::fs::remove_file(&partial).map_err(failed)?;
    }
    store.backup_to(&partial)?;
    std::fs::rename(&partial, &target).map_err(failed)?;

    let mut copies = Vec::new();
    for entry in std::fs::read_dir(dir).map_err(failed)? {
        let name = entry.map_err(failed)?.file_name();
        let text = name.to_string_lossy();
        if text.starts_with(PREFIX) && text.ends_with(SUFFIX) {
            copies.push(name);
        }
    }
    copies.sort();
    for old in &copies[..copies.len().saturating_sub(keep)] {
        std::fs::remove_file(dir.join(old)).map_err(failed)?;
    }
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::DATABASE_FILE;
    use crate::testing::TempDir;

    const NOW: i64 = 1_760_000_000_000;

    #[test]
    fn a_copy_is_a_complete_database() {
        let dir = TempDir::new();
        let store = Store::open(&dir.path().join("data")).unwrap();
        store.take_order_seq().unwrap();
        let backups = dir.path().join("backups");
        std::fs::create_dir(&backups).unwrap();
        let name = "optn-hedge-20251009T085320Z.db";
        // What a run that was interrupted leaves behind.
        let partial = backups.join(format!("{name}.partial"));
        std::fs::write(&partial, "half").unwrap();

        assert_eq!(run(&store, &backups, 2, NOW), Ok(backups.join(name)));
        assert!(!partial.exists());
        std::fs::rename(backups.join(name), backups.join(DATABASE_FILE)).unwrap();
        let restored = Store::open(&backups).unwrap();
        assert_eq!(restored.take_order_seq(), Ok(2));
        assert_eq!(store.take_order_seq(), Ok(2));
    }

    #[test]
    fn the_oldest_copies_go_and_other_files_stay() {
        let dir = TempDir::new();
        let store = Store::open(&dir.path().join("data")).unwrap();
        let backups = dir.path().join("backups");
        std::fs::create_dir(&backups).unwrap();
        std::fs::write(backups.join("notes.db"), "mine").unwrap();
        for minute in 0..4 {
            run(&store, &backups, 2, NOW + minute * 60_000).unwrap();
        }
        let mut names: Vec<_> = std::fs::read_dir(&backups)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        let expected = [
            "notes.db",
            "optn-hedge-20251009T085520Z.db",
            "optn-hedge-20251009T085620Z.db",
        ];
        assert_eq!(names, expected);
    }

    #[test]
    fn a_run_that_fails_removes_nothing() {
        let dir = TempDir::new();
        let copy = dir.path().join("optn-hedge-20251009T085320Z.db");
        std::fs::write(&copy, "older").unwrap();
        let store = Store::in_memory().unwrap();
        assert!(run(&store, dir.path(), 0, NOW + 1_000).is_err());
        assert!(copy.exists());
    }
}
