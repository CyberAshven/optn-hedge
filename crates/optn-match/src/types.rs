// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! Wire types for batch input and output.
//!
//! Every type serialises with camelCase field names. Input types reject
//! unknown fields. Field declaration order is significant: it is the key
//! order of the canonical JSON used for `inputHash` and `resultHash`.

use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

/// Standardised contract shape of a series.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Product {
    /// Short 1x hedge, high liquidation multiplier 10x.
    Hedge,
    /// Long 2x, low liquidation multiplier 0.50.
    Long2x,
    /// Long 4x, low liquidation multiplier 0.75.
    Long4x,
    /// Short 2x, high liquidation multiplier 2.0.
    Short2x,
}

impl Product {
    /// The series-id token for this product.
    pub fn as_str(self) -> &'static str {
        match self {
            Product::Hedge => "HEDGE",
            Product::Long2x => "LONG_2X",
            Product::Long4x => "LONG_4X",
            Product::Short2x => "SHORT_2X",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        match s {
            "HEDGE" => Some(Product::Hedge),
            "LONG_2X" => Some(Product::Long2x),
            "LONG_4X" => Some(Product::Long4x),
            "SHORT_2X" => Some(Product::Short2x),
            _ => None,
        }
    }
}

/// Contract duration of a series.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Tenor {
    /// One day.
    D1,
    /// Seven days.
    D7,
    /// Thirty days.
    D30,
    /// Ninety days.
    D90,
}

impl Tenor {
    /// The series-id token for this tenor.
    pub fn as_str(self) -> &'static str {
        match self {
            Tenor::D1 => "1D",
            Tenor::D7 => "7D",
            Tenor::D30 => "30D",
            Tenor::D90 => "90D",
        }
    }

    /// Tenor length in days.
    pub fn days(self) -> u32 {
        match self {
            Tenor::D1 => 1,
            Tenor::D7 => 7,
            Tenor::D30 => 30,
            Tenor::D90 => 90,
        }
    }

    fn parse(s: &str) -> Option<Self> {
        match s {
            "1D" => Some(Tenor::D1),
            "7D" => Some(Tenor::D7),
            "30D" => Some(Tenor::D30),
            "90D" => Some(Tenor::D90),
            _ => None,
        }
    }
}

/// A standardised series, string form `<ORACLE>-<PRODUCT>-<TENOR>`,
/// for example `USD-HEDGE-7D`.
///
/// Parsing rules:
/// - exactly three `-`-separated segments;
/// - `ORACLE`: 2 to 10 characters, uppercase ASCII letters or digits,
///   first character a letter (`USD`, `EUR`, `BTC`);
/// - `PRODUCT`: one of `HEDGE`, `LONG_2X`, `LONG_4X`, `SHORT_2X`;
/// - `TENOR`: one of `1D`, `7D`, `30D`, `90D`.
///
/// Lowercase input is rejected, never normalised.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct SeriesId {
    oracle: String,
    product: Product,
    tenor: Tenor,
}

impl SeriesId {
    /// Oracle unit code, for example `USD`.
    pub fn oracle(&self) -> &str {
        &self.oracle
    }

    /// Product of the series.
    pub fn product(&self) -> Product {
        self.product
    }

    /// Tenor of the series.
    pub fn tenor(&self) -> Tenor {
        self.tenor
    }
}

/// Error returned when a series id string does not parse.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeriesIdError(pub String);

impl fmt::Display for SeriesIdError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid series id: {}", self.0)
    }
}

impl std::error::Error for SeriesIdError {}

fn valid_oracle_code(s: &str) -> bool {
    let b = s.as_bytes();
    (2..=10).contains(&b.len())
        && b[0].is_ascii_uppercase()
        && b.iter()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
}

impl FromStr for SeriesId {
    type Err = SeriesIdError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let err = || SeriesIdError(s.to_string());
        let mut parts = s.split('-');
        let (Some(oracle), Some(product), Some(tenor), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(err());
        };
        if !valid_oracle_code(oracle) {
            return Err(err());
        }
        Ok(SeriesId {
            oracle: oracle.to_string(),
            product: Product::parse(product).ok_or_else(err)?,
            tenor: Tenor::parse(tenor).ok_or_else(err)?,
        })
    }
}

impl TryFrom<String> for SeriesId {
    type Error = SeriesIdError;

    fn try_from(s: String) -> Result<Self, Self::Error> {
        s.parse()
    }
}

impl From<SeriesId> for String {
    fn from(id: SeriesId) -> String {
        id.to_string()
    }
}

impl fmt::Display for SeriesId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}-{}-{}",
            self.oracle,
            self.product.as_str(),
            self.tenor.as_str()
        )
    }
}

/// Order side. Serialised as `"short"` / `"long"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    /// The hedge (short BCH) side. Pays the premium when it is positive.
    Short,
    /// The long BCH side. Receives the premium when it is positive.
    Long,
}

