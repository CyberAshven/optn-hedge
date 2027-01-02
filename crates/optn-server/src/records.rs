// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! What the server keeps besides contracts. The JSON written here is what
//! earlier versions of the server wrote, so an existing database opens as is.

use optn_core::direct::DirectTerms;
use optn_core::draft::Holding;
use optn_core::number;
use optn_core::offer_series::OnchainOffer;
use optn_core::option::{OptionKind, OptionTerms};
use optn_core::spot::SpotTerms;
use optn_core::tx::Assets;
use optn_core::types::{Mode, Side};
use optn_match::{BatchInput, BatchResult, Order};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum P2pStatus {
    Open,
    Matched,
    Cancelled,
    Expired,
}

impl P2pStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            P2pStatus::Open => "open",
            P2pStatus::Matched => "matched",
            P2pStatus::Cancelled => "cancelled",
            P2pStatus::Expired => "expired",
        }
    }
}

/// An offer of the peer-to-peer book with terms the maker chose freely.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct P2pOffer {
    pub id: String,
    pub oracle_public_key: String,
    pub unit_code: String,
    pub maker_side: Side,
    pub taker_side: Side,
    pub mode: Mode,
    pub maker_address: String,
    pub maker_mutual_redeem_public_key: String,
    #[serde(serialize_with = "number::serialize")]
    pub collateral_bch: f64,
    #[serde(serialize_with = "number::serialize")]
    pub low_liquidation_price_multiplier: f64,
    #[serde(serialize_with = "number::serialize")]
    pub high_liquidation_price_multiplier: f64,
    pub duration_in_seconds: i64,
    pub maker_premium_bps: i64,
    pub enable_mutual_redemption: bool,
    pub status: P2pStatus,
    pub created_at: i64,
    pub expires_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matched_contract_address: Option<String>,
}

impl P2pOffer {
    /// What its two sides agree to.
    pub fn terms(&self) -> DirectTerms {
        DirectTerms {
            unit_code: self.unit_code.clone(),
            maker_side: self.maker_side,
            mode: self.mode,
            collateral_bch: self.collateral_bch,
            low_liquidation_price_multiplier: self.low_liquidation_price_multiplier,
            high_liquidation_price_multiplier: self.high_liquidation_price_multiplier,
            duration_in_seconds: self.duration_in_seconds,
            maker_premium_bps: self.maker_premium_bps,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredP2pOffer {
    #[serde(flatten)]
    pub offer: P2pOffer,
    /// Known to the maker only.
    pub cancel_token: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OrderStatus {
    Open,
    Filled,
    Cancelled,
    Rejected,
}

/// An auction order with what happened to it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SeriesOrder {
    pub id: String,
    pub series_id: String,
    pub side: Side,
    pub lots: i64,
    pub limit_premium_bps: i32,
    pub trader_pubkey: String,
    pub funding_outpoints: Vec<String>,
    pub signature: String,
    pub received_at_ms: i64,
    /// Arrival order over all series (time priority).
    pub seq: i64,
    pub status: OrderStatus,
    pub remaining_lots: i64,
    pub filled_lots: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reject_reason: Option<String>,
    pub contract_addresses: Vec<String>,
}

impl SeriesOrder {
    /// What is left of the order, as the matching engine reads it.
    pub fn for_engine(&self) -> Order {
        Order {
            id: self.id.clone(),
            series_id: self.series_id.clone(),
            side: self.side,
            lots: self.remaining_lots.max(0) as u64,
            limit_premium_bps: self.limit_premium_bps,
            trader_pubkey: self.trader_pubkey.clone(),
            received_at_ms: self.received_at_ms.max(0) as u64,
            seq: self.seq.max(0) as u64,
            funding_outpoints: self.funding_outpoints.clone(),
            signature: self.signature.clone(),
        }
    }

    /// Whether the two would trade with each other.
    pub fn crosses(&self, other: &SeriesOrder) -> bool {
        let (short, long) = match (self.side, other.side) {
            (Side::Short, Side::Long) => (self, other),
            (Side::Long, Side::Short) => (other, self),
            _ => return false,
        };
        short.series_id == long.series_id && short.limit_premium_bps >= long.limit_premium_bps
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailedFill {
    pub index: usize,
    pub error: String,
}

/// One cleared batch. Running `input` through `optn-match` gives `result`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchRecord {
    pub id: String,
    pub series_id: String,
    pub oracle_public_key: String,
    pub clearing_oracle_signature_hex: String,
    pub input: BatchInput,
    pub result: BatchResult,
    pub contract_addresses: Vec<String>,
    /// Fills without a contract; their lots went back to both orders.
    pub failed_fills: Vec<FailedFill>,
    pub cleared_at_ms: i64,
}

/// Where the auction of a series stands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SeriesState {
    pub series_id: String,
    pub oracle_public_key: String,
    /// Price sequence at which the current window opened.
    pub open_oracle_sequence: i64,
    pub previous_clearing_premium_bps: Option<i32>,
    pub last_cleared_at_ms: Option<i64>,
}

/// How often a trader's key funded what it agreed to.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Reputation {
    pub public_key: String,
    pub fundings_completed: i64,
    pub funding_defaults: i64,
}

/// Looks at the chain in a row that did not show a transaction which should be there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Absence {
    pub since_ms: i64,
    pub looks: i64,
}

/// The coin an offer sat on before a spend that is not in a block yet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviousCoin {
    pub lots: i64,
    pub txid: String,
    pub vout: u32,
    #[serde(with = "number::text")]
    pub satoshis: i64,
    pub address: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingSpend {
    pub txid: String,
    pub seen_at_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub absent: Option<Absence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contract_address: Option<String>,
    /// Kept to undo the spend if it never confirms.
    pub previous: PreviousCoin,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredOffer {
    #[serde(flatten)]
    pub offer: OnchainOffer,
    /// Spends that are in no block yet, oldest first.
    #[serde(default)]
    pub pending_spends: Vec<PendingSpend>,
    /// Transaction of the last coin seen in a block; an offer on that coin cannot disappear.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmed_txid: Option<String>,
    /// Set while the chain shows neither the offer's coin nor a spend of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub absent: Option<Absence>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OptionStatus {
    /// On offer.
    Open,
    Bought,
    Exercised,
    /// After its end, somebody delivered the strike for the holder and paid them.
    Settled,
    /// Neither used nor settled, and the collateral went home.
    Expired,
    /// Taken back by the writer before anybody bought it.
    Cancelled,
    /// Not bought in time, and the collateral went home.
    Refunded,
    /// Its transaction disappeared from the chain before it confirmed.
    Dropped,
}

impl OptionStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            OptionStatus::Open => "open",
            OptionStatus::Bought => "bought",
            OptionStatus::Exercised => "exercised",
            OptionStatus::Settled => "settled",
            OptionStatus::Expired => "expired",
            OptionStatus::Cancelled => "cancelled",
            OptionStatus::Refunded => "refunded",
            OptionStatus::Dropped => "dropped",
        }
    }

    /// The collateral has left the contract.
    pub fn is_over(self) -> bool {
        match self {
            OptionStatus::Open | OptionStatus::Bought | OptionStatus::Dropped => false,
            OptionStatus::Exercised
            | OptionStatus::Settled
            | OptionStatus::Expired
            | OptionStatus::Cancelled
            | OptionStatus::Refunded => true,
        }
    }
}

