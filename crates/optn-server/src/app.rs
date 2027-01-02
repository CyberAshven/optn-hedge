// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! What every part of the server shares. The parts themselves are further
//! `impl App` blocks, one file each.

use crate::chain::Chain;
use crate::config::Config;
use crate::copies::Copies;
use crate::electrum::Electrum;
use crate::faucet::TestCoins;
use crate::guard::PriceGuard;
use crate::http::Http;
use crate::limits::RateLimiter;
use crate::options::SpentCoins;
use crate::prices::Prices;
use crate::public_json::to_public;
use crate::store::Store;
use axum::extract::ws::Utf8Bytes;
use optn_core::address::Network;
use optn_core::oracle::catalog_with;
use optn_core::types::{Contract, ContractStatus};
use optn_core::{Error, Result};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};
use tokio::sync::{broadcast, OwnedMutexGuard};

/// Milliseconds since 1970.
pub type Clock = Arc<dyn Fn() -> i64 + Send + Sync>;

pub fn now_ms() -> i64 {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    now.expect("the clock is after 1970").as_millis() as i64
}

/// Messages a slow WebSocket client may lag behind before it is dropped.
const EVENT_BACKLOG: usize = 1_024;

pub struct App {
    pub config: Config,
    pub store: Store,
    /// `None` without chain access (development only).
    pub chain: Option<Chain>,
    pub prices: Prices,
    pub guard: PriceGuard,
    pub limiter: RateLimiter,
    pub events: broadcast::Sender<Utf8Bytes>,
    pub locks: Locks,
    /// Held while the set of contracts or the auction's orders change. The work
    /// under it is local, so it never waits for the network.
    pub book: Mutex<()>,
    /// What was learned while following options.
    pub spent_coins: Mutex<SpentCoins>,
    /// Who asked for test coins.
    pub test_coins: Mutex<TestCoins>,
    /// `None` while the terms of contracts are copied nowhere.
    pub copies: Option<Copies>,
    clock: Clock,
}

impl App {
    pub fn new(config: Config, store: Store) -> Result<App> {
        let servers = config.electrum_servers.clone();
        let electrum = servers.map(|servers| Electrum::new(servers, config.network));
        let chain = electrum.map(|electrum| Chain::from(electrum).with_nodes(config.nodes()));
        App::with(config, store, chain, Http::new(), Arc::new(now_ms))
    }

    pub fn with(
        config: Config,
        store: Store,
        chain: Option<Chain>,
        http: Http,
        clock: Clock,
    ) -> Result<App> {
        let catalog = catalog_with(&config.own_oracle_keys, config.own_oracle_ending)?;
        Ok(App {
            store,
            chain,
            prices: Prices::new(
                http.clone(),
                config.primary_relay_url.clone(),
                config.backup_relay_url.clone(),
                config.fallback_relay_url.clone(),
                catalog,
                clock.clone(),
            ),
            guard: PriceGuard::new(
                http,
                config.chainlink_rpc_urls.clone(),
                config.guard_max_deviation_bps,
            ),
            limiter: RateLimiter::new(&config.limits, config.max_connections),
            events: broadcast::channel(EVENT_BACKLOG).0,
            locks: Locks::default(),
            book: Mutex::new(()),
            spent_coins: Mutex::default(),
            test_coins: Mutex::default(),
            copies: (config.terms_key.clone())
                .map(|key| Copies::new(key, config.nostr_relays.clone())),
            clock,
            config,
        })
    }

    pub fn now_ms(&self) -> i64 {
        (self.clock)()
    }

    /// Reads Chainlink's price. The Bitcoin Cash chain has it on mainnet only.
    pub async fn refresh_reference(&self) {
        let is_mainnet = self.config.network == Network::Mainnet;
        let chain = self.chain.as_ref().filter(|_| is_mainnet);
        self.guard.refresh(chain, self.now_ms()).await;
    }

    pub fn now_seconds(&self) -> i64 {
        self.now_ms().div_euclid(1_000)
    }

    pub fn chain(&self) -> Result<&Chain> {
        self.chain
            .as_ref()
            .ok_or_else(|| Error::new("Chain access is disabled."))
    }

    pub fn contract(&self, address: &str) -> Result<Contract> {
        let contract = self.store.contract(address.trim());
        contract
            .map(|contract| (*contract).clone())
            .ok_or_else(|| Error::new(format!("Contract not found: {address}")))
    }

    /// The same two keys, size and price message always give the same contract
    /// address. A second such contract has to wait for the next price.
    pub fn is_contract_in_use(&self, address: &str) -> bool {
        let known = self.store.contract(address);
        known.is_some_and(|contract| contract.status != ContractStatus::Voided)
    }

    /// The same question for a fill of on-chain offers, which pays for its
    /// contract at once. A contract that nobody paid for does not stand in its
    /// way: anybody can have one made for any two keys.
    pub fn is_contract_paid_for(&self, address: &str) -> bool {
        let known = self.store.contract(address);
        known.is_some_and(|contract| {
            !matches!(
                contract.status,
                ContractStatus::Voided | ContractStatus::AwaitingFunding
            )
        })
    }

    /// Sends an event to every connected page.
    pub fn publish(&self, event: Value) {
        if self.events.receiver_count() > 0 {
            // Fails only when the last client just left.
            let _ = self.events.send(to_public(event).to_string().into());
        }
    }

    /// Stores the contract and tells the connected pages.
    pub fn update_contract(&self, contract: Contract) -> Result<Contract> {
        self.store.save_contract(contract.clone())?;
        self.publish(json!({"type": "contract_updated", "contract": contract}));
        Ok(contract)
    }
}

/// One lock per contract address or offer, so that work on one thing never
/// runs twice at the same time.
#[derive(Default)]
pub struct Locks {
    by_name: Mutex<HashMap<String, Weak<tokio::sync::Mutex<()>>>>,
}

impl Locks {
    fn named(&self, name: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self.by_name.lock().unwrap();
        locks.retain(|_, lock| lock.strong_count() > 0);
        if let Some(lock) = locks.get(name).and_then(Weak::upgrade) {
            return lock;
        }
        let lock = Arc::new(tokio::sync::Mutex::new(()));
        locks.insert(name.to_string(), Arc::downgrade(&lock));
        lock
    }

    pub async fn lock(&self, name: &str) -> OwnedMutexGuard<()> {
        self.named(name).lock_owned().await
    }

    /// `None` while somebody else holds it.
    pub fn try_lock(&self, name: &str) -> Option<OwnedMutexGuard<()>> {
        self.named(name).try_lock_owned().ok()
    }
}
