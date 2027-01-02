// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! The server's state in one SQLite file. Reads come from memory. A write goes
//! to the database first, in a transaction, and to memory once it is on disk.

use crate::records::{
    BatchRecord, Reputation, SeriesOrder, SeriesState, StoredOffer, StoredOption, StoredP2pOffer,
    StoredSpot,
};
use optn_core::delphi_hedge::DelphiContract;
use optn_core::fee_box::FeeBox;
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

const SCHEMA: [&str; 7] = [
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
    "CREATE TABLE options (id TEXT PRIMARY KEY, status TEXT NOT NULL, body TEXT NOT NULL) STRICT;
     CREATE INDEX options_status ON options (status);",
    // They were of the first version of the contract, which this server cannot follow.
    "DELETE FROM options;",
    "CREATE TABLE delphi_contracts (address TEXT PRIMARY KEY, body TEXT NOT NULL) STRICT;",
    // The options were of the second version of the contract, without a fee.
    "DELETE FROM options;
     CREATE TABLE fee_boxes (script_hash TEXT PRIMARY KEY, body TEXT NOT NULL) STRICT;",
    "CREATE TABLE spot_orders (id TEXT PRIMARY KEY, status TEXT NOT NULL, body TEXT NOT NULL) STRICT;",
];

pub fn database(error: rusqlite::Error) -> Error {
    Error::new(format!("Database error: {error}"))
}

/// Everything written together: all of it or nothing.
#[derive(Default)]
pub struct Changes {
    pub p2p_offers: Vec<StoredP2pOffer>,
    pub contracts: Vec<Contract>,
    pub orders: Vec<SeriesOrder>,
    pub offers: Vec<StoredOffer>,
    pub options: Vec<StoredOption>,
    /// The ids of options that are not kept any longer.
    pub forgotten_options: Vec<String>,
    pub spot_orders: Vec<StoredSpot>,
    /// The ids of spot orders that are not kept any longer.
    pub forgotten_spot_orders: Vec<String>,
    pub delphi_contracts: Vec<DelphiContract>,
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
    options: BTreeMap<String, Arc<StoredOption>>,
    spot_orders: BTreeMap<String, Arc<StoredSpot>>,
    delphi_contracts: BTreeMap<String, Arc<DelphiContract>>,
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

/// Opens the database in `path`, or an empty one in memory, and brings it to
/// the last of the `schema` steps. A change is on disk before it counts as done.
pub fn open_database(path: Option<&Path>, journal: &str, schema: &[&str]) -> Result<Connection> {
    let db = match path {
        Some(path) => Connection::open(path),
        None => Connection::open_in_memory(),
    };
    let db = db.map_err(database)?;
    if path.is_some() {
        db.pragma_update(None, "journal_mode", journal)
            .map_err(database)?;
    }
    // Less than this can lose the last change when the power goes.
    db.pragma_update(None, "synchronous", "EXTRA")
        .map_err(database)?;
    db.busy_timeout(Duration::from_secs(5)).map_err(database)?;
    let version: i64 = db
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(database)?;
    let newest = schema.len();
    let Some(steps) = schema.get(version as usize..) else {
        bail!("Database schema version {version} is newer than this server ({newest}).");
    };
    db.execute_batch(&format!(
        "BEGIN IMMEDIATE; {} PRAGMA user_version = {newest}; COMMIT;",
        steps.concat()
    ))
    .map_err(database)?;
    Ok(db)
}

pub fn create_directory(dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir)
        .map_err(|error| Error::new(format!("Cannot create {dir:?}: {error}")))
}

impl Store {
    pub fn open(data_dir: &Path) -> Result<Store> {
        create_directory(data_dir)?;
        let path = data_dir.join(DATABASE_FILE);
        Store::load(open_database(Some(&path), "WAL", &SCHEMA)?, Some(path))
    }

    /// Forgotten when dropped: for commands that keep nothing, and for tests.
    pub fn in_memory() -> Result<Store> {
        Store::load(open_database(None, "WAL", &SCHEMA)?, None)
    }

