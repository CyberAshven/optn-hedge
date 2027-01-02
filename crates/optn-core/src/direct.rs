// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! Offers with terms that their maker chose freely. The contract is made when
//! somebody takes one, at the oracle's newest price. Each side rebuilds it from
//! the terms it agreed to before it puts coins in.

use crate::address::{address_to_locking_bytecode, Network};
use crate::anyhedge::{create_contract, NewContract};
use crate::checks::{check_start, AgreedContract, FIXED_ALLOWANCE, MAX_FEE_BPS};
use crate::crypto::sha256;
use crate::draft::locking_bytecode_of_key;
use crate::economy::{economy_from_collateral, Economy, EconomyRequest};
use crate::fees::FeeConfig;
use crate::oracle::{Oracle, SignedPrice};
use crate::types::{Contract, Mode, Side};
use crate::{bail, Result};
use serde::{Deserialize, Serialize};

/// What the maker of an offer and its taker agree to. An offer has these fields.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectTerms {
    pub unit_code: String,
    pub maker_side: Side,
    pub mode: Mode,
    /// What the maker puts up.
    pub collateral_bch: f64,
    pub low_liquidation_price_multiplier: f64,
    pub high_liquidation_price_multiplier: f64,
    pub duration_in_seconds: i64,
    /// Part of the maker's collateral that the taker pays the maker.
    pub maker_premium_bps: i64,
}

impl DirectTerms {
    /// The contract that these terms give at `start_price`.
    pub fn economy(&self, oracle: &Oracle, start_price: i64) -> Economy {
        economy_from_collateral(&EconomyRequest {
            start_price: start_price as f64,
            mode: self.mode,
            side: self.maker_side,
            collateral_bch: self.collateral_bch,
            low_multiplier: self.low_liquidation_price_multiplier,
            high_multiplier: self.high_liquidation_price_multiplier,
            minimum_nominal_units: oracle.minimum_nominal_units as f64,
            maximum_nominal_units: oracle.maximum_nominal_units as f64,
        })
    }

    /// The most that `side` can end up paying into a contract that starts at `start_price`.
    pub fn cost_limit(&self, side: Side, oracle: &Oracle, start_price: i64) -> i128 {
        let economy = self.economy(oracle, start_price);
        let input = |side| match side {
            Side::Short => economy.short_input,
            Side::Long => economy.long_input,
        };
        let premium = input(self.maker_side) * i128::from(self.maker_premium_bps) / 10_000;
        let premium = if side == self.maker_side {
            -premium
        } else {
            premium
        };
        let fee = match side {
            Side::Short => {
                let at_start = economy.nominal_units_x_sats / economy.start_price;
                at_start * i128::from(MAX_FEE_BPS) / 10_000
            }
            Side::Long => 0,
        };
        input(side) + premium + fee + FIXED_ALLOWANCE
    }
}

/// What a maker signs to take an offer back.
pub fn cancel_offer_digest(offer_id: &str) -> [u8; 32] {
    sha256(format!("OPTN-HEDGE-CANCEL-OFFER:{offer_id}").as_bytes())
}

