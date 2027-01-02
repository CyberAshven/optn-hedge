// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! Early close by both sides: one transaction that needs both keys.

use crate::anyhedge::{checked_redeem_script, ContractCoin};
use crate::crypto::{parse_public_key, verify_schnorr, Key};
use crate::economy::{payouts_at_price, Payouts};
use crate::number::round;
use crate::offer::{input_of, Unsigned, SIGNATURE_PLACEHOLDER};
use crate::script::{push_data, read_pushes, OP_0};
use crate::tx::{Transaction, TxOutput, SIGHASH_ALL_FORKID, SIGHASH_ALL_UTXOS_FORKID};
use crate::types::{Contract, MutualCloseKind, PerSide, Side};
use crate::wallet_connect::{sign_request, ContractCall};
use crate::{bail, Error, Result, ANYHEDGE_DUST};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClosePlan {
    pub kind: MutualCloseKind,
    /// Oracle-scaled price of an early maturation.
    pub settlement_price: Option<i64>,
    pub payouts: Payouts,
    pub redeem_script: Vec<u8>,
    /// Its one input has an empty unlocking script.
    pub unsigned: Unsigned,
    /// `bch_signTransaction` parameters per side.
    pub wallet_requests: PerSide<String>,
}

/// `<long signature> <short signature> 0 <redeem script>`
fn unlocking(short_signature: &[u8], long_signature: &[u8], redeem_script: &[u8]) -> Vec<u8> {
    let mut script = Vec::new();
    push_data(&mut script, long_signature);
    push_data(&mut script, short_signature);
    script.push(OP_0);
    push_data(&mut script, redeem_script);
    script
}

fn payouts_of(
    contract: &Contract,
    kind: MutualCloseKind,
    settlement_price: Option<i64>,
) -> Result<Payouts> {
    match (kind, settlement_price) {
        (MutualCloseKind::Refund, _) => Ok(Payouts {
            short: i128::from(contract.short_input_satoshis).max(ANYHEDGE_DUST),
            long: i128::from(contract.long_input_satoshis).max(ANYHEDGE_DUST),
        }),
        (MutualCloseKind::EarlyMaturation, None) => {
            bail!("An early close needs a settlement price.")
        }
        (MutualCloseKind::EarlyMaturation, Some(price)) => {
            let (low, high) = (
                contract.low_liquidation_price,
                contract.high_liquidation_price,
            );
            if price < low || price > high {
                bail!("Settlement price {price} is outside the contract's liquidation bounds ({low}..{high}).");
            }
            Ok(payouts_at_price(&contract.payout_terms(), price.into()))
        }
    }
}

/// Builds the transaction both sides sign to close the contract early.
pub fn plan_mutual_close(
    contract: &Contract,
    kind: MutualCloseKind,
    settlement_price: Option<i64>,
) -> Result<ClosePlan> {
    if !contract.enable_mutual_redemption {
        bail!("Mutual redemption is disabled for this contract.");
    }
    let settlement_price = settlement_price.filter(|_| kind == MutualCloseKind::EarlyMaturation);
    let coin = ContractCoin::of(contract)?;
    let payouts = payouts_of(contract, kind, settlement_price)?;
    if payouts.short + payouts.long >= i128::from(coin.satoshis) {
        bail!("Payouts leave nothing for the miner fee.");
    }
    let redeem_script = checked_redeem_script(contract)?;
    let input = |unlocking_bytecode| {
        input_of(
            &coin.txid,
            coin.vout,
            coin.satoshis,
            crate::script::p2sh32_locking_bytecode(&redeem_script),
            unlocking_bytecode,
            0,
        )
    };
    let outputs = vec![
        TxOutput::new(
            payouts.short,
            crate::address::address_to_locking_bytecode(&contract.short_payout_address)?,
        )?,
        TxOutput::new(
            payouts.long,
            crate::address::address_to_locking_bytecode(&contract.long_payout_address)?,
        )?,
    ];
    let unsigned = Unsigned::new(vec![input(Vec::new())?], outputs.clone(), 0);

    // Wallets replace the placeholder of the key they hold.
    let blank = unlocking(
        &SIGNATURE_PLACEHOLDER,
        &SIGNATURE_PLACEHOLDER,
        &redeem_script,
    );
    let with_placeholders = Unsigned::new(vec![input(blank)?], outputs, 0);
    let call = ContractCall {
        contract_name: "AnyHedge v0.12",
        function: "mutualRedeem",
        signature_arguments: &["shortMutualRedeemSignature", "longMutualRedeemSignature"],
    };
    let what = match settlement_price {
        Some(price) => {
            let scaling = round(contract.start_price as f64 / contract.human_start_price);
            format!(
                "settle early at {} {}",
                price as f64 / scaling.max(1.0),
                contract.unit_code
            )
        }
        None => "refund both sides".to_string(),
    };
    let request = |mine: i128| {
        let prompt = format!("OPTN Hedge: close contract early ({what}); you receive {mine} sats");
        sign_request(&with_placeholders, Some(&call), &prompt)
    };
    let wallet_requests = PerSide {
        short: request(payouts.short)?,
        long: request(payouts.long)?,
    };
    Ok(ClosePlan {
        kind,
        settlement_price,
        payouts,
        redeem_script,
        unsigned,
        wallet_requests,
    })
}

impl ClosePlan {
    pub fn unsigned_hex(&self) -> String {
        self.unsigned.transaction.encode_hex()
    }