/// An option from its offer to its end. Anyone can rebuild it from the chain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OptionRecord {
    /// The coin of the offer, `txid:vout`. It names the option for good.
    pub id: String,
    pub kind: OptionKind,
    pub terms: OptionTerms,
    pub status: OptionStatus,
    /// Whether the writer's own key signed the transaction of the offer. If not,
    /// somebody else may have written it in their name.
    #[serde(default)]
    pub signed_by_writer: bool,
    /// Holds the collateral, or held it last.
    pub coin: Holding,
    /// Who bought it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub holder_pubkey: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bought_txid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed_txid: Option<String>,
    /// What the holder got when it was settled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payout: Option<Assets>,
    /// What the writer got for it in an early auction. That is less than the strike.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub early_strike: Option<Assets>,
    /// The coins it was in since it was bought and before an early auction began or
    /// ended, oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub earlier_coins: Vec<EarlierCoin>,
    /// The time of the network from which the age of its coin counts, once that is in a
    /// block. Only for what somebody bought and can end early.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aged_from: Option<i64>,
    pub created_at_ms: i64,
}

/// A coin that an early auction has moved on, and what its script said.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EarlierCoin {
    #[serde(flatten)]
    pub coin: Holding,
    /// The strike of the auction that was on, or zero.
    #[serde(with = "number::text")]
    pub running: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredOption {
    #[serde(flatten)]
    pub option: OptionRecord,
    /// The newest of its transactions that was seen in a block. That one and
    /// those before it cannot disappear.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmed_txid: Option<String>,
    /// Set while the chain does not show what the record says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub absent: Option<Absence>,
    /// The height of the block that `aged_from` of the record goes by.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aged_at_height: Option<i64>,
    /// When this server saw the option change from on offer to bought.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bought_at_ms: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SpotStatus {
    /// On offer, all of it or what is left.
    Open,
    /// Less is left than one fill may be.
    Filled,
    /// Taken back by its maker.
    Cancelled,
    /// Sent home after its end.
    Ended,
    /// Its transaction disappeared from the chain before it confirmed.
    Dropped,
}

impl SpotStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            SpotStatus::Open => "open",
            SpotStatus::Filled => "filled",
            SpotStatus::Cancelled => "cancelled",
            SpotStatus::Ended => "ended",
            SpotStatus::Dropped => "dropped",
        }
    }
}

/// What somebody swapped with an order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpotTrade {
    pub txid: String,
    #[serde(with = "number::text")]
    pub satoshis: i64,
    #[serde(with = "number::text")]
    pub tokens: i64,
    /// When this server saw it.
    pub at_ms: i64,
}

/// A spot order from its start to its end. Anyone can rebuild it from the chain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpotRecord {
    /// The first coin of the order, `txid:vout`. It names the order for good.
    pub id: String,
    pub terms: SpotTerms,
    pub status: SpotStatus,
    /// Whether the maker's own key signed the transaction of the order. If not,
    /// somebody else may have placed it in their name.
    #[serde(default)]
    pub signed_by_maker: bool,
    /// What the order held at its start.
    pub placed: Assets,
    /// Holds what is left and what was paid, or held it last.
    pub coin: Holding,
    /// The commitment of an NFT that somebody put into the coin with a fill, which the
    /// contract cannot see. The order is not on offer any more then, and goes home when
    /// its maker says so, or at its end.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nft: Option<String>,
    /// The BCH that the order still sells or buys.
    #[serde(with = "number::text")]
    pub open_satoshis: i64,
    /// Oldest first.
    pub trades: Vec<SpotTrade>,
    /// The transaction that took everything home.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed_txid: Option<String>,
    pub created_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredSpot {
    #[serde(flatten)]
    pub order: SpotRecord,
    /// The transaction that ended the order is in a block.
    #[serde(default)]
    pub is_settled: bool,
    /// Set while the chain does not show what the record says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub absent: Option<Absence>,
}
