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
