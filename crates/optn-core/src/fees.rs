// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! The settlement fee: how much it is and how it is split over the payout
//! addresses. Everything is computed here; no service is asked.

use crate::address::address_to_locking_bytecode;
use crate::number::round;
use crate::option::{OptionTerms, LEAST_FEE};
use crate::tx::Assets;
use crate::{ANYHEDGE_DUST, SATS_PER_BCH};

/// Stands for "no address set" in the example configuration.
pub const ADDRESS_PLACEHOLDER: &str = "DELETE_THIS_SECTION_PUT_ADDRESS_HERE";
pub const FEE_NAME: &str = "OPTN Settlement Service Fee";
pub const FEE_DESCRIPTION: &str =
    "OPTN Hedge duration-based settlement service fee for automated monitoring and on-chain execution.";
const MAX_FEE_BPS: i128 = 1_000;
const RECIPIENTS: usize = 3;
/// The fee of an option is at most one part in so many of its premium.
const OPTION_PREMIUM_PARTS: i128 = 10;
/// How far the clocks of a writer and a server may be apart.
const CLOCK_ROOM_SECONDS: i64 = 600;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recipient {
    pub id: String,
    pub address: String,
    pub locking_bytecode: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FeeConfig {
    /// A flat fee on the collateral. 0 uses the schedule by duration.
    pub bps: i128,
    /// Cap in USD; 0 is none.
    pub max_usd: f64,
    /// Cap in sats; 0 is none.
    pub max_satoshis: i128,
    /// Applied to the schedule by duration.
    pub multiplier: f64,
    /// Without a recipient no fee is charged.
    pub recipients: Vec<Recipient>,
}

impl Default for FeeConfig {
    fn default() -> FeeConfig {
        FeeConfig {
            bps: 0,
            max_usd: 0.0,
            max_satoshis: 0,
            multiplier: 1.0,
            recipients: Vec::new(),
        }
    }
}

impl FeeConfig {
    /// Reads the `OPTN_HEDGE_FEE_*` settings; what is missing or invalid keeps its default.
    pub fn from_settings(setting: impl Fn(&str) -> Option<String>) -> FeeConfig {
        let mut config = FeeConfig::default();
        let read = |name: &str| {
            setting(name)
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
        };
        let digits = |name: &str| {
            read(name)
                .filter(|value| value.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|value| value.parse::<i128>().ok())
        };
        let decimal = |name: &str| {
            read(name)
                .and_then(|value| value.parse::<f64>().ok())
                .filter(|value| value.is_finite() && *value >= 0.0)
        };
        if let Some(bps) = digits("OPTN_HEDGE_FEE_BPS") {
            config.bps = bps.min(MAX_FEE_BPS);
        }
        if let Some(cap) = digits("OPTN_HEDGE_FEE_MAX_SATS") {
            config.max_satoshis = cap;
        }
        if let Some(cap) = decimal("OPTN_HEDGE_FEE_MAX_USD") {
            config.max_usd = cap;
        }
        if let Some(multiplier) = decimal("OPTN_HEDGE_FEE_MULTIPLIER").filter(|m| *m <= 10.0) {
            config.multiplier = multiplier;
        }
        for index in 1..=RECIPIENTS {
            if let Some(address) = read(&format!("OPTN_HEDGE_FEE_RECIPIENT_{index}")) {
                config.add_recipient(format!("recipient{index}"), address);
            }
        }
        config
    }

    /// Adds a recipient unless the address is not valid or already there.
    pub fn add_recipient(&mut self, id: String, address: String) {
        let Ok(locking_bytecode) = address_to_locking_bytecode(&address) else {
            return;
        };
        if self
            .recipients
            .iter()
            .all(|other| other.locking_bytecode != locking_bytecode)
        {
            self.recipients.push(Recipient {
                id,
                address,
                locking_bytecode,
            });
        }
    }
}

/// What the fee depends on.
#[derive(Debug, Clone, Copy)]
pub struct FeeBasis {
    pub nominal_units: f64,
    pub start_price: i128,
    pub long_input: i128,
    /// Both sides' collateral; only used by a flat fee.
    pub collateral: i128,
    pub duration_seconds: i64,
}

/// The schedule by duration: about 0.11% for a day, 0.26% for a week and 0.50%
/// for a month on a 1x/2x hedge. Below the dust limit there is no fee.
pub fn scheduled_fee(basis: &FeeBasis, multiplier: f64) -> i128 {
    at_least(ANYHEDGE_DUST, schedule(basis, multiplier))
}

fn schedule(basis: &FeeBasis, multiplier: f64) -> i128 {
    let nominal = basis.nominal_units;
    let positive = |value: f64| value.is_finite() && value > 0.0;
    if !positive(nominal)
        || !positive(multiplier)
        || basis.start_price <= 0
        || basis.duration_seconds <= 0
    {
        return 0;
    }
    let nominal_sats = round(nominal * SATS_PER_BCH as f64) as i128 / basis.start_price;
    let days = (basis.duration_seconds as f64 / 86_400.0).max(1.0 / 24.0);
    let fee = (0.000505 * nominal_sats as f64 + 0.000595 * basis.long_input as f64)
        * days.powf(0.445)
        * multiplier;
    if !positive(fee) {
        return 0;
    }
    round(fee) as i128
}

/// The fee, or none when it is below what one output of it needs.
fn at_least(least: i128, fee: i128) -> i128 {
    if fee < least {
        0
    } else {
        fee
    }
}

/// The whole fee of a contract, caps applied.
pub fn total_fee(config: &FeeConfig, basis: &FeeBasis, bch_usd_price: Option<f64>) -> i128 {
    at_least(ANYHEDGE_DUST, capped_fee(config, basis, bch_usd_price))
}

fn capped_fee(config: &FeeConfig, basis: &FeeBasis, bch_usd_price: Option<f64>) -> i128 {
    let mut total = if config.bps > 0 {
        basis.collateral.max(0) * config.bps / 10_000
    } else {
        schedule(basis, config.multiplier)
    };
    if let Some(price) = bch_usd_price.filter(|price| price.is_finite() && *price > 0.0) {
        if config.max_usd > 0.0 {
            let cap = round(config.max_usd * SATS_PER_BCH as f64 / price);
            if cap >= 1.0 {
                total = total.min(cap as i128);
            }
        }
    }
    if config.max_satoshis > 0 {
        total = total.min(config.max_satoshis);
    }
    total
}

/// The fee that a new option names for whoever buys it. It is that of a hedge in
/// which the buyer is the long side: the premium is what they put in, the rest of
/// the BCH is the writer's, and it runs from now to the end. A cheap option costs
/// a tenth of its premium at most, and a very small one nothing. Settings can only
/// lower it, because the page of the writer signs no more than the usual fee.
pub fn option_fee(
    config: &FeeConfig,
    terms: &OptionTerms,
    collateral: &Assets,
    bch_usd_price: Option<f64>,
    now_seconds: i64,
) -> i64 {
    let (size, premium) = (terms.satoshis(collateral), terms.premium_satoshis);
    premium_fee(
        config,
        size,
        premium,
        terms.expiry - now_seconds,
        bch_usd_price,
    )
}

/// The same for the right to so many satoshis at this premium.
fn premium_fee(
    config: &FeeConfig,
    size: i64,
    premium: i64,
    seconds: i64,
    bch_usd_price: Option<f64>,
) -> i64 {
    let basis = FeeBasis {
        // Counted in BCH, one of which is worth one.
        nominal_units: (size - premium) as f64 / SATS_PER_BCH as f64,
        start_price: 1,
        long_input: premium.into(),
        collateral: size.into(),
        duration_seconds: seconds,
    };
    let usual = capped_fee(&FeeConfig::default(), &basis, None);
    let most = usual.min(i128::from(premium) / OPTION_PREMIUM_PARTS);
    let fee = capped_fee(config, &basis, bch_usd_price).min(most);
    at_least(LEAST_FEE.into(), fee) as i64
}

/// The highest fee that a writer puts into an offer: the usual one.
pub fn most_option_fee(terms: &OptionTerms, collateral: &Assets, now_seconds: i64) -> i64 {
    let start = now_seconds - CLOCK_ROOM_SECONDS;
    option_fee(&FeeConfig::default(), terms, collateral, None, start)
}

/// The usual fee for the long side of a hedge, who pays `premium` of the `size`.
pub fn usual_long_fee(size: i64, premium: i64, seconds: i64) -> i64 {
    premium_fee(&FeeConfig::default(), size, premium, seconds, None)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeeOutput {
    pub address: String,
    pub locking_bytecode: Vec<u8>,
    pub satoshis: i128,
}

/// Splits `total` evenly. When that would leave outputs below the dust limit,
/// one recipient chosen by `seed` gets everything.
pub fn split_fee(recipients: &[Recipient], total: i128, seed: &str) -> Vec<FeeOutput> {
    let count = recipients.len() as i128;
    if count == 0 || total < ANYHEDGE_DUST {
        return Vec::new();
    }
    let output = |recipient: &Recipient, satoshis| FeeOutput {
        address: recipient.address.clone(),
        locking_bytecode: recipient.locking_bytecode.clone(),
        satoshis,
    };
    if total >= count * ANYHEDGE_DUST {
        let (share, rest) = (total / count, total % count);
        return recipients
            .iter()
            .zip(0..)
            .map(|(recipient, index)| output(recipient, share + i128::from(index < rest)))
            .collect();
    }
    // FNV-1a, so everyone picks the same recipient for the same contract.
    let hash = seed.bytes().fold(2_166_136_261u32, |hash, byte| {
        (hash ^ u32::from(byte)).wrapping_mul(16_777_619)
    });
    vec![output(&recipients[hash as usize % recipients.len()], total)]
}

pub fn fee_outputs(
    config: &FeeConfig,
    basis: &FeeBasis,
    bch_usd_price: Option<f64>,
    seed: &str,
) -> Vec<FeeOutput> {
    split_fee(
        &config.recipients,
        total_fee(config, basis, bch_usd_price),
        seed,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::address::p2pkh_address;
    use crate::tx::TokenAmount;

    fn config_with(count: u8) -> FeeConfig {
        let mut config = FeeConfig::default();
        for index in 0..count {
            config.add_recipient(
                format!("recipient{index}"),
                p2pkh_address("bchtest", &[index; 20]),
            );
        }
        config
    }

    #[test]
    fn a_fee_is_split_evenly_down_to_the_dust_limit() {
        let recipients = config_with(3).recipients;
        let shares = |total| -> Vec<i128> {
            split_fee(&recipients, total, "seed")
                .iter()
                .map(|output| output.satoshis)
                .collect()
        };
        assert_eq!(shares(3 * ANYHEDGE_DUST), [ANYHEDGE_DUST; 3]);
        assert_eq!(shares(3 * ANYHEDGE_DUST + 2), [1_333, 1_333, 1_332]);
        assert_eq!(shares(3 * ANYHEDGE_DUST - 1), [3 * ANYHEDGE_DUST - 1]);
        assert_eq!(shares(ANYHEDGE_DUST), [ANYHEDGE_DUST]);
        assert_eq!(shares(ANYHEDGE_DUST - 1), []);
        assert_eq!(split_fee(&[], 10_000, "seed"), []);
    }

    #[test]
    fn the_fee_grows_with_the_duration() {
        // One bitcoin on each side at $400.
        for (duration_seconds, fee) in [
            (7_200, 36_405),
            (86_400, 110_000),
            (604_800, 261_494),
            (2_592_000, 499_703),
            (15_552_000, 1_109_147),
        ] {
            let basis = FeeBasis {
                nominal_units: 40_000.0,
                start_price: 40_000,
                long_input: SATS_PER_BCH,
                collateral: 2 * SATS_PER_BCH,
                duration_seconds,
            };
            assert_eq!(scheduled_fee(&basis, 1.0), fee);
        }
    }

    const NOW: i64 = 1_800_000_000;
    const WEEK: i64 = 604_800;

    /// The right to buy `satoshis`, or to sell them, that ends in so many seconds, and what it locks.
    fn option(
        is_call: bool,
        satoshis: i64,
        premium_satoshis: i64,
        seconds: i64,
    ) -> (OptionTerms, Assets) {
        let bitcoin = Assets {
            satoshis,
            token: None,
        };
        let dollars = Assets {
            satoshis: 2_000,
            token: Some(TokenAmount {
                category: "ab".repeat(32),
                amount: 40_000,
            }),
        };
        let (collateral, strike) = match is_call {
            true => (bitcoin, dollars),
            false => (dollars, bitcoin),
        };
        let terms = OptionTerms {
            writer_pubkey: String::new(),
            premium_satoshis,
            offer_end: NOW,
            expiry: NOW + seconds,
            strike,
            fee: None,
            early: None,
        };
        (terms, collateral)
    }

    #[test]
    fn an_option_costs_what_the_same_hedge_with_an_oracle_costs() {
        let config = FeeConfig::default();
        let at = |(terms, held): &(OptionTerms, Assets), seconds| {
            option_fee(&config, terms, held, None, NOW + seconds)
        };
        // A hedger brings 0.75 of a bitcoin and the long side 0.25, at $400.
        let hedge = FeeBasis {
            nominal_units: 30_000.0,
            start_price: 40_000,
            long_input: 25_000_000,
            collateral: SATS_PER_BCH,
            duration_seconds: WEEK,
        };
        let due = scheduled_fee(&hedge, 1.0) as i64;
        assert!((125_000..126_000).contains(&due), "{due}");
        for is_call in [true, false] {
            assert_eq!(at(&option(is_call, 100_000_000, 25_000_000, WEEK), 0), due);
        }
        assert_eq!(usual_long_fee(100_000_000, 25_000_000, WEEK), due);
        // What a writer accepts has room for ten minutes, and not for much more.
        let offer = option(true, 100_000_000, 25_000_000, WEEK);
        assert_eq!(most_option_fee(&offer.0, &offer.1, NOW), at(&offer, -600));
        assert!(at(&offer, -600) > due && at(&offer, -600) < due + 100);
        assert_eq!(at(&offer, WEEK), 0);
    }

    #[test]
    fn a_cheap_option_costs_a_tenth_of_its_premium_at_most() {
        let fee = |satoshis, premium| usual_long_fee(satoshis, premium, WEEK);
        assert_eq!(fee(100_000_000, 300_000), 30_000);
        // The least that an offer can name, and one satoshi less than that.
        assert_eq!(fee(100_000_000, 10_000), LEAST_FEE);
        assert_eq!(fee(100_000_000, 9_999), 0);
        // A premium above the size itself is no reason to fail.
        assert_eq!(fee(10_000, 20_000), 0);
    }

    #[test]
    fn settings_only_lower_the_fee_of_an_option() {
        let fee = |change: fn(&mut FeeConfig)| {
            let mut config = config_with(1);
            change(&mut config);
            premium_fee(&config, 100_000_000, 25_000_000, WEEK, None)
        };
        let usual = usual_long_fee(100_000_000, 25_000_000, WEEK);
        assert_eq!(fee(|_| ()), usual);
        assert_eq!(fee(|config| config.multiplier = 2.0), usual);
        assert_eq!(fee(|config| config.bps = 1_000), usual);
        assert!((usual / 2 - 1..=usual / 2 + 1).contains(&fee(|config| config.multiplier = 0.5)));
        assert_eq!(fee(|config| config.max_satoshis = 2_000), 2_000);
    }

    #[test]
    fn caps_hold_and_settings_are_read_strictly() {
        let basis = FeeBasis {
            nominal_units: 100_000.0,
            start_price: 40_000,
            long_input: 250_000_000,
            collateral: 500_000_000,
            duration_seconds: 86_400,
        };
        let mut config = config_with(1);
        let fee = total_fee(&config, &basis, None);
        assert!(fee > 10_000);
        config.max_satoshis = fee - 1;
        assert_eq!(total_fee(&config, &basis, None), fee - 1);
        config.max_satoshis = ANYHEDGE_DUST - 1;
        assert_eq!(total_fee(&config, &basis, None), 0);
        config.max_satoshis = 0;
        config.max_usd = 0.01;
        assert_eq!(total_fee(&config, &basis, Some(400.0)), 2_500);
        config.bps = 25;
        assert_eq!(total_fee(&config, &basis, None), 1_250_000);

        let settings = |name: &str| {
            Some(
                match name {
                    "OPTN_HEDGE_FEE_BPS" => "5000",
                    "OPTN_HEDGE_FEE_MULTIPLIER" => "11",
                    "OPTN_HEDGE_FEE_MAX_SATS" => "-5",
                    "OPTN_HEDGE_FEE_RECIPIENT_1" => ADDRESS_PLACEHOLDER,
                    "OPTN_HEDGE_FEE_RECIPIENT_2" => {
                        return Some(p2pkh_address("bchtest", &[1; 20]))
                    }
                    "OPTN_HEDGE_FEE_RECIPIENT_3" => {
                        return Some(p2pkh_address("bchtest", &[1; 20]))
                    }
                    _ => "",
                }
                .to_string(),
            )
        };
        let read = FeeConfig::from_settings(settings);
        assert_eq!((read.bps, read.multiplier), (1_000, 1.0));
        assert_eq!((read.max_satoshis, read.max_usd), (0, 0.0));
        assert_eq!(read.recipients.len(), 1);
    }
}
