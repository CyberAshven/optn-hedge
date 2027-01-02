// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! Follows contracts on chain: finds their funding, waits for the oracle
//! message that settles them, and sends the payout. The contract itself fixes
//! both payouts, so anybody may send it and no key is involved.

use crate::app::App;
use crate::chain::{Chain, Sent, Utxo};
use optn_core::address::address_to_locking_bytecode;
use optn_core::anyhedge::{
    build_settlement, evaluate_settlement, scan_for_settlement, ContractCoin, Scan,
};
use optn_core::funding::check_funding;
use optn_core::oracle::{parse_price_message, SignedPrice};
use optn_core::tx::Transaction;
use optn_core::types::{
    Contract, ContractSettlement, ContractStatus, SettlementReason, SettlementType,
};
use optn_core::{bail, Result};

/// Prices read from a relay at once, and how often per check.
const PAGE: usize = 500;
const PAGES_PER_CHECK: usize = 2;
/// How long a settled contract is still looked at: for a second coin, and in
/// case the transaction that settled it is replaced.
const SETTLED_WATCH_MS: i64 = 24 * 3_600_000;

/// Whether the contract holds a coin that is still to be paid out.
pub fn is_open(contract: &Contract) -> bool {
    matches!(
        contract.status,
        ContractStatus::Funded | ContractStatus::SettlementReady
    )
}

/// The record after its coin was paid out.
pub fn settled(
    contract: Contract,
    txid: String,
    settlement_type: SettlementType,
    now_ms: i64,
) -> Contract {
    Contract {
        status: ContractStatus::Settled,
        settlement_tx_id: Some(txid),
        settlement_type: Some(settlement_type),
        settled_at_ms: Some(now_ms),
        settlement_error: None,
        ..contract
    }
}

/// The record moved on to another coin that holds the same contract. Two sides
/// that fill the same size twice at one price share one address.
pub fn moved_to_coin(contract: Contract, txid: String, vout: u32) -> Contract {
    let mut earlier = contract.earlier_settlements.unwrap_or_default();
    if let (Some(funding_tx_id), Some(settlement_tx_id), Some(settlement_type)) = (
        contract.funding_tx_id,
        contract.settlement_tx_id,
        contract.settlement_type,
    ) {
        earlier.push(ContractSettlement {
            funding_tx_id,
            settlement_tx_id,
            settlement_type,
            settled_at_ms: contract.settled_at_ms.unwrap_or_default(),
        });
    }
    Contract {
        status: ContractStatus::Funded,
        funding_tx_id: Some(txid),
        funding_output_index: Some(vout),
        funding_height: Some(0),
        earlier_settlements: Some(earlier),
        mutual_close: None,
        settlement_evaluation: None,
        settlement_tx_id: None,
        settlement_type: None,
        settlement_error: None,
        settled_at_ms: None,
        ..contract
    }
}

/// The record after the transaction that settled it was lost. A spend in no
/// block yet can be replaced, and then the contract is still to be paid out.
fn reopened(contract: Contract) -> Contract {
    Contract {
        status: ContractStatus::Funded,
        settlement_tx_id: None,
        settlement_type: None,
        settlement_error: None,
        settled_at_ms: None,
        ..contract
    }
}

/// The transaction that spent a coin of `locking`, if the chain shows one among
/// the `newest` transactions of the script.
pub async fn spender_of(
    chain: &Chain,
    locking: &[u8],
    outpoint: &str,
    newest: usize,
) -> Result<Option<String>> {
    if chain.is_unspent(outpoint).await? {
        return Ok(None);
    }
    let history = chain.history(locking).await?;
    for item in history.into_iter().rev().take(newest) {
        if outpoint.starts_with(&item.txid) {
            continue;
        }
        let transaction = chain.transaction(&item.txid).await?;
        let spends = transaction.inputs.iter().any(|i| i.outpoint() == outpoint);
        // One chain server alone can make up a transaction, and nobody would pay out a contract
        // that counts as settled.
        if spends && chain.has(&item.txid).await? {
            return Ok(Some(item.txid));
        }
    }
    Ok(None)
}

/// The transaction that spent the contract's coin, if there is one.
async fn settled_by(chain: &Chain, contract: &Contract) -> Result<Option<String>> {
    let locking = address_to_locking_bytecode(&contract.contract_address)?;
    spender_of(chain, &locking, &coin_of(contract)?, usize::MAX).await
}

/// The payout that follows from the record, and its kind.
fn payout_of(contract: &Contract) -> Result<(Transaction, SettlementType)> {
    let Some(evaluation) = &contract.settlement_evaluation else {
        bail!("Contract has no settlement evaluation.");
    };
    let settlement_type = match evaluation.reason {
        SettlementReason::Liquidation => SettlementType::Liquidation,
        SettlementReason::Maturation => SettlementType::Maturation,
        SettlementReason::Pending => bail!("Contract has no ready settlement evaluation."),
    };
    Ok((build_settlement(contract, evaluation)?, settlement_type))
}

/// The kind of the transaction that spent the contract's coin.
fn kind_of(contract: &Contract, txid: &str) -> SettlementType {
    let close = contract.mutual_close.as_ref();
    if close.is_some_and(|close| close.tx_id.as_deref() == Some(txid)) {
        return SettlementType::Mutual;
    }
    match payout_of(contract) {
        Ok((payout, settlement_type)) if payout.txid() == txid => settlement_type,
        _ => SettlementType::External,
    }
}

