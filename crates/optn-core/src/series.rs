// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! Standard series: every order of a series has the same contract shape, so the
//! only price is the premium. The names live in `optn-match`; the contract
//! terms behind them are here.

use crate::crypto::sha256;
use crate::types::Mode;
use crate::{Error, Result};
pub use optn_match::{Product, SeriesId, Side, Tenor};

/// One lot is this many whole units of the oracle currency, 10 USD for example.
pub const LOT_CURRENCY_UNITS: i64 = 10;

pub const PRODUCTS: [Product; 4] = [
    Product::Hedge,
    Product::Long2x,
    Product::Long4x,
    Product::Short2x,
];
pub const TENORS: [Tenor; 4] = [Tenor::D1, Tenor::D7, Tenor::D30, Tenor::D90];

/// Liquidation prices as multiples of the start price.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shape {
    pub mode: Mode,
    pub low_multiplier: f64,
    pub high_multiplier: f64,
}

pub fn shape_of(product: Product) -> Shape {
    let (mode, low_multiplier, high_multiplier) = match product {
        // Short side fixed in the oracle currency; long side 2x.
        Product::Hedge => (Mode::Hedge, 0.5, 10.0),
        Product::Long2x => (Mode::Long, 0.5, 10.0),
        Product::Long4x => (Mode::Long, 0.75, 10.0),
        Product::Short2x => (Mode::Short, 0.5, 2.0),
    };
    Shape {
        mode,
        low_multiplier,
        high_multiplier,
    }
}

pub fn tenor_seconds(tenor: Tenor) -> i64 {
    i64::from(tenor.days()) * 86_400
}

pub fn parse_series_id(id: &str) -> Result<SeriesId> {
    id.parse().map_err(|_| {
        Error::new(format!(
            "Unknown series id \"{id}\" (expected e.g. USD-HEDGE-7D)."
        ))
    })
}

pub fn list_series_ids(unit_codes: &[String]) -> Vec<String> {
    let mut ids = Vec::new();
    for unit in unit_codes {
        for product in PRODUCTS {
            for tenor in TENORS {
                ids.push(format!("{unit}-{}-{}", product.as_str(), tenor.as_str()));
            }
        }
    }
    ids
}

/// Nominal oracle units of `lots`; oracle units are the currency times its attestation scaling.
pub fn lots_to_nominal_units(lots: i64, attestation_scaling: i64) -> i64 {
    lots * LOT_CURRENCY_UNITS * attestation_scaling
}

/// Premium in sats: `premium_bps` of the contract's nominal value at the start price.
pub fn premium_satoshis(nominal_units_x_sats: i128, start_price: i128, premium_bps: i64) -> i128 {
    nominal_units_x_sats / start_price * i128::from(premium_bps) / 10_000
}

pub const FUNDING_INPUTS_TAG: &str = "OPTN-HEDGE-FUNDING-INPUTS-V1";

/// What a side signs to commit its coins and change address to a contract's
/// funding. Fields are encoded as in [`optn_match::digest`].
pub fn funding_inputs_signing_digest(
    contract_address: &str,
    side: Side,
    outpoints: &[String],
    change_address: &str,
) -> [u8; 32] {
    let mut message = FUNDING_INPUTS_TAG.as_bytes().to_vec();
    let count = outpoints.len().to_string();
    let fields = [contract_address, side.as_str(), change_address, &count];
    for field in fields
        .into_iter()
        .chain(outpoints.iter().map(String::as_str))
    {
        message.extend_from_slice(&(field.len() as u32).to_be_bytes());
        message.extend_from_slice(field.as_bytes());
    }
    sha256(&message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_listed_series_parses_back() {
        let ids = list_series_ids(&["USD".into(), "BTC".into()]);
        assert_eq!(ids.len(), 32);
        for id in &ids {
            assert_eq!(parse_series_id(id).unwrap().to_string(), *id);
        }
        assert!(parse_series_id("USD-HEDGE-2D").is_err());
        assert!(parse_series_id("usd-HEDGE-1D").is_err());
    }
}
