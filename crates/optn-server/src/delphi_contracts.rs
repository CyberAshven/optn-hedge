// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! Chipnet-only experimental hedge contracts settled against an on-chain Delphi
//! v2 price token (`TestDelphiFeed`). Refused unconditionally on mainnet.

use crate::app::App;
use crate::chain::Utxo;
use crate::store::Changes;
use optn_core::address::Network;
use optn_core::delphi_hedge::{
    build_delphi_settlement, create_delphi_contract, evaluate_delphi_settlement, require_chipnet,
    DelphiCommitment, DelphiContract, DelphiParameters, DelphiSettlementItem, DelphiSettlementKind,
    DelphiStatus, FeedConfig, FeedUtxo, NewDelphiContract, MAX_BATCH_CONTRACTS,
};
use optn_core::draft::Holding;
use optn_core::series::LOT_CURRENCY_UNITS;
use optn_core::tx::{Assets, Transaction};
use optn_core::{bail, Error, Result};
use serde_json::{json, Value};

const BATCH_LOCK: &str = "delphi:batch";
const MAX_DURATION_SECONDS: i64 = 366 * 86_400;
const MAX_FEED_AGE_SECONDS: i64 = 7_200;
const MAX_AWAITING_FUNDING: usize = 100;

enum SingleOutcome {
    Settled(DelphiContract),
    PendingByNodes(DelphiContract),
    Failed(DelphiContract),
    Skipped,
}

impl App {
    pub fn has_delphi_experiment(&self) -> bool {
        self.config.network == Network::Chipnet && self.config.delphi_test_feed.is_some()
    }

    pub fn delphi_experiment_summary(&self) -> Option<Value> {
        let feed = self
            .config
            .delphi_test_feed
            .as_ref()
            .filter(|_| self.config.network == Network::Chipnet)?;
        Some(json!({
            "enabled": true,
            "category": feed.category,
            "publisherPubkey": feed.publisher_pubkey,
            "address": feed.address(Network::Chipnet).ok(),
            "contractsTracked": self.store.delphi_contracts().len(),
        }))
    }

    pub fn require_delphi_feed(&self) -> Result<&FeedConfig> {
        require_chipnet(self.config.network)?;
        self.config.delphi_test_feed.as_ref().ok_or_else(|| {
            Error::new("Experimental Delphi contracts are not configured on this server.")
        })
    }

    /// Reads and two-server-verifies the live chipnet `TestDelphiFeed` token UTXO.
    pub async fn read_delphi_test_feed(&self) -> Result<FeedUtxo> {
        let feed = self.require_delphi_feed()?;
        let chain = self.chain()?;
        read_feed_utxo(chain, feed).await
    }

    pub async fn delphi_feed_status(&self) -> Result<Value> {
        let feed = self.require_delphi_feed()?;
        let locking = feed.locking_bytecode()?;
        let address = feed.address(Network::Chipnet)?;
        match self.read_delphi_test_feed().await {
            Ok(utxo) => Ok(json!({
                "enabled": true,
                "category": feed.category,
                "publisherPubkey": feed.publisher_pubkey,
                "lockingBytecode": hex::encode(locking),
                "address": address,
                "txid": utxo.txid,
                "vout": utxo.vout,
                "satoshis": utxo.satoshis.to_string(),
                "tokenAmount": utxo.token_amount.to_string(),
                "priceCents": utxo.commitment.price_cents,
                "priceUsd": utxo.commitment.price_usd(),
                "priceTimestamp": utxo.commitment.timestamp,
                "sequence": utxo.commitment.sequence,
                "feeWord": utxo.commitment.fee_word,
                "feeSats": utxo.commitment.fee_sats().to_string(),
                "reserved": utxo.commitment.reserved,
                "medianTime": utxo.commitment.median_time,
                "commitment": utxo.commitment,
                "error": null,
            })),
            Err(error) => Ok(json!({
                "enabled": true,
                "category": feed.category,
                "publisherPubkey": feed.publisher_pubkey,
                "lockingBytecode": hex::encode(locking),
                "address": address,
                "error": error.to_string(),
            })),
        }
    }

    pub fn list_delphi_contracts(&self) -> Result<Vec<DelphiContract>> {
        self.require_delphi_feed()?;
        let mut list: Vec<DelphiContract> = self
            .store
            .delphi_contracts()
            .into_iter()
            .map(|c| (*c).clone())
            .collect();
        list.sort_by_key(|a| std::cmp::Reverse(a.created_at_ms));
        Ok(list)
    }

    pub fn delphi_contract(&self, address: &str) -> Result<DelphiContract> {
        self.require_delphi_feed()?;
        let addr = address.trim();
        self.store
            .delphi_contract(addr)
            .map(|c| (*c).clone())
            .ok_or_else(|| Error::new(format!("Delphi contract not found: {addr}")))
    }

    pub async fn open_delphi_contract(&self, terms: NewDelphiContract) -> Result<DelphiContract> {
        let feed = self.require_delphi_feed()?.clone();
        if terms.duration_seconds > MAX_DURATION_SECONDS {
            bail!("Duration must be at most 366 days.");
        }
        let max_dollars = self.config.max_order_lots * LOT_CURRENCY_UNITS;
        if terms.nominal_units > max_dollars as f64 * 100.0 {
            bail!("Contract size exceeds server limit ({max_dollars} USD nominal).");
        }
        let awaiting = self
            .store
            .delphi_contracts()
            .into_iter()
            .filter(|c| c.status == DelphiStatus::AwaitingFunding)
            .count();
        if awaiting >= MAX_AWAITING_FUNDING {
            bail!("Too many unfunded Delphi contracts are waiting ({MAX_AWAITING_FUNDING}).");
        }
        let utxo = self.read_delphi_test_feed().await?;
        if (self.now_seconds() - utxo.commitment.timestamp).abs() > MAX_FEED_AGE_SECONDS {
            bail!("Delphi test feed price is stale; wait for a fresh update.");
        }
        let contract = create_delphi_contract(
            &terms,
            &feed,
            &utxo.commitment,
            Network::Chipnet,
            self.now_ms(),
        )?;
        let _book = self.book.lock().unwrap();
        let awaiting = self
            .store
            .delphi_contracts()
            .into_iter()
            .filter(|c| c.status == DelphiStatus::AwaitingFunding)
            .count();
        if awaiting >= MAX_AWAITING_FUNDING {
            bail!("Too many unfunded Delphi contracts are waiting ({MAX_AWAITING_FUNDING}).");
        }
        if let Some(existing) = self.store.delphi_contract(&contract.contract_address) {
            if existing.status != DelphiStatus::Voided {
                bail!("A contract with these exact terms already exists.");
            }
        }
        self.store.save_delphi_contract(contract.clone())?;
        Ok(contract)
    }