fn coin_of(contract: &Contract) -> Result<String> {
    let coin = ContractCoin::of(contract)?;
    Ok(format!("{}:{}", coin.txid, coin.vout))
}

/// Another unspent coin of the same contract. One chain server alone cannot make it up.
pub async fn other_coin(chain: &Chain, contract: &Contract) -> Result<Option<(String, u32)>> {
    let locking = address_to_locking_bytecode(&contract.contract_address)?;
    let coins = chain.utxos(&locking).await?;
    let earlier = contract.earlier_settlements.iter().flatten();
    let known: Vec<&String> = earlier
        .map(|settlement| &settlement.funding_tx_id)
        .chain(&contract.funding_tx_id)
        .collect();
    let is_other = |coin: &Utxo| {
        !known.contains(&&coin.txid)
            && coin.is_plain()
            && Some(coin.satoshis) == contract.funding_satoshis
    };
    for coin in coins.into_iter().filter(is_other) {
        if chain.has(&coin.txid).await? {
            return Ok(Some((coin.txid, coin.vout)));
        }
    }
    Ok(None)
}

impl App {
    /// Marks the contract funded when a transaction pays its exact amount and
    /// every fee output. With `txid` only that transaction counts.
    pub async fn verify_funding(&self, address: &str, txid: Option<&str>) -> Result<Contract> {
        let _lock = self.locks.lock(address.trim()).await;
        self.look_for_funding(self.contract(address)?, txid).await
    }

    /// The caller holds the contract's lock.
    pub async fn look_for_funding(
        &self,
        contract: Contract,
        txid: Option<&str>,
    ) -> Result<Contract> {
        let chain = self.chain()?;
        // A contract that was given up may still be paid for: its coins are as
        // real as any, and somebody has to settle it.
        if !matches!(
            contract.status,
            ContractStatus::AwaitingFunding | ContractStatus::Voided
        ) {
            return Ok(contract);
        }
        let txid = txid.map(|txid| txid.trim().to_lowercase());
        let locking = address_to_locking_bytecode(&contract.contract_address)?;
        let expected = contract.output_satoshis();
        let mut issue = None;
        for coin in chain.utxos(&locking).await? {
            if txid.as_ref().is_some_and(|wanted| *wanted != coin.txid) {
                continue;
            }
            if i128::from(coin.satoshis) != expected {
                issue = Some(format!(
                    "Coin {}:{} holds {} sats; expected exactly {expected}.",
                    coin.txid, coin.vout, coin.satoshis
                ));
                continue;
            }
            let transaction = chain.transaction(&coin.txid).await?;
            match check_funding(&transaction, &contract) {
                Err(reason) => {
                    issue = Some(format!("Funding tx {} rejected: {reason}", coin.txid));
                }
                // It is looked at again until a second chain server has it.
                Ok(_) if !chain.has(&coin.txid).await? => {}
                Ok(vout) => {
                    return self.update_contract(Contract {
                        status: ContractStatus::Funded,
                        funding_tx_id: Some(coin.txid),
                        funding_output_index: Some(vout),
                        funding_satoshis: Some(coin.satoshis),
                        funding_height: Some(coin.height.max(0)),
                        funding_verified_at_ms: Some(self.now_ms()),
                        funding_issue: None,
                        ..contract
                    });
                }
            }
        }
        if issue.is_some() && issue != contract.funding_issue {
            return self.update_contract(Contract {
                funding_issue: issue,
                ..contract
            });
        }
        Ok(contract)
    }

    async fn scan(&self, contract: &Contract) -> Result<Scan> {
        let mut cursor = match contract.settlement_scan_sequence {
            Some(sequence) => sequence,
            None => parse_price_message(&contract.starting_oracle_message)?.price_sequence,
        };
        for _ in 0..PAGES_PER_CHECK {
            let prices = self
                .prices
                .prices_from(&contract.oracle_public_key, cursor, PAGE)
                .await;
            let messages: Vec<SignedPrice> = prices.into_iter().map(|p| p.signed).collect();
            let scan = scan_for_settlement(contract, &messages, cursor);
            let Scan::NothingUpTo(reached) = scan else {
                return Ok(scan);
            };
            if reached == cursor || messages.len() < PAGE {
                cursor = reached;
                break;
            }
            cursor = reached;
        }
        Ok(Scan::NothingUpTo(cursor))
    }

    /// Brings the record in line with what became of the contract's coin.
    async fn follow_coin_of(&self, chain: &Chain, contract: Contract) -> Result<Contract> {
        let is_open = is_open(&contract);
        if !is_open && contract.status != ContractStatus::Settled {
            return Ok(contract);
        }
        if chain.is_unspent(&coin_of(&contract)?).await? {
            return if is_open {
                Ok(contract)
            } else {
                self.update_contract(reopened(contract))
            };
        }
        if is_open {
            if let Some(txid) = settled_by(chain, &contract).await? {
                return self.settle_with(contract, txid);
            }
            if contract.settlement_tx_id.is_some() {
                // Nodes have its payout, and a second chain server does not know it yet.
                return Ok(contract);
            }
        }
        // It was paid out, or it is gone without a trace: as long as no block has the funding,
        // one of its sides can replace it by the same one with another signature.
        match other_coin(chain, &contract).await? {
            Some((txid, vout)) => self.update_contract(moved_to_coin(contract, txid, vout)),
            None => Ok(contract),
        }
    }

