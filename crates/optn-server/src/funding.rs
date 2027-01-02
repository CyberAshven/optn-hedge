// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! Two sides fund one contract in a single transaction. Each commits its coins,
//! then signs its own inputs; the server merges the signatures and sends the
//! transaction. It never holds a key.

use crate::app::App;
use crate::proofs::Authorization;
use crate::store::Changes;
use crate::watcher::spender_of;
use optn_core::funding::{check_signed_side, merge_signed_funding, plan_funding, FundingPlan};
use optn_core::series::funding_inputs_signing_digest;
use optn_core::types::{
    Contract, ContractStatus, FundingInput, FundingSession, FundingSide, PerSide, SessionStatus,
    Side,
};
use optn_core::{bail, Error, Result};
use serde::Deserialize;
use serde_json::json;
use std::collections::BTreeSet;

pub const MAX_FUNDING_OUTPOINTS: usize = 20;
const SIDES: [Side; 2] = [Side::Short, Side::Long];
/// Transactions of an address in which a coin committed minutes ago is looked for.
const NEWEST_SPENDS: usize = 100;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FundingInputsRequest {
    pub side: Side,
    /// `txid:vout` coins the side's wallet will sign for.
    pub outpoints: Vec<String>,
    pub change_address: String,
    /// Over `funding_inputs_signing_digest`, by the side's key.
    pub signature: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FundingSignatureRequest {
    pub side: Side,
    pub signed_transaction_hex: String,
}

/// The premium as the funding transaction sees it: positive when the short side pays.
fn premium_paid_by_short(contract: &Contract) -> i64 {
    match contract.taker_side {
        Side::Short => contract.maker_premium_satoshis,
        Side::Long => -contract.maker_premium_satoshis,
    }
}

/// Both signed, and the transaction is not on the network yet.
fn is_complete(session: &FundingSession) -> bool {
    let signed =
        |side: Option<&FundingSide>| side.is_some_and(|side| side.signed_transaction_hex.is_some());
    session.status == SessionStatus::CollectingSignatures
        && SIDES.iter().all(|side| signed(session.side(*side)))
}

fn plan(contract: &Contract, session: &FundingSession) -> Result<FundingPlan> {
    let (Some(short), Some(long)) = (&session.short, &session.long) else {
        bail!("Both sides must submit inputs first.");
    };
    plan_funding(contract, premium_paid_by_short(contract), short, long)
}

impl App {
    fn session_of(&self, contract: &Contract) -> FundingSession {
        contract.funding_session.clone().unwrap_or(FundingSession {
            status: SessionStatus::CollectingInputs,
            inputs_deadline_ms: contract.created_at + self.config.funding_inputs_window_ms,
            signing_deadline_ms: None,
            short: None,
            long: None,
            unsigned_transaction_hex: None,
            wallet_connect_requests: None,
            funding_tx_id: None,
            error: None,
            defaulted_side: None,
        })
    }

    fn fundable(&self, address: &str) -> Result<Contract> {
        let contract = self.contract(address)?;
        if contract.status != ContractStatus::AwaitingFunding {
            bail!(
                "Contract is {}; funding is closed.",
                contract.status.as_str()
            );
        }
        Ok(contract)
    }

    /// The first of these coins that the funding of another contract waits for.
    /// One order can make several contracts, and its coins pay for one of them.
    fn coin_of_another<'a>(&self, contract: &Contract, coins: &'a [String]) -> Option<&'a String> {
        let contracts = self.store.contracts();
        let others = contracts.iter().filter(|other| {
            other.status == ContractStatus::AwaitingFunding
                && other.contract_address != contract.contract_address
        });
        let sessions = others.filter_map(|other| other.funding_session.as_ref());
        let named: BTreeSet<String> = sessions.flat_map(FundingSession::coins).collect();
        coins.iter().find(|coin| named.contains(*coin))
    }

    /// A side commits the coins it funds the contract with.
    pub async fn submit_funding_inputs(
        &self,
        address: &str,
        request: FundingInputsRequest,
    ) -> Result<Contract> {
        let _lock = self.locks.lock(address.trim()).await;
        let contract = self.fundable(address)?;
        let (side, name) = (request.side, request.side.as_str());
        let mut session = self.session_of(&contract);
        if session.status != SessionStatus::CollectingInputs {
            bail!("Inputs for this contract are closed.");
        }
        if self.now_ms() > session.inputs_deadline_ms {
            bail!("The inputs deadline has passed.");
        }
        if session.side(side).is_some() {
            bail!("The {name} side already submitted inputs.");
        }
        let outpoints = &request.outpoints;
        if !(1..=MAX_FUNDING_OUTPOINTS).contains(&outpoints.len()) {
            bail!("outpoints must list 1-{MAX_FUNDING_OUTPOINTS} \"txid:vout\" entries.");
        }
        if let Some(coin) = self.coin_of_another(&contract, outpoints) {
            bail!("The coin {coin} pays for another contract. Fund that one first, then its change can pay for this one.");
        }
        self.locking_bytecode_of(&request.change_address)?;
        let digest = funding_inputs_signing_digest(
            &contract.contract_address,
            side,
            outpoints,
            &request.change_address,
        );
        let authorization = self
            .authorize(&digest, contract.public_key(side), &request.signature)
            .await
            .map_err(|reason| {
                Error::new(format!(
                    "Signature does not verify for the {name} side's key: {reason}."
                ))
            })?;
        let coins = match authorization {
            Authorization::Signature => {
                self.coins_of_key(outpoints, contract.public_key(side))
                    .await?
            }
            Authorization::Proof(coins) => {
                let proven: BTreeSet<_> = coins.iter().map(|coin| coin.outpoint()).collect();
                if proven != outpoints.iter().cloned().collect() {
                    bail!("The proof transaction must spend exactly the submitted outpoints.");
                }
                coins
            }
        };
        *session.side_mut(side) = Some(FundingSide {
            inputs: coins
                .into_iter()
                .map(|coin| FundingInput {
                    txid: coin.txid,
                    vout: coin.vout,
                    satoshis: coin.satoshis,
                    locking_bytecode_hex: hex::encode(coin.locking_bytecode),
                })
                .collect(),
            change_address: request.change_address,
            submitted_at_ms: self.now_ms(),
            signed: false,
            signed_transaction_hex: None,
        });
        if session.short.is_some() && session.long.is_some() {
            // Fails, and nothing is stored, when the coins do not cover what is due.
            let plan = plan(&contract, &session)?;
            let request = |side| optn_core::funding::wallet_request(&plan, &contract, side);
            session.status = SessionStatus::CollectingSignatures;
            session.unsigned_transaction_hex = Some(plan.unsigned_hex());
            session.wallet_connect_requests = Some(PerSide {
                short: request(Side::Short)?,
                long: request(Side::Long)?,
            });
            session.signing_deadline_ms =
                Some(self.now_ms() + self.config.funding_signing_window_ms);
        }
        self.update_contract(Contract {
            funding_session: Some(session),
            ..contract
        })
    }

    /// A side returns its signed copy. The second one completes the transaction.
    pub async fn submit_funding_signature(
        &self,
        address: &str,
        request: FundingSignatureRequest,
    ) -> Result<Contract> {
        let _lock = self.locks.lock(address.trim()).await;
        let contract = self.fundable(address)?;
        let mut session = self.session_of(&contract);
        if session.status != SessionStatus::CollectingSignatures {
            bail!("Funding session is not collecting signatures.");
        }
        if self.now_ms() > session.signing_deadline_ms.unwrap_or_default() {
            bail!("The signing deadline has passed.");
        }
        let plan = plan(&contract, &session)?;
        let signed_hex = request.signed_transaction_hex.trim().to_lowercase();
        check_signed_side(&plan, &signed_hex, request.side)?;
        if let Some(side) = session.side_mut(request.side) {
            side.signed = true;
            side.signed_transaction_hex = Some(signed_hex);
        }
        let is_complete = is_complete(&session);
        // Kept before anything is sent, so that a side that signed is never
        // taken for one that did not.
        let contract = self.update_contract(Contract {
            funding_session: Some(session),
            ..contract
        })?;
        if is_complete {
            return self.send_funding(contract).await;
        }
        Ok(contract)
    }

    /// Sends the transaction both sides signed, or gives the contract up when
    /// the price moved too far meanwhile. The caller holds the contract's lock.
    async fn send_funding(&self, contract: Contract) -> Result<Contract> {
        let mut session = self.session_of(&contract);
        let plan = plan(&contract, &session)?;
        let signed = |side| {
            let state = session.side(side);
            state.and_then(|state| state.signed_transaction_hex.as_deref())
        };
        let (Some(short), Some(long)) = (signed(Side::Short), signed(Side::Long)) else {
            bail!("Both sides must sign first.");
        };
        let funding = merge_signed_funding(&plan, &contract, short, long)?;

        if let Some(moved) = self.price_move_bps(&contract) {
            if moved > self.config.funding_max_price_move_bps.into() {
                let reason = format!(
                    "Oracle price moved {moved} bps since the start price; funding was not broadcast."
                );
                return self.void_contract(contract, session, &[], reason);
            }
        }

        let txid = match self.chain()?.broadcast(&funding).await {
            Ok(txid) => txid,
            Err(refused) => {
                session.error = Some(format!("The funding was not sent: {refused}"));
                self.update_contract(Contract {
                    funding_session: Some(session),
                    ..contract
                })?;
                return Err(refused);
            }
        };
        session.status = SessionStatus::Broadcast;
        session.error = None;
        session.funding_tx_id = Some(txid.clone());
        let fundings = SIDES.map(|side| (contract.public_key(side).to_string(), true));
        let contract = Contract {
            funding_session: Some(session),
            ..contract
        };
        self.store.save(Changes {
            contracts: vec![contract.clone()],
            fundings: fundings.into(),
            ..Changes::default()
        })?;
        self.publish(json!({"type": "contract_updated", "contract": contract}));
        // If the server does not show the transaction yet, the watcher finds it.
        let found = self.look_for_funding(contract.clone(), Some(&txid)).await;
        Ok(found.unwrap_or(contract))
    }

    fn price_move_bps(&self, contract: &Contract) -> Option<i128> {
        let tick = self.prices.tick(&contract.oracle_public_key)?;
        let start = i128::from(contract.start_price);
        let moved = (i128::from(tick.price_value) - start).abs();
        Some(moved * 10_000 / start)
    }

    /// The caller holds the contract's lock.
    fn void_contract(
        &self,
        contract: Contract,
        mut session: FundingSession,
        defaulted: &[Side],
        reason: String,
    ) -> Result<Contract> {
        session.status = SessionStatus::Failed;
        session.error = Some(reason);
        session.defaulted_side = match defaulted {
            [side] => Some(*side),
            _ => None,
        };
        // It only counts against a key that signed for this contract: an order,
        // or coins. A peer-to-peer offer can name any key.
        let agreed = |side: Side| {
            let order = match side {
                Side::Short => &contract.short_order_id,
                Side::Long => &contract.long_order_id,
            };
            order.is_some() || session.side(side).is_some()
        };
        let fundings = defaulted
            .iter()
            .filter(|side| agreed(**side))
            .map(|side| (contract.public_key(*side).to_string(), false))
            .collect();
        let contract = Contract {
            status: ContractStatus::Voided,
            funding_session: Some(session),
            ..contract
        };
        let _book = self.book.lock().unwrap();
        let orders = self.orders_after_void(&contract, defaulted)?;
        self.store.save(Changes {
            contracts: vec![contract.clone()],
            orders: orders.clone(),
            fundings,
            ..Changes::default()
        })?;
        self.publish(json!({"type": "contract_updated", "contract": contract}));
        self.publish_orders(&orders);
        Ok(contract)
    }

    /// The sides that spent a coin they had committed. A coin that is merely
    /// not shown proves nothing: the chain server may be behind.
    async fn sides_that_spent(&self, session: &FundingSession) -> Result<Vec<Side>> {
        let chain = self.chain()?;
        let mut spent = Vec::new();
        for side in SIDES {
            for input in session.side(side).iter().flat_map(|side| &side.inputs) {
                let locking = hex::decode(&input.locking_bytecode_hex)
                    .map_err(|_| Error::new("a locking script is not hex"))?;
                let coin = input.outpoint();
                let spender = spender_of(chain, &locking, &coin, NEWEST_SPENDS).await?;
                if spender.is_some() {
                    spent.push(side);
                    break;
                }
            }
        }
        Ok(spent)
    }

    /// Voids contracts whose funding deadline passed. The sides that did not act
    /// defaulted. A transaction that the network did not take is sent again.
    pub async fn expire_funding(&self) {
        for contract in self.store.contracts() {
            if contract.status != ContractStatus::AwaitingFunding {
                continue;
            }
            let address = &contract.contract_address;
            if let Err(error) = self.expire_funding_of(address).await {
                eprintln!("Funding of {address}: {error}");
            }
        }
    }

    async fn expire_funding_of(&self, address: &str) -> Result<()> {
        let missing = |contract: &Contract| -> Vec<Side> {
            let session = self.session_of(contract);
            let now = self.now_ms();
            let absent = |done: fn(&FundingSide) -> bool| {
                let lacks = |side: &Side| !session.side(*side).is_some_and(done);
                SIDES.into_iter().filter(lacks).collect()
            };
            match session.status {
                SessionStatus::CollectingInputs if now > session.inputs_deadline_ms => {
                    absent(|_| true)
                }
                SessionStatus::CollectingSignatures
                    if now > session.signing_deadline_ms.unwrap_or_default() =>
                {
                    absent(|side| side.signed_transaction_hex.is_some())
                }
                _ => Vec::new(),
            }
        };
        let contract = self.contract(address)?;
        if missing(&contract).is_empty() && !is_complete(&self.session_of(&contract)) {
            return Ok(());
        }
        let _lock = self.locks.lock(address).await;
        // It may have been funded in another way.
        let contract = self.look_for_funding(self.contract(address)?, None).await?;
        if contract.status != ContractStatus::AwaitingFunding {
            return Ok(());
        }
        if is_complete(&self.session_of(&contract)) {
            return self.send_funding_again(contract).await;
        }
        let missing = missing(&contract);
        if missing.is_empty() {
            return Ok(());
        }
        let names: Vec<_> = missing.iter().map(|side| side.as_str()).collect();
        let reason = format!(
            "Funding deadline passed without {} side.",
            names.join(" and ")
        );
        let session = self.session_of(&contract);
        self.void_contract(contract, session, &missing, reason)?;
        Ok(())
    }

    /// Both sides signed, but the network did not take the transaction. When it
    /// still does not at the deadline, the contract is given up. The caller
    /// holds the contract's lock.
    async fn send_funding_again(&self, contract: Contract) -> Result<()> {
        let session = self.session_of(&contract);
        let Err(refused) = self.send_funding(contract.clone()).await else {
            return Ok(());
        };
        if self.now_ms() <= session.signing_deadline_ms.unwrap_or_default() {
            return Err(refused);
        }
        let spent = self.sides_that_spent(&session).await?;
        let reason = format!("The network did not take the funding transaction: {refused}");
        self.void_contract(contract, session, &spent, reason)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::public_json::to_public;
    use crate::testing::{script_of, spending, World, COIN, SERIES, WEEK};
    use optn_core::proof::build_proof;
    use optn_core::tx::Transaction;

    const INPUTS_MS: i64 = 600_000;
    const SIGNING_MS: i64 = 120_000;

    /// A contract whose sides both committed a coin.
    async fn committed(world: &World) -> Contract {
        let contract = world.new_contract(WEEK).await;
        let address = &contract.contract_address;
        for side in SIDES {
            world.commit_coin(address, side, COIN).await.unwrap();
        }
        world.contract(address)
    }

    fn session(contract: &Contract) -> &FundingSession {
        contract.funding_session.as_ref().unwrap()
    }

    /// Contracts funded and contracts let down, by the short and the long side.
    fn records(world: &World) -> [(i64, i64); 2] {
        SIDES.map(|side| {
            let reputation = world.app.store.reputation(&world.trader(side).public_key());
            (reputation.fundings_completed, reputation.funding_defaults)
        })
    }

    #[tokio::test]
    async fn both_sides_fund_the_contract_in_one_transaction() {
        let world = World::new(&[]);
        let contract = world.new_contract(WEEK).await;
        let address = &contract.contract_address;
        let half = world.commit_coin(address, Side::Short, COIN).await.unwrap();
        assert_eq!(session(&half).status, SessionStatus::CollectingInputs);
        assert_eq!(session(&half).wallet_connect_requests, None);
        let both = world.commit_coin(address, Side::Long, COIN).await.unwrap();
        assert_eq!(session(&both).status, SessionStatus::CollectingSignatures);
        let deadline = session(&both).signing_deadline_ms;
        assert_eq!(deadline, Some(world.now() + SIGNING_MS));

        world.sign_funding(address, Side::Long).await.unwrap();
        assert!(world.chain.ledger().sent.is_empty());
        let funded = world.sign_funding(address, Side::Short).await.unwrap();
        assert_eq!(funded.status, ContractStatus::Funded);
        assert_eq!(session(&funded).status, SessionStatus::Broadcast);
        assert_eq!(session(&funded).funding_tx_id, funded.funding_tx_id);
        let sent = world.chain.ledger().sent.clone();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].outputs[0].locking_field, script_of(address));
        let locked = world.chain.balance(address);
        assert_eq!(i128::from(locked), contract.output_satoshis());
        for side in SIDES {
            let paid = COIN - world.chain.balance(&world.trader(side).address());
            // The amount asked for leaves some room for the miner fee.
            let required = contract.required_funding(side);
            assert!((required - 600..=required).contains(&paid), "{paid}");
        }
        assert_eq!(records(&world), [(1, 0), (1, 0)]);
        let late = world.sign_funding(address, Side::Short).await.unwrap_err();
        assert!(late.to_string().contains("funding is closed"));
    }

    #[tokio::test]
    async fn a_side_that_commits_no_coin_in_time_defaults() {
        let world = World::new(&[]);
        let contract = world.new_contract(WEEK).await;
        let address = &contract.contract_address;
        world.commit_coin(address, Side::Short, COIN).await.unwrap();
        world.set_clock(contract.created_at + INPUTS_MS);
        world.app.expire_funding().await;
        assert_eq!(
            world.contract(address).status,
            ContractStatus::AwaitingFunding
        );
        world.advance(1);
        let late = world.commit_coin(address, Side::Long, COIN).await;
        assert!(late
            .unwrap_err()
            .to_string()
            .contains("deadline has passed"));
        world.app.expire_funding().await;
        let voided = world.contract(address);
        assert_eq!(voided.status, ContractStatus::Voided);
        assert_eq!(session(&voided).status, SessionStatus::Failed);
        assert_eq!(session(&voided).defaulted_side, Some(Side::Long));
        // Nothing shows that the owner of the long key knew of this offer.
        assert_eq!(records(&world), [(0, 0), (0, 0)]);
        assert!(!world.app.is_contract_in_use(address));

        // Behind an order of the auction is the trader's signature.
        world.place(Side::Short, 10, 20).await;
        world.place(Side::Long, 10, 20).await;
        world.price_at(world.now() / 1_000 + 1, 40_000);
        let batch = world.app.run_batch(SERIES).await.unwrap().unwrap();
        let address = &batch.contract_addresses[0];
        world.commit_coin(address, Side::Short, COIN).await.unwrap();
        world.advance(INPUTS_MS + 1);
        world.app.expire_funding().await;
        assert_eq!(world.contract(address).status, ContractStatus::Voided);
        assert_eq!(records(&world), [(0, 0), (0, 1)]);
        world.app.expire_funding().await;
        assert_eq!(records(&world), [(0, 0), (0, 1)]);
    }

    #[tokio::test]
    async fn a_side_that_does_not_sign_in_time_defaults() {
        let world = World::new(&[]);
        let contract = committed(&world).await;
        let address = &contract.contract_address;
        world.sign_funding(address, Side::Long).await.unwrap();
        world.advance(SIGNING_MS);
        world.app.expire_funding().await;
        assert_eq!(
            world.contract(address).status,
            ContractStatus::AwaitingFunding
        );
        world.advance(1);
        let late = world.sign_funding(address, Side::Short).await;
        assert!(late
            .unwrap_err()
            .to_string()
            .contains("deadline has passed"));
        world.app.expire_funding().await;
        let voided = world.contract(address);
        assert_eq!(session(&voided).defaulted_side, Some(Side::Short));
        assert_eq!(records(&world), [(0, 1), (0, 0)]);
        assert!(world.chain.ledger().sent.is_empty());

        // Nobody acted: no side is named.
        world.next_price(40_000);
        let contract = world.new_contract(WEEK).await;
        world.advance(INPUTS_MS + 1);
        world.app.expire_funding().await;
        let voided = world.contract(&contract.contract_address);
        assert_eq!(voided.status, ContractStatus::Voided);
        assert_eq!(session(&voided).defaulted_side, None);
        assert_eq!(records(&world), [(0, 1), (0, 0)]);
    }

    /// Whoever signs last could otherwise wait and see where the price goes.
    #[tokio::test]
    async fn the_signature_of_one_side_is_not_shown() {
        let world = World::new(&[]);
        let contract = committed(&world).await;
        let address = &contract.contract_address;
        let half = world.sign_funding(address, Side::Short).await.unwrap();
        let short = session(&half).short.as_ref().unwrap();
        let signed = short.signed_transaction_hex.clone().unwrap();
        let shown = to_public(json!(half));
        assert_eq!(shown["fundingSession"]["short"]["signed"], true);
        assert_eq!(shown["fundingSession"]["long"].get("signed"), None);
        let signed = Transaction::decode_hex(&signed).unwrap();
        let unlocking = hex::encode(&signed.inputs[0].unlocking_bytecode);
        assert!(!shown.to_string().contains(&unlocking));
    }

    /// A side could otherwise sign or not depending on where the price went.
    #[tokio::test]
    async fn a_price_that_moved_too_far_voids_the_contract() {
        for (price, expected) in [
            (40_400, ContractStatus::Funded),
            (39_600, ContractStatus::Funded),
            (40_404, ContractStatus::Voided),
            (39_596, ContractStatus::Voided),
        ] {
            let world = World::new(&[]);
            let contract = committed(&world).await;
            let address = &contract.contract_address;
            world.sign_funding(address, Side::Short).await.unwrap();
            world.next_price(price);
            let after = world.sign_funding(address, Side::Long).await.unwrap();
            assert_eq!(after.status, expected, "{price}");
            let sent = world.chain.ledger().sent.len();
            assert_eq!(sent, usize::from(expected == ContractStatus::Funded));
            // Nobody is to blame.
            let defaults = records(&world).map(|(_, defaults)| defaults);
            assert_eq!(defaults, [0, 0]);
        }
    }

    #[tokio::test]
    async fn a_coin_pays_for_one_contract_at_a_time() {
        let world = World::new(&[]);
        let coin = world.fund(&world.short, COIN);
        let name = async |contract: &Contract| {
            let coins = vec![coin.clone()];
            let named = world.name_coins(&contract.contract_address, Side::Short, coins);
            named.await
        };
        let first = world.new_contract(WEEK).await;
        name(&first).await.unwrap();
        world.advance(300_000);
        world.price_at(world.now() / 1_000, 40_000);
        let second = world.new_contract(2 * WEEK).await;
        let refused = name(&second).await.unwrap_err().to_string();
        assert!(refused.contains("pays for another contract"), "{refused}");

        // The other side of the first one does not show up, so the coin is free again.
        world.advance(301_000);
        world.app.expire_funding().await;
        let status = |contract: &Contract| world.contract(&contract.contract_address).status;
        assert_eq!(status(&first), ContractStatus::Voided);
        assert_eq!(status(&second), ContractStatus::AwaitingFunding);
        name(&second).await.unwrap();
    }

    #[tokio::test]
    async fn coins_are_checked_before_they_are_committed() {
        let world = World::new(&[]);
        let contract = world.new_contract(WEEK).await;
        let address = &contract.contract_address;
        let request = |outpoints: Vec<String>, change_address: String, signer: Side| {
            let side = Side::Short;
            let digest = funding_inputs_signing_digest(address, side, &outpoints, &change_address);
            FundingInputsRequest {
                side,
                outpoints,
                change_address,
                signature: world.trader(signer).sign(&digest),
            }
        };
        let submit = |request| world.app.submit_funding_inputs(address, request);
        let change = world.short.address();
        let coin = world.fund(&world.short, COIN);
        let mainnet = change.replace("bchtest", "bitcoincash");
        for (request, expected) in [
            (
                request(vec![], change.clone(), Side::Short),
                "must list 1-20",
            ),
            (
                request(vec![coin.clone(); 21], change.clone(), Side::Short),
                "must list 1-20",
            ),
            (
                request(vec![coin.clone()], mainnet, Side::Short),
                "must start with bchtest",
            ),
            (
                request(vec![coin.clone()], change.clone(), Side::Long),
                "does not verify",
            ),
            (
                request(vec![coin.clone(); 2], change.clone(), Side::Short),
                "Duplicate",
            ),
            (
                request(
                    vec![world.fund(&world.long, COIN)],
                    change.clone(),
                    Side::Short,
                ),
                "not locked to the P2PKH address",
            ),
        ] {
            let refused = submit(request).await.unwrap_err().to_string();
            assert!(refused.contains(expected), "{expected}: {refused}");
        }

        // A proof speaks for the coins it spends and no others.
        let mut other_coins = request(vec![coin.clone()], change.clone(), Side::Short);
        let digest = funding_inputs_signing_digest(
            address,
            Side::Short,
            &other_coins.outpoints,
            &other_coins.change_address,
        );
        let proof_over = async |coin: &str| {
            let chain = world.app.chain().unwrap();
            let coins = chain.coins(&[coin.to_string()]).await.unwrap();
            let mut proof = build_proof(&coins, &digest, &world.short.script()).unwrap();
            let key = &world.short.key;
            let signed = proof.transaction.sign_p2pkh_input(0, key, &proof.sources);
            signed.unwrap();
            format!("proof:{}", proof.transaction.encode_hex())
        };
        other_coins.signature = proof_over(&world.fund(&world.short, COIN)).await;
        let refused = submit(other_coins).await.unwrap_err().to_string();
        assert!(
            refused.contains("exactly the submitted outpoints"),
            "{refused}"
        );
        let mut proven = request(vec![coin.clone()], change.clone(), Side::Short);
        proven.signature = proof_over(&coin).await;
        submit(proven).await.unwrap();
        let again = submit(request(vec![coin], change, Side::Short)).await;
        assert!(again.unwrap_err().to_string().contains("already submitted"));

        // This leaves nothing for the miners. Nothing is stored, so the side can try again.
        let too_little = contract.required_funding(Side::Long) - 300;
        let refused = world.commit_coin(address, Side::Long, too_little).await;
        assert!(refused
            .unwrap_err()
            .to_string()
            .contains("Insufficient funds"));
        assert_eq!(session(&world.contract(address)).long, None);
        world.commit_coin(address, Side::Long, COIN).await.unwrap();
        let closed = world.commit_coin(address, Side::Long, COIN).await;
        assert!(closed.unwrap_err().to_string().contains("are closed"));
    }

    #[tokio::test]
    async fn a_side_signs_its_own_inputs_of_this_transaction_only() {
        let world = World::new(&[]);
        let contract = world.new_contract(WEEK).await;
        let address = &contract.contract_address;
        let submit = |side, signed_transaction_hex| {
            let request = FundingSignatureRequest {
                side,
                signed_transaction_hex,
            };
            world.app.submit_funding_signature(address, request)
        };
        let early = submit(Side::Short, String::new()).await.unwrap_err();
        assert!(early.to_string().contains("not collecting signatures"));
        for side in SIDES {
            world.commit_coin(address, side, COIN).await.unwrap();
        }
        let requests = session(&world.contract(address))
            .wallet_connect_requests
            .clone();
        let requests = requests.unwrap();
        let by_other = world.long.approve(&requests.short);
        assert!(submit(Side::Short, by_other).await.is_err());
        let signed = world.short.approve(&requests.short);
        let mut tampered = Transaction::decode_hex(&signed).unwrap();
        tampered.outputs[0].value -= 1;
        assert!(submit(Side::Short, tampered.encode_hex()).await.is_err());
        assert!(submit(Side::Short, "00".into()).await.is_err());
        submit(Side::Short, format!(" {} ", signed.to_uppercase()))
            .await
            .unwrap();
    }

    /// A contract both sides signed while the network took no transactions.
    async fn refused(world: &World) -> Contract {
        let contract = committed(world).await;
        let address = &contract.contract_address;
        world.sign_funding(address, Side::Short).await.unwrap();
        world.chain.ledger().refusal = Some("mempool full".into());
        let answer = world.sign_funding(address, Side::Long).await;
        assert_eq!(answer.unwrap_err().to_string(), "mempool full");
        let waiting = world.contract(address);
        assert_eq!(waiting.status, ContractStatus::AwaitingFunding);
        let sides = SIDES.map(|side| session(&waiting).side(side).unwrap().signed);
        assert_eq!(sides, [true, true]);
        let error = session(&waiting).error.as_ref().unwrap();
        assert!(error.contains("mempool full"), "{error}");
        waiting
    }

    #[tokio::test]
    async fn a_refused_funding_is_sent_again() {
        let world = World::new(&[]);
        let address = refused(&world).await.contract_address;
        world.advance(SIGNING_MS);
        world.app.expire_funding().await;
        let waiting = world.contract(&address);
        assert_eq!(waiting.status, ContractStatus::AwaitingFunding);
        world.chain.ledger().refusal = None;
        // Late, but both had signed in time.
        world.advance(1);
        world.app.expire_funding().await;
        let funded = world.contract(&address);
        assert_eq!(funded.status, ContractStatus::Funded);
        assert_eq!(session(&funded).error, None);
        assert_eq!(records(&world), [(1, 0), (1, 0)]);
        assert_eq!(world.chain.ledger().sent.len(), 1);

        // A side may also just send its signature again.
        let world = World::new(&[]);
        let address = refused(&world).await.contract_address;
        world.chain.ledger().refusal = None;
        let funded = world.sign_funding(&address, Side::Long).await.unwrap();
        assert_eq!(funded.status, ContractStatus::Funded);
    }

    #[tokio::test]
    async fn a_funding_the_network_never_takes_is_given_up() {
        let world = World::new(&[]);
        let address = refused(&world).await.contract_address;
        world.advance(SIGNING_MS + 1);
        // Without the chain nobody can tell why it was refused.
        world.chain.ledger().offline = true;
        world.app.expire_funding().await;
        let waiting = world.contract(&address);
        assert_eq!(waiting.status, ContractStatus::AwaitingFunding);
        world.chain.ledger().offline = false;
        world.app.expire_funding().await;
        let voided = world.contract(&address);
        assert_eq!(voided.status, ContractStatus::Voided);
        assert_eq!(session(&voided).defaulted_side, None);
        assert_eq!(records(&world), [(0, 0), (0, 0)]);
    }

    /// The other side signed as agreed, so the record goes to the one that did not mean it.
    #[tokio::test]
    async fn a_side_that_spends_its_coin_after_signing_defaults() {
        for side in SIDES {
            let world = World::new(&[]);
            let contract = committed(&world).await;
            let address = &contract.contract_address;
            let coin = &session(&contract).side(side).unwrap().inputs[0];
            for signer in [side, optn_core::types::other_side(side)] {
                if signer != side {
                    world.chain.add(spending(&coin.txid, coin.vout));
                }
                let sent = world.sign_funding(address, signer).await;
                assert_eq!(sent.is_ok(), signer == side);
            }
            world.advance(SIGNING_MS + 1);
            world.app.expire_funding().await;
            let voided = world.contract(address);
            assert_eq!(voided.status, ContractStatus::Voided);
            assert_eq!(session(&voided).defaulted_side, Some(side));
            let defaults = records(&world).map(|(_, defaults)| defaults);
            let expected = SIDES.map(|other| i64::from(other == side));
            assert_eq!(defaults, expected);
        }
    }

    #[tokio::test]
    async fn a_contract_funded_in_another_way_is_not_voided() {
        let world = World::new(&[]);
        let contract = world.new_contract(WEEK).await;
        let address = &contract.contract_address;
        world.advance(INPUTS_MS + 1);
        // Without the chain nobody can tell.
        world.chain.ledger().offline = true;
        world.app.expire_funding().await;
        assert_eq!(
            world.contract(address).status,
            ContractStatus::AwaitingFunding
        );
        world.chain.ledger().offline = false;
        world.chain.add(crate::testing::funding_of(&contract));
        world.app.expire_funding().await;
        assert_eq!(world.contract(address).status, ContractStatus::Funded);
        assert_eq!(records(&world), [(0, 0), (0, 0)]);
    }
}
