//! What the oracle service keeps in one SQLite file: the signed prices of every
//! oracle, and how far its own oracle has counted.

use super::signer::Counted;
use crate::prices::{OraclePrice, MAX_HISTORY};
use crate::store::{create_directory, database, open_database};
use optn_core::oracle::{PriceMessage, SignedPrice};
use optn_core::Result;
use rusqlite::{params, Connection, OptionalExtension, Row, Transaction};
use std::path::Path;
use std::sync::{Mutex, MutexGuard};

const DATABASE_FILE: &str = "oracle.db";

const SCHEMA: [&str; 1] = ["CREATE TABLE prices (
       public_key TEXT NOT NULL,
       price_sequence INTEGER NOT NULL,
       message TEXT NOT NULL,
       signature TEXT NOT NULL,
       PRIMARY KEY (public_key, price_sequence)
     ) STRICT, WITHOUT ROWID;
     CREATE TABLE mirrors (public_key TEXT PRIMARY KEY, read_to INTEGER NOT NULL) STRICT;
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

/// Of each oracle the newest prices are kept, as many as the server keeps.
fn forget_old(change: &Transaction, public_key: &str) -> rusqlite::Result<usize> {
    change.execute(
        "DELETE FROM prices WHERE public_key = ?1 AND price_sequence <= \
         (SELECT max(price_sequence) FROM prices WHERE public_key = ?1) - ?2",
        params![public_key, MAX_HISTORY as i64],
    )
}

impl Archive {
    pub fn open(data_dir: &Path) -> Result<Archive> {
        create_directory(data_dir)?;
        let db = open_database(Some(&data_dir.join(DATABASE_FILE)), &SCHEMA)?;
        Ok(Archive(Mutex::new(db)))
    }

    #[cfg(test)]
    pub fn in_memory() -> Archive {
        Archive(Mutex::new(open_database(None, &SCHEMA).unwrap()))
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

    pub fn newest(&self, public_key: &str) -> Result<Option<SignedPrice>> {
        Ok(self.prices(public_key, 1, (1, i64::MAX))?.pop())
    }

    /// How far the prices of an oracle have been read from the relay above: up
    /// to here each one is in the archive, or that relay did not have it.
    pub fn read_to(&self, public_key: &str) -> Result<i64> {
        let sql = "SELECT read_to FROM mirrors WHERE public_key = ?1";
        let read_to = self
            .db()
            .query_row(sql, [public_key], |row| row.get(0))
            .optional();
        Ok(read_to.map_err(database)?.unwrap_or(0))
    }

    /// From how many oracles prices have been read.
    pub fn mirrored(&self) -> Result<i64> {
        let sql = "SELECT count(*) FROM mirrors";
        self.db()
            .query_row(sql, [], |row| row.get(0))
            .map_err(database)
    }

    /// Adds prices that the oracle has signed; the caller has checked that.
    pub fn add(&self, public_key: &str, prices: &[OraclePrice], read_to: i64) -> Result<()> {
        let mut db = self.db();
        let write = |change: &Transaction| {
            for price in prices {
                change.execute(
                    "INSERT OR IGNORE INTO prices VALUES (?1, ?2, ?3, ?4)",
                    params![
                        public_key,
                        price.message.price_sequence,
                        price.signed.message_hex,
                        price.signed.signature_hex
                    ],
                )?;
            }
            forget_old(change, public_key)?;
            change.execute(
                "INSERT OR REPLACE INTO mirrors VALUES (?1, ?2)",
                params![public_key, read_to],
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
    /// it. A sequence that is taken already is an error.
    pub fn publish(
        &self,
        counted: &Counted,
        price: Option<(&PriceMessage, &SignedPrice)>,
        metadata: &[(i64, SignedPrice)],
    ) -> Result<()> {
        let mut db = self.db();
        let write = |change: &Transaction| {
            if let Some((message, signed)) = price {
                change.execute(
                    "INSERT INTO prices VALUES (?1, ?2, ?3, ?4)",
                    params![
                        counted.public_key,
                        message.price_sequence,
                        signed.message_hex,
                        signed.signature_hex
                    ],
                )?;
                forget_old(change, &counted.public_key)?;
            }
            for (sequence, signed) in metadata {
                change.execute(
                    "INSERT INTO metadata VALUES (?1, ?2, ?3)",
                    params![sequence, signed.message_hex, signed.signature_hex],
                )?;
            }
            change.execute(
                "INSERT OR REPLACE INTO signer VALUES (1, ?1, ?2, ?3, ?4, ?5)",
                params![
                    counted.public_key,
                    counted.message_sequence,
                    counted.price_sequence,
                    counted.timestamp,
                    counted.about
                ],
            )
        };
        let change = db.transaction().map_err(database)?;
        write(&change).map_err(database)?;
        change.commit().map_err(database)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{sign_price, TempDir, START};
    use optn_core::crypto::Key;

    const EVERYTHING: (i64, i64) = (1, i64::MAX);

    fn price(sequence: i64) -> OraclePrice {
        let key = Key::from_secret(&[7; 32]).unwrap();
        sign_price(&key, START, sequence, 40_000 + sequence)
    }

    fn sequences(archive: &Archive, count: usize, range: (i64, i64)) -> Vec<i64> {
        let prices = archive.prices("a", count, range).unwrap();
        let known = |signed: &SignedPrice| (1..=40).find(|&n| price(n).signed == *signed);
        prices.iter().map(|signed| known(signed).unwrap()).collect()
    }

    #[test]
    fn prices_come_newest_first_and_within_the_range() {
        let archive = Archive::in_memory();
        archive.add("a", &[3, 1, 5, 4].map(price), 5).unwrap();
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
    fn what_was_read_is_still_there_after_a_restart() {
        let dir = TempDir::new();
        let archive = Archive::open(dir.path()).unwrap();
        assert_eq!(archive.read_to("a"), Ok(0));
        archive.add("a", &[1, 2].map(price), 2).unwrap();
        // The same price once more, from another relay, changes nothing.
        archive.add("a", &[2, 3].map(price), 3).unwrap();
        drop(archive);
        let archive = Archive::open(dir.path()).unwrap();
        assert_eq!(sequences(&archive, 10, EVERYTHING), [3, 2, 1]);
        assert_eq!(archive.read_to("a"), Ok(3));
    }

    #[test]
    fn only_the_newest_prices_are_kept() {
        let archive = Archive::in_memory();
        let kept = MAX_HISTORY as i64;
        let numbered = |sequence| {
            let mut price = price(1);
            price.message.price_sequence = sequence;
            price
        };
        archive
            .add("a", &[10, 11, kept + 10].map(numbered), 0)
            .unwrap();
        let left = |archive: &Archive| {
            let sql = "SELECT min(price_sequence), count(*) FROM prices";
            let read = |row: &Row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?));
            archive.db().query_row(sql, [], read).unwrap()
        };
        assert_eq!(left(&archive), (11, 2));
        archive.add("a", &[numbered(kept + 11)], 0).unwrap();
        assert_eq!(left(&archive), (kept + 10, 2));
    }
}