    /// One step for a contract: look for its funding, or for the message that
    /// settles it, and pay out.
    pub async fn check_contract(&self, address: &str) -> Result<Contract> {
        let _lock = self.locks.lock(address.trim()).await;
        let mut contract = self.contract(address)?;
        if let Some(chain) = &self.chain {
            contract = self.look_for_funding(contract, None).await?;
            contract = match self.follow_coin_of(chain, contract.clone()).await {
                // The price that settles it is not on the chain, and the payout needs no chain
                // server. If the coin is gone, nobody takes the payout.
                Err(_) if is_open(&contract) => contract,
                followed => followed?,
            };
        }
        if !is_open(&contract) {
            return Ok(contract);
        }

        // Two signed prices settle it for good, also when no relay shows them any more.
        let contract = if payout_of(&contract).is_ok() {
            self.update_contract(Contract {
                status: ContractStatus::SettlementReady,
                ..contract
            })?
        } else {
            self.look_for_settlement(contract).await?
        };
        let evaluation = contract.settlement_evaluation.as_ref();
        let is_ready = evaluation.is_some_and(|evaluation| evaluation.ready);
        if is_ready && self.config.settlement_auto_broadcast && self.chain.is_some() {
            return self.pay_out(contract).await;
        }
        Ok(contract)
    }

    async fn look_for_settlement(&self, contract: Contract) -> Result<Contract> {
        let scan = self.scan(&contract).await?;
        let evaluation = evaluate_settlement(&contract, &scan, self.now_ms())?;
        let reached = match &scan {
            Scan::NothingUpTo(sequence) => *sequence,
            Scan::Settles { previous, .. } => {
                parse_price_message(&previous.message_hex)?.price_sequence
            }
        };
        self.update_contract(Contract {
            status: if evaluation.ready {
                ContractStatus::SettlementReady
            } else {
                contract.status
            },
            settlement_scan_sequence: Some(reached),
            settlement_evaluation: Some(evaluation),
            ..contract
        })
    }

    /// Repeats [`App::check_contract`] until every coin of the contract settled
    /// or every price the relays have was read. One check reads less than a day.
    pub async fn check_until_caught_up(
        &self,
        address: &str,
        progress: impl Fn(&Contract),
    ) -> Result<Contract> {
        let mut contract = self.check_contract(address).await?;
        while matches!(
            contract.status,
            ContractStatus::Funded | ContractStatus::Settled
        ) {
            if contract.status == ContractStatus::Funded {
                progress(&contract);
            }
            let next = self.check_contract(address).await?;
            let position = |c: &Contract| {
                let coin = c.funding_tx_id.clone();
                (c.status, c.settlement_scan_sequence, coin)
            };
            let stuck = position(&next) == position(&contract);
            contract = next;
            if stuck {
                break;
            }
        }
        Ok(contract)
    }

    /// Pays out a contract that is ready, on request.
    pub async fn settle(&self, address: &str) -> Result<Contract> {
        let _lock = self.locks.lock(address.trim()).await;
        let contract = self.contract(address)?;
        if contract.status != ContractStatus::SettlementReady {
            bail!(
                "Contract is {}, not settlement_ready.",
                contract.status.as_str()
            );
        }
        self.pay_out(contract).await
    }

    fn settle_with(&self, contract: Contract, txid: String) -> Result<Contract> {
        let settlement_type = kind_of(&contract, &txid);
        self.update_contract(settled(contract, txid, settlement_type, self.now_ms()))
    }

    /// The caller holds the contract's lock. A failed broadcast is noted in the
    /// record and tried again at the next check.
    async fn pay_out(&self, contract: Contract) -> Result<Contract> {
        match self.send_payout(&contract).await {
            Ok((txid, Sent::ByServers)) => self.settle_with(contract, txid),
            // The contract counts as settled when a chain server shows it.
            Ok((txid, Sent::ByNodes)) => self.update_contract(Contract {
                settlement_tx_id: Some(txid),
                settlement_error: None,
                ..contract
            }),
            Err(error) => self.update_contract(Contract {
                settlement_tx_id: None,
                settlement_error: Some(error.to_string()),
                ..contract
            }),
        }
    }

    /// The id of the payout, or of the transaction in which somebody else already spent the coin.
    async fn send_payout(&self, contract: &Contract) -> Result<(String, Sent)> {
        let chain = self.chain()?;
        if let Ok(Some(txid)) = settled_by(chain, contract).await {
            return Ok((txid, Sent::ByServers));
        }
        let (payout, _) = payout_of(contract)?;
        let txid = payout.txid();
        let was_out = contract.settlement_tx_id.as_ref() == Some(&txid);
        let sent = chain.pay_out(&payout, was_out).await?;
        Ok((txid, sent))
    }

    pub(crate) fn is_watched(&self, contract: &Contract) -> bool {
        let age_of = |time_ms: i64| self.now_ms() - time_ms;
        match contract.status {
            ContractStatus::Funded | ContractStatus::SettlementReady => true,
            ContractStatus::Settled => {
                self.chain.is_some()
                    && age_of(contract.settled_at_ms.unwrap_or_default()) < SETTLED_WATCH_MS
            }
            ContractStatus::AwaitingFunding | ContractStatus::Voided => {
                self.chain.is_some() && age_of(contract.created_at) < self.config.funding_watch_ms
            }
        }
    }