    fn digest(&self, sighash_type: u8) -> Result<[u8; 32]> {
        self.unsigned.transaction.sighash(
            0,
            &self.redeem_script,
            &self.unsigned.sources,
            sighash_type,
        )
    }

    /// Whether `signature` (64-byte Schnorr and a sighash byte) signs the close for `public_key`.
    pub fn is_signed_by(&self, signature: &[u8], public_key: &str) -> bool {
        let [body @ .., sighash_type] = signature else {
            return false;
        };
        let (Ok(key), Ok(digest)) = (parse_public_key(public_key), self.digest(*sighash_type))
        else {
            return false;
        };
        matches!(*sighash_type, SIGHASH_ALL_FORKID | SIGHASH_ALL_UTXOS_FORKID)
            && verify_schnorr(&key, &digest, body)
    }

    pub fn sign(&self, key: &Key) -> Result<Vec<u8>> {
        let mut signature = key.sign_schnorr(&self.digest(SIGHASH_ALL_FORKID)?).to_vec();
        signature.push(SIGHASH_ALL_FORKID);
        Ok(signature)
    }

    /// Finds the signature of `public_key` in the transaction a wallet
    /// returned, which must be the planned one.
    pub fn signature_from_wallet(&self, signed_hex: &str, public_key: &str) -> Result<Vec<u8>> {
        let signed = Transaction::decode_hex(signed_hex)
            .map_err(|error| Error::new(format!("Invalid signed transaction: {error}")))?;
        if signed.stripped() != self.unsigned.transaction {
            bail!("Signed transaction differs from the proposed close transaction.");
        }
        let pushes = read_pushes(&signed.inputs[0].unlocking_bytecode)?;
        pushes
            .into_iter()
            .find(|push| self.is_signed_by(push, public_key))
            .ok_or_else(|| {
                Error::new("No valid signature for this side was found in the signed transaction.")
            })
    }

    /// The complete transaction, after checking both signatures.
    pub fn assemble(
        &self,
        contract: &Contract,
        short_signature: &[u8],
        long_signature: &[u8],
    ) -> Result<Transaction> {
        for (side, signature) in [(Side::Short, short_signature), (Side::Long, long_signature)] {
            if !self.is_signed_by(signature, contract.public_key(side)) {
                bail!("The {} signature does not verify.", side.as_str());
            }
        }
        let mut transaction = self.unsigned.transaction.clone();
        transaction.inputs[0].unlocking_bytecode =
            unlocking(short_signature, long_signature, &self.redeem_script);
        Ok(transaction)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::anyhedge::tests::{funded_contract, key};
    use crate::types::Mode;

    #[test]
    fn two_signatures_close_a_contract_at_an_agreed_price() {
        let contract = funded_contract(Mode::Hedge);
        let kind = MutualCloseKind::EarlyMaturation;
        let plan = plan_mutual_close(&contract, kind, Some(50_000)).unwrap();
        assert_eq!(plan.payouts.short, 20_000_000);
        assert!(plan
            .wallet_requests
            .short
            .contains("settle early at 500 USD"));
        let (short, long) = (plan.sign(&key(2)).unwrap(), plan.sign(&key(3)).unwrap());
        let transaction = plan.assemble(&contract, &short, &long).unwrap();
        assert!(plan.assemble(&contract, &long, &short).is_err());
        assert!(plan.unsigned.miner_fee() >= transaction.encode().len() as i128);

        // A wallet returns the transaction with only its own signature in place.
        let mut half = plan.unsigned.transaction.clone();
        half.inputs[0].unlocking_bytecode =
            unlocking(&short, &SIGNATURE_PLACEHOLDER, &plan.redeem_script);
        let half_hex = half.encode_hex();
        let keys = [&contract, &contract].map(|c| c.short_mutual_redeem_public_key.clone());
        assert_eq!(plan.signature_from_wallet(&half_hex, &keys[0]), Ok(short));
        let long_key = &contract.long_mutual_redeem_public_key;
        assert!(plan.signature_from_wallet(&half_hex, long_key).is_err());
        half.outputs[0].value -= 1;
        assert!(plan
            .signature_from_wallet(&half.encode_hex(), &keys[0])
            .is_err());
    }

    #[test]
    fn terms_stay_inside_the_contract() {
        let contract = funded_contract(Mode::Long);
        let kind = MutualCloseKind::EarlyMaturation;
        let plan = |price| plan_mutual_close(&contract, kind, price);
        assert!(plan(None).is_err());
        assert!(plan(Some(29_999)).is_err());
        assert!(plan(Some(30_000)).is_ok());
        assert!(plan(Some(400_000)).is_ok());
        assert!(plan(Some(400_001)).is_err());
        let refund = plan_mutual_close(&contract, MutualCloseKind::Refund, Some(1)).unwrap();
        assert_eq!(refund.settlement_price, None);
        assert_eq!(
            refund.payouts.long,
            i128::from(contract.long_input_satoshis)
        );
        let mut disabled = contract.clone();
        disabled.enable_mutual_redemption = false;
        assert!(plan_mutual_close(&disabled, MutualCloseKind::Refund, None).is_err());
        let mut unfunded = contract;
        unfunded.funding_tx_id = None;
        assert!(plan_mutual_close(&unfunded, MutualCloseKind::Refund, None).is_err());
    }
}