impl Side {
    /// Lowercase string form, as serialised.
    pub fn as_str(self) -> &'static str {
        match self {
            Side::Short => "short",
            Side::Long => "long",
        }
    }
}

/// A signed limit order for one series.
///
/// Limit semantics on the premium `p` (basis points, positive = short pays
/// long):
/// - a `short` order accepts any `p <= limitPremiumBps` (pays at most that);
/// - a `long` order accepts any `p >= limitPremiumBps` (receives at least
///   that).
///
/// A short and a long can trade when `short.limitPremiumBps >=
/// long.limitPremiumBps`.
///
/// `seriesId` is kept as a string so that one malformed order is rejected
/// individually (`invalidField`) instead of failing the whole batch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Order {
    /// Client-chosen order id. 1 to 128 characters from `[A-Za-z0-9._:-]`.
    pub id: String,
    /// Series id string, must equal the batch series.
    pub series_id: String,
    /// Order side.
    pub side: Side,
    /// Size in whole lots, greater than zero.
    pub lots: u64,
    /// Worst acceptable premium in basis points (see type docs).
    pub limit_premium_bps: i32,
    /// Compressed secp256k1 public key, 66 lowercase hex characters,
    /// prefix `02` or `03`.
    pub trader_pubkey: String,
    /// Server receive time, unix milliseconds. Not signed.
    pub received_at_ms: u64,
    /// Server arrival sequence, unique per batch. Not signed.
    pub seq: u64,
    /// Funding UTXOs, each `"<txid>:<vout>"` with a 64-character lowercase
    /// hex txid and a canonical decimal `u32` vout (no leading zeros).
    /// At least one, no duplicates within the order.
    pub funding_outpoints: Vec<String>,
    /// Signature over `order_signing_digest`, non-empty even-length
    /// lowercase hex. Verified by the server, not by the engine.
    pub signature: String,
}

/// A cancel for one order id.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Cancel {
    /// Id of the order to cancel.
    pub order_id: String,
    /// Server receive time, unix milliseconds.
    pub received_at_ms: u64,
}

/// Everything the engine needs to clear one batch of one series.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BatchInput {
    /// The series being cleared.
    pub series_id: SeriesId,
    /// Sequence of oracle message N, which opened the batch window.
    pub open_oracle_sequence: u64,
    /// Sequence of oracle message N+1, which closes the window and is the
    /// starting oracle message of every resulting contract.
    pub clearing_oracle_sequence: u64,
    /// Timestamp of message N+1, unix seconds.
    pub clearing_oracle_timestamp: u64,
    /// Message N+1, non-empty even-length lowercase hex.
    pub clearing_oracle_message_hex: String,
    /// Clearing premium of the previous batch of this series, if any.
    pub previous_clearing_premium_bps: Option<i32>,
    /// Orders, in any order.
    pub orders: Vec<Order>,
    /// Cancels, in any order.
    pub cancels: Vec<Cancel>,
}

/// One matched pair. Becomes exactly one AnyHedge contract.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Fill {
    /// Id of the short order.
    pub short_order_id: String,
    /// Id of the long order.
    pub long_order_id: String,
    /// Public key of the short trader.
    pub short_trader_pubkey: String,
    /// Public key of the long trader.
    pub long_trader_pubkey: String,
    /// Lots in this contract.
    pub lots: u64,
    /// The batch clearing premium.
    pub premium_bps: i32,
}

/// Lots left unfilled on a surviving order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Remaining {
    /// Order id.
    pub order_id: String,
    /// Unfilled lots, greater than zero.
    pub lots: u64,
}

/// Why an order was dropped from the batch. Closed set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RejectReason {
    /// A field is malformed (id, series string, pubkey, outpoints,
    /// signature hex, or `lots == 0`).
    InvalidField,
    /// The order's series is valid but not the batch series.
    WrongSeries,
    /// Another order in the batch has the same `seq`.
    DuplicateSeq,
    /// An order with the same id and a lower `seq` exists.
    DuplicateId,
    /// `receivedAtMs >= clearingOracleTimestamp * 1000`.
    ReceivedAfterClearingTick,
    /// A cancel for this order arrived before the clearing tick.
    Cancelled,
    /// The trader also has an earlier order on the opposite side.
    SelfTrade,
    /// A funding outpoint is already used by a lower-`seq` order.
    FundingOutpointReused,
    /// Accepting the order would push the side's total lots above
    /// `u64::MAX`.
    LotsOverflow,
}

/// A dropped order and the reason.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Rejection {
    /// Order id as given in the input.
    pub order_id: String,
    /// Reason.
    pub reason: RejectReason,
}

