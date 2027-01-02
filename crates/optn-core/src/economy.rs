// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! Contract amounts from what a trader chooses, and payouts by price.

use crate::number::{round, to_fixed};
use crate::types::{Mode, PayoutCurvePoint, Side};
use crate::{ANYHEDGE_DUST, SATS_PER_BCH};

/// Lowest low-liquidation multiplier a drop protection of `fraction` allows.
pub fn protection_to_low_multiplier(fraction: f64) -> f64 {
    to_fixed(1.0 - fraction.clamp(0.13, 0.835), 6)
}

pub fn long_leverage_to_low_multiplier(leverage: f64) -> f64 {
    to_fixed(1.0 - 1.0 / leverage.max(1.15), 6)
}

pub fn short_leverage_to_high_multiplier(leverage: f64) -> f64 {
    to_fixed(1.0 + 1.0 / (leverage.max(1.2) - 1.0), 6)
}

#[derive(Debug, Clone, PartialEq)]
pub struct Economy {
    pub start_price: i128,
    pub low_liquidation_price: i128,
    pub high_liquidation_price: i128,
    pub is_simple_hedge: bool,
    pub nominal_units: f64,
    pub nominal_units_x_sats: i128,
    pub sats_at_high: i128,
    pub payout_sats: i128,
    pub short_input: i128,
    pub long_input: i128,
    pub short_leverage: f64,
    pub long_leverage: f64,
}

#[derive(Debug, Clone, Copy)]
pub struct EconomyRequest {
    pub start_price: f64,
    pub mode: Mode,
    pub side: Side,
    pub collateral_bch: f64,
    pub low_multiplier: f64,
    pub high_multiplier: f64,
    pub minimum_nominal_units: f64,
    pub maximum_nominal_units: f64,
}

/// The contract in which `side` puts up about `collateral_bch`.
pub fn economy_from_collateral(request: &EconomyRequest) -> Economy {
    let start = round(request.start_price).max(1.0);
    let low = round(request.low_multiplier * start).max(1.0);
    let high = round(request.high_multiplier * start).max(start + 1.0);
    let is_simple_hedge = request.mode == Mode::Hedge;
    let (start_price, low_price, high_price) = (start as i128, low as i128, high as i128);

    // What one oracle unit costs each side.
    let high_at_one = if is_simple_hedge {
        0
    } else {
        SATS_PER_BCH / high_price
    };
    let start_at_one = SATS_PER_BCH / start_price;
    let sats_per_unit = match request.side {
        Side::Short => start_at_one - high_at_one,
        Side::Long => SATS_PER_BCH / low_price - start_at_one,
    };
    let target = round(request.collateral_bch.max(0.001) * SATS_PER_BCH as f64);
    let nominal_units = round(target / sats_per_unit.max(1) as f64)
        .max(request.minimum_nominal_units)
        .min(request.maximum_nominal_units);

    let nominal_units_x_sats = round(nominal_units * SATS_PER_BCH as f64) as i128;
    let sats_at_high = if is_simple_hedge {
        0
    } else {
        nominal_units_x_sats / high_price
    };
    let payout_sats = nominal_units_x_sats / low_price - sats_at_high;
    let short_input = nominal_units_x_sats / start_price - sats_at_high;
    let short_leverage = if is_simple_hedge {
        1.0
    } else {
        1.0 + 1.0 / (high / start - 1.0)
    };
    Economy {
        start_price,
        low_liquidation_price: low_price,
        high_liquidation_price: high_price,
        is_simple_hedge,
        nominal_units,
        nominal_units_x_sats,
        sats_at_high,
        payout_sats,
        short_input,
        long_input: payout_sats - short_input,
        short_leverage: to_fixed(short_leverage, 2),
        long_leverage: to_fixed(1.0 / (1.0 - low / start), 2),
    }
}

/// The numbers a contract pays out by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PayoutTerms {
    pub nominal_units_x_sats: i128,
    pub sats_at_high: i128,
    pub payout_sats: i128,
    pub low_liquidation_price: i128,
    pub high_liquidation_price: i128,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Payouts {
    pub short: i128,
    pub long: i128,
}

