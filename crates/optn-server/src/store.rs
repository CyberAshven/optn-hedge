//! The server's state in one SQLite file. Reads come from memory. A write goes
//! to the database first, in a transaction, and to memory once it is on disk.

use crate::records::{
    BatchRecord, Reputation, SeriesOrder, SeriesState, StoredOffer, StoredP2pOffer,
};
use optn_core::types::Contract;
use optn_core::{bail, Error, Result};
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde::{de::DeserializeOwned, Serialize};
use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const DATABASE_FILE: &str = "optn-hedge.db";
/// Batches kept in memory for the API. The database keeps them all.
const BATCHES_IN_MEMORY: usize = 5_000;

const SCHEMA_VERSION: i64 = 2;
const SCHEMA: [&str; SCHEMA_VERSION as usize] = [
    "CREATE TABLE offers (id TEXT PRIMARY KEY, body TEXT NOT NULL) STRICT;
     CREATE TABLE contracts (address TEXT PRIMARY KEY, status TEXT NOT NULL, body TEXT NOT NULL) STRICT;
     CREATE INDEX contracts_status ON contracts (status);
     CREATE TABLE orders (id TEXT PRIMARY KEY, body TEXT NOT NULL) STRICT;
     CREATE TABLE batches (seq INTEGER PRIMARY KEY AUTOINCREMENT, body TEXT NOT NULL) STRICT;
     CREATE TABLE series_states (series_id TEXT PRIMARY KEY, body TEXT NOT NULL) STRICT;
     CREATE TABLE reputations (
       public_key TEXT PRIMARY KEY,
       fundings_completed INTEGER NOT NULL,
       funding_defaults INTEGER NOT NULL
     ) STRICT;
     CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL) STRICT;",
    "CREATE TABLE onchain_offers (id TEXT PRIMARY KEY, status TEXT NOT NULL, body TEXT NOT NULL) STRICT;
     CREATE INDEX onchain_offers_status ON onchain_offers (status);",
];

fn database(error: rusqlite::Error) -> Error {
    Error::new(format!("Database error: {error}"))
}

/// Everything written together: all of it or nothing.
#[derive(Default)]
pub struct Changes {
    pub p2p_offers: Vec<StoredP2pOffer>,
    pub contracts: Vec<Contract>,
    pub orders: Vec<SeriesOrder>,
    pub offers: Vec<StoredOffer>,
    pub batch: Option<BatchRecord>,
    pub series_state: Option<SeriesState>,
    /// Keys that were to fund a contract, and whether they did.
    pub fundings: Vec<(String, bool)>,
}

struct State {
    db: Connection,
    p2p_offers: BTreeMap<String, Arc<StoredP2pOffer>>,
    contracts: BTreeMap<String, Arc<Contract>>,
    orders: BTreeMap<String, Arc<SeriesOrder>>,
    offers: BTreeMap<String, Arc<StoredOffer>>,
    batches: VecDeque<Arc<BatchRecord>>,
    series_states: BTreeMap<String, SeriesState>,
    reputations: BTreeMap<String, Reputation>,
    next_order_seq: i64,
}

pub struct Store {
    state: Mutex<State>,
    /// `None` for a database in memory.
    path: Option<PathBuf>,
}

fn json(record: &impl Serialize) -> String {
    serde_json::to_string(record).expect("records are plain data")
}

fn load<T: DeserializeOwned>(db: &Connection, sql: &str) -> Result<Vec<T>> {
    let mut statement = db.prepare(sql).map_err(database)?;
    let bodies = statement
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(database)?;
    let mut out = Vec::new();
    for body in bodies {
        let body = body.map_err(database)?;
        out.push(serde_json::from_str(&body).map_err(|error| {
            let start: String = body.chars().take(120).collect();
            Error::new(format!("Unreadable database record: {error} in {start}"))
        })?);
    }
    Ok(out)
}

fn migrate(db: &mut Connection) -> Result<()> {
    let version: i64 = db
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(database)?;
    if version > SCHEMA_VERSION {
        bail!("Database schema version {version} is newer than this server ({SCHEMA_VERSION}).");
    }
    let steps = SCHEMA[version as usize..].concat();
    db.execute_batch(&format!(
        "BEGIN IMMEDIATE; {steps} PRAGMA user_version = {SCHEMA_VERSION}; COMMIT;"
    ))
    .map_err(database)
}

impl Store {
    pub fn open(data_dir: &Path) -> Result<Store> {
        std::fs::create_dir_all(data_dir)
            .map_err(|error| Error::new(format!("Cannot create {data_dir:?}: {error}")))?;
        let path = data_dir.join(DATABASE_FILE);
        let db = Connection::open(&path).map_err(database)?;
        db.pragma_update(None, "journal_mode", "WAL")
            .map_err(database)?;
        Store::load(db, Some(path))
    }