    pub async fn fund_delphi_contract(
        &self,
        address: &str,
        tx_hex: &str,
    ) -> Result<DelphiContract> {
        let contract = self.delphi_contract(address)?;
        if contract.status == DelphiStatus::Voided {
            bail!("Cannot fund a voided Delphi contract.");
        }
        if contract.status != DelphiStatus::AwaitingFunding {
            return Ok(contract);
        }
        let params = DelphiParameters::of(&contract)?;
        let locking = params.locking_bytecode();
        let tx = Transaction::decode_hex(tx_hex.trim())?;
        let Some((vout, output)) = tx.outputs.iter().enumerate().find(|(_, o)| {
            !o.has_token()
                && o.locking_field == locking
                && i64::try_from(o.value).unwrap_or(0) >= contract.required_contract_satoshis
        }) else {
            bail!(
                "Transaction does not pay at least {} plain sats to {}.",
                contract.required_contract_satoshis,
                contract.contract_address
            );
        };
        let txid = tx.txid();
        let chain = self.chain()?;
        let already = chain.has(&txid).await.unwrap_or(false);
        if !already {
            chain.broadcast(&tx).await?;
        }
        let _guard = self.locks.lock(BATCH_LOCK).await;
        let mut current = self.delphi_contract(address)?;
        if current.status != DelphiStatus::AwaitingFunding {
            return Ok(current);
        }
        current.status = DelphiStatus::Funded;
        current.funding_tx_id = Some(txid);
        current.funding_output_index = Some(vout as u32);
        current.funding_satoshis = Some(output.value as i64);
        self.store.save_delphi_contract(current.clone())?;
        Ok(current)
    }

    pub async fn settle_delphi_contract(&self, address: &str) -> Result<DelphiContract> {
        let _ = self.delphi_contract(address)?;
        {
            let _guard = self.locks.lock(BATCH_LOCK).await;
            self.run_delphi_check(true).await;
        }
        let updated = self.delphi_contract(address)?;
        if updated.status == DelphiStatus::Settled {
            return Ok(updated);
        }
        if updated.status == DelphiStatus::Funded && updated.settlement_tx_id.is_some() {
            return Ok(updated);
        }
        if let Some(error) = updated.settlement_error {
            bail!("{error}");
        }
        if updated.status != DelphiStatus::Funded {
            bail!(
                "Delphi contract is not funded (status: {:?}).",
                updated.status
            );
        }
        let feed = self.read_delphi_test_feed().await?;
        let tip = self.chain()?.tip().await?;
        let params = DelphiParameters::of(&updated)?;
        let readiness = evaluate_delphi_settlement(&params, &feed.commitment, tip.median_time_past);
        if !readiness.can_settle {
            bail!("{}", readiness.reason);
        }
        bail!("Settlement collided with another spend of the Delphi feed UTXO; try again shortly.");
    }

    /// Background watcher: tracks funding, detects external spends, and batches up to 20 ready
    /// contracts into one settlement transaction sharing `inputs[0] = TestDelphiFeed`.
    pub async fn check_delphi_contracts(&self) {
        let Some(_guard) = self.locks.try_lock(BATCH_LOCK) else {
            return;
        };
        self.run_delphi_check(self.config.settlement_auto_broadcast)
            .await;
    }

