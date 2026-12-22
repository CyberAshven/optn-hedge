//! Two sides fund one contract in a single transaction. Each commits its coins,
//! then signs its own inputs; the server merges the signatures and sends the
//! transaction. It never holds a key.

use crate::app::App;
use crate::proofs::Authorization;
use crate::store::Changes;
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
            Authorization::Signature => self.chain()?.coins(outpoints).await?,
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
            signed_transaction_hex: None,
        });
        if session.short.is_some() && session.long.is_some() {
            // Fails, and nothing is stored, when the coins do not cover what is due.
            let plan = plan(&contract, &session)?;
            let request = |side| optn_core::funding::wallet_request(&plan, &contract, side);
            session.status = SessionStatus::CollectingSignatures;
            session.unsigned_transaction_hex = Some(plan.unsigned_hex());
            session.wallet_connect_requests = Some(PerSide {
                short: request(Side::Short),
                long: request(Side::Long),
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
            side.signed_transaction_hex = Some(signed_hex);
        }
        let signed = |side| {
            let state = session.side(side);
            state.and_then(|state| state.signed_transaction_hex.as_deref())
        };
        let (Some(short), Some(long)) = (signed(Side::Short), signed(Side::Long)) else {
            return self.update_contract(Contract {
                funding_session: Some(session),
                ..contract
            });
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

        let txid = self.chain()?.broadcast(&funding).await?;
        session.status = SessionStatus::Broadcast;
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
        let fundings = defaulted
            .iter()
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

    /// Voids contracts whose funding deadline passed. The sides that did not act defaulted.
    pub async fn expire_funding(&self) {
        for contract in self.store.contracts() {
            if contract.status != ContractStatus::AwaitingFunding {
                continue;
            }
            let address = &contract.contract_address;
            if let Err(error) = self.expire_funding_of(address).await {
                eprintln!("Funding deadline of {address} not handled: {error}");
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
        if missing(&self.contract(address)?).is_empty() {
            return Ok(());
        }
        let _lock = self.locks.lock(address).await;
        // It may have been funded in another way.
        let contract = self.look_for_funding(self.contract(address)?, None).await?;
        let missing = missing(&contract);
        if contract.status != ContractStatus::AwaitingFunding || missing.is_empty() {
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
}