    /// Forgotten when dropped: for commands that keep nothing, and for tests.
    pub fn in_memory() -> Result<Store> {
        Store::load(Connection::open_in_memory().map_err(database)?, None)
    }

    fn load(mut db: Connection, path: Option<PathBuf>) -> Result<Store> {
        db.pragma_update(None, "synchronous", "FULL")
            .map_err(database)?;
        db.busy_timeout(Duration::from_secs(5)).map_err(database)?;
        migrate(&mut db)?;
        let p2p_offers: Vec<StoredP2pOffer> = load(&db, "SELECT body FROM offers")?;
        let contracts: Vec<Contract> = load(&db, "SELECT body FROM contracts")?;
        let orders: Vec<SeriesOrder> = load(&db, "SELECT body FROM orders")?;
        let offers: Vec<StoredOffer> = load(&db, "SELECT body FROM onchain_offers")?;
        let batches: Vec<BatchRecord> = load(
            &db,
            &format!(
                "SELECT body FROM (SELECT seq, body FROM batches ORDER BY seq DESC \
                 LIMIT {BATCHES_IN_MEMORY}) ORDER BY seq"
            ),
        )?;
        let states: Vec<SeriesState> = load(&db, "SELECT body FROM series_states")?;
        let reputations: Vec<Reputation> = load(
            &db,
            "SELECT json_object('publicKey', public_key, 'fundingsCompleted', fundings_completed, \
             'fundingDefaults', funding_defaults) FROM reputations",
        )?;
        let next_order_seq: Option<String> = db
            .query_row(
                "SELECT value FROM meta WHERE key = 'next_order_seq'",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(database)?;
        let next_order_seq = match next_order_seq.map(|text| text.parse::<i64>()) {
            None => 1,
            Some(Ok(seq)) => seq,
            Some(Err(_)) => bail!("The database holds an unreadable order sequence."),
        };
        let state = State {
            p2p_offers: by_key(p2p_offers, |o| &o.offer.id),
            contracts: by_key(contracts, |c| &c.contract_address),
            orders: by_key(orders, |o| &o.id),
            offers: by_key(offers, |o| &o.offer.id),
            batches: batches.into_iter().map(Arc::new).collect(),
            series_states: states
                .into_iter()
                .map(|state| (state.series_id.clone(), state))
                .collect(),
            reputations: reputations
                .into_iter()
                .map(|reputation| (reputation.public_key.clone(), reputation))
                .collect(),
            next_order_seq,
            db,
        };
        Ok(Store {
            state: Mutex::new(state),
            path,
        })
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    /// Writes a complete copy of the database to `target`, which must not exist.
    /// Other requests go on meanwhile.
    pub fn backup_to(&self, target: &Path) -> Result<()> {
        let Some(path) = &self.path else {
            bail!("A database in memory has no backup.");
        };
        let db = Connection::open(path).map_err(database)?;
        db.execute("VACUUM INTO ?1", [target.to_string_lossy()])
            .map_err(database)?;
        Ok(())
    }

    /// Moves everything into the main file, for a clean stop.
    pub fn close(&self) {
        let checkpoint = self
            .state()
            .db
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
        if let Err(error) = checkpoint {
            eprintln!("Database checkpoint failed: {error}");
        }
    }

    pub fn save(&self, changes: Changes) -> Result<()> {
        let mut state = self.state();
        let mut reputations = BTreeMap::new();
        for (public_key, funded) in &changes.fundings {
            let reputation = reputations
                .entry(public_key.clone())
                .or_insert_with(|| state.reputation(public_key));
            if *funded {
                reputation.fundings_completed += 1;
            } else {
                reputation.funding_defaults += 1;
            }
        }
        let write = state
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(database)?;
        write_changes(&write, &changes, &reputations).map_err(database)?;
        write.commit().map_err(database)?;

        state
            .p2p_offers
            .extend(by_key(changes.p2p_offers, |o| &o.offer.id));
        state
            .contracts
            .extend(by_key(changes.contracts, |c| &c.contract_address));
        state.orders.extend(by_key(changes.orders, |o| &o.id));
        state.offers.extend(by_key(changes.offers, |o| &o.offer.id));
        state.reputations.extend(reputations);
        if let Some(series) = changes.series_state {
            state.series_states.insert(series.series_id.clone(), series);
        }
        if let Some(batch) = changes.batch {
            state.batches.push_back(Arc::new(batch));
            if state.batches.len() > BATCHES_IN_MEMORY {
                state.batches.pop_front();
            }
        }
        Ok(())
    }

    pub fn save_contract(&self, contract: Contract) -> Result<()> {
        self.save(Changes {
            contracts: vec![contract],
            ..Changes::default()
        })
    }

    pub fn save_series_state(&self, state: SeriesState) -> Result<()> {
        self.save(Changes {
            series_state: Some(state),
            ..Changes::default()
        })
    }

    /// The next arrival number. It is on disk before it is used, so a restart
    /// never gives one out twice.
    pub fn take_order_seq(&self) -> Result<i64> {
        let mut state = self.state();
        let seq = state.next_order_seq;
        state
            .db
            .execute(
                "INSERT OR REPLACE INTO meta (key, value) VALUES ('next_order_seq', ?1)",
                [(seq + 1).to_string()],
            )
            .map_err(database)?;
        state.next_order_seq = seq + 1;
        Ok(seq)
    }

    pub fn p2p_offers(&self) -> Vec<Arc<StoredP2pOffer>> {
        self.state().p2p_offers.values().cloned().collect()
    }

    pub fn p2p_offer(&self, id: &str) -> Option<Arc<StoredP2pOffer>> {
        self.state().p2p_offers.get(id).cloned()
    }

    pub fn contracts(&self) -> Vec<Arc<Contract>> {
        self.state().contracts.values().cloned().collect()
    }

    pub fn contract(&self, address: &str) -> Option<Arc<Contract>> {
        self.state().contracts.get(address).cloned()
    }

    pub fn orders(&self) -> Vec<Arc<SeriesOrder>> {
        self.state().orders.values().cloned().collect()
    }

    pub fn order(&self, id: &str) -> Option<Arc<SeriesOrder>> {
        self.state().orders.get(id).cloned()
    }

    pub fn offers(&self) -> Vec<Arc<StoredOffer>> {
        self.state().offers.values().cloned().collect()
    }

    pub fn offer(&self, id: &str) -> Option<Arc<StoredOffer>> {
        self.state().offers.get(id).cloned()
    }

    /// The newest `limit` batches, newest first.
    pub fn latest_batches(&self, series_id: Option<&str>, limit: usize) -> Vec<Arc<BatchRecord>> {
        self.state()
            .batches
            .iter()
            .rev()
            .filter(|batch| series_id.is_none_or(|id| batch.series_id == id))
            .take(limit)
            .cloned()
            .collect()
    }

    pub fn series_state(&self, series_id: &str) -> Option<SeriesState> {
        self.state().series_states.get(series_id).cloned()
    }

    pub fn series_states(&self) -> Vec<SeriesState> {
        self.state().series_states.values().cloned().collect()
    }

    pub fn reputation(&self, public_key: &str) -> Reputation {
        self.state().reputation(public_key)
    }
}

impl State {
    fn reputation(&self, public_key: &str) -> Reputation {
        let known = self.reputations.get(public_key).cloned();
        known.unwrap_or_else(|| Reputation {
            public_key: public_key.to_string(),
            ..Reputation::default()
        })
    }
}

fn by_key<T>(records: Vec<T>, key: impl Fn(&T) -> &String) -> BTreeMap<String, Arc<T>> {
    let keyed = records.into_iter().map(|r| (key(&r).clone(), Arc::new(r)));
    keyed.collect()
}

fn write_changes(
    db: &Transaction,
    changes: &Changes,
    reputations: &BTreeMap<String, Reputation>,
) -> rusqlite::Result<()> {
    for offer in &changes.p2p_offers {
        db.prepare_cached("INSERT OR REPLACE INTO offers (id, body) VALUES (?1, ?2)")?
            .execute([&offer.offer.id, &json(offer)])?;
    }
    for contract in &changes.contracts {
        db.prepare_cached(
            "INSERT OR REPLACE INTO contracts (address, status, body) VALUES (?1, ?2, ?3)",
        )?
        .execute([
            &contract.contract_address,
            contract.status.as_str(),
            &json(contract),
        ])?;
    }
    for order in &changes.orders {
        db.prepare_cached("INSERT OR REPLACE INTO orders (id, body) VALUES (?1, ?2)")?
            .execute([&order.id, &json(order)])?;
    }
    for offer in &changes.offers {
        db.prepare_cached(
            "INSERT OR REPLACE INTO onchain_offers (id, status, body) VALUES (?1, ?2, ?3)",
        )?
        .execute([&offer.offer.id, offer.offer.status.as_str(), &json(offer)])?;
    }
    if let Some(batch) = &changes.batch {
        db.execute("INSERT INTO batches (body) VALUES (?1)", [json(batch)])?;
    }
    if let Some(state) = &changes.series_state {
        db.execute(
            "INSERT OR REPLACE INTO series_states (series_id, body) VALUES (?1, ?2)",
            [&state.series_id, &json(state)],
        )?;
    }
    for reputation in reputations.values() {
        db.execute(
            "INSERT OR REPLACE INTO reputations (public_key, fundings_completed, funding_defaults) \
             VALUES (?1, ?2, ?3)",
            params![
                reputation.public_key,
                reputation.fundings_completed,
                reputation.funding_defaults
            ],
        )?;
    }
    Ok(())
}
