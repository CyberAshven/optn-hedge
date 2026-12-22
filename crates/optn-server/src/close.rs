//! Mutual early close: one side proposes terms and signs, the other signs the
//! same transaction, and the server sends it. The server only builds the two
//! standard closes, and both pay the contract's own payout addresses.

use crate::app::App;
use crate::watcher::settled;
use optn_core::mutual_close::{plan_mutual_close, ClosePlan};
use optn_core::types::{
    Contract, ContractStatus, MutualClose, MutualCloseKind, PerSide, SessionStatus, SettlementType,
    Side,
};
use optn_core::{bail, number, Error, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MutualCloseRequest {
    pub side: Side,
    /// Set to propose terms; left out to sign the open proposal.
    pub kind: Option<MutualCloseKind>,
    /// For an early maturation. Default: the oracle's newest price.
    #[serde(default, with = "number::option_text")]
    pub settlement_price: Option<i64>,
    /// A 65-byte Schnorr signature over the close, in hex ...
    pub signature_hex: Option<String>,
    /// ... or the transaction as the wallet signed it.
    pub signed_transaction_hex: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClosePreview {
    kind: MutualCloseKind,
    #[serde(with = "number::option_text", skip_serializing_if = "Option::is_none")]
    settlement_price: Option<i64>,
    #[serde(with = "number::text")]
    short_payout_satoshis: i64,
    #[serde(with = "number::text")]
    long_payout_satoshis: i64,
    unsigned_transaction_hex: String,
    wallet_connect_requests: PerSide<String>,
}

fn signature_from(
    plan: &ClosePlan,
    contract: &Contract,
    request: &MutualCloseRequest,
) -> Result<Vec<u8>> {
    let public_key = contract.public_key(request.side);
    if let Some(signed) = &request.signed_transaction_hex {
        return plan.signature_from_wallet(signed.trim(), public_key);
    }
    let Some(signature) = &request.signature_hex else {
        bail!("Provide signatureHex or signedTransactionHex.");
    };
    let signature =
        hex::decode(signature.trim()).map_err(|_| Error::new("signatureHex must be hex."))?;
    if !plan.is_signed_by(&signature, public_key) {
        bail!(
            "Signature does not sign this close transaction with the {} key.",
            request.side.as_str()
        );
    }
    Ok(signature)
}

impl App {
    fn closable(&self, address: &str) -> Result<Contract> {
        let contract = self.contract(address)?;
        match contract.status {
            ContractStatus::Funded | ContractStatus::SettlementReady => Ok(contract),
            status => bail!(
                "Contract is {}; only a funded contract can be closed early.",
                status.as_str()
            ),
        }
    }

    async fn plan_close(
        &self,
        contract: &Contract,
        kind: MutualCloseKind,
        price: Option<i64>,
    ) -> Result<ClosePlan> {
        let price = match (kind, price) {
            (MutualCloseKind::Refund, _) => None,
            (_, Some(price)) if price <= 0 => {
                bail!("settlementPrice must be a positive integer in oracle units.")
            }
            (_, Some(price)) => Some(price),
            (_, None) => {
                let oracle = self.prices.oracle(&contract.oracle_public_key)?;
                Some(self.prices.latest_tick(oracle).await?.price_value)
            }
        };
        plan_mutual_close(contract, kind, price)
    }

    /// Terms and transaction of a close. Nothing is stored.
    pub async fn preview_close(
        &self,
        address: &str,
        kind: MutualCloseKind,
        price: Option<i64>,
    ) -> Result<ClosePreview> {
        let contract = self.closable(address)?;
        let plan = self.plan_close(&contract, kind, price).await?;
        Ok(ClosePreview {
            kind,
            settlement_price: plan.settlement_price,
            short_payout_satoshis: plan.payouts.short as i64,
            long_payout_satoshis: plan.payouts.long as i64,
            unsigned_transaction_hex: plan.unsigned_hex(),
            wallet_connect_requests: plan.wallet_requests,
        })
    }

    /// Proposes a close, or signs the open proposal. With both signatures the
    /// close is sent.
    pub async fn submit_close(
        &self,
        address: &str,
        request: MutualCloseRequest,
    ) -> Result<Contract> {
        let _lock = self.locks.lock(address.trim()).await;
        let contract = self.closable(address)?;
        let now = self.now_ms();
        let open = contract.mutual_close.clone().filter(|close| {
            close.status == SessionStatus::CollectingSignatures && close.expires_at_ms > now
        });
        let (mut close, plan) = match (request.kind, open) {
            (Some(_), Some(open))
                if match request.side {
                    Side::Short => open.long_signed,
                    Side::Long => open.short_signed,
                } =>
            {
                bail!("The counterparty already signed a proposal; sign theirs (omit kind) or wait until it expires.")
            }
            (Some(kind), _) => {
                let plan = self
                    .plan_close(&contract, kind, request.settlement_price)
                    .await?;
                let close = MutualClose {
                    status: SessionStatus::CollectingSignatures,
                    kind,
                    settlement_price: plan.settlement_price,
                    short_payout_satoshis: plan.payouts.short as i64,
                    long_payout_satoshis: plan.payouts.long as i64,
                    unsigned_transaction_hex: plan.unsigned_hex(),
                    wallet_connect_requests: plan.wallet_requests.clone(),
                    proposed_by: request.side,
                    proposed_at_ms: now,
                    expires_at_ms: now + self.config.mutual_close_window_ms,
                    short_signed: false,
                    long_signed: false,
                    short_signature_hex: None,
                    long_signature_hex: None,
                    tx_id: None,
                    error: None,
                };
                (close, plan)
            }
            (None, None) => bail!("There is no open close proposal to sign."),
            (None, Some(open)) => {
                let plan = plan_mutual_close(&contract, open.kind, open.settlement_price)?;
                if plan.unsigned_hex() != open.unsigned_transaction_hex {
                    bail!("Stored proposal no longer matches the contract; propose again.");
                }
                (open, plan)
            }
        };

        let signature = hex::encode(signature_from(&plan, &contract, &request)?);
        match request.side {
            Side::Short => {
                close.short_signed = true;
                close.short_signature_hex = Some(signature);
            }
            Side::Long => {
                close.long_signed = true;
                close.long_signature_hex = Some(signature);
            }
        }
        let (Some(short), Some(long)) = (&close.short_signature_hex, &close.long_signature_hex)
        else {
            return self.update_contract(Contract {
                mutual_close: Some(close),
                ..contract
            });
        };
        let bytes = |signature: &str| hex::decode(signature).unwrap_or_default();
        let transaction = plan.assemble(&contract, &bytes(short), &bytes(long))?;
        match self.chain()?.broadcast(&transaction).await {
            Ok(txid) => {
                close.status = SessionStatus::Broadcast;
                close.tx_id = Some(txid.clone());
                close.error = None;
                let contract = Contract {
                    mutual_close: Some(close),
                    ..contract
                };
                self.update_contract(settled(contract, txid, SettlementType::Mutual, now))
            }
            Err(error) => {
                // The proposal stays open: the next try may go through.
                let message = format!("Broadcast failed: {error}");
                close.error = Some(message.clone());
                self.update_contract(Contract {
                    mutual_close: Some(close),
                    ..contract
                })?;
                Err(Error::new(message))
            }
        }
    }
}