    async fn run_delphi_check(&self, auto_broadcast: bool) {
        let Some(feed_config) = self
            .config
            .delphi_test_feed
            .clone()
            .filter(|_| self.config.network == Network::Chipnet)
        else {
            return;
        };
        let Some(chain) = &self.chain else {
            return;
        };

        let contracts = self.store.delphi_contracts();
        let now_ms = self.now_ms();
        let mut updates = Vec::new();
        let mut funded = Vec::new();

        for stored in contracts {
            let mut contract = (*stored).clone();
            match contract.status {
                DelphiStatus::AwaitingFunding => {
                    let Ok(params) = DelphiParameters::of(&contract) else {
                        continue;
                    };
                    let locking = params.locking_bytecode();
                    match chain.utxos(&locking).await {
                        Ok(coins) => {
                            let mut verified = None;
                            for coin in coins {
                                if !coin.is_plain()
                                    || coin.satoshis < contract.required_contract_satoshis
                                {
                                    continue;
                                }
                                let Ok(tx) = chain.transaction(&coin.txid).await else {
                                    continue;
                                };
                                let Some(out) = tx.outputs.get(coin.vout as usize).filter(|out| {
                                    !out.has_token()
                                        && out.locking_field == locking
                                        && i64::try_from(out.value).unwrap_or(0)
                                            >= contract.required_contract_satoshis
                                }) else {
                                    continue;
                                };
                                if chain.has(&coin.txid).await.unwrap_or(false) {
                                    verified = Some((coin.txid, coin.vout, out.value as i64));
                                    break;
                                }
                            }
                            if let Some((txid, vout, satoshis)) = verified {
                                contract.status = DelphiStatus::Funded;
                                contract.funding_tx_id = Some(txid);
                                contract.funding_output_index = Some(vout);
                                contract.funding_satoshis = Some(satoshis);
                                funded.push(contract.clone());
                                updates.push(contract);
                            } else if now_ms - contract.created_at_ms > self.config.funding_watch_ms
                            {
                                contract.status = DelphiStatus::Voided;
                                updates.push(contract);
                            }
                        }
                        Err(error) => {
                            eprintln!(
                                "Delphi funding check failed for {}: {error}",
                                contract.contract_address
                            );
                        }
                    }
                }
                DelphiStatus::Funded => {
                    let (Some(txid), Some(vout)) = (
                        contract.funding_tx_id.as_deref(),
                        contract.funding_output_index,
                    ) else {
                        continue;
                    };
                    let outpoint = format!("{txid}:{vout}");
                    match chain.is_unspent(&outpoint).await {
                        Ok(true) => funded.push(contract),
                        Ok(false) => {
                            if let Ok(params) = DelphiParameters::of(&contract) {
                                let mut verified_spender =
                                    find_spender(chain, &params.locking_bytecode(), &outpoint)
                                        .await;
                                if verified_spender.is_none() {
                                    if let Some(pending) = contract.settlement_tx_id.as_deref() {
                                        if verified_pending_spend(chain, pending, &outpoint).await {
                                            verified_spender = Some(pending.to_string());
                                        }
                                    }
                                }
                                if let Some(spender) = verified_spender {
                                    let is_our_pending_tx = contract.settlement_tx_id.as_deref()
                                        == Some(spender.as_str());
                                    contract.status = DelphiStatus::Settled;
                                    if !is_our_pending_tx {
                                        contract.settlement_tx_id = Some(spender);
                                        contract.settlement_kind =
                                            Some(DelphiSettlementKind::External);
                                        contract.settlement_price_cents = None;
                                    }
                                    contract.settlement_error = None;
                                    contract.settled_at_ms = Some(now_ms);
                                    updates.push(contract);
                                } else {
                                    // Without a two-server-verified spender, keep tracking the contract.
                                    funded.push(contract);
                                }
                            }
                        }
                        Err(error) => {
                            eprintln!(
                                "Delphi unspent check failed for {}: {error}",
                                contract.contract_address
                            );
                        }
                    }
                }
                DelphiStatus::Settled | DelphiStatus::Voided => {}
            }
        }

        if !updates.is_empty() {
            let _ = self.store.save(Changes {
                delphi_contracts: std::mem::take(&mut updates),
                ..Changes::default()
            });
        }

        if !auto_broadcast || funded.is_empty() {
            return;
        }

        let feed = match read_feed_utxo(chain, &feed_config).await {
            Ok(feed) => feed,
            Err(error) => {
                eprintln!("Delphi test feed unavailable: {error}");
                return;
            }
        };
        let tip = match chain.tip().await {
            Ok(tip) => tip,
            Err(error) => {
                eprintln!("Delphi tip check failed: {error}");
                return;
            }
        };

        let mut batch_items = Vec::new();
        let mut batch_contracts = Vec::new();
        for contract in funded {
            if batch_items.len() >= MAX_BATCH_CONTRACTS {
                break;
            }
            let (Some(txid), Some(vout), Some(satoshis)) = (
                contract.funding_tx_id.clone(),
                contract.funding_output_index,
                contract.funding_satoshis,
            ) else {
                continue;
            };
            let Ok(params) = DelphiParameters::of(&contract) else {
                continue;
            };
            let readiness =
                evaluate_delphi_settlement(&params, &feed.commitment, tip.median_time_past);
            if !readiness.can_settle {
                continue;
            }
            batch_items.push(DelphiSettlementItem {
                params,
                coin: Holding {
                    txid,
                    vout,
                    assets: Assets {
                        satoshis,
                        token: None,
                    },
                },
                readiness,
            });
            batch_contracts.push(contract);
        }

        if batch_items.is_empty() {
            return;
        }

        let batch_result = match build_delphi_settlement(
            &feed_config,
            &feed,
            &batch_items,
            &[],
            None,
        ) {
            Ok(tx) => {
                let txid = tx.txid();
                let was_out = batch_contracts
                    .iter()
                    .any(|c| c.settlement_tx_id.as_deref() == Some(&txid));
                chain.pay_out(&tx, was_out).await.map(|sent| (txid, sent))
            }
            Err(error) => {
                if batch_items.len() == 1 {
                    for mut contract in batch_contracts {
                        contract.settlement_error = Some(error.to_string());
                        updates.push(contract);
                    }
                    let _ = self.store.save(Changes {
                        delphi_contracts: updates,
                        ..Changes::default()
                    });
                    return;
                }
                eprintln!(
                    "Delphi batch build failed ({}); falling back to individual settlements: {error}",
                    batch_items.len()
                );
                let mut single_updates = Vec::new();
                for (contract, item) in batch_contracts.into_iter().zip(batch_items) {
                    let Ok(live_feed) = read_feed_utxo(chain, &feed_config).await else {
                        break;
                    };
                    match settle_single_contract(
                        chain,
                        &feed_config,
                        &live_feed,
                        tip.median_time_past,
                        contract,
                        item,
                        now_ms,
                    )
                    .await
                    {
                        SingleOutcome::Settled(c) | SingleOutcome::Failed(c) => {
                            single_updates.push(c);
                        }
                        SingleOutcome::PendingByNodes(c) => {
                            single_updates.push(c);
                            break;
                        }
                        SingleOutcome::Skipped => {}
                    }
                }
                if !single_updates.is_empty() {
                    let _ = self.store.save(Changes {
                        delphi_contracts: single_updates,
                        ..Changes::default()
                    });
                }
                return;
            }
        };

        match batch_result {
            Ok((txid, crate::chain::Sent::ByServers)) => {
                for (mut contract, item) in batch_contracts.into_iter().zip(batch_items) {
                    contract.status = DelphiStatus::Settled;
                    contract.settlement_tx_id = Some(txid.clone());
                    contract.settlement_kind = item.readiness.kind;
                    contract.settlement_price_cents = Some(item.readiness.clamped_price_cents);
                    contract.settlement_error = None;
                    contract.settled_at_ms = Some(now_ms);
                    updates.push(contract);
                }
            }
            Ok((txid, crate::chain::Sent::ByNodes)) => {
                // Keep Funded until a chain server observes the spend (consistent with A2).
                for (mut contract, item) in batch_contracts.into_iter().zip(batch_items) {
                    contract.settlement_tx_id = Some(txid.clone());
                    contract.settlement_kind = item.readiness.kind;
                    contract.settlement_price_cents = Some(item.readiness.clamped_price_cents);
                    contract.settlement_error = None;
                    updates.push(contract);
                }
            }
            Err(error) => {
                let message = error.to_string();
                if batch_items.len() > 1 {
                    eprintln!(
                        "Delphi batch payout failed ({}); falling back to individual settlements: {message}",
                        batch_items.len()
                    );
                    for (contract, item) in batch_contracts.into_iter().zip(batch_items) {
                        let Ok(live_feed) = read_feed_utxo(chain, &feed_config).await else {
                            break;
                        };
                        match settle_single_contract(
                            chain,
                            &feed_config,
                            &live_feed,
                            tip.median_time_past,
                            contract,
                            item,
                            now_ms,
                        )
                        .await
                        {
                            SingleOutcome::Settled(c) | SingleOutcome::Failed(c) => {
                                updates.push(c);
                            }
                            SingleOutcome::PendingByNodes(c) => {
                                updates.push(c);
                                break;
                            }
                            SingleOutcome::Skipped => {}
                        }
                    }
                } else {
                    let transient = is_contention_error(&message);
                    if transient {
                        eprintln!(
                            "Delphi batch settlement contended on feed UTXO; will retry: {message}"
                        );
                    }
                    for mut contract in batch_contracts {
                        contract.settlement_error = (!transient).then(|| message.clone());
                        updates.push(contract);
                    }
                }
            }
        }
        if !updates.is_empty() {
            let _ = self.store.save(Changes {
                delphi_contracts: updates,
                ..Changes::default()
            });
        }
    }
}

