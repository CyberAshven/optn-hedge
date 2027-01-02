// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! What the oracle service keeps in one SQLite file: the signed prices of every
//! oracle, and how far its own oracle has counted.

use super::signer::Counted;
use crate::prices::OraclePrice;
use crate::store::{create_directory, database, open_database};
use optn_core::oracle::{PriceMessage, SignedPrice};
use optn_core::{bail, Result};
use rusqlite::{params, Connection, OptionalExtension, Row, Transaction};
use std::path::Path;
use std::sync::{Mutex, MutexGuard};

const DATABASE_FILE: &str = "oracle.db";
/// Not "WAL": there the newest messages stand in a second file for a while, and
/// a signer that goes on from a copy of the first would sign their numbers again.
const JOURNAL: &str = "DELETE";

const SCHEMA: [&str; 1] = ["CREATE TABLE prices (
       public_key TEXT NOT NULL,
       price_sequence INTEGER NOT NULL,
       timestamp INTEGER NOT NULL,
       message TEXT NOT NULL,
       signature TEXT NOT NULL,
       PRIMARY KEY (public_key, price_sequence)
     ) STRICT, WITHOUT ROWID;
     CREATE INDEX prices_by_time ON prices (public_key, timestamp);
     CREATE TABLE metadata (
       message_sequence INTEGER PRIMARY KEY,
       message TEXT NOT NULL,
       signature TEXT NOT NULL
     ) STRICT;
     CREATE TABLE signer (
       id INTEGER PRIMARY KEY CHECK (id = 1),
       public_key TEXT NOT NULL,
       message_sequence INTEGER NOT NULL,
       price_sequence INTEGER NOT NULL,
       timestamp INTEGER NOT NULL,
       about TEXT NOT NULL
     ) STRICT;"];

pub struct Archive(Mutex<Connection>);

fn signed(row: &Row) -> rusqlite::Result<SignedPrice> {
    Ok(SignedPrice {
        message_hex: row.get(0)?,
        signature_hex: row.get(1)?,
    })
}

impl Archive {
    pub fn open(data_dir: &Path) -> Result<Archive> {
        create_directory(data_dir)?;
        let db = open_database(Some(&data_dir.join(DATABASE_FILE)), JOURNAL, &SCHEMA)?;
        Ok(Archive(Mutex::new(db)))
    }

    #[cfg(test)]
    pub fn in_memory() -> Archive {
        Archive(Mutex::new(open_database(None, JOURNAL, &SCHEMA).unwrap()))
    }

