// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! On-chain offers as members of a series: the terms every offer of a series
//! shares, what a trader may choose, and the records the server keeps.

use crate::fees::{total_fee, FeeBasis, FeeConfig};
use crate::number;
use crate::offer::{fixed_cost_satoshis, hedge_amounts, OfferCoin, OfferShape, OfferTerms};
use crate::oracle::Oracle;
use crate::series::{
    list_series_ids, lots_to_nominal_units, parse_series_id, shape_of, tenor_seconds, SeriesId,
    Side,
};
use crate::types::Mode;
use crate::{bail, Result};
use serde::{Deserialize, Serialize};

fn to_bps(multiplier: f64) -> i64 {
    number::round(multiplier * 10_000.0) as i64
}

/// The contract terms every on-chain offer of a series shares.
pub fn offer_shape_for_series(series: &SeriesId, oracle: &Oracle) -> OfferShape {
    let shape = shape_of(series.product());
    OfferShape {
        oracle_public_key: oracle.public_key.to_lowercase(),
        nominal_units_per_lot: lots_to_nominal_units(1, oracle.attestation_scaling),
        low_liquidation_bps: to_bps(shape.low_multiplier),
        high_liquidation_bps: to_bps(shape.high_multiplier),
        is_simple_hedge: shape.mode == Mode::Hedge,
        duration_in_seconds: tenor_seconds(series.tenor()),
    }
}

/// The series an offer belongs to, or `None` when its terms match none.
pub fn series_of_shape(shape: &OfferShape, oracle: &Oracle) -> Option<SeriesId> {
    list_series_ids(std::slice::from_ref(&oracle.unit_code))
        .iter()
        .filter_map(|id| parse_series_id(id).ok())
        .find(|series| offer_shape_for_series(series, oracle) == *shape)
}

/// Fee allowance a short offer needs for the settlement fee schedule, in basis
/// points of the nominal value. The schedule is proportional to size, so one
/// large sample gives the ratio; rounded up with 1 bp to spare.
pub fn offer_fee_bps(shape: &OfferShape, fees: &FeeConfig) -> i64 {
    const START_PRICE: i64 = 20_000;
    const LOTS: i64 = 1_000;
    let amounts = hedge_amounts(shape, START_PRICE, LOTS);
    let uncapped = FeeConfig {
        max_usd: 0.0,
        max_satoshis: 0,
        ..fees.clone()
    };
    let basis = FeeBasis {
        nominal_units: (shape.nominal_units_per_lot * LOTS) as f64,
        start_price: START_PRICE.into(),
        long_input: amounts.long_input,
        collateral: amounts.payout_sats,
        duration_seconds: shape.duration_in_seconds,
    };
    let fee = total_fee(&uncapped, &basis, None);
    if fee == 0 {
        return 0;
    }
    let at_start = amounts.sats_at_start;
    ((fee * 10_000 + at_start - 1) / at_start) as i64 + 1
}

const DAY: i64 = 86_400;

/// Longest an offer may rest. Whoever fills it may start from any price signed
/// in the window and settle at once against a later one that liquidates the
/// owner. The owner cannot prevent that, so the window is short where the
/// liquidation price is close: 25% away on a 4x long, 50% and 100% on the 2x
/// sides, out of reach otherwise.
pub fn max_offer_window_seconds(shape: &OfferShape, side: Side) -> i64 {
    let distance_bps = match side {
        Side::Long => 10_000 - shape.low_liquidation_bps,
        Side::Short => shape.high_liquidation_bps - 10_000,
    };
    let longest = match distance_bps {
        ..5_000 => DAY,
        5_000..=10_000 => 3 * DAY,
        _ => 7 * DAY,
    };
    longest.min(shape.duration_in_seconds / 2)
}

/// Shortest time an offer may rest.
pub const MIN_OFFER_WINDOW_SECONDS: i64 = 600;

/// What a trader chooses for a new offer.
#[derive(Debug, Clone, Copy)]
pub struct OfferTermsRequest<'a> {
    pub shape: &'a OfferShape,
    pub side: Side,
    pub owner_pubkey: &'a str,
    pub lots: i64,
    pub min_fill_lots: Option<i64>,
    pub limit_premium_bps: i64,
    /// Current oracle price; the accepted range is this plus and minus `price_range_bps`.
    pub reference_price: i64,
    pub price_range_bps: i64,
    pub now_seconds: i64,
    pub valid_for_seconds: i64,
    pub fee_bps: i64,
}