async fn settle_single_contract(
    chain: &crate::chain::Chain,
    feed_config: &FeedConfig,
    feed: &FeedUtxo,
    median_time_past: i64,
    mut contract: DelphiContract,
    mut item: DelphiSettlementItem,
    now_ms: i64,
) -> SingleOutcome {
    item.readiness = evaluate_delphi_settlement(&item.params, &feed.commitment, median_time_past);
    if !item.readiness.can_settle {
        return SingleOutcome::Skipped;
    }
    let tx =
        match build_delphi_settlement(feed_config, feed, std::slice::from_ref(&item), &[], None) {
            Ok(tx) => tx,
            Err(error) => {
                contract.settlement_error = Some(error.to_string());
                return SingleOutcome::Failed(contract);
            }
        };
    let txid = tx.txid();
    let was_out = contract.settlement_tx_id.as_deref() == Some(&txid);
    match chain.pay_out(&tx, was_out).await {
        Ok(crate::chain::Sent::ByServers) => {
            contract.status = DelphiStatus::Settled;
            contract.settlement_tx_id = Some(txid);
            contract.settlement_kind = item.readiness.kind;
            contract.settlement_price_cents = Some(item.readiness.clamped_price_cents);
            contract.settlement_error = None;
            contract.settled_at_ms = Some(now_ms);
            SingleOutcome::Settled(contract)
        }
        Ok(crate::chain::Sent::ByNodes) => {
            contract.settlement_tx_id = Some(txid);
            contract.settlement_kind = item.readiness.kind;
            contract.settlement_price_cents = Some(item.readiness.clamped_price_cents);
            contract.settlement_error = None;
            SingleOutcome::PendingByNodes(contract)
        }
        Err(error) => {
            let message = error.to_string();
            let transient = is_contention_error(&message);
            contract.settlement_error = (!transient).then_some(message);
            SingleOutcome::Failed(contract)
        }
    }
}

/// Reads the live `TestDelphiFeed` UTXO, checking raw output bytes and a second chain server.
pub async fn read_feed_utxo(chain: &crate::chain::Chain, feed: &FeedConfig) -> Result<FeedUtxo> {
    let locking = feed.locking_bytecode()?;
    let coins = chain.unspent(std::slice::from_ref(&locking)).await?;
    let best = coins
        .iter()
        .flatten()
        .filter_map(|coin| {
            let commitment = decode_feed_coin(coin, &feed.category)?;
            Some((coin, commitment))
        })
        .max_by_key(|(_, c)| (c.sequence, c.timestamp));
    let Some((coin, commitment)) = best else {
        bail!(
            "No live Delphi test feed UTXO found for category {}.",
            feed.category
        );
    };
    let tx = chain.transaction(&coin.txid).await?;
    let expected = commitment.locking_field(&feed.category, &locking)?;
    let Some(output) = tx
        .outputs
        .get(coin.vout as usize)
        .filter(|out| out.locking_field == expected)
    else {
        bail!("Delphi test feed: chain server returned an unverified token output.");
    };
    if !chain.has(&coin.txid).await? {
        bail!("Delphi test feed: chain server returned an unverified token output.");
    }
    let satoshis = i64::try_from(output.value)
        .map_err(|_| Error::new("Delphi feed output satoshis out of range."))?;
    Ok(FeedUtxo {
        txid: coin.txid.clone(),
        vout: coin.vout,
        satoshis,
        commitment,
        token_amount: 0,
    })
}

fn decode_feed_coin(coin: &Utxo, category: &str) -> Option<DelphiCommitment> {
    let nft = coin.nft.as_ref().filter(|n| n.category == category)?;
    let raw = hex::decode(&nft.commitment_hex).ok()?;
    DelphiCommitment::decode(&raw)
}

fn is_contention_error(message: &str) -> bool {
    let lower = message.to_lowercase();
    lower.contains("conflict")
        || lower.contains("missing-inputs")
        || lower.contains("missing inputs")
        || lower.contains("missingorspent")
}

async fn verified_pending_spend(chain: &crate::chain::Chain, txid: &str, outpoint: &str) -> bool {
    if !chain.has(txid).await.unwrap_or(false) {
        return false;
    }
    chain
        .transaction(txid)
        .await
        .ok()
        .is_some_and(|tx| tx.inputs.iter().any(|input| input.outpoint() == outpoint))
}

