//! What the server keeps besides contracts. The JSON written here is what
//! earlier versions of the server wrote, so an existing database opens as is.

use optn_core::direct::DirectTerms;
use optn_core::draft::Holding;
use optn_core::number;
use optn_core::offer_series::OnchainOffer;
use optn_core::option::{OptionKind, OptionTerms};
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
    pub created_at_ms: i64,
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
    /// When this server saw the option change from on offer to bought.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bought_at_ms: Option<i64>,
}