/// Complete, validated terms from what a trader chooses.
pub fn build_offer_terms(request: &OfferTermsRequest) -> Result<OfferTerms> {
    let range = request.price_range_bps;
    if !(10..=5_000).contains(&range) {
        bail!("priceRangeBps must be an integer from 10 to 5000.");
    }
    let longest = max_offer_window_seconds(request.shape, request.side);
    if !(MIN_OFFER_WINDOW_SECONDS..=longest).contains(&request.valid_for_seconds) {
        bail!("validForSeconds must be an integer from {MIN_OFFER_WINDOW_SECONDS} to {longest} for this side of this contract.");
    }
    // The covenant takes 32-bit prices and times; `validate` refuses what a
    // saturated value stands for.
    let price = i128::from(request.reference_price);
    let lowest = (price * i128::from(10_000 - range) + 9_999).div_euclid(10_000);
    let highest = (price * i128::from(10_000 + range)).div_euclid(10_000);
    let clamp = |value: i128| i64::try_from(value).unwrap_or(i64::MAX);
    let valid_until = request
        .now_seconds
        .saturating_add(request.valid_for_seconds);
    let terms = OfferTerms {
        owner_pubkey: request.owner_pubkey.into(),
        side: request.side,
        shape: request.shape.clone(),
        limit_premium_bps: request.limit_premium_bps,
        fee_bps: match request.side {
            Side::Short => request.fee_bps,
            Side::Long => 0,
        },
        fixed_cost_satoshis: fixed_cost_satoshis(request.side),
        min_start_price: clamp(lowest),
        max_start_price: clamp(highest),
        valid_from: request.now_seconds,
        valid_until,
        refund_time: valid_until,
        min_fill_lots: request
            .min_fill_lots
            .unwrap_or_else(|| default_min_fill_lots(request.lots)),
        lots: request.lots,
    };
    if terms.min_fill_lots > terms.lots {
        bail!("minFillLots cannot be larger than lots.");
    }
    terms.validate()?;
    Ok(terms)
}

/// A tenth of the offer, rounded up.
fn default_min_fill_lots(lots: i64) -> i64 {
    (lots / 10 + i64::from(lots % 10 > 0)).max(1)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OnchainOfferStatus {
    Open,
    Filled,
    Cancelled,
    Refunded,
    /// The funding transaction disappeared from the chain before it confirmed.
    Dropped,
}

impl OnchainOfferStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            OnchainOfferStatus::Open => "open",
            OnchainOfferStatus::Filled => "filled",
            OnchainOfferStatus::Cancelled => "cancelled",
            OnchainOfferStatus::Refunded => "refunded",
            OnchainOfferStatus::Dropped => "dropped",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OnchainOfferFill {
    pub txid: String,
    pub contract_address: String,
    pub lots: i64,
    pub start_price: i64,
    pub premium_bps: i64,
    pub filled_at_ms: i64,
}

/// An on-chain offer as indexed by the server. Anyone can rebuild it from the
/// funding transaction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OnchainOffer {
    /// Funding outpoint `txid:vout`; stays the same across partial fills.
    pub id: String,
    pub series_id: String,
    /// `terms.lots` is what is left.
    pub terms: OfferTerms,
    pub original_lots: i64,
    pub status: OnchainOfferStatus,
    /// The coin that holds the offer now.
    pub txid: String,
    pub vout: u32,
    #[serde(with = "number::text")]
    pub satoshis: i64,
    pub address: String,
    /// Arrival order in this book (time priority).
    pub seq: i64,
    pub created_at_ms: i64,
    pub fills: Vec<OnchainOfferFill>,
    /// Transaction that closed the offer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed_txid: Option<String>,
}

impl OnchainOffer {
    pub fn coin(&self) -> OfferCoin {
        OfferCoin {
            txid: self.txid.clone(),
            vout: self.vout,
            satoshis: self.satoshis,
        }
    }
}

/// Body of `POST /api/v1/onchain-offers/prepare`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrepareOfferRequest {
    pub series_id: String,
    pub side: Side,
    pub owner_pubkey: String,
    pub lots: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_fill_lots: Option<i64>,
    pub limit_premium_bps: i64,
    /// Accepted start price: the current price plus and minus this. Default 300.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price_range_bps: Option<i64>,
    /// Default: 24 hours, or half the contract length when that is shorter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_for_seconds: Option<i64>,
    /// `txid:vout` P2PKH coins that pay for the offer.
    pub funding_outpoints: Vec<String>,
    pub change_address: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreparedOffer {
    pub terms: OfferTerms,
    pub address: String,
    /// Coins locked in the offer. What a fill does not use returns to the owner.
    #[serde(with = "number::text")]
    pub satoshis: i64,
    pub unsigned_transaction_hex: String,
    /// `bch_signTransaction` parameters.
    pub wallet_connect_request: String,
}