/// Output of one batch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BatchResult {
    /// The series that was cleared.
    pub series_id: SeriesId,
    /// Oracle message N+1 sequence; start message of every fill.
    pub clearing_oracle_sequence: u64,
    /// Oracle message N+1, copied from the input.
    pub clearing_oracle_message_hex: String,
    /// Uniform clearing premium, `None` when nothing matched.
    pub clearing_premium_bps: Option<i32>,
    /// Lots matched per side.
    pub matched_lots: u64,
    /// Fills in pairing order.
    pub fills: Vec<Fill>,
    /// Surviving orders with unfilled lots, ascending `seq`.
    pub remaining: Vec<Remaining>,
    /// Dropped orders, ascending `(seq, orderId, reason)`.
    pub rejected: Vec<Rejection>,
    /// SHA-256 of the canonical input encoding, lowercase hex.
    pub input_hash: String,
    /// SHA-256 of the canonical result encoding with this field set to
    /// the empty string, lowercase hex.
    pub result_hash: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn series_id_accepts_every_listed_product_and_tenor() {
        for product in ["HEDGE", "LONG_2X", "LONG_4X", "SHORT_2X"] {
            for tenor in ["1D", "7D", "30D", "90D"] {
                for oracle in ["USD", "EUR", "BTC", "XAU", "US", "ABCDEFGHI0"] {
                    let s = format!("{oracle}-{product}-{tenor}");
                    let id: SeriesId = s.parse().unwrap();
                    assert_eq!(id.to_string(), s);
                    assert_eq!(id.oracle(), oracle);
                }
            }
        }
        let id: SeriesId = "USD-LONG_4X-90D".parse().unwrap();
        assert_eq!(id.product(), Product::Long4x);
        assert_eq!(id.tenor(), Tenor::D90);
        assert_eq!(id.tenor().days(), 90);
    }

    #[test]
    fn series_id_rejects_malformed_strings() {
        for bad in [
            "",
            "USD",
            "USD-HEDGE",
            "USD-HEDGE-7D-X",
            "USD-HEDGE-7D-",
            "-USD-HEDGE-7D",
            "usd-hedge-7d",
            "USD-hedge-7D",
            "USD-HEDGE-7d",
            "Usd-HEDGE-7D",
            "USD-LONG_3X-7D",
            "USD-HEDGE-2D",
            "USD-HEDGE-07D",
            "U-HEDGE-7D",
            "ABCDEFGHIJK-HEDGE-7D",
            "1USD-HEDGE-7D",
            "US D-HEDGE-7D",
            "USD_HEDGE_7D",
            " USD-HEDGE-7D",
        ] {
            assert!(bad.parse::<SeriesId>().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn series_id_serde_round_trip_and_rejection() {
        let id: SeriesId = serde_json::from_str("\"EUR-SHORT_2X-1D\"").unwrap();
        assert_eq!(serde_json::to_string(&id).unwrap(), "\"EUR-SHORT_2X-1D\"");
        assert!(serde_json::from_str::<SeriesId>("\"eur-short_2x-1d\"").is_err());
    }

    #[test]
    fn side_and_reason_serialisation() {
        assert_eq!(serde_json::to_string(&Side::Short).unwrap(), "\"short\"");
        assert_eq!(serde_json::to_string(&Side::Long).unwrap(), "\"long\"");
        assert!(serde_json::from_str::<Side>("\"Short\"").is_err());
        let reasons = [
            (RejectReason::InvalidField, "invalidField"),
            (RejectReason::WrongSeries, "wrongSeries"),
            (RejectReason::DuplicateSeq, "duplicateSeq"),
            (RejectReason::DuplicateId, "duplicateId"),
            (
                RejectReason::ReceivedAfterClearingTick,
                "receivedAfterClearingTick",
            ),
            (RejectReason::Cancelled, "cancelled"),
            (RejectReason::SelfTrade, "selfTrade"),
            (RejectReason::FundingOutpointReused, "fundingOutpointReused"),
            (RejectReason::LotsOverflow, "lotsOverflow"),
        ];
        for (r, s) in reasons {
            assert_eq!(serde_json::to_string(&r).unwrap(), format!("\"{s}\""));
        }
    }

    #[test]
    fn inputs_deny_unknown_fields() {
        let cancel = r#"{"orderId":"a","receivedAtMs":1,"extra":true}"#;
        assert!(serde_json::from_str::<Cancel>(cancel).is_err());
        let cancel = r#"{"orderId":"a","receivedAtMs":1}"#;
        assert!(serde_json::from_str::<Cancel>(cancel).is_ok());
        let order = r#"{"id":"a","seriesId":"USD-HEDGE-7D","side":"short","lots":1,
            "limitPremiumBps":0,"traderPubkey":"02","receivedAtMs":0,"seq":0,
            "fundingOutpoints":[],"signature":"","note":1}"#;
        assert!(serde_json::from_str::<Order>(order).is_err());
        let negative_lots = r#"{"id":"a","seriesId":"USD-HEDGE-7D","side":"short","lots":-1,
            "limitPremiumBps":0,"traderPubkey":"02","receivedAtMs":0,"seq":0,
            "fundingOutpoints":[],"signature":""}"#;
        assert!(serde_json::from_str::<Order>(negative_lots).is_err());
    }
}