async fn find_spender(
    chain: &crate::chain::Chain,
    locking_bytecode: &[u8],
    outpoint: &str,
) -> Option<String> {
    let history = chain.history(locking_bytecode).await.ok()?;
    for item in history.into_iter().rev().take(20) {
        let Ok(tx) = chain.transaction(&item.txid).await else {
            continue;
        };
        if tx.inputs.iter().any(|input| input.outpoint() == outpoint)
            && chain.has(&item.txid).await.unwrap_or(false)
        {
            return Some(item.txid);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::store::Store;
    use crate::testing::{payment_of, FakeChain, TempDir, START};
    use optn_core::crypto::Key;
    use optn_core::tx::TxOutput;
    use optn_core::types::Mode;
    use std::sync::Arc;

    fn test_app(network: Network, feed: Option<FeedConfig>, chain: Arc<FakeChain>) -> App {
        let dir = TempDir::new();
        let mut cfg = Config::from_settings(|name| match name {
            "BCH_NETWORK" => Some(network.as_str().into()),
            "ELECTRUM_SERVERS" => Some("none".into()),
            _ => None,
        })
        .unwrap();
        cfg.data_dir = dir.path().to_path_buf();
        cfg.delphi_test_feed = feed;
        let clock = Arc::new(|| START * 1_000);
        App::with(
            cfg,
            Store::in_memory().unwrap(),
            Some(crate::chain::Chain::from(chain)),
            crate::http::Http::new(),
            clock,
        )
        .unwrap()
    }

    fn feed_setup() -> (FeedConfig, DelphiCommitment, Key, Key) {
        let pub_key = Key::from_secret(&[41; 32]).unwrap();
        let short = Key::from_secret(&[42; 32]).unwrap();
        let long = Key::from_secret(&[43; 32]).unwrap();
        let cfg = FeedConfig::new(&"11".repeat(32), &pub_key.public_key_hex()).unwrap();
        let comm = DelphiCommitment::new(START, 100, 1, 20_000, START - 100);
        (cfg, comm, short, long)
    }

    fn add_feed_utxo(chain: &FakeChain, cfg: &FeedConfig, comm: &DelphiCommitment) -> String {
        let out = TxOutput::holding_nft(
            1_000,
            &comm.to_nft_data(&cfg.category),
            &cfg.locking_bytecode().unwrap(),
        )
        .unwrap();
        chain.add(payment_of(vec![out]))
    }

    fn terms(short: &Key, long: &Key, nominal_units: f64, duration: i64) -> NewDelphiContract {
        let addr = |k: &Key| {
            optn_core::address::locking_bytecode_to_address("bchtest", &k.p2pkh_locking_bytecode())
                .unwrap()
        };
        NewDelphiContract {
            mode: Mode::Hedge,
            short_payout_address: addr(short),
            long_payout_address: addr(long),
            short_public_key: short.public_key_hex(),
            long_public_key: long.public_key_hex(),
            enable_mutual_redemption: true,
            nominal_units,
            duration_seconds: duration,
            low_multiplier: 0.75,
            high_multiplier: 1.5,
        }
    }

    #[tokio::test]
    async fn mainnet_refuses_every_delphi_operation() {
        let (cfg, _, short, long) = feed_setup();
        let chain = Arc::new(FakeChain::default());
        let app = test_app(Network::Mainnet, Some(cfg), chain);
        assert!(!app.has_delphi_experiment());
        assert!(app.delphi_experiment_summary().is_none());
        assert!(app.read_delphi_test_feed().await.is_err());
        assert!(app.list_delphi_contracts().is_err());
        assert!(app
            .open_delphi_contract(terms(&short, &long, 10.0, 3_600))
            .await
            .is_err());
    }

    #[tokio::test]
    async fn the_size_is_in_cents_and_so_is_its_limit() {
        let (cfg, comm, short, long) = feed_setup();
        let chain = Arc::new(FakeChain::default());
        add_feed_utxo(&chain, &cfg, &comm);
        let mut app = test_app(Network::Chipnet, Some(cfg), chain);
        app.config.max_order_lots = 1;

        // One lot is 10 dollars, which are 0.05 BCH at 200 dollars.
        let ten_dollars = app
            .open_delphi_contract(terms(&short, &long, 1_000.0, 3_600))
            .await
            .unwrap();
        assert_eq!(ten_dollars.short_input_satoshis, 5_000_000);

        let refused = app
            .open_delphi_contract(terms(&short, &long, 1_001.0, 3_600))
            .await
            .unwrap_err();
        assert_eq!(
            refused.to_string(),
            "Contract size exceeds server limit (10 USD nominal)."
        );
    }

    #[tokio::test]
    async fn feed_reader_rejects_made_up_and_altered_outputs() {
        let (cfg, comm, _, _) = feed_setup();
        let chain = Arc::new(FakeChain::default());
        let txid = add_feed_utxo(&chain, &cfg, &comm);
        let app = test_app(Network::Chipnet, Some(cfg), chain.clone());

        assert!(app.read_delphi_test_feed().await.is_ok());

        chain.ledger().made_up = Some(txid);
        assert!(app.read_delphi_test_feed().await.is_err());
        chain.ledger().made_up = None;

        let wrong = DelphiCommitment::new(START, 100, 9, 99_999, START - 100);
        chain.ledger().listed_commitment = Some(hex::encode(wrong.encode()));
        assert!(app.read_delphi_test_feed().await.is_err());
        chain.ledger().listed_commitment = None;
        assert!(app.read_delphi_test_feed().await.is_ok());
    }

    #[tokio::test]
    async fn batches_two_ready_contracts_into_one_settlement_transaction() {
        let (cfg, comm, short, long) = feed_setup();
        let chain = Arc::new(FakeChain::default());
        add_feed_utxo(&chain, &cfg, &comm);
        let app = test_app(Network::Chipnet, Some(cfg.clone()), chain.clone());

        let c1 = app
            .open_delphi_contract(terms(&short, &long, 10.0, 3_600))
            .await
            .unwrap();
        let c2 = app
            .open_delphi_contract(terms(&short, &long, 12.0, 3_600))
            .await
            .unwrap();

        let fund = |c: &DelphiContract| {
            let locking = DelphiParameters::of(c).unwrap().locking_bytecode();
            let tx = payment_of(vec![
                TxOutput::new(c.required_contract_satoshis, locking).unwrap()
            ]);
            chain.add(tx);
        };
        fund(&c1);
        fund(&c2);

        app.check_delphi_contracts().await;
        assert_eq!(
            app.delphi_contract(&c1.contract_address).unwrap().status,
            DelphiStatus::Funded
        );
        assert_eq!(
            app.delphi_contract(&c2.contract_address).unwrap().status,
            DelphiStatus::Funded
        );
        assert_eq!(chain.ledger().sent.len(), 0);

        // Advance feed to maturity and trigger watcher.
        let matured = DelphiCommitment::new(START + 3_600, 100, 2, 21_000, START + 3_500);
        add_feed_utxo(&chain, &cfg, &matured);
        chain.ledger().tip.median_time_past = START + 3_500;

        app.check_delphi_contracts().await;
        let s1 = app.delphi_contract(&c1.contract_address).unwrap();
        let s2 = app.delphi_contract(&c2.contract_address).unwrap();
        assert_eq!(s1.status, DelphiStatus::Settled);
        assert_eq!(s2.status, DelphiStatus::Settled);
        assert_eq!(s1.settlement_tx_id, s2.settlement_tx_id);
        assert_eq!(s1.settlement_kind, Some(DelphiSettlementKind::Maturity));
        assert_eq!(chain.ledger().sent.len(), 1);
        assert_eq!(chain.ledger().sent[0].inputs.len(), 3);
        assert_eq!(chain.ledger().sent[0].outputs.len(), 6);
    }

    #[tokio::test]
    async fn contention_error_clears_and_retries_next_tick() {
        let (cfg, comm, short, long) = feed_setup();
        let chain = Arc::new(FakeChain::default());
        add_feed_utxo(&chain, &cfg, &comm);
        let app = test_app(Network::Chipnet, Some(cfg.clone()), chain.clone());

        let c1 = app
            .open_delphi_contract(terms(&short, &long, 10.0, 3_600))
            .await
            .unwrap();
        let locking = DelphiParameters::of(&c1).unwrap().locking_bytecode();
        chain.add(payment_of(vec![TxOutput::new(
            c1.required_contract_satoshis,
            locking,
        )
        .unwrap()]));
        let liq = DelphiCommitment::new(START + 60, 100, 2, 14_000, START);
        add_feed_utxo(&chain, &cfg, &liq);
        chain.ledger().refusal = Some("txn-mempool-conflict".into());

        app.check_delphi_contracts().await;
        let pending = app.delphi_contract(&c1.contract_address).unwrap();
        assert_eq!(pending.status, DelphiStatus::Funded);
        assert!(pending.settlement_error.is_none());

        chain.ledger().refusal = None;
        app.check_delphi_contracts().await;
        assert_eq!(
            app.delphi_contract(&c1.contract_address).unwrap().status,
            DelphiStatus::Settled
        );
    }

    #[tokio::test]
    async fn open_enforces_duration_stale_feed_and_awaiting_cap() {
        let (cfg, comm, short, long) = feed_setup();
        let chain = Arc::new(FakeChain::default());
        add_feed_utxo(&chain, &cfg, &comm);
        let app = test_app(Network::Chipnet, Some(cfg.clone()), chain.clone());

        assert!(app
            .open_delphi_contract(terms(&short, &long, 10.0, MAX_DURATION_SECONDS + 1))
            .await
            .is_err());

        // Stale feed (> 7200s old) is rejected.
        let stale_chain = Arc::new(FakeChain::default());
        let stale = DelphiCommitment::new(
            START - MAX_FEED_AGE_SECONDS - 1,
            100,
            1,
            20_000,
            START - 8_000,
        );
        add_feed_utxo(&stale_chain, &cfg, &stale);
        let stale_app = test_app(Network::Chipnet, Some(cfg.clone()), stale_chain);
        assert!(stale_app
            .open_delphi_contract(terms(&short, &long, 10.0, 3_600))
            .await
            .unwrap_err()
            .to_string()
            .contains("stale"));

        // AwaitingFunding cap of 100 blocks spam.
        let base_c = app
            .open_delphi_contract(terms(&short, &long, 10.0, 3_600))
            .await
            .unwrap();
        for i in 1..MAX_AWAITING_FUNDING {
            let mut copy = base_c.clone();
            copy.contract_address = format!("bchtest:spam{i}");
            app.store.save_delphi_contract(copy).unwrap();
        }
        assert!(app
            .open_delphi_contract(terms(&short, &long, 11.0, 3_600))
            .await
            .unwrap_err()
            .to_string()
            .contains("Too many unfunded"));
    }

    #[tokio::test]
    async fn fallback_respects_bip113_and_passes_node_check() {
        let (cfg, comm, short, long) = feed_setup();
        let chain = Arc::new(FakeChain::default());
        add_feed_utxo(&chain, &cfg, &comm);
        let app = test_app(Network::Chipnet, Some(cfg.clone()), chain.clone());

        let c = app
            .open_delphi_contract(terms(&short, &long, 10.0, 3_600))
            .await
            .unwrap();
        let locking = DelphiParameters::of(&c).unwrap().locking_bytecode();
        chain.add(payment_of(vec![TxOutput::new(
            c.required_contract_satoshis,
            locking,
        )
        .unwrap()]));

        let after_window = DelphiCommitment::new(
            c.maturity_timestamp + 3_601,
            100,
            2,
            20_000,
            c.maturity_timestamp + 3_600,
        );
        let fallback_at = c.maturity_timestamp + 21_600;
        add_feed_utxo(&chain, &cfg, &after_window);

        // At MTP == fallback_at, BIP113 still treats locktime == fallback_at as non-final.
        chain.ledger().tip.median_time_past = fallback_at;
        app.check_delphi_contracts().await;
        let still_funded = app.delphi_contract(&c.contract_address).unwrap();
        assert_eq!(still_funded.status, DelphiStatus::Funded);
        assert!(still_funded.settlement_error.is_none());
        assert_eq!(chain.ledger().sent.len(), 0);

        // At MTP == fallback_at + 1, FakeChain::check accepts the transaction.
        chain.ledger().tip.median_time_past = fallback_at + 1;
        app.check_delphi_contracts().await;
        let settled = app.delphi_contract(&c.contract_address).unwrap();
        assert_eq!(settled.status, DelphiStatus::Settled);
        assert_eq!(
            settled.settlement_kind,
            Some(DelphiSettlementKind::MaturityFallback)
        );
        assert_eq!(chain.ledger().sent[0].locktime, fallback_at as u32);
    }

    #[tokio::test]
    async fn verifies_raw_feed_satoshis_and_funding_vout() {
        let (cfg, comm, short, long) = feed_setup();
        let chain = Arc::new(FakeChain::default());
        add_feed_utxo(&chain, &cfg, &comm);
        let app = test_app(Network::Chipnet, Some(cfg.clone()), chain.clone());

        // Lying listunspent satoshis are replaced by raw output.value (1,000).
        chain.ledger().listed_satoshis = Some(999_999);
        let feed = app.read_delphi_test_feed().await.unwrap();
        assert_eq!(feed.satoshis, 1_000);
        assert_eq!(feed.token_amount, 0);
        chain.ledger().listed_satoshis = None;

        // Lying listunspent vout does not mark an AwaitingFunding contract as Funded.
        let c = app
            .open_delphi_contract(terms(&short, &long, 10.0, 3_600))
            .await
            .unwrap();
        let locking = DelphiParameters::of(&c).unwrap().locking_bytecode();
        chain.add(payment_of(vec![TxOutput::new(
            c.required_contract_satoshis,
            locking,
        )
        .unwrap()]));
        chain.ledger().listed_vout = Some(7);
        app.check_delphi_contracts().await;
        assert_eq!(
            app.delphi_contract(&c.contract_address).unwrap().status,
            DelphiStatus::AwaitingFunding
        );
        chain.ledger().listed_vout = None;
        app.check_delphi_contracts().await;
        assert_eq!(
            app.delphi_contract(&c.contract_address).unwrap().status,
            DelphiStatus::Funded
        );
    }

    #[tokio::test]
    async fn broken_contract_in_batch_does_not_stall_healthy_contract() {
        let (cfg, comm, short, long) = feed_setup();
        let chain = Arc::new(FakeChain::default());
        add_feed_utxo(&chain, &cfg, &comm);
        let app = test_app(Network::Chipnet, Some(cfg.clone()), chain.clone());

        let mut c1 = app
            .open_delphi_contract(terms(&short, &long, 10.0, 3_600))
            .await
            .unwrap();
        let c2 = app
            .open_delphi_contract(terms(&short, &long, 12.0, 3_600))
            .await
            .unwrap();

        // Fund c1 with a bad outpoint (wrong txid) so it stays unspendable in the batch,
        // while c2 is properly funded on chain.
        let locking2 = DelphiParameters::of(&c2).unwrap().locking_bytecode();
        let tx2 = chain.add(payment_of(vec![TxOutput::new(
            c2.required_contract_satoshis,
            locking2,
        )
        .unwrap()]));
        let locking1 = DelphiParameters::of(&c1).unwrap().locking_bytecode();
        let tx1 = chain.add(payment_of(vec![TxOutput::new(
            c1.required_contract_satoshis,
            locking1,
        )
        .unwrap()]));
        // Spend c1's output before index catches up? Make c1's funding_satoshis too low
        // so single/batch build fails cleanly for c1 without touching c2.
        c1.status = DelphiStatus::Funded;
        c1.funding_tx_id = Some(tx1);
        c1.funding_output_index = Some(0);
        c1.funding_satoshis = Some(100);
        app.store.save_delphi_contract(c1.clone()).unwrap();

        let mut c2_funded = c2.clone();
        c2_funded.status = DelphiStatus::Funded;
        c2_funded.funding_tx_id = Some(tx2);
        c2_funded.funding_output_index = Some(0);
        c2_funded.funding_satoshis = Some(c2.required_contract_satoshis);
        app.store.save_delphi_contract(c2_funded).unwrap();

        let liq = DelphiCommitment::new(START + 60, 100, 2, 14_000, START);
        add_feed_utxo(&chain, &cfg, &liq);
        app.check_delphi_contracts().await;

        let s1 = app.delphi_contract(&c1.contract_address).unwrap();
        let s2 = app.delphi_contract(&c2.contract_address).unwrap();
        assert_eq!(s1.status, DelphiStatus::Funded);
        assert!(s1.settlement_error.is_some());
        assert_eq!(s2.status, DelphiStatus::Settled);
        assert_eq!(s2.settlement_kind, Some(DelphiSettlementKind::Liquidation));
    }

    #[tokio::test]
    async fn fund_rejects_voided_and_preserves_by_nodes_settlement_metadata() {
        let (cfg, comm, short, long) = feed_setup();
        let chain = Arc::new(FakeChain::default());
        add_feed_utxo(&chain, &cfg, &comm);
        let app = test_app(Network::Chipnet, Some(cfg.clone()), chain.clone());

        let mut voided = app
            .open_delphi_contract(terms(&short, &long, 10.0, 3_600))
            .await
            .unwrap();
        voided.status = DelphiStatus::Voided;
        app.store.save_delphi_contract(voided.clone()).unwrap();
        let err = app
            .fund_delphi_contract(&voided.contract_address, "deadbeef")
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("voided"), "{err}");

        // Preserve settlement_tx_id/kind/price recorded by Sent::ByNodes when Electrum observes spend.
        let mut pending = app
            .open_delphi_contract(terms(&short, &long, 12.0, 3_600))
            .await
            .unwrap();
        let locking = DelphiParameters::of(&pending).unwrap().locking_bytecode();
        let fund_tx = chain.add(payment_of(vec![TxOutput::new(
            pending.required_contract_satoshis,
            locking,
        )
        .unwrap()]));
        let fake_spend_tx = Transaction {
            version: 2,
            inputs: vec![optn_core::tx::TxInput {
                prev_txid: optn_core::tx::parse_txid(&fund_tx).unwrap(),
                prev_vout: 0,
                unlocking_bytecode: Vec::new(),
                sequence: optn_core::tx::SEQUENCE_FINAL,
            }],
            outputs: vec![TxOutput::new(1_500, short.p2pkh_locking_bytecode()).unwrap()],
            locktime: 0,
        };
        let spend_txid = chain.add(fake_spend_tx);
        pending.status = DelphiStatus::Funded;
        pending.funding_tx_id = Some(fund_tx);
        pending.funding_output_index = Some(0);
        pending.funding_satoshis = Some(pending.required_contract_satoshis);
        pending.settlement_tx_id = Some(spend_txid.clone());
        pending.settlement_kind = Some(DelphiSettlementKind::Liquidation);
        pending.settlement_price_cents = Some(14_000);
        app.store.save_delphi_contract(pending.clone()).unwrap();

        app.check_delphi_contracts().await;
        let done = app.delphi_contract(&pending.contract_address).unwrap();
        assert_eq!(done.status, DelphiStatus::Settled);
        assert_eq!(done.settlement_tx_id.as_deref(), Some(spend_txid.as_str()));
        assert_eq!(
            done.settlement_kind,
            Some(DelphiSettlementKind::Liquidation)
        );
        assert_eq!(done.settlement_price_cents, Some(14_000));
    }

    #[tokio::test]
    async fn auto_broadcast_false_skips_background_and_settle_reports_contention() {
        let (cfg, comm, short, long) = feed_setup();
        let chain = Arc::new(FakeChain::default());
        add_feed_utxo(&chain, &cfg, &comm);
        let dir = TempDir::new();
        let mut server_cfg = Config::from_settings(|name| match name {
            "BCH_NETWORK" => Some("chipnet".into()),
            "ELECTRUM_SERVERS" => Some("none".into()),
            "SETTLEMENT_AUTO_BROADCAST" => Some("false".into()),
            _ => None,
        })
        .unwrap();
        server_cfg.data_dir = dir.path().to_path_buf();
        server_cfg.delphi_test_feed = Some(cfg.clone());
        let app = App::with(
            server_cfg,
            Store::in_memory().unwrap(),
            Some(crate::chain::Chain::from(chain.clone())),
            crate::http::Http::new(),
            Arc::new(|| START * 1_000),
        )
        .unwrap();

        let c = app
            .open_delphi_contract(terms(&short, &long, 10.0, 3_600))
            .await
            .unwrap();
        let locking = DelphiParameters::of(&c).unwrap().locking_bytecode();
        chain.add(payment_of(vec![TxOutput::new(
            c.required_contract_satoshis,
            locking,
        )
        .unwrap()]));
        let liq = DelphiCommitment::new(START + 60, 100, 2, 14_000, START);
        add_feed_utxo(&chain, &cfg, &liq);

        // Background check detects funding but skips broadcast because SETTLEMENT_AUTO_BROADCAST=false.
        app.check_delphi_contracts().await;
        assert_eq!(
            app.delphi_contract(&c.contract_address).unwrap().status,
            DelphiStatus::Funded
        );
        assert_eq!(chain.ledger().sent.len(), 0);

        // Explicit settle returns contention message (not "Liquidation price reached.") during mempool conflict.
        chain.ledger().refusal = Some("txn-mempool-conflict".into());
        let err = app
            .settle_delphi_contract(&c.contract_address)
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("collided"), "{err}");

        // Explicit settle broadcasts even when SETTLEMENT_AUTO_BROADCAST=false.
        chain.ledger().refusal = None;
        let settled = app
            .settle_delphi_contract(&c.contract_address)
            .await
            .unwrap();
        assert_eq!(settled.status, DelphiStatus::Settled);
    }

    #[tokio::test]
    async fn unverified_or_missing_spender_keeps_contract_funded() {
        let (cfg, comm, short, long) = feed_setup();
        let chain = Arc::new(FakeChain::default());
        add_feed_utxo(&chain, &cfg, &comm);
        let app = test_app(Network::Chipnet, Some(cfg.clone()), chain.clone());

        let mut c = app
            .open_delphi_contract(terms(&short, &long, 10.0, 3_600))
            .await
            .unwrap();
        let locking = DelphiParameters::of(&c).unwrap().locking_bytecode();
        let fund_tx = chain.add(payment_of(vec![TxOutput::new(
            c.required_contract_satoshis,
            locking,
        )
        .unwrap()]));
        let spend_tx = Transaction {
            version: 2,
            inputs: vec![optn_core::tx::TxInput {
                prev_txid: optn_core::tx::parse_txid(&fund_tx).unwrap(),
                prev_vout: 0,
                unlocking_bytecode: Vec::new(),
                sequence: optn_core::tx::SEQUENCE_FINAL,
            }],
            outputs: vec![TxOutput::new(1_500, short.p2pkh_locking_bytecode()).unwrap()],
            locktime: 0,
        };
        let spend_txid = chain.add(spend_tx);

        c.status = DelphiStatus::Funded;
        c.funding_tx_id = Some(fund_tx);
        c.funding_output_index = Some(0);
        c.funding_satoshis = Some(c.required_contract_satoshis);
        c.settlement_tx_id = Some(spend_txid.clone());
        c.settlement_kind = Some(DelphiSettlementKind::Liquidation);
        c.settlement_price_cents = Some(14_000);
        app.store.save_delphi_contract(c.clone()).unwrap();

        // Single-server unverified spender keeps the contract Funded (including pending ByNodes tx).
        chain.ledger().made_up = Some(spend_txid.clone());
        app.check_delphi_contracts().await;
        let still_funded = app.delphi_contract(&c.contract_address).unwrap();
        assert_eq!(still_funded.status, DelphiStatus::Funded);

        // Dropping settlement_tx_id while spender remains unverified also keeps it Funded.
        let mut no_pending = still_funded;
        no_pending.settlement_tx_id = None;
        no_pending.settlement_kind = None;
        no_pending.settlement_price_cents = None;
        app.store.save_delphi_contract(no_pending).unwrap();
        app.check_delphi_contracts().await;
        assert_eq!(
            app.delphi_contract(&c.contract_address).unwrap().status,
            DelphiStatus::Funded
        );

        // Once both servers confirm the spender, it transitions to Settled.
        chain.ledger().made_up = None;
        app.check_delphi_contracts().await;
        let settled = app.delphi_contract(&c.contract_address).unwrap();
        assert_eq!(settled.status, DelphiStatus::Settled);
        assert_eq!(
            settled.settlement_tx_id.as_deref(),
            Some(spend_txid.as_str())
        );
    }
}