    pub async fn check_contracts(&self) {
        for contract in self.store.contracts() {
            if !self.is_watched(&contract) {
                continue;
            }
            let address = &contract.contract_address;
            if let Err(error) = self.check_contract(address).await {
                eprintln!("Settlement watcher skipped {address}: {error}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nodes::tests::{world_with, Manners};
    use crate::testing::{
        funding_of, payment, script_of, spending, until, World, DAY, START, WEEK,
    };

    const FUNDING_WATCH_MS: i64 = 86_400_000;

    async fn check(world: &World, contract: &Contract) -> Contract {
        let checked = world.app.check_contract(&contract.contract_address).await;
        checked.unwrap()
    }

    /// What the chain paid to the short and the long side.
    fn paid(world: &World) -> (i64, i64) {
        let balance = |trader: &crate::testing::Trader| world.chain.balance(&trader.address());
        (balance(&world.short), balance(&world.long))
    }

    fn payouts(contract: &Contract) -> (i64, i64) {
        let evaluation = contract.settlement_evaluation.as_ref().unwrap();
        (
            evaluation.short_payout_satoshis.unwrap(),
            evaluation.long_payout_satoshis.unwrap(),
        )
    }

    #[tokio::test]
    async fn a_price_at_the_bound_pays_out_at_once() {
        let world = World::new(&[]);
        let contract = world.funded_contract(WEEK).await;
        assert_eq!(contract.status, ContractStatus::Funded);
        world.next_price(30_001);
        let open = check(&world, &contract).await;
        assert_eq!(open.status, ContractStatus::Funded);
        assert_eq!(open.settlement_scan_sequence, Some(101));
        assert!(world.chain.ledger().sent.is_empty());

        world.next_price(30_000);
        let settled = check(&world, &contract).await;
        assert_eq!(settled.status, ContractStatus::Settled);
        assert_eq!(settled.settlement_type, Some(SettlementType::Liquidation));
        assert_eq!(settled.settled_at_ms, Some(world.now()));
        assert_eq!(paid(&world), payouts(&settled));
        let sent = world.chain.ledger().sent[0].txid();
        assert_eq!(settled.settlement_tx_id, Some(sent));
        assert_eq!(world.chain.balance(&contract.contract_address), 0);
        // Nothing is left to do.
        assert_eq!(check(&world, &contract).await, settled);
    }

    #[tokio::test]
    async fn the_first_price_after_maturity_pays_out() {
        let world = World::new(&[]);
        let contract = world.funded_contract(WEEK).await;
        world.price_at(contract.maturity_timestamp - 1, 41_000);
        let open = check(&world, &contract).await;
        assert_eq!(open.status, ContractStatus::Funded);
        world.price_at(contract.maturity_timestamp, 42_000);
        let settled = check(&world, &contract).await;
        assert_eq!(settled.settlement_type, Some(SettlementType::Maturation));
        let evaluation = settled.settlement_evaluation.as_ref().unwrap();
        assert_eq!(evaluation.oracle_price_value, Some(42_000));
        assert_eq!(paid(&world), payouts(&settled));
        // The hedge keeps its value in dollars: 1 BCH at 400 is 0.95238 BCH at 420.
        assert!((95_238_000..95_240_000).contains(&payouts(&settled).0));
    }

    /// A day has 1,440 prices, and one check reads 1,000.
    #[tokio::test]
    async fn a_long_wait_is_caught_up_in_several_checks() {
        let world = World::new(&[]);
        let contract = world.funded_contract(DAY).await;
        for _ in 0..1_439 {
            world.next_price(40_000);
        }
        let address = &contract.contract_address;
        let caught_up = world.app.check_until_caught_up(address, |_| ()).await;
        let open = caught_up.unwrap();
        assert_eq!(open.status, ContractStatus::Funded);
        assert_eq!(open.settlement_scan_sequence, Some(100 + 1_439));

        let start = Contract {
            settlement_scan_sequence: None,
            ..open
        };
        world.app.store.save_contract(start).unwrap();
        world.next_price(41_000);
        let one_check = check(&world, &contract).await;
        assert_eq!(one_check.status, ContractStatus::Funded);
        assert_eq!(one_check.settlement_scan_sequence, Some(100 + 998));
        let settled = check(&world, &contract).await;
        assert_eq!(settled.settlement_type, Some(SettlementType::Maturation));
    }

    #[tokio::test]
    async fn the_payout_waits_for_a_request_when_that_is_set() {
        let world = World::new(&[("SETTLEMENT_AUTO_BROADCAST", "false")]);
        let contract = world.funded_contract(WEEK).await;
        let address = &contract.contract_address;
        let refused = world.app.settle(address).await.unwrap_err().to_string();
        assert!(refused.contains("Contract is funded"), "{refused}");
        world.next_price(29_000);
        let ready = check(&world, &contract).await;
        assert_eq!(ready.status, ContractStatus::SettlementReady);
        assert!(world.chain.ledger().sent.is_empty());
        world.next_price(41_000);
        assert_eq!(payouts(&check(&world, &contract).await), payouts(&ready));
        let settled = world.app.settle(address).await.unwrap();
        assert_eq!(settled.status, ContractStatus::Settled);
        assert_eq!(paid(&world), payouts(&ready));
    }

    #[tokio::test]
    async fn only_the_exact_amount_with_every_fee_funds_a_contract() {
        let world = World::new(&[]);
        let contract = world.new_contract(WEEK).await;
        let (app, address) = (&world.app, &contract.contract_address);
        let issue = |contract: Contract| {
            assert_eq!(contract.status, ContractStatus::AwaitingFunding);
            contract.funding_issue.unwrap()
        };

        let mut short = funding_of(&contract);
        short.outputs[0].value -= 1;
        world.chain.add(short);
        let found = issue(check(&world, &contract).await);
        let expected = format!("expected exactly {}", contract.output_satoshis());
        assert!(found.contains(&expected), "{found}");

        let mut no_fees = funding_of(&contract);
        no_fees.outputs.truncate(1);
        let no_fees = world.chain.add(no_fees);
        let found = issue(app.verify_funding(address, Some(&no_fees)).await.unwrap());
        assert!(found.contains("Missing settlement fee output"), "{found}");

        let unknown = "ab".repeat(32);
        let good = world.chain.add(funding_of(&contract));
        let not_that_one = app.verify_funding(address, Some(&unknown)).await.unwrap();
        assert_eq!(not_that_one.status, ContractStatus::AwaitingFunding);
        world.chain.confirm(&good);
        let named = format!(" {} ", good.to_uppercase());
        let funded = app.verify_funding(address, Some(&named)).await.unwrap();
        assert_eq!(funded.status, ContractStatus::Funded);
        assert_eq!(funded.funding_tx_id, Some(good));
        assert_eq!(funded.funding_output_index, Some(0));
        assert_eq!(funded.funding_height, Some(900_000));
        assert_eq!(funded.funding_issue, None);
    }

    #[tokio::test]
    async fn a_coin_spent_by_somebody_else_settles_the_contract() {
        let world = World::new(&[]);
        let contract = world.funded_contract(WEEK).await;
        let funding = contract.funding_tx_id.clone().unwrap();
        // Others may pay the address and spend that again.
        let own = script_of(&contract.contract_address);
        let other = world.chain.add(payment(&[(own, 700)]));
        world.chain.add(spending(&other, 0));
        let open = check(&world, &contract).await;
        assert_eq!(open.status, ContractStatus::Funded);

        let spender = world.chain.add(spending(&funding, 0));
        let settled = check(&world, &contract).await;
        assert_eq!(settled.settlement_type, Some(SettlementType::External));
        assert_eq!(settled.settlement_tx_id, Some(spender));
    }

    #[tokio::test]
    async fn a_contract_that_was_paid_twice_settles_twice() {
        let world = World::new(&[]);
        let contract = world.funded_contract(WEEK).await;
        let first = contract.funding_tx_id.clone();
        let mut one_short = funding_of(&contract);
        one_short.outputs[0].value -= 1;
        world.chain.add(one_short);
        let mut token = funding_of(&contract);
        let script = &mut token.outputs[0].locking_field;
        *script = [&[0xef], &[1; 32][..], &[0x10, 1], script].concat();
        world.chain.add(token);
        world.next_price(30_000);
        let settled = check(&world, &contract).await;
        assert_eq!(settled.status, ContractStatus::Settled);
        assert_eq!(check(&world, &contract).await, settled);

        let second = world.chain.add(funding_of(&contract));
        let again = check(&world, &contract).await;
        assert_eq!(again.status, ContractStatus::Settled);
        assert_eq!(again.funding_tx_id, Some(second));
        let earlier = again.earlier_settlements.clone().unwrap();
        assert_eq!(earlier.len(), 1);
        assert_eq!(Some(&earlier[0].funding_tx_id), first.as_ref());
        assert_eq!(
            Some(&earlier[0].settlement_tx_id),
            settled.settlement_tx_id.as_ref()
        );
        assert_eq!(world.chain.ledger().sent.len(), 2);
        let (short, long) = payouts(&again);
        assert_eq!(paid(&world), (2 * short, 2 * long));
        assert_eq!(check(&world, &contract).await, again);
    }

    /// A payout in no block yet can be replaced, for example by one that never confirms either.
    /// One side signs its input once more, and a miner takes that version of the funding: the same
    /// coins and the same outputs under another id.
    #[tokio::test]
    async fn a_contract_whose_funding_was_replaced_is_paid_out() {
        let world = World::new(&[]);
        let contract = world.funded_contract(WEEK).await;
        world.chain.forget(contract.funding_tx_id.as_ref().unwrap());
        // While the chain shows neither of them, the record stays as it is.
        let waiting = check(&world, &contract).await;
        assert_eq!(waiting.status, ContractStatus::Funded);
        assert_eq!(waiting.funding_tx_id, contract.funding_tx_id);
        let second = world.chain.add(funding_of(&contract));
        let moved = check(&world, &contract).await;
        assert_eq!(moved.status, ContractStatus::Funded);
        assert_eq!(moved.funding_tx_id, Some(second));
        assert!(moved.earlier_settlements.as_ref().unwrap().is_empty());
        world.next_price(30_000);
        let settled = check(&world, &contract).await;
        assert_eq!(settled.status, ContractStatus::Settled);
        assert_eq!(paid(&world), payouts(&settled));
        assert_eq!(world.chain.balance(&contract.contract_address), 0);
    }

    /// Whoever runs a chain server can make up transactions, but not in the name of another one.
    #[tokio::test]
    async fn one_chain_server_alone_neither_funds_nor_settles_a_contract() {
        let world = World::new(&[]);
        let contract = world.new_contract(WEEK).await;
        let funding = world.chain.add(funding_of(&contract));
        world.chain.ledger().made_up = Some(funding.clone());
        let waiting = check(&world, &contract).await;
        assert_eq!(waiting.status, ContractStatus::AwaitingFunding);
        world.chain.ledger().made_up = None;
        let funded = check(&world, &contract).await;
        assert_eq!(funded.status, ContractStatus::Funded);

        let spender = world.chain.add(spending(&funding, 0));
        world.chain.ledger().made_up = Some(spender);
        assert_eq!(check(&world, &contract).await, funded);
        // The payout goes out all the same.
        world.next_price(30_000);
        let settled = check(&world, &contract).await;
        assert_eq!(settled.settlement_type, Some(SettlementType::Liquidation));
        let sent = world.chain.ledger().sent[0].txid();
        assert_eq!(settled.settlement_tx_id, Some(sent));
        assert_eq!(paid(&world), payouts(&settled));
    }

    /// The record of a contract that has its coin does not move to one that a single chain server
    /// lists, neither while the contract runs nor after its payout.
    #[tokio::test]
    async fn one_chain_server_alone_does_not_move_a_contract_to_another_coin() {
        let world = World::new(&[]);
        let contract = world.funded_contract(WEEK).await;
        world.chain.forget(contract.funding_tx_id.as_ref().unwrap());
        let second = world.chain.add(funding_of(&contract));
        world.chain.ledger().made_up = Some(second.clone());
        let waiting = check(&world, &contract).await;
        assert_eq!(waiting.funding_tx_id, contract.funding_tx_id);
        world.chain.ledger().made_up = None;
        let moved = check(&world, &contract).await;
        assert_eq!(moved.funding_tx_id, Some(second));

        world.next_price(30_000);
        let settled = check(&world, &contract).await;
        assert_eq!(settled.status, ContractStatus::Settled);
        let third = world.chain.add(funding_of(&contract));
        world.chain.ledger().made_up = Some(third.clone());
        assert_eq!(check(&world, &contract).await, settled);
        world.chain.ledger().made_up = None;
        let again = check(&world, &contract).await;
        assert_eq!(again.funding_tx_id, Some(third));
    }

    #[tokio::test]
    async fn a_payout_that_vanished_is_sent_again() {
        let world = World::new(&[]);
        let contract = world.funded_contract(WEEK).await;
        world.next_price(30_000);
        let settled = check(&world, &contract).await;
        let payout = settled.settlement_tx_id.clone().unwrap();
        world.chain.forget(&payout);
        world.advance(SETTLED_WATCH_MS - 1);
        world.app.check_contracts().await;
        let again = world.contract(&contract.contract_address);
        assert_eq!(again.status, ContractStatus::Settled);
        assert_eq!(again.settlement_tx_id, Some(payout.clone()));
        assert_eq!(again.earlier_settlements, None);
        assert_eq!(world.chain.ledger().sent.len(), 2);
        assert_eq!(paid(&world), payouts(&settled));

        // Somebody else can also settle it instead.
        world.chain.forget(&payout);
        let funding = contract.funding_tx_id.as_deref().unwrap();
        world.chain.ledger().refusal = Some("mempool full".into());
        let open = check(&world, &contract).await;
        assert_eq!(open.status, ContractStatus::SettlementReady);
        assert_eq!((open.settlement_tx_id, open.settled_at_ms), (None, None));
        let other = world.chain.add(spending(funding, 0));
        let settled = check(&world, &contract).await;
        assert_eq!(settled.settlement_tx_id, Some(other));
    }

    /// The funding of a contract that was given up can still reach the chain.
    #[tokio::test]
    async fn a_voided_contract_that_is_paid_for_is_settled() {
        let world = World::new(&[]);
        let contract = world.new_contract(WEEK).await;
        world.advance(600_001);
        world.app.expire_funding().await;
        let voided = check(&world, &contract).await;
        assert_eq!(voided.status, ContractStatus::Voided);
        assert!(world.app.is_watched(&voided));
        world.chain.add(funding_of(&contract));
        world.next_price(30_000);
        world.app.check_contracts().await;
        let settled = world.contract(&contract.contract_address);
        assert_eq!(settled.status, ContractStatus::Settled);
        assert_eq!(paid(&world), payouts(&settled));

        world.set_clock(voided.created_at + FUNDING_WATCH_MS);
        assert!(!world.app.is_watched(&voided));
    }

    #[tokio::test]
    async fn a_payout_that_was_refused_is_tried_again() {
        let world = World::new(&[]);
        let contract = world.funded_contract(WEEK).await;
        world.next_price(30_000);
        world.chain.ledger().refusal = Some("mempool full".into());
        let waiting = check(&world, &contract).await;
        assert_eq!(waiting.status, ContractStatus::SettlementReady);
        assert_eq!(waiting.settlement_error.as_deref(), Some("mempool full"));
        world.chain.ledger().refusal = None;
        // This time the payout arrives, but the answer gets lost.
        world.chain.ledger().loses_answers = true;
        let settled = check(&world, &contract).await;
        assert_eq!(settled.settlement_type, Some(SettlementType::Liquidation));
        assert_eq!(settled.settlement_error, None);
        assert_eq!(paid(&world), payouts(&settled));
    }

    #[tokio::test]
    async fn without_the_chain_only_the_price_is_looked_for() {
        let world = World::new(&[]);
        let contract = world.funded_contract(WEEK).await;
        let unpaid = world.new_contract(DAY).await;
        world.next_price(30_000);
        world.chain.ledger().offline = true;
        let address = &unpaid.contract_address;
        assert!(world.app.check_contract(address).await.is_err());
        assert_eq!(world.contract(address), unpaid);
        let waiting = check(&world, &contract).await;
        assert_eq!(waiting.status, ContractStatus::SettlementReady);
        let error = waiting.settlement_error.as_deref();
        assert_eq!(error, Some("chain server offline"));
        world.chain.ledger().offline = false;
        let settled = check(&world, &contract).await;
        assert_eq!(settled.status, ContractStatus::Settled);
        assert_eq!(paid(&world), payouts(&settled));
    }

    #[tokio::test]
    async fn a_payout_goes_out_through_nodes_while_no_chain_server_answers() {
        let (world, net) = world_with(&[Manners::Honest; 4], &[]).await;
        let contract = world.funded_contract(WEEK).await;
        world.chain.ledger().offline = true;
        world.next_price(30_001);
        let open = check(&world, &contract).await;
        assert_eq!(open.status, ContractStatus::Funded);
        assert_eq!(net.visits(), 0);

        world.next_price(30_000);
        let waiting = check(&world, &contract).await;
        let payout = world.chain.ledger().sent[0].txid();
        assert_eq!(waiting.status, ContractStatus::SettlementReady);
        assert_eq!(waiting.settlement_tx_id, Some(payout.clone()));
        assert_eq!(waiting.settlement_error, None);
        // It is enough to give it to them once.
        until(|| net.visits() == 4).await;
        assert_eq!(check(&world, &contract).await, waiting);
        assert_eq!(net.visits(), 4);

        // Settled is what a chain server shows.
        world.chain.ledger().offline = false;
        let settled = check(&world, &contract).await;
        assert_eq!(settled.status, ContractStatus::Settled);
        assert_eq!(settled.settlement_type, Some(SettlementType::Liquidation));
        assert_eq!(settled.settlement_tx_id, Some(payout));
        assert_eq!(paid(&world), payouts(&settled));
        assert_eq!(world.chain.ledger().sent.len(), 1);
    }

    #[tokio::test]
    async fn a_payout_that_got_lost_on_its_way_is_sent_by_a_chain_server() {
        let (world, _) = world_with(&[Manners::Honest; 4], &[]).await;
        let contract = world.funded_contract(WEEK).await;
        world.price_at(contract.maturity_timestamp, 41_000);
        world.chain.ledger().offline = true;
        let waiting = check(&world, &contract).await;
        let payout = waiting.settlement_tx_id.unwrap();
        world.chain.forget(&payout);
        world.chain.ledger().offline = false;
        let settled = check(&world, &contract).await;
        assert_eq!(settled.settlement_type, Some(SettlementType::Maturation));
        assert_eq!(settled.settlement_tx_id, Some(payout));
        assert_eq!(world.chain.ledger().attempts, 1);
        assert_eq!(paid(&world), payouts(&settled));
    }

    /// After a restart the server has forgotten what it sent and which prices it read, and no relay
    /// has the old ones.
    #[tokio::test]
    async fn a_payout_needs_nothing_but_its_record_after_a_restart() {
        let (world, net) = world_with(&[Manners::Honest; 4], &[]).await;
        let restarted_with = |record: &Contract, nodes: &str| {
            let server = world.another_server(&[("PUBLIC_NODES", nodes)]);
            server.store.save_contract(record.clone()).unwrap();
            server
        };
        let public = &world.app.config.public_nodes;
        let public: Vec<_> = public
            .iter()
            .map(|(h, port)| format!("{h}:{port}"))
            .collect();
        let contract = world.funded_contract(WEEK).await;
        let address = &contract.contract_address;
        world.next_price(30_000);
        world.next_price(41_000);
        world.chain.ledger().offline = true;
        world.chain.ledger().refusal = Some("spent".into());
        let ready = check(&world, &contract).await;
        assert_eq!(ready.settlement_tx_id, None);

        world.chain.ledger().refusal = None;
        let server = restarted_with(&ready, &public.join(","));
        let sent = server.check_contract(address).await.unwrap();
        let payout = world.chain.ledger().sent[0].txid();
        assert_eq!(sent.settlement_tx_id, Some(payout.clone()));
        assert_eq!(sent.settlement_error, None);

        // One that is out stays so while no node says anything about it, but not if they refuse it.
        let server = restarted_with(&sent, "127.0.0.1:1");
        assert_eq!(server.check_contract(address).await, Ok(sent.clone()));
        net.forget();
        world.chain.forget(&payout);
        world.chain.ledger().refusal = Some("spent".into());
        let server = restarted_with(&sent, &public.join(","));
        let refused = server.check_contract(address).await.unwrap();
        assert_eq!(refused.settlement_tx_id, None);
        assert!(refused.settlement_error.is_some());

        // Its kind is known without the old prices as well.
        world.chain.ledger().refusal = None;
        world.chain.ledger().offline = false;
        let server = restarted_with(&sent, "none");
        let settled = server.check_contract(address).await.unwrap();
        assert_eq!(settled.settlement_type, Some(SettlementType::Liquidation));
        assert_eq!(settled.settlement_tx_id, Some(payout));
    }

    /// Two sides filled the same size twice, so a second coin holds the same contract.
    #[tokio::test]
    async fn a_payout_by_nodes_is_not_forgotten_for_another_coin() {
        let (world, _) = world_with(&[Manners::Honest; 4], &[]).await;
        let contract = world.funded_contract(WEEK).await;
        world.chain.add(funding_of(&contract));
        world.next_price(30_000);
        world.chain.ledger().offline = true;
        let payout = check(&world, &contract).await.settlement_tx_id;
        assert!(payout.is_some());
        // At first only one chain server knows it.
        world.chain.ledger().offline = false;
        world.chain.ledger().made_up = payout.clone();
        let settled = check(&world, &contract).await;
        assert_eq!(settled.settlement_tx_id, payout);
        world.chain.ledger().made_up = None;
        let next = check(&world, &contract).await;
        assert_ne!(next.funding_tx_id, contract.funding_tx_id);
        let earlier = next.earlier_settlements.unwrap();
        assert_eq!(Some(&earlier[0].settlement_tx_id), payout.as_ref());
    }

    /// A chain server answers questions, but the node behind it is away.
    #[tokio::test]
    async fn nodes_get_a_payout_that_the_chain_servers_cannot_send() {
        let settings = [("SETTLEMENT_AUTO_BROADCAST", "false")];
        let (world, _) = world_with(&[Manners::Honest; 4], &settings).await;
        let contract = world.funded_contract(WEEK).await;
        world.next_price(30_000);
        world.chain.ledger().cannot_send = true;
        let ready = check(&world, &contract).await;
        assert_eq!(ready.settlement_tx_id, None);
        let sent = world.app.settle(&contract.contract_address).await.unwrap();
        assert_eq!(sent.status, ContractStatus::SettlementReady);
        let settled = check(&world, &contract).await;
        assert_eq!(settled.settlement_type, Some(SettlementType::Liquidation));
        assert_eq!(settled.settlement_tx_id, sent.settlement_tx_id);
    }

    #[tokio::test]
    async fn nodes_do_not_get_what_the_chain_servers_refuse() {
        let (world, net) = world_with(&[Manners::Honest; 4], &[]).await;
        let contract = world.funded_contract(WEEK).await;
        world.next_price(30_000);
        world.chain.ledger().refusal = Some("bad-txns".into());
        let waiting = check(&world, &contract).await;
        assert_eq!(waiting.settlement_error.as_deref(), Some("bad-txns"));
        assert_eq!(net.visits(), 0);
    }

    #[tokio::test]
    async fn somebody_else_can_be_faster_while_no_chain_server_answers() {
        let (world, _) = world_with(&[Manners::Honest; 4], &[]).await;
        let contract = world.funded_contract(WEEK).await;
        let funding = contract.funding_tx_id.as_deref().unwrap();
        let other = world.chain.add(spending(funding, 0));
        world.next_price(30_000);
        world.chain.ledger().offline = true;
        let waiting = check(&world, &contract).await;
        assert_eq!(waiting.settlement_tx_id, None);
        let error = "Nodes refuse the payout. Chain servers: chain server offline";
        assert_eq!(waiting.settlement_error.as_deref(), Some(error));
        world.chain.ledger().offline = false;
        let settled = check(&world, &contract).await;
        assert_eq!(settled.settlement_type, Some(SettlementType::External));
        assert_eq!(settled.settlement_tx_id, Some(other));
        assert_eq!(settled.settlement_error, None);
    }

    #[tokio::test]
    async fn contracts_are_watched_for_a_day_before_and_after() {
        let world = World::new(&[]);
        let contract = world.new_contract(WEEK).await;
        let address = contract.contract_address.as_str();
        world.set_clock(contract.created_at + FUNDING_WATCH_MS);
        world.chain.add(funding_of(&contract));
        world.app.check_contracts().await;
        assert_eq!(
            world.contract(address).status,
            ContractStatus::AwaitingFunding
        );
        world.set_clock(contract.created_at + FUNDING_WATCH_MS - 1);
        world.app.check_contracts().await;
        assert_eq!(world.contract(address).status, ContractStatus::Funded);

        world.price_at(START + 2 * DAY, 30_000);
        world.app.check_contracts().await;
        let settled = world.contract(address);
        assert_eq!(settled.status, ContractStatus::Settled);
        world.chain.add(funding_of(&contract));
        world.set_clock(settled.settled_at_ms.unwrap() + SETTLED_WATCH_MS);
        world.app.check_contracts().await;
        assert_eq!(world.contract(address), settled);
        world.advance(-1);
        world.app.check_contracts().await;
        let earlier = world.contract(address).earlier_settlements;
        assert_eq!(earlier.unwrap().len(), 1);
    }
}