/// Checks that a contract is the one that `terms` give at a price the oracle
/// signed, that this price is recent and near `current_price`, and that the
/// contract pays out to the address of the signer's own key.
pub fn check_direct_contract(
    contract: &Contract,
    terms: &DirectTerms,
    side: Side,
    public_key: &str,
    oracle: &Oracle,
    current_price: i64,
    now_seconds: i64,
) -> Result<AgreedContract> {
    let start = check_start(
        contract,
        (side, public_key),
        oracle,
        current_price,
        now_seconds,
    )?;
    if oracle.unit_code != terms.unit_code {
        bail!("The contract is not in {}.", terms.unit_code);
    }
    let payout_address = match side {
        Side::Short => &contract.short_payout_address,
        Side::Long => &contract.long_payout_address,
    };
    if address_to_locking_bytecode(payout_address)? != locking_bytecode_of_key(public_key)? {
        bail!("The contract does not pay out to the address of your key.");
    }
    let agreed = create_contract(
        &NewContract {
            offer_id: contract.offer_id.clone(),
            unit_code: oracle.unit_code.clone(),
            oracle_public_key: oracle.public_key.clone(),
            attestation_scaling: oracle.attestation_scaling,
            mode: terms.mode,
            maker_side: terms.maker_side,
            short_payout_address: contract.short_payout_address.clone(),
            long_payout_address: contract.long_payout_address.clone(),
            short_public_key: contract.short_mutual_redeem_public_key.clone(),
            long_public_key: contract.long_mutual_redeem_public_key.clone(),
            enable_mutual_redemption: true,
            nominal_units: terms.economy(oracle, start.price).nominal_units,
            start: SignedPrice {
                message_hex: contract.starting_oracle_message.clone(),
                signature_hex: contract.starting_oracle_signature.clone(),
            },
            maturity_timestamp: start.timestamp + terms.duration_in_seconds,
            low_multiplier: terms.low_liquidation_price_multiplier,
            high_multiplier: terms.high_liquidation_price_multiplier,
            maker_premium_bps: terms.maker_premium_bps,
            premium_satoshis: None,
            bch_usd_price: None,
        },
        &FeeConfig::default(),
        // Only the script counts below, and it is the same on every network.
        Network::Mainnet,
        0,
    )?;
    if address_to_locking_bytecode(&agreed.contract_address)?
        != address_to_locking_bytecode(&contract.contract_address)?
    {
        bail!("The contract does not have the terms of the offer.");
    }
    Ok(AgreedContract {
        start,
        payout_sats: agreed.payout_sats.into(),
        cost_limit: terms.cost_limit(side, oracle, start.price),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checks::{check_prepared_funding, CheckedFunding, OwnCoins};
    use crate::crypto::Key;
    use crate::funding::plan_funding;
    use crate::offer::Coin;
    use crate::oracle::public_oracles;
    use crate::oracle::tests::signed_price;
    use crate::types::{FundingInput, FundingSide};

    const NOW: i64 = 1_800_000_000;
    const PRICE: i32 = 40_000;

    fn key(byte: u8) -> Key {
        Key::from_secret(&[byte; 32]).unwrap()
    }

    fn address(key: &Key) -> String {
        let script = key.p2pkh_locking_bytecode();
        crate::address::locking_bytecode_to_address("bchtest", &script).unwrap()
    }

    fn oracle() -> Oracle {
        Oracle {
            public_key: key(1).public_key_hex(),
            ..public_oracles().remove(0)
        }
    }

    /// The maker protects half a BCH against a fall of 25% for a week, and pays 1% for it.
    fn terms() -> DirectTerms {
        DirectTerms {
            unit_code: "USD".into(),
            maker_side: Side::Short,
            mode: Mode::Hedge,
            collateral_bch: 0.5,
            low_liquidation_price_multiplier: 0.75,
            high_liquidation_price_multiplier: 10.0,
            duration_in_seconds: 7 * 86_400,
            maker_premium_bps: -100,
        }
    }

    /// The contract that a server makes of `terms` for the keys 2 (short) and 3 (long).
    fn contract(terms: &DirectTerms) -> Contract {
        let (short, long) = (key(2), key(3));
        let new = NewContract {
            offer_id: "optn_1".into(),
            unit_code: "USD".into(),
            oracle_public_key: oracle().public_key,
            attestation_scaling: 100,
            mode: terms.mode,
            maker_side: terms.maker_side,
            short_payout_address: address(&short),
            long_payout_address: address(&long),
            short_public_key: short.public_key_hex(),
            long_public_key: long.public_key_hex(),
            enable_mutual_redemption: true,
            nominal_units: terms.economy(&oracle(), PRICE.into()).nominal_units,
            start: signed_price(&key(1), NOW, 5, PRICE),
            maturity_timestamp: NOW + terms.duration_in_seconds,
            low_multiplier: terms.low_liquidation_price_multiplier,
            high_multiplier: terms.high_liquidation_price_multiplier,
            maker_premium_bps: terms.maker_premium_bps,
            premium_satoshis: None,
            bch_usd_price: Some(400.0),
        };
        create_contract(&new, &FeeConfig::default(), Network::Chipnet, 1).unwrap()
    }

    fn check(contract: &Contract, terms: &DirectTerms, side: Side) -> Result<AgreedContract> {
        let own = match side {
            Side::Short => key(2),
            Side::Long => key(3),
        };
        let own = own.public_key_hex();
        check_direct_contract(contract, terms, side, &own, &oracle(), PRICE.into(), NOW)
    }

    /// The funding transaction from one coin of each side, checked by `side`.
    fn funding(contract: &Contract, terms: &DirectTerms, side: Side) -> Result<CheckedFunding> {
        let parties = [(key(2), 9u8), (key(3), 10)].map(|(owner, byte)| {
            let coin = Coin {
                txid: hex::encode([byte; 32]),
                vout: 0,
                satoshis: 300_000_000,
                locking_bytecode: owner.p2pkh_locking_bytecode(),
            };
            let party = FundingSide {
                inputs: vec![FundingInput {
                    txid: coin.txid.clone(),
                    vout: coin.vout,
                    satoshis: coin.satoshis,
                    locking_bytecode_hex: hex::encode(&coin.locking_bytecode),
                }],
                change_address: address(&owner),
                submitted_at_ms: 0,
                signed: false,
                signed_transaction_hex: None,
            };
            (coin, party)
        });
        let from_short = match contract.taker_side {
            Side::Short => contract.maker_premium_satoshis,
            Side::Long => -contract.maker_premium_satoshis,
        };
        let plan = plan_funding(contract, from_short, &parties[0].1, &parties[1].1).unwrap();
        let (coin, party) = &parties[usize::from(side == Side::Long)];
        let own = OwnCoins {
            coins: std::slice::from_ref(coin),
            change_address: &party.change_address,
        };
        let agreed = check(contract, terms, side)?;
        check_prepared_funding(contract, &plan.unsigned_hex(), &agreed, &own)
    }

    #[test]
    fn both_sides_find_the_contract_they_agreed_to() {
        for (maker_side, mode, premium) in [
            (Side::Short, Mode::Hedge, -100),
            (Side::Long, Mode::Long, 100),
            (Side::Long, Mode::Short, 0),
        ] {
            let terms = DirectTerms {
                maker_side,
                mode,
                maker_premium_bps: premium,
                ..terms()
            };
            let contract = contract(&terms);
            let nominal = contract.nominal_units_x_sats_per_bch / i64::from(PRICE);
            for side in [Side::Short, Side::Long] {
                let agreed = check(&contract, &terms, side).unwrap();
                assert_eq!(agreed.payout_sats, i128::from(contract.payout_sats));
                let paid = funding(&contract, &terms, side).unwrap().pays;
                let input = match side {
                    Side::Short => contract.short_input_satoshis,
                    Side::Long => contract.long_input_satoshis,
                };
                let premium = i128::from(contract.maker_premium_satoshis);
                let due = if side == maker_side {
                    -premium
                } else {
                    premium
                } + i128::from(input);
                assert!((due..=agreed.cost_limit).contains(&paid), "{side:?} {paid}");
                // Beyond what is due there is only room for the fees.
                let room = FIXED_ALLOWANCE + i128::from(nominal / 100);
                assert!(agreed.cost_limit - due <= room, "{side:?}");
            }
        }
    }

    #[test]
    fn a_contract_with_other_terms_is_refused() {
        let agreed_to = terms();
        let changes: [fn(&mut DirectTerms); 7] = [
            |t| t.collateral_bch += 0.01,
            |t| t.low_liquidation_price_multiplier = 0.76,
            |t| t.high_liquidation_price_multiplier = 9.0,
            |t| t.duration_in_seconds += 1,
            |t| t.mode = Mode::Long,
            |t| t.maker_side = Side::Long,
            |t| t.unit_code = "EUR".into(),
        ];
        let good = contract(&agreed_to);
        for change in changes {
            let mut other = agreed_to.clone();
            change(&mut other);
            assert!(check(&good, &other, Side::Short).is_err(), "{other:?}");
        }
        // The premium is not in the script. It shows in what the funding costs.
        let mut dear = agreed_to.clone();
        dear.maker_premium_bps = -500;
        assert!(check(&contract(&dear), &agreed_to, Side::Short).is_ok());
        assert!(funding(&contract(&dear), &agreed_to, Side::Short).is_err());
        assert!(funding(&contract(&dear), &dear, Side::Short).is_ok());
    }

    #[test]
    fn a_contract_for_somebody_else_or_at_another_price_is_refused() {
        let (terms, good) = (terms(), contract(&terms()));
        let own = key(2).public_key_hex();
        let at = |contract: &Contract, key: &str, price: i64, now: i64| {
            check_direct_contract(contract, &terms, Side::Short, key, &oracle(), price, now)
        };
        assert!(at(&good, &own, PRICE.into(), NOW).is_ok());
        assert!(at(&good, &key(4).public_key_hex(), PRICE.into(), NOW).is_err());
        assert!(at(&good, &own, 39_604, NOW).is_ok());
        assert!(at(&good, &own, 39_603, NOW).is_err());
        assert!(at(&good, &own, PRICE.into(), NOW + 3_600).is_ok());
        assert!(at(&good, &own, PRICE.into(), NOW + 3_601).is_err());
        let mut elsewhere = good.clone();
        elsewhere.short_payout_address = address(&key(4));
        assert!(at(&elsewhere, &own, PRICE.into(), NOW).is_err());
        let mut forged = good.clone();
        forged.starting_oracle_signature = signed_price(&key(4), NOW, 5, PRICE).signature_hex;
        assert!(at(&forged, &own, PRICE.into(), NOW).is_err());
    }
}
