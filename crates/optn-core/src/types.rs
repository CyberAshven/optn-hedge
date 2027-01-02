// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! Records as the API sends them and the database keeps them. Amounts in sats
//! are decimal strings in JSON; absent optional fields are left out.

use crate::number;
pub use optn_match::Side;
use serde::{Deserialize, Serialize};

pub fn other_side(side: Side) -> Side {
    match side {
        Side::Short => Side::Long,
        Side::Long => Side::Short,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Hedge,
    Long,
    Short,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::Hedge => "hedge",
            Mode::Long => "long",
            Mode::Short => "short",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PriceTick {
    pub public_key: String,
    pub unit_code: String,
    pub unit_name: String,
    pub pair_label: String,
    pub attestation_scaling: i64,
    pub message_timestamp: i64,
    pub message_sequence: i64,
    pub price_sequence: i64,
    pub price_value: i64,
    #[serde(serialize_with = "number::serialize")]
    pub human_price: f64,
    pub raw_message_hex: String,
    pub signature_hex: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_message_hex: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_signature_hex: Option<String>,
    pub fetched_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeeOutputRecord {
    pub id: String,
    pub name: String,
    pub description: String,
    /// Kept in the database only; responses leave it out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    #[serde(with = "number::text")]
    pub satoshis: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PayoutCurvePoint {
    pub price_value: i64,
    #[serde(serialize_with = "number::serialize")]
    pub human_price: f64,
    #[serde(with = "number::text")]
    pub short_payout_sats: i64,
    #[serde(with = "number::text")]
    pub long_payout_sats: i64,
    #[serde(serialize_with = "number::serialize")]
    pub short_payout_bch: f64,
    #[serde(serialize_with = "number::serialize")]
    pub long_payout_bch: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContractStatus {
    AwaitingFunding,
    Funded,
    SettlementReady,
    Settled,
    /// Never funded: a side missed its deadline or the price moved too far.
    Voided,
}

impl ContractStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            ContractStatus::AwaitingFunding => "awaiting_funding",
            ContractStatus::Funded => "funded",
            ContractStatus::SettlementReady => "settlement_ready",
            ContractStatus::Settled => "settled",
            ContractStatus::Voided => "voided",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FundingInput {
    pub txid: String,
    pub vout: u32,
    #[serde(with = "number::text")]
    pub satoshis: i64,
    pub locking_bytecode_hex: String,
}

impl FundingInput {
    pub fn outpoint(&self) -> String {
        format!("{}:{}", self.txid, self.vout)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FundingSide {
    pub inputs: Vec<FundingInput>,
    pub change_address: String,
    pub submitted_at_ms: i64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub signed: bool,
    /// The transaction with this side's signatures. The server shows it to
    /// nobody: whoever holds one half can complete the funding when it suits them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signed_transaction_hex: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionStatus {
    CollectingInputs,
    CollectingSignatures,
    Broadcast,
    Failed,
}

/// One text per side.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PerSide<T> {
    pub short: T,
    pub long: T,
}

impl<T> PerSide<T> {
    pub fn get(&self, side: Side) -> &T {
        match side {
            Side::Short => &self.short,
            Side::Long => &self.long,
        }
    }
}

/// Two-party funding of one contract in a single transaction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FundingSession {
    pub status: SessionStatus,
    pub inputs_deadline_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signing_deadline_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub short: Option<FundingSide>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub long: Option<FundingSide>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unsigned_transaction_hex: Option<String>,
    /// WalletConnect `bch_signTransaction` parameters per side.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wallet_connect_requests: Option<PerSide<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub funding_tx_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The side that missed a deadline, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub defaulted_side: Option<Side>,
}

impl FundingSession {
    pub fn side(&self, side: Side) -> Option<&FundingSide> {
        match side {
            Side::Short => self.short.as_ref(),
            Side::Long => self.long.as_ref(),
        }
    }

    pub fn side_mut(&mut self, side: Side) -> &mut Option<FundingSide> {
        match side {
            Side::Short => &mut self.short,
            Side::Long => &mut self.long,
        }
    }

    /// The coins that the sides have named so far.
    pub fn coins(&self) -> impl Iterator<Item = String> + '_ {
        let sides = [&self.short, &self.long].into_iter().flatten();
        sides.flat_map(|side| side.inputs.iter().map(FundingInput::outpoint))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MutualCloseKind {
    /// Pay out as if the contract matured now at the agreed price.
    EarlyMaturation,
    /// Return each side's own contract input.
    Refund,
}

/// A mutual early close: one fixed transaction both keys must sign.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MutualClose {
    pub status: SessionStatus,
    pub kind: MutualCloseKind,
    #[serde(
        default,
        with = "number::option_text",
        skip_serializing_if = "Option::is_none"
    )]
    pub settlement_price: Option<i64>,
    #[serde(with = "number::text")]
    pub short_payout_satoshis: i64,
    #[serde(with = "number::text")]
    pub long_payout_satoshis: i64,
    pub unsigned_transaction_hex: String,
    pub wallet_connect_requests: PerSide<String>,
    pub proposed_by: Side,
    pub proposed_at_ms: i64,
    pub expires_at_ms: i64,
    pub short_signed: bool,
    pub long_signed: bool,
    /// 65-byte Schnorr signatures with their sighash byte, hex. Not public either.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub short_signature_hex: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub long_signature_hex: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tx_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SettlementReason {
    Pending,
    Liquidation,
    Maturation,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettlementEvaluation {
    pub ready: bool,
    pub reason: SettlementReason,
    pub checked_at_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oracle_price_value: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oracle_timestamp: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settlement_message_hex: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settlement_signature_hex: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_message_hex: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_signature_hex: Option<String>,
    #[serde(
        default,
        with = "number::option_text",
        skip_serializing_if = "Option::is_none"
    )]
    pub short_payout_satoshis: Option<i64>,
    #[serde(
        default,
        with = "number::option_text",
        skip_serializing_if = "Option::is_none"
    )]
    pub long_payout_satoshis: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SettlementType {
    Liquidation,
    Maturation,
    Mutual,
    /// The contract coin was spent by someone else, the counterparty for example.
    External,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContractSettlement {
    pub funding_tx_id: String,
    pub settlement_tx_id: String,
    pub settlement_type: SettlementType,
    pub settled_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Contract {
    pub contract_address: String,
    pub offer_id: String,
    pub oracle_public_key: String,
    pub unit_code: String,
    pub mode: Mode,
    pub maker_side: Side,
    pub taker_side: Side,
    pub short_payout_address: String,
    pub long_payout_address: String,
    pub short_mutual_redeem_public_key: String,
    pub long_mutual_redeem_public_key: String,
    pub enable_mutual_redemption: bool,
    pub is_simple_hedge: bool,
    #[serde(with = "number::text")]
    pub start_timestamp: i64,
    #[serde(with = "number::text")]
    pub maturity_timestamp: i64,
    #[serde(with = "number::text")]
    pub start_price: i64,
    #[serde(serialize_with = "number::serialize")]
    pub human_start_price: f64,
    #[serde(with = "number::text")]
    pub low_liquidation_price: i64,
    #[serde(with = "number::text")]
    pub high_liquidation_price: i64,
    #[serde(serialize_with = "number::serialize")]
    pub nominal_units: f64,
    #[serde(with = "number::text")]
    pub nominal_units_x_sats_per_bch: i64,
    #[serde(with = "number::text")]
    pub sats_for_nominal_units_at_high_liquidation: i64,
    #[serde(with = "number::text")]
    pub payout_sats: i64,
    #[serde(with = "number::text")]
    pub short_input_satoshis: i64,
    #[serde(with = "number::text")]
    pub long_input_satoshis: i64,
    #[serde(with = "number::text")]
    pub miner_cost_in_satoshis: i64,
    pub maker_premium_bps: i64,
    #[serde(with = "number::text")]
    pub maker_premium_satoshis: i64,
    #[serde(with = "number::text")]
    pub short_required_funding_satoshis: i64,
    #[serde(with = "number::text")]
    pub long_required_funding_satoshis: i64,
    pub dev_fee_outputs: Vec<FeeOutputRecord>,
    #[serde(with = "number::text")]
    pub total_dev_fee_satoshis: i64,
    pub starting_oracle_message: String,
    pub starting_oracle_signature: String,
    pub status: ContractStatus,
    pub created_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub funding_tx_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub funding_output_index: Option<u32>,
    #[serde(
        default,
        with = "number::option_text",
        skip_serializing_if = "Option::is_none"
    )]
    pub funding_satoshis: Option<i64>,
    /// Set once the funding transaction was checked on chain.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub funding_verified_at_ms: Option<i64>,
    /// Block height of the funding transaction; 0 while unconfirmed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub funding_height: Option<i64>,
    /// Why the last funding transaction seen was refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub funding_issue: Option<String>,
    /// The whole contract as the settlement tool and other AnyHedge software read it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contract_data_json: Option<String>,
    /// Oracle price sequence the settlement scan goes on from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settlement_scan_sequence: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settlement_evaluation: Option<SettlementEvaluation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settlement_tx_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settlement_type: Option<SettlementType>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settlement_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settled_at_ms: Option<i64>,
    /// Coins of this same contract that were paid out before the current one:
    /// two parties who fill the same size twice at one price share an address.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub earlier_settlements: Option<Vec<ContractSettlement>>,
    /// Set for contracts made by the batch auction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub series_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub short_order_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub long_order_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub premium_bps: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub funding_session: Option<FundingSession>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mutual_close: Option<MutualClose>,
}

impl Contract {
    /// Value of the contract output in the funding transaction.
    pub fn output_satoshis(&self) -> i128 {
        i128::from(self.short_input_satoshis)
            + i128::from(self.long_input_satoshis)
            + i128::from(self.miner_cost_in_satoshis)
            + crate::ANYHEDGE_DUST
    }

    /// The key that signs for `side`.
    pub fn public_key(&self, side: Side) -> &str {
        match side {
            Side::Short => &self.short_mutual_redeem_public_key,
            Side::Long => &self.long_mutual_redeem_public_key,
        }
    }

    pub fn payout_address(&self, side: Side) -> &str {
        match side {
            Side::Short => &self.short_payout_address,
            Side::Long => &self.long_payout_address,
        }
    }

    pub fn required_funding(&self, side: Side) -> i64 {
        match side {
            Side::Short => self.short_required_funding_satoshis,
            Side::Long => self.long_required_funding_satoshis,
        }
    }

    pub fn payout_terms(&self) -> crate::economy::PayoutTerms {
        crate::economy::PayoutTerms {
            nominal_units_x_sats: self.nominal_units_x_sats_per_bch.into(),
            sats_at_high: self.sats_for_nominal_units_at_high_liquidation.into(),
            payout_sats: self.payout_sats.into(),
            low_liquidation_price: self.low_liquidation_price.into(),
            high_liquidation_price: self.high_liquidation_price.into(),
        }
    }
}