/// Body of `POST /api/v1/onchain-offers/{id}/take`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TakeOfferRequest {
    pub taker_pubkey: String,
    pub lots: i64,
    pub funding_outpoints: Vec<String>,
    pub change_address: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreparedOfferSpend {
    pub offer_id: String,
    pub unsigned_transaction_hex: String,
    pub wallet_connect_request: String,
    /// Take: what the taker's coins pay in total, and the contract that results.
    #[serde(
        default,
        with = "number::option_text",
        skip_serializing_if = "Option::is_none"
    )]
    pub taker_pays_satoshis: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contract_address: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_price: Option<i64>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::Key;
    use crate::oracle::public_oracles;

    fn usd() -> Oracle {
        public_oracles().remove(0)
    }

    #[test]
    fn every_series_maps_to_its_own_offer_terms_and_back() {
        let oracle = usd();
        for id in list_series_ids(&["USD".into()]) {
            let series = parse_series_id(&id).unwrap();
            let shape = offer_shape_for_series(&series, &oracle);
            assert_eq!(series_of_shape(&shape, &oracle), Some(series));
            for change in [
                |s: &mut OfferShape| s.nominal_units_per_lot += 1,
                |s: &mut OfferShape| s.low_liquidation_bps += 1,
                |s: &mut OfferShape| s.high_liquidation_bps -= 1,
                |s: &mut OfferShape| s.duration_in_seconds += 1,
                |s: &mut OfferShape| s.oracle_public_key.push('0'),
            ] {
                let mut other = shape.clone();
                change(&mut other);
                assert_eq!(series_of_shape(&other, &oracle), None);
            }
        }
    }

    fn request<'a>(shape: &'a OfferShape, side: Side, owner: &'a str) -> OfferTermsRequest<'a> {
        OfferTermsRequest {
            shape,
            side,
            owner_pubkey: owner,
            lots: 25,
            min_fill_lots: None,
            limit_premium_bps: -5,
            reference_price: 17_669,
            price_range_bps: 300,
            now_seconds: 1_800_000_000,
            valid_for_seconds: 600,
            fee_bps: 30,
        }
    }

    #[test]
    fn terms_follow_the_request() {
        let owner = Key::from_secret(&[5; 32]).unwrap().public_key_hex();
        let shape = offer_shape_for_series(&parse_series_id("USD-LONG_4X-7D").unwrap(), &usd());
        let terms = build_offer_terms(&request(&shape, Side::Short, &owner)).unwrap();
        // 17,138.93 rounds up and 18,199.07 rounds down, inside the range.
        assert_eq!(
            (terms.min_start_price, terms.max_start_price),
            (17_139, 18_199)
        );
        assert_eq!((terms.min_fill_lots, terms.fee_bps), (3, 30));
        assert_eq!(terms.refund_time, 1_800_000_600);
        let long = build_offer_terms(&request(&shape, Side::Long, &owner)).unwrap();
        assert_eq!(long.fee_bps, 0);
    }

    #[test]
    fn limits_of_a_request_hold_on_both_sides() {
        let owner = Key::from_secret(&[5; 32]).unwrap().public_key_hex();
        let shape = offer_shape_for_series(&parse_series_id("USD-LONG_4X-7D").unwrap(), &usd());
        let ok = |change: &dyn Fn(&mut OfferTermsRequest)| {
            let mut request = request(&shape, Side::Long, &owner);
            change(&mut request);
            build_offer_terms(&request).is_ok()
        };
        for (bps, allowed) in [(9, false), (10, true), (5_000, true), (5_001, false)] {
            assert_eq!(ok(&|r| r.price_range_bps = bps), allowed, "range {bps}");
        }
        // A 4x long is liquidated 25% away, so its offers rest one day at most.
        for (time, allowed) in [(599, false), (600, true), (86_400, true), (86_401, false)] {
            assert_eq!(ok(&|r| r.valid_for_seconds = time), allowed, "time {time}");
        }
        for (lots, allowed) in [(0, false), (1, true), (25, true), (26, false)] {
            assert_eq!(
                ok(&|r| r.min_fill_lots = Some(lots)),
                allowed,
                "fill {lots}"
            );
        }
        assert!(!ok(&|r| r.reference_price = i64::MAX));
    }

    #[test]
    fn offers_rest_shorter_where_liquidation_is_close() {
        let window = |id: &str, side| {
            let shape = offer_shape_for_series(&parse_series_id(id).unwrap(), &usd());
            max_offer_window_seconds(&shape, side) / DAY
        };
        assert_eq!(window("USD-LONG_4X-90D", Side::Long), 1);
        assert_eq!(window("USD-LONG_2X-90D", Side::Long), 3);
        assert_eq!(window("USD-SHORT_2X-90D", Side::Short), 3);
        assert_eq!(window("USD-HEDGE-90D", Side::Short), 7);
        let short = offer_shape_for_series(&parse_series_id("USD-HEDGE-1D").unwrap(), &usd());
        assert_eq!(max_offer_window_seconds(&short, Side::Short), DAY / 2);
    }
}