    fn load(db: Connection, path: Option<PathBuf>) -> Result<Store> {
        let p2p_offers: Vec<StoredP2pOffer> = load(&db, "SELECT body FROM offers")?;
        let contracts: Vec<Contract> = load(&db, "SELECT body FROM contracts")?;
        let orders: Vec<SeriesOrder> = load(&db, "SELECT body FROM orders")?;
        let offers: Vec<StoredOffer> = load(&db, "SELECT body FROM onchain_offers")?;
        let options: Vec<StoredOption> = load(&db, "SELECT body FROM options")?;
        let spot_orders: Vec<StoredSpot> = load(&db, "SELECT body FROM spot_orders")?;
        let delphi_contracts: Vec<DelphiContract> = load(&db, "SELECT body FROM delphi_contracts")?;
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
            options: by_key(options, |o| &o.option.id),
            spot_orders: by_key(spot_orders, |o| &o.order.id),
            delphi_contracts: by_key(delphi_contracts, |c| &c.contract_address),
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
        state
            .options
            .extend(by_key(changes.options, |o| &o.option.id));
        for id in &changes.forgotten_options {
            state.options.remove(id);
        }
        state
            .spot_orders
            .extend(by_key(changes.spot_orders, |o| &o.order.id));
        for id in &changes.forgotten_spot_orders {
            state.spot_orders.remove(id);
        }
        state
            .delphi_contracts
            .extend(by_key(changes.delphi_contracts, |c| &c.contract_address));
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

    pub fn save_delphi_contract(&self, contract: DelphiContract) -> Result<()> {
        self.save(Changes {
            delphi_contracts: vec![contract],
            ..Changes::default()
        })
    }

    pub fn delphi_contracts(&self) -> Vec<Arc<DelphiContract>> {
        self.state().delphi_contracts.values().cloned().collect()
    }

    pub fn delphi_contract(&self, address: &str) -> Option<Arc<DelphiContract>> {
        self.state().delphi_contracts.get(address).cloned()
    }

    pub fn save_fee_box(&self, fee_box: &FeeBox) -> Result<()> {
        let insert = "INSERT OR IGNORE INTO fee_boxes (script_hash, body) VALUES (?1, ?2)";
        let row = [fee_box.script_hash()?, json(fee_box)];
        self.state().db.execute(insert, row).map_err(database)?;
        Ok(())
    }

    /// Every box that offers here have named.
    pub fn fee_boxes(&self) -> Result<Vec<FeeBox>> {
        load(&self.state().db, "SELECT body FROM fee_boxes")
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

    pub fn options(&self) -> Vec<Arc<StoredOption>> {
        self.state().options.values().cloned().collect()
    }

    pub fn option(&self, id: &str) -> Option<Arc<StoredOption>> {
        self.state().options.get(id).cloned()
    }

    pub fn spot_orders(&self) -> Vec<Arc<StoredSpot>> {
        self.state().spot_orders.values().cloned().collect()
    }

    pub fn spot_order(&self, id: &str) -> Option<Arc<StoredSpot>> {
        self.state().spot_orders.get(id).cloned()
    }

    /// The newest `limit` batches that are wanted, newest first.
    pub fn latest_batches(
        &self,
        limit: usize,
        is_wanted: impl Fn(&BatchRecord) -> bool,
    ) -> Vec<Arc<BatchRecord>> {
        let state = self.state();
        let wanted = state.batches.iter().rev().filter(|batch| is_wanted(batch));
        wanted.take(limit).cloned().collect()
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
    for option in &changes.options {
        db.prepare_cached("INSERT OR REPLACE INTO options (id, status, body) VALUES (?1, ?2, ?3)")?
            .execute([
                &option.option.id,
                option.option.status.as_str(),
                &json(option),
            ])?;
    }
    for id in &changes.forgotten_options {
        db.prepare_cached("DELETE FROM options WHERE id = ?1")?
            .execute([id])?;
    }
    for spot in &changes.spot_orders {
        db.prepare_cached(
            "INSERT OR REPLACE INTO spot_orders (id, status, body) VALUES (?1, ?2, ?3)",
        )?
        .execute([&spot.order.id, spot.order.status.as_str(), &json(spot)])?;
    }
    for id in &changes.forgotten_spot_orders {
        db.prepare_cached("DELETE FROM spot_orders WHERE id = ?1")?
            .execute([id])?;
    }
    for contract in &changes.delphi_contracts {
        db.prepare_cached(
            "INSERT OR REPLACE INTO delphi_contracts (address, body) VALUES (?1, ?2)",
        )?
        .execute([&contract.contract_address, &json(contract)])?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{TempDir, World, COIN, SERIES, WEEK};
    use optn_core::option::OptionKind;
    use optn_core::types::Side;
    use serde_json::json;

    const SCHEMA_VERSION: i64 = SCHEMA.len() as i64;

    /// An order in the words of the first versions of the server.
    fn order_json(id: &str) -> String {
        let order = json!({
            "id": id, "seriesId": "USD-HEDGE-7D", "side": "short", "lots": 10,
            "limitPremiumBps": -20, "traderPubkey": "02aa", "fundingOutpoints": ["ab:0"],
            "signature": "cd", "receivedAtMs": 5, "seq": 1, "status": "open",
            "remainingLots": 4, "filledLots": 6, "contractAddresses": ["bchtest:p"]
        });
        order.to_string()
    }

    fn order(id: &str) -> SeriesOrder {
        serde_json::from_str(&order_json(id)).unwrap()
    }

    fn batch(id: i64) -> BatchRecord {
        let batch = json!({
            "id": id.to_string(), "seriesId": format!("USD-HEDGE-{}D", id % 2 * 6 + 1),
            "oraclePublicKey": "02aa", "clearingOracleSignatureHex": "",
            "input": {
                "seriesId": "USD-HEDGE-7D", "openOracleSequence": 1, "clearingOracleSequence": 2,
                "clearingOracleTimestamp": 1, "clearingOracleMessageHex": "00",
                "previousClearingPremiumBps": null, "orders": [], "cancels": []
            },
            "result": {
                "seriesId": "USD-HEDGE-7D", "clearingOracleSequence": 2,
                "clearingOracleMessageHex": "00", "clearingPremiumBps": null, "matchedLots": 0,
                "fills": [], "remaining": [], "rejected": [], "inputHash": "", "resultHash": ""
            },
            "contractAddresses": [], "failedFills": [], "clearedAtMs": id
        });
        serde_json::from_value(batch).unwrap()
    }

    fn database_in(dir: &TempDir) -> Connection {
        Connection::open(dir.path().join(DATABASE_FILE)).unwrap()
    }

    #[test]
    fn a_database_of_every_earlier_version_is_upgraded_in_place() {
        for version in 1..SCHEMA_VERSION {
            let dir = TempDir::new();
            let old = database_in(&dir);
            old.execute_batch(&SCHEMA[..version as usize].concat())
                .unwrap();
            old.pragma_update(None, "user_version", version).unwrap();
            let insert = "INSERT INTO orders (id, body) VALUES ('a', ?1)";
            old.execute(insert, [order_json("a")]).unwrap();
            // Until the sixth step throws the options of earlier contracts away.
            if (3..6).contains(&version) {
                let insert = "INSERT INTO options (id, status, body) VALUES ('a', 'open', '{}')";
                old.execute(insert, []).unwrap();
            }
            drop(old);

            for _ in 0..2 {
                let store = Store::open(dir.path()).unwrap();
                assert_eq!(*store.order("a").unwrap(), order("a"));
                assert!(store.offers().is_empty() && store.options().is_empty());
            }
            let upgraded: i64 = database_in(&dir)
                .query_row("PRAGMA user_version", [], |row| row.get(0))
                .unwrap();
            assert_eq!(upgraded, SCHEMA_VERSION);
        }
    }

    #[test]
    fn a_database_of_a_newer_server_is_left_alone() {
        let dir = TempDir::new();
        let newer = format!("PRAGMA user_version = {}", SCHEMA_VERSION + 1);
        database_in(&dir).execute_batch(&newer).unwrap();
        let refused = Store::open(dir.path()).err().unwrap().to_string();
        assert!(refused.contains("newer than this server"), "{refused}");
    }

    #[test]
    fn an_unreadable_record_stops_the_start() {
        let dir = TempDir::new();
        Store::open(dir.path()).unwrap();
        let broken = "INSERT INTO orders (id, body) VALUES ('a', '{\"id\":\"a\"}')";
        database_in(&dir).execute(broken, []).unwrap();
        let refused = Store::open(dir.path()).err().unwrap().to_string();
        assert!(refused.contains("Unreadable database record"), "{refused}");
    }

    #[test]
    fn changes_are_written_together_or_not_at_all() {
        let dir = TempDir::new();
        let store = Store::open(dir.path()).unwrap();
        let db = database_in(&dir);
        db.execute_batch(
            "CREATE TRIGGER full BEFORE INSERT ON reputations
             BEGIN SELECT RAISE(ABORT, 'disk full'); END",
        )
        .unwrap();
        let save = || {
            store.save(Changes {
                orders: vec![order("a")],
                batch: Some(batch(1)),
                fundings: vec![("02aa".into(), true), ("02aa".into(), false)],
                ..Changes::default()
            })
        };
        let refused = save().unwrap_err().to_string();
        assert!(refused.contains("disk full"), "{refused}");
        assert!(store.orders().is_empty() && store.latest_batches(9, |_| true).is_empty());
        assert_eq!(store.reputation("02aa").fundings_completed, 0);
        assert!(Store::open(dir.path()).unwrap().orders().is_empty());

        db.execute_batch("DROP TRIGGER full").unwrap();
        save().unwrap();
        let reopened = Store::open(dir.path()).unwrap();
        for store in [&store, &reopened] {
            assert_eq!(*store.order("a").unwrap(), order("a"));
            assert_eq!(*store.latest_batches(9, |_| true)[0], batch(1));
            let reputation = store.reputation("02aa");
            assert_eq!(
                (reputation.fundings_completed, reputation.funding_defaults),
                (1, 1)
            );
        }
    }

    /// Records of every kind, all made by a running server.
    #[tokio::test]
    async fn a_restarted_server_knows_what_it_knew() {
        let dir = TempDir::new();
        let world = World::with_store(Store::open(dir.path()).unwrap(), &[]);
        world.funded_contract(WEEK).await;
        for side in [Side::Short, Side::Long] {
            world.place(side, 10, 20).await;
        }
        world.next_price(40_000);
        world.app.run_due_batches().await;
        let batch = world
            .app
            .store
            .latest_batches(1, |batch| batch.series_id == SERIES)[0]
            .clone();
        let address = &batch.contract_addresses[0];
        for side in [Side::Short, Side::Long] {
            world.commit_coin(address, side, COIN).await.unwrap();
        }
        for side in [Side::Short, Side::Long] {
            world.sign_funding(address, side).await.unwrap();
        }
        let maker = &world.short;
        let offer = world.offer_request(maker, Side::Short, 10, 20);
        world.post_offer(maker, offer).await;
        world.offer_options(OptionKind::Put, 2).await;

        let before = &world.app.store;
        let after = Store::open(dir.path()).unwrap();
        assert_eq!(after.p2p_offers(), before.p2p_offers());
        assert_eq!(after.contracts(), before.contracts());
        assert_eq!(after.orders(), before.orders());
        assert_eq!(after.offers(), before.offers());
        assert_eq!(after.options(), before.options());
        let batches = after.latest_batches(99, |_| true);
        assert_eq!(batches, before.latest_batches(99, |_| true));
        assert_eq!(after.series_states(), before.series_states());
        let reputations = after.state().reputations.clone();
        assert_eq!(reputations, before.state().reputations);
        let counts = [
            after.p2p_offers().len(),
            after.contracts().len(),
            after.orders().len(),
            after.offers().len(),
            after.options().len(),
            reputations.len(),
        ];
        assert_eq!(counts, [1, 2, 2, 1, 2, 2]);
        assert!(!after.series_states().is_empty());
        assert_eq!(after.take_order_seq(), before.take_order_seq());
    }

    #[test]
    fn an_order_number_is_never_given_out_twice() {
        let dir = TempDir::new();
        let store = Store::open(dir.path()).unwrap();
        assert_eq!(store.take_order_seq(), Ok(1));
        assert_eq!(store.take_order_seq(), Ok(2));
        let reopened = Store::open(dir.path()).unwrap();
        assert_eq!(reopened.take_order_seq(), Ok(3));
    }

    #[test]
    fn the_newest_batches_are_in_memory_and_all_are_on_disk() {
        let dir = TempDir::new();
        Store::open(dir.path()).unwrap();
        let mut db = database_in(&dir);
        let rows = db.transaction().unwrap();
        let in_memory = BATCHES_IN_MEMORY as i64;
        for id in 1..=in_memory + 1 {
            let insert = "INSERT INTO batches (body) VALUES (?1)";
            rows.execute(insert, [json(&batch(id))]).unwrap();
        }
        rows.commit().unwrap();

        let store = Store::open(dir.path()).unwrap();
        let ids = |batches: Vec<Arc<BatchRecord>>| -> Vec<i64> {
            batches.iter().map(|batch| batch.cleared_at_ms).collect()
        };
        let all = ids(store.latest_batches(usize::MAX, |_| true));
        assert_eq!(all, (2..=in_memory + 1).rev().collect::<Vec<_>>());
        store
            .save(Changes {
                batch: Some(batch(in_memory + 2)),
                ..Changes::default()
            })
            .unwrap();
        let all = ids(store.latest_batches(usize::MAX, |_| true));
        assert_eq!(all, (3..=in_memory + 2).rev().collect::<Vec<_>>());
        let last_two_of_a_day =
            ids(store.latest_batches(2, |batch| batch.series_id == "USD-HEDGE-1D"));
        assert_eq!(last_two_of_a_day, [in_memory + 2, in_memory]);
        let count: i64 = db
            .query_row("SELECT count(*) FROM batches", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, in_memory + 2);
    }
}
