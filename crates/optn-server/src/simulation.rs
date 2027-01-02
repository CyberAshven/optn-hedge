// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! What a contract would come to, worked out before anybody offers it.

use crate::app::App;
use crate::orderbook::ESTIMATED_MINER_FEE;
use optn_core::economy::{economy_from_collateral, payout_curve, EconomyRequest, PayoutTerms};
use optn_core::number::{self, round};
use optn_core::types::{FeeOutputRecord, Mode, PayoutCurvePoint, Side};
use optn_core::Result;
use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SimulationRequest {
    oracle_public_key: String,
    mode: Mode,
    /// The side that puts up `collateral_bch`.
    side: Side,
    collateral_bch: f64,
    low_liquidation_price_multiplier: f64,
    high_liquidation_price_multiplier: f64,
    duration_in_seconds: f64,
    maker_premium_bps: Option<f64>,
    /// In oracle units. Default: the newest price.
    start_price_override: Option<f64>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Simulation {
    oracle_public_key: String,
    unit_code: String,
    mode: Mode,
    side: Side,
    start_price: i64,
    #[serde(serialize_with = "number::serialize")]
    human_start_price: f64,
    #[serde(serialize_with = "number::serialize")]
    nominal_units: f64,
    low_liquidation_price: i64,
    high_liquidation_price: i64,
    #[serde(serialize_with = "number::serialize")]
    human_low_liquidation_price: f64,
    #[serde(serialize_with = "number::serialize")]
    human_high_liquidation_price: f64,
    #[serde(serialize_with = "number::serialize")]
    short_leverage: f64,
    #[serde(serialize_with = "number::serialize")]
    long_leverage: f64,
    #[serde(with = "number::text")]
    short_input_satoshis: i64,
    #[serde(with = "number::text")]
    long_input_satoshis: i64,
    #[serde(with = "number::text")]
    total_collateral_satoshis: i64,
    #[serde(with = "number::text")]
    estimated_miner_cost_satoshis: i64,
    #[serde(with = "number::text")]
    maker_premium_satoshis: i64,
    #[serde(with = "number::text")]
    total_dev_fee_satoshis: i64,
    dev_fee_outputs: Vec<FeeOutputRecord>,
    payout_curve: Vec<PayoutCurvePoint>,
}

impl App {
    pub async fn simulate(&self, request: SimulationRequest) -> Result<Simulation> {
        let oracle = self.prices.oracle(&request.oracle_public_key)?;
        let start_price = match request.start_price_override.filter(|price| *price > 0.0) {
            Some(price) => price,
            None => match self.prices.tick(&oracle.public_key) {
                Some(tick) => tick.price_value as f64,
                None => self.prices.latest_tick(oracle).await?.price_value as f64,
            },
        };
        let economy = economy_from_collateral(&EconomyRequest {
            start_price,
            mode: request.mode,
            side: request.side,
            collateral_bch: request.collateral_bch,
            low_multiplier: request.low_liquidation_price_multiplier,
            high_multiplier: request.high_liquidation_price_multiplier,
            minimum_nominal_units: oracle.minimum_nominal_units as f64,
            maximum_nominal_units: oracle.maximum_nominal_units as f64,
        });
        let duration = round(request.duration_in_seconds) as i64;
        let seed = format!("{}:{}", oracle.public_key, economy.nominal_units);
        let fees = self.estimated_fees(&economy, duration, &seed)?;
        let own_input = match request.side {
            Side::Short => economy.short_input,
            Side::Long => economy.long_input,
        };
        let premium_bps = round(request.maker_premium_bps.unwrap_or_default()) as i64;
        let terms = PayoutTerms {
            nominal_units_x_sats: economy.nominal_units_x_sats,
            sats_at_high: economy.sats_at_high,
            payout_sats: economy.payout_sats,
            low_liquidation_price: economy.low_liquidation_price,
            high_liquidation_price: economy.high_liquidation_price,
        };
        let human = |price: i128| price as f64 / oracle.attestation_scaling as f64;
        Ok(Simulation {
            oracle_public_key: oracle.public_key.clone(),
            unit_code: oracle.unit_code.clone(),
            mode: request.mode,
            side: request.side,
            start_price: economy.start_price as i64,
            human_start_price: human(economy.start_price),
            nominal_units: economy.nominal_units,
            low_liquidation_price: economy.low_liquidation_price as i64,
            high_liquidation_price: economy.high_liquidation_price as i64,
            human_low_liquidation_price: human(economy.low_liquidation_price),
            human_high_liquidation_price: human(economy.high_liquidation_price),
            short_leverage: economy.short_leverage,
            long_leverage: economy.long_leverage,
            short_input_satoshis: economy.short_input as i64,
            long_input_satoshis: economy.long_input as i64,
            total_collateral_satoshis: economy.payout_sats as i64,
            estimated_miner_cost_satoshis: ESTIMATED_MINER_FEE,
            maker_premium_satoshis: (own_input * i128::from(premium_bps) / 10_000) as i64,
            total_dev_fee_satoshis: fees.iter().map(|fee| fee.satoshis).sum(),
            dev_fee_outputs: fees,
            payout_curve: payout_curve(&terms, economy.start_price, oracle.attestation_scaling),
        })
    }
}