    pub fn db(&self) -> MutexGuard<'_, Connection> {
        self.0.lock().unwrap()
    }

    /// Up to `count` prices of an oracle, newest first, with sequences from
    /// `first` to `last`.
    pub fn prices(
        &self,
        public_key: &str,
        count: usize,
        (first, last): (i64, i64),
    ) -> Result<Vec<SignedPrice>> {
        let db = self.db();
        let sql = "SELECT message, signature FROM prices WHERE public_key = ?1 \
                   AND price_sequence BETWEEN ?2 AND ?3 ORDER BY price_sequence DESC LIMIT ?4";
        let mut query = db.prepare_cached(sql).map_err(database)?;
        let rows = query.query_map(params![public_key, first, last, count as i64], signed);
        rows.and_then(Iterator::collect).map_err(database)
    }

    /// The same for the prices signed between two times.
    pub fn prices_between(
        &self,
        public_key: &str,
        count: usize,
        (first, last): (i64, i64),
        (from, to): (i64, i64),
    ) -> Result<Vec<SignedPrice>> {
        let db = self.db();
        let sql = "SELECT message, signature FROM prices INDEXED BY prices_by_time \
                   WHERE public_key = ?1 AND price_sequence BETWEEN ?2 AND ?3 \
                   AND timestamp BETWEEN ?4 AND ?5 \
                   ORDER BY timestamp DESC, price_sequence DESC LIMIT ?6";
        let mut query = db.prepare_cached(sql).map_err(database)?;
        let limits = params![public_key, first, last, from, to, count as i64];
        let rows = query.query_map(limits, signed);
        rows.and_then(Iterator::collect).map_err(database)
    }

    pub fn newest(&self, public_key: &str) -> Result<Option<SignedPrice>> {
        Ok(self.prices(public_key, 1, (1, i64::MAX))?.pop())
    }

    /// The highest number with a price, or 0.
    pub fn last_number(&self, public_key: &str) -> Result<i64> {
        let sql = "SELECT max(price_sequence) FROM prices WHERE public_key = ?1";
        let last = self
            .db()
            .query_row(sql, [public_key], |row| row.get::<_, Option<i64>>(0));
        Ok(last.map_err(database)?.unwrap_or(0))
    }

    /// The newest gap from `first` to `last`: its lowest and its highest number.
    pub fn newest_gap(
        &self,
        public_key: &str,
        (first, last): (i64, i64),
    ) -> Result<Option<(i64, i64)>> {
        let db = self.db();
        let sql = "SELECT price_sequence FROM prices WHERE public_key = ?1 \
                   AND price_sequence BETWEEN ?2 AND ?3 ORDER BY price_sequence DESC";
        let mut query = db.prepare_cached(sql).map_err(database)?;
        let rows = query.query_map(params![public_key, first, last], |row| row.get(0));
        let mut expected = last;
        for number in rows.map_err(database)? {
            let number: i64 = number.map_err(database)?;
            if number != expected {
                return Ok(Some((number + 1, expected)));
            }
            expected -= 1;
        }
        Ok((expected >= first).then_some((first, expected)))
    }

    /// How many numbers from `first` to `last` have no price.
    pub fn count_missing(&self, public_key: &str, (first, last): (i64, i64)) -> Result<i64> {
        let sql = "SELECT count(*) FROM prices WHERE public_key = ?1 \
                   AND price_sequence BETWEEN ?2 AND ?3";
        let known = self
            .db()
            .query_row(sql, params![public_key, first, last], |row| row.get(0));
        let known: i64 = known.map_err(database)?;
        Ok(last - first + 1 - known)
    }

    /// Adds prices that the oracle has signed; the caller has checked that. Of
    /// its prices the newest `kept` stay.
    pub fn add(&self, public_key: &str, prices: &[OraclePrice], kept: i64) -> Result<()> {
        let mut db = self.db();
        let write = |change: &Transaction| {
            for price in prices {
                change.execute(
                    "INSERT OR IGNORE INTO prices VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![
                        public_key,
                        price.message.price_sequence,
                        price.message.timestamp,
                        price.signed.message_hex,
                        price.signed.signature_hex
                    ],
                )?;
            }
            change.execute(
                "DELETE FROM prices WHERE public_key = ?1 AND price_sequence <= \
                 (SELECT max(price_sequence) FROM prices WHERE public_key = ?1) - ?2",
                params![public_key, kept],
            )
        };
        let change = db.transaction().map_err(database)?;
        write(&change).map_err(database)?;
        change.commit().map_err(database)
    }

    /// What the oracle has said about itself, newest first.
    pub fn metadata(&self, count: usize) -> Result<Vec<SignedPrice>> {
        let db = self.db();
        let sql = "SELECT message, signature FROM metadata ORDER BY message_sequence DESC LIMIT ?1";
        let mut query = db.prepare_cached(sql).map_err(database)?;
        let rows = query.query_map([count as i64], signed);
        rows.and_then(Iterator::collect).map_err(database)
    }

    /// Where the own oracle has got to; `None` before its first message.
    pub fn counted(&self) -> Result<Option<Counted>> {
        let sql =
            "SELECT public_key, message_sequence, price_sequence, timestamp, about FROM signer";
        let read = |row: &Row| {
            Ok(Counted {
                public_key: row.get(0)?,
                message_sequence: row.get(1)?,
                price_sequence: row.get(2)?,
                timestamp: row.get(3)?,
                about: row.get(4)?,
            })
        };
        self.db()
            .query_row(sql, [], read)
            .optional()
            .map_err(database)
    }

    /// Stores what the own oracle has signed together with how far that brings
    /// it. These prices stay for good: a contract may need them months later. It
    /// is an error when a number is taken, or when somebody else has counted on
    /// since `before`.
    pub fn publish(
        &self,
        before: &Counted,
        counted: &Counted,
        price: Option<(&PriceMessage, &SignedPrice)>,
        metadata: &[(i64, SignedPrice)],
    ) -> Result<()> {
        let mut db = self.db();
        let write = |change: &Transaction| {
            if let Some((message, signed)) = price {
                change.execute(
                    "INSERT INTO prices VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![
                        counted.public_key,
                        message.price_sequence,
                        message.timestamp,
                        signed.message_hex,
                        signed.signature_hex
                    ],
                )?;
            }
            for (sequence, signed) in metadata {
                change.execute(
                    "INSERT INTO metadata VALUES (?1, ?2, ?3)",
                    params![sequence, signed.message_hex, signed.signature_hex],
                )?;
            }
            change.execute(
                "INSERT INTO signer VALUES (1, ?1, ?2, ?3, ?4, ?5) ON CONFLICT (id) DO UPDATE \
                 SET message_sequence = ?2, price_sequence = ?3, timestamp = ?4, about = ?5 \
                 WHERE public_key = ?1 AND message_sequence = ?6",
                params![
                    counted.public_key,
                    counted.message_sequence,
                    counted.price_sequence,
                    counted.timestamp,
                    counted.about,
                    before.message_sequence
                ],
            )
        };
        let change = db.transaction().map_err(database)?;
        if write(&change).map_err(database)? == 0 {
            bail!("another program signs with the same data");
        }
        change.commit().map_err(database)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{sign_price, TempDir, START};
    use optn_core::crypto::Key;

    const EVERYTHING: (i64, i64) = (1, i64::MAX);

    /// Signed one minute after the one before it.
    fn price(sequence: i64) -> OraclePrice {
        let key = Key::from_secret(&[7; 32]).unwrap();
        sign_price(&key, START + sequence * 60, sequence, 40_000 + sequence)
    }

    fn numbers(prices: Result<Vec<SignedPrice>>) -> Vec<i64> {
        let known = |signed: &SignedPrice| (1..=40).find(|&n| price(n).signed == *signed);
        let prices = prices.unwrap();
        prices.iter().map(|signed| known(signed).unwrap()).collect()
    }

    fn sequences(archive: &Archive, count: usize, range: (i64, i64)) -> Vec<i64> {
        numbers(archive.prices("a", count, range))
    }

    #[test]
    fn prices_come_newest_first_and_within_the_range() {
        let archive = Archive::in_memory();
        archive.add("a", &[3, 1, 5, 4].map(price), 9).unwrap();
        archive.add("b", &[price(9)], 9).unwrap();
        assert_eq!(sequences(&archive, 10, EVERYTHING), [5, 4, 3, 1]);
        assert_eq!(sequences(&archive, 2, EVERYTHING), [5, 4]);
        assert_eq!(sequences(&archive, 10, (1, 4)), [4, 3, 1]);
        assert_eq!(sequences(&archive, 1, (1, 3)), [3]);
        assert!(sequences(&archive, 10, (6, 9)).is_empty());
        assert_eq!(archive.newest("a"), Ok(Some(price(5).signed)));
        assert_eq!(archive.newest("c"), Ok(None));
    }

    #[test]
    fn prices_are_found_by_their_time() {
        let archive = Archive::in_memory();
        archive.add("a", &[3, 1, 5, 4].map(price), 9).unwrap();
        archive.add("b", &[price(2)], 9).unwrap();
        let between = |count, sequences, from: i64, to: i64| {
            let times = (START + from, START + to);
            numbers(archive.prices_between("a", count, sequences, times))
        };
        assert_eq!(between(9, EVERYTHING, 180, 240), [4, 3]);
        assert!(between(9, EVERYTHING, 181, 239).is_empty());
        // The last one before a moment.
        assert_eq!(between(1, EVERYTHING, 0, 299), [4]);
        assert_eq!(between(9, (1, 3), 0, 9_999), [3, 1]);
    }

    #[test]
    fn what_was_read_is_still_there_after_a_restart() {
        let dir = TempDir::new();
        let archive = Archive::open(dir.path()).unwrap();
        archive.add("a", &[1, 2].map(price), 9).unwrap();
        // The same price once more, from another relay, changes nothing.
        archive.add("a", &[2, 3].map(price), 9).unwrap();
        drop(archive);
        let archive = Archive::open(dir.path()).unwrap();
        assert_eq!(sequences(&archive, 10, EVERYTHING), [3, 2, 1]);
    }

    #[test]
    fn of_the_prices_of_others_the_newest_are_kept() {
        let archive = Archive::in_memory();
        archive.add("a", &[1, 2, 12].map(price), 11).unwrap();
        assert_eq!(sequences(&archive, 10, EVERYTHING), [12, 2]);
        archive.add("a", &[price(13)], 11).unwrap();
        assert_eq!(sequences(&archive, 10, EVERYTHING), [13, 12]);
    }

    /// A contract can need them months later.
    #[test]
    fn the_prices_of_the_own_oracle_all_stay() {
        let archive = Archive::in_memory();
        let mut before = Counted {
            public_key: "own".into(),
            ..Counted::default()
        };
        for sequence in [1, 2_000_000] {
            let price = price(sequence);
            let counted = Counted {
                message_sequence: sequence,
                price_sequence: sequence,
                ..before.clone()
            };
            let signed = Some((&price.message, &price.signed));
            archive.publish(&before, &counted, signed, &[]).unwrap();
            before = counted;
        }
        let missing = archive.count_missing("own", (1, 2_000_000));
        assert_eq!(missing, Ok(1_999_998));
    }

    #[test]
    fn missing_numbers_are_found() {
        let archive = Archive::in_memory();
        archive.add("a", &[3, 4, 7, 9].map(price), 100).unwrap();
        archive.add("b", &[5, 6, 8].map(price), 100).unwrap();
        for (range, gap, count) in [
            ((1, 9), Some((8, 8)), 5),
            ((1, 7), Some((5, 6)), 4),
            ((1, 5), Some((5, 5)), 3),
            ((1, 4), Some((1, 2)), 2),
            ((2, 4), Some((2, 2)), 1),
            ((3, 4), None, 0),
            ((9, 9), None, 0),
            ((9, 11), Some((10, 11)), 2),
        ] {
            assert_eq!(archive.newest_gap("a", range), Ok(gap), "{range:?}");
            assert_eq!(archive.count_missing("a", range), Ok(count), "{range:?}");
        }
        assert_eq!(archive.last_number("a"), Ok(9));
        assert_eq!(archive.last_number("c"), Ok(0));
        // Of an oracle without any price nothing is missing.
        assert_eq!(archive.newest_gap("c", (1, 0)), Ok(None));
        assert_eq!(archive.count_missing("c", (1, 0)), Ok(0));
    }

    /// A power loss right after a price was sent must not take back its number.
    #[test]
    fn a_change_is_on_disk_and_in_one_file() {
        let dir = TempDir::new();
        let archive = Archive::open(dir.path()).unwrap();
        archive.add("a", &[price(1)], 9).unwrap();
        let db = archive.db();
        let pragma = |name: &str| {
            let read = |row: &Row| row.get::<_, rusqlite::types::Value>(0);
            db.query_row(&format!("PRAGMA {name}"), [], read).unwrap()
        };
        // 3 is EXTRA: the journal is gone for good before a change counts.
        assert_eq!(pragma("synchronous"), 3.into());
        assert_eq!(pragma("journal_mode"), "delete".to_string().into());
        let files = std::fs::read_dir(dir.path()).unwrap();
        let files: Vec<_> = files.map(|file| file.unwrap().file_name()).collect();
        assert_eq!(files, [DATABASE_FILE]);
    }
}