/// What the contract pays each side at `price`; prices outside the liquidation bounds count as the bound.
pub fn payouts_at_price(terms: &PayoutTerms, price: i128) -> Payouts {
    let price = price
        .min(terms.high_liquidation_price)
        .max(terms.low_liquidation_price);
    let short = (terms.nominal_units_x_sats / price - terms.sats_at_high).max(ANYHEDGE_DUST);
    Payouts {
        short,
        long: (terms.payout_sats - short).max(ANYHEDGE_DUST),
    }
}

/// Payouts at `POINTS` prices from below the low liquidation price up.
pub fn payout_curve(
    terms: &PayoutTerms,
    start_price: i128,
    attestation_scaling: i64,
) -> Vec<PayoutCurvePoint> {
    const POINTS: u32 = 25;
    let lowest = (terms.low_liquidation_price as f64 * 0.9).floor().max(1.0);
    let highest = (terms.high_liquidation_price as f64).min(start_price as f64 * 2.5);
    let highest = (highest * 1.1).ceil().max(lowest + f64::from(POINTS));
    let step = (highest - lowest) / f64::from(POINTS - 1);
    (0..POINTS)
        .map(|index| {
            let price = round(lowest + f64::from(index) * step).max(1.0);
            let payouts = payouts_at_price(terms, price as i128);
            PayoutCurvePoint {
                price_value: price as i64,
                human_price: price / attestation_scaling as f64,
                short_payout_sats: payouts.short as i64,
                long_payout_sats: payouts.long as i64,
                short_payout_bch: payouts.short as f64 / SATS_PER_BCH as f64,
                long_payout_bch: payouts.long as f64 / SATS_PER_BCH as f64,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payouts_stop_at_the_liquidation_prices_and_at_dust() {
        let terms = PayoutTerms {
            nominal_units_x_sats: 1_000 * SATS_PER_BCH,
            sats_at_high: 0,
            payout_sats: 1_000 * SATS_PER_BCH / 10_000,
            low_liquidation_price: 10_000,
            high_liquidation_price: 200_000,
        };
        let low = payouts_at_price(&terms, 10_000);
        assert_eq!((low.short, low.long), (10_000_000, ANYHEDGE_DUST));
        assert_eq!(payouts_at_price(&terms, 9_999), low);
        assert_ne!(payouts_at_price(&terms, 10_001), low);
        let high = payouts_at_price(&terms, 200_000);
        assert_eq!((high.short, high.long), (500_000, 9_500_000));
        assert_eq!(payouts_at_price(&terms, 200_001), high);
        assert_eq!(payouts_at_price(&terms, i128::from(i64::MAX)), high);
    }

    #[test]
    fn the_curve_has_whole_rising_prices() {
        let economy = economy_from_collateral(&EconomyRequest {
            start_price: 40_000.0,
            mode: Mode::Long,
            side: Side::Long,
            collateral_bch: 1.0,
            low_multiplier: 0.75,
            high_multiplier: 10.0,
            minimum_nominal_units: 100.0,
            maximum_nominal_units: 66_000_000.0,
        });
        // 833 whole sats per unit where the exact figure is 833.33.
        assert_eq!(economy.long_input, 100_040_000);
        assert_eq!(economy.long_leverage, 4.0);
        let terms = PayoutTerms {
            nominal_units_x_sats: economy.nominal_units_x_sats,
            sats_at_high: economy.sats_at_high,
            payout_sats: economy.payout_sats,
            low_liquidation_price: economy.low_liquidation_price,
            high_liquidation_price: economy.high_liquidation_price,
        };
        let curve = payout_curve(&terms, economy.start_price, 100);
        assert_eq!(curve.len(), 25);
        assert_eq!(curve[0].price_value, 27_000);
        assert_eq!(curve[24].price_value, 110_001);
        assert!(curve
            .windows(2)
            .all(|w| w[0].price_value < w[1].price_value));
    }
}
