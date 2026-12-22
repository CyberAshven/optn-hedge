//! Follows contracts on chain: finds their funding, waits for the oracle
//! message that settles them, and sends the payout. The contract itself fixes
//! both payouts, so anybody may send it and no key is involved.

use crate::app::App;
use crate::chain::Chain;
use optn_core::address::address_to_locking_bytecode;
use optn_core::anyhedge::{
    build_settlement, evaluate_settlement, scan_for_settlement, ContractCoin, Scan,
};
use optn_core::funding::check_funding;
use optn_core::oracle::{parse_price_message, SignedPrice};
use optn_core::types::{
    Contract, ContractSettlement, ContractStatus, SettlementReason, SettlementType,
};
use optn_core::{bail, Result};

/// Prices read from a relay at once, and how often per check.
const PAGE: usize = 50;
const PAGES_PER_CHECK: usize = 20;
/// How long a settled contract is still looked at for a second coin.
const SETTLED_WATCH_MS: i64 = 24 * 3_600_000;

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

/// The transaction that spent the contract's coin, if there is one.
async fn spender_of(chain: &Chain, contract: &Contract) -> Result<Option<String>> {
    let coin = ContractCoin::of(contract)?;
    let locking = address_to_locking_bytecode(&contract.contract_address)?;
    let unspent = chain.utxos(&locking).await?;
    if unspent
        .iter()
        .any(|c| c.txid == coin.txid && c.vout == coin.vout)
    {
        return Ok(None);
    }
    let outpoint = format!("{}:{}", coin.txid, coin.vout);
    for item in chain.history(&locking).await? {
        if item.txid == coin.txid {
            continue;
        }
        let transaction = chain.transaction(&item.txid).await?;
        if transaction.inputs.iter().any(|i| i.outpoint() == outpoint) {
            return Ok(Some(item.txid));
        }
    }
    Ok(None)
}

/// Another unspent coin of the same contract.
pub async fn other_coin(chain: &Chain, contract: &Contract) -> Result<Option<(String, u32)>> {
    let locking = address_to_locking_bytecode(&contract.contract_address)?;
    let earlier = contract.earlier_settlements.iter().flatten();
    let known: Vec<&String> = earlier
        .map(|settlement| &settlement.funding_tx_id)
        .chain(&contract.funding_tx_id)
        .collect();
    let coins = chain.utxos(&locking).await?;
    Ok(coins
        .into_iter()
        .find(|coin| {
            !known.contains(&&coin.txid)
                && !coin.has_token
                && Some(coin.satoshis) == contract.funding_satoshis
        })
        .map(|coin| (coin.txid, coin.vout)))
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
        if contract.status != ContractStatus::AwaitingFunding {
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

    /// One step for a contract: look for its funding, or for the message that
    /// settles it, and pay out.
    pub async fn check_contract(&self, address: &str) -> Result<Contract> {
        let _lock = self.locks.lock(address.trim()).await;
        let mut contract = self.contract(address)?;
        if let Some(chain) = &self.chain {
            if contract.status == ContractStatus::AwaitingFunding {
                contract = self.look_for_funding(contract, None).await?;
            }
            if contract.status == ContractStatus::Settled {
                if let Some((txid, vout)) = other_coin(chain, &contract).await? {
                    contract = self.update_contract(moved_to_coin(contract, txid, vout))?;
                }
            }
        }
        if !matches!(
            contract.status,
            ContractStatus::Funded | ContractStatus::SettlementReady
        ) {
            return Ok(contract);
        }
        if let Some(chain) = &self.chain {
            if let Some(txid) = spender_of(chain, &contract).await? {
                return self.settled_by_others(contract, txid);
            }
        }

        let scan = self.scan(&contract).await?;
        let evaluation = evaluate_settlement(&contract, &scan, self.now_ms())?;
        let reached = match &scan {
            Scan::NothingUpTo(sequence) => *sequence,
            Scan::Settles { previous, .. } => {
                parse_price_message(&previous.message_hex)?.price_sequence
            }
        };
        let ready = evaluation.ready;
        let contract = self.update_contract(Contract {
            status: if ready {
                ContractStatus::SettlementReady
            } else {
                contract.status
            },
            settlement_scan_sequence: Some(reached),
            settlement_evaluation: Some(evaluation),
            ..contract
        })?;
        if ready && self.config.settlement_auto_broadcast && self.chain.is_some() {
            return self.pay_out(contract).await;
        }
        Ok(contract)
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

    fn settled_by_others(&self, contract: Contract, txid: String) -> Result<Contract> {
        let close = contract.mutual_close.as_ref();
        let mutual = close.is_some_and(|close| close.tx_id.as_ref() == Some(&txid));
        let settlement_type = if mutual {
            SettlementType::Mutual
        } else {
            SettlementType::External
        };
        self.update_contract(settled(contract, txid, settlement_type, self.now_ms()))
    }

    /// The caller holds the contract's lock. A failed broadcast is noted in the
    /// record and tried again at the next check.
    async fn pay_out(&self, contract: Contract) -> Result<Contract> {
        match self.send_payout(&contract).await {
            Ok((txid, None)) => self.settled_by_others(contract, txid),
            Ok((txid, Some(settlement_type))) => {
                self.update_contract(settled(contract, txid, settlement_type, self.now_ms()))
            }
            Err(error) => self.update_contract(Contract {
                settlement_error: Some(error.to_string()),
                ..contract
            }),
        }
    }

    /// The payout's id and kind; no kind when somebody else already spent the coin.
    async fn send_payout(&self, contract: &Contract) -> Result<(String, Option<SettlementType>)> {
        let chain = self.chain()?;
        let Some(evaluation) = &contract.settlement_evaluation else {
            bail!("Contract has no settlement evaluation.");
        };
        let settlement_type = match evaluation.reason {
            SettlementReason::Liquidation => SettlementType::Liquidation,
            SettlementReason::Maturation => SettlementType::Maturation,
            SettlementReason::Pending => bail!("Contract has no ready settlement evaluation."),
        };
        if let Some(txid) = spender_of(chain, contract).await? {
            return Ok((txid, None));
        }
        let payout = build_settlement(contract, evaluation)?;
        let txid = chain.broadcast(&payout).await?;
        Ok((txid, Some(settlement_type)))
    }

    fn is_watched(&self, contract: &Contract) -> bool {
        let age_of = |time_ms: i64| self.now_ms() - time_ms;
        match contract.status {
            ContractStatus::Funded | ContractStatus::SettlementReady => true,
            ContractStatus::Settled => {
                self.chain.is_some()
                    && age_of(contract.settled_at_ms.unwrap_or_default()) < SETTLED_WATCH_MS
            }
            ContractStatus::AwaitingFunding => {
                self.chain.is_some() && age_of(contract.created_at) < self.config.funding_watch_ms
            }
            ContractStatus::Voided => false,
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
