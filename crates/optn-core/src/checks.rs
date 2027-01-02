// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! Checks of transactions a server prepared, made by the side that signs.
//!
//! For on-chain offers each check rebuilds the transaction from what the
//! signer asked for and what the server claims, and returns the local copy
//! only if it is identical, so a signer never signs bytes it did not compute.
//! A new offer needs no check: build it with
//! [`build_offer_terms`](crate::offer_series::build_offer_terms) and
//! [`build_offer_funding`](crate::offer::build_offer_funding) from a price that
//! passed [`check_signed_price`]. Matched orders are checked against the order
//! the signer itself signed.

use crate::address::{address_to_locking_bytecode, locking_bytecode_to_address};
use crate::anyhedge::Parameters;
use crate::crypto::verify_digest_signature;
use crate::mutual_close::{plan_mutual_close, ClosePlan};
use crate::offer::{
    build_fill, decode_offer_spend, hedge_amounts, hedge_redeem_script, legs_for_take,
    offer_input_index, taker_side, Coin, FillLeg, FillPlan, FillRequest, HedgeAmounts, OfferSpend,
    OfferTerms, Party,
};
use crate::offer_series::{offer_shape_for_series, OnchainOffer};
use crate::oracle::{
    check_signed_price, check_signed_price_age, Oracle, PriceMessage, SignedPrice,
};
use crate::script::p2sh32_locking_bytecode;
use crate::series::{parse_series_id, Side};
use crate::tx::{Transaction, TxOutput};
use crate::types::{Contract, MutualClose};
use crate::{bail, Error, Result};
use optn_match::order_signing_digest;
use optn_match::types::Order;
use std::collections::BTreeSet;

/// Highest settlement fee a signer accepts, of the nominal value. The longest contracts cost 0.83%.
pub const MAX_FEE_BPS: i64 = 100;
/// Miner fees, contract dust, payout miner fee and change too small to send back.
pub(crate) const FIXED_ALLOWANCE: i128 = 4_600;
/// A contract whose start price is further than this from the current one is refused.
const MAX_PRICE_MOVE_BPS: i128 = 100;

/// `current` is the oracle price the signer sees, best one that passed [`check_signed_price`].
fn check_price_move(start_price: i64, current: i64) -> Result<()> {
    let (start, current) = (i128::from(start_price), i128::from(current));
    if current <= 0 || (start - current).abs() * 10_000 > current * MAX_PRICE_MOVE_BPS {
        bail!("The contract would start at a price more than 1% away from the current one; try again.");
    }
    Ok(())
}

/// The most `side` can end up paying into a contract of `amounts` when the
/// premium is `premium_bps`, which the short side pays to the long side.
pub fn cost_limit(side: Side, amounts: &HedgeAmounts, premium_bps: i64, max_fee_bps: i64) -> i128 {
    let premium = amounts.sats_at_start * i128::from(premium_bps) / 10_000;
    FIXED_ALLOWANCE
        + match side {
            Side::Short => {
                amounts.short_input
                    + premium
                    + amounts.sats_at_start * i128::from(max_fee_bps) / 10_000
            }
            Side::Long => amounts.long_input - premium,
        }
}

/// The most a taker can end up paying to fill `lots` of an offer at `start_price`.
pub fn take_cost_limit(terms: &OfferTerms, start_price: i64, lots: i64, max_fee_bps: i64) -> i128 {
    let amounts = terms.amounts(start_price, lots);
    cost_limit(
        taker_side(terms),
        &amounts,
        terms.limit_premium_bps,
        max_fee_bps,
    )
}

fn check_series(terms: &OfferTerms, series_id: &str, oracle: &Oracle) -> Result<()> {
    if terms.shape != offer_shape_for_series(&parse_series_id(series_id)?, oracle) {
        bail!("The offer does not have the terms of {series_id}.");
    }
    Ok(())
}

fn check_same(local: &Transaction, prepared_hex: &str) -> Result<()> {
    if local.encode_hex() != prepared_hex {
        bail!("The server prepared a different transaction than requested; nothing was signed.");
    }
    Ok(())
}

fn read_prepared(transaction_hex: &str) -> Result<Transaction> {
    Transaction::decode_hex(transaction_hex).map_err(|error| {
        Error::new(format!(
            "The server sent an unreadable transaction: {error}"
        ))
    })
}

/// For somebody who wants an offer that another one has taken, at least in part, or its owner has cancelled.
pub const OFFER_HAS_CHANGED: &str =
    "Somebody was faster, and this offer has changed. Look at what is left and try again.";

/// The start price and coins of a take, as the taker sees them.
#[derive(Debug, Clone, Copy)]
pub struct TakeCheck<'a> {
    pub offer: &'a OnchainOffer,
    pub unsigned_transaction_hex: &'a str,
    pub taker_public_key: &'a str,
    pub lots: i64,
    pub coins: &'a [Coin],
    pub change_address: &'a str,
    pub oracle: &'a Oracle,
    /// Oracle price the taker sees, in oracle units.
    pub current_price: i64,
    pub max_fee_bps: i64,
    pub now_seconds: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckedTake {
    pub plan: FillPlan,
    /// Everything the taker's coins pay, miner fees included.
    pub taker_pays: i128,
    /// Settlement fee outputs, paid by the short side.
    pub fee_satoshis: i128,
    pub contract_address: String,
}

/// The transaction that fills `offer` against the taker's own coins, on the terms the offer shows.
pub fn check_prepared_take(check: &TakeCheck) -> Result<CheckedTake> {
    let (terms, lots) = (&check.offer.terms, check.lots);
    check_series(terms, &check.offer.series_id, check.oracle)?;
    let transaction = read_prepared(check.unsigned_transaction_hex)?;
    let input = transaction.inputs.get(offer_input_index(terms.side));
    let spend = input.map(|input| decode_offer_spend(&input.unlocking_bytecode));
    let Some(Ok(OfferSpend::Fill { start, .. })) = spend else {
        bail!("The server prepared something other than a fill.");
    };
    let coin = check.offer.coin();
    let known = format!("{}:{}", coin.txid, coin.vout);
    if input.is_none_or(|input| input.outpoint() != known) {
        bail!("{OFFER_HAS_CHANGED}");
    }

    // Fee outputs are the server's choice; they are whatever is neither the
    // contract nor either side's change.
    let change = address_to_locking_bytecode(check.change_address)?;
    let mut own = vec![change.clone(), terms.owner_locking_bytecode()?];
    own.extend(
        transaction
            .outputs
            .first()
            .map(|output| output.locking_field.clone()),
    );
    let rest = OfferTerms {
        lots: (terms.lots - lots).max(1),
        ..terms.clone()
    };
    own.push(rest.locking_bytecode()?);
    let fee_outputs: Vec<TxOutput> = transaction
        .outputs
        .into_iter()
        .filter(|output| !own.contains(&output.locking_field))
        .collect();
    let fee_satoshis = fee_outputs.iter().map(TxOutput::sats).sum();

    let taker = FillLeg::Coins {
        party: Party::from_public_key(check.taker_public_key)?,
        coins: check.coins,
        change_locking_bytecode: change,
    };
    let (short, long) = legs_for_take(terms, &coin, taker);
    let plan = build_fill(FillRequest {
        shape: &terms.shape,
        short,
        long,
        start: &start,
        lots,
        premium_bps: terms.limit_premium_bps,
        fee_outputs,
    })?;
    check_same(&plan.unsigned.transaction, check.unsigned_transaction_hex)?;
    // The covenant checks this signature too, but only if the offer really is
    // one: the signer cannot see that.
    check_signed_price(&start, &check.oracle.public_key, check.now_seconds)?;
    check_price_move(plan.start.price, check.current_price)?;
    let taker_pays = plan.pays(taker_side(terms));
    let limit = take_cost_limit(terms, plan.start.price, lots, check.max_fee_bps);
    if taker_pays > limit {
        bail!("The take costs {taker_pays} sats; at most {limit} is right.");
    }
    let prefix = check.change_address.split(':').next().unwrap_or_default();
    let contract_address =
        locking_bytecode_to_address(prefix, &p2sh32_locking_bytecode(&plan.hedge_script))?;
    Ok(CheckedTake {
        plan,
        taker_pays,
        fee_satoshis,
        contract_address,
    })
}

/// Oldest start price of a matched order. People need time to name their coins
/// and to sign, so the limit is wide; the price also has to be near the current one.
pub const MAX_MATCHED_PRICE_AGE_SECONDS: i64 = 3_600;

/// The order a signer placed, as it signed it.
#[derive(Debug, Clone, Copy)]
pub struct OwnOrder<'a> {
    pub series_id: &'a str,
    pub side: Side,
    pub public_key: &'a str,
    pub lots: i64,
    pub limit_premium_bps: i64,
}

impl OwnOrder<'_> {
    /// The terms of an order a server returned, once the signer's own signature
    /// on it proves that they are what it signed.
    pub fn from_signed<'a>(order: &'a Order, public_key: &str) -> Result<OwnOrder<'a>> {
        let digest = order_signing_digest(order);
        if order.trader_pubkey != public_key
            || !verify_digest_signature(&digest, public_key, &order.signature)
        {
            bail!("The order {} is not one you signed.", order.id);
        }
        Ok(OwnOrder {
            series_id: &order.series_id,
            side: order.side,
            public_key: &order.trader_pubkey,
            lots: i64::try_from(order.lots).map_err(|_| Error::new("The order is too large."))?,
            limit_premium_bps: order.limit_premium_bps.into(),
        })
    }
}

/// A contract that has the terms its signer agreed to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgreedContract {
    pub start: PriceMessage,
    /// What it holds for its two sides together.
    pub payout_sats: i128,
    /// The most that the signer can end up paying for it, miner fees included.
    pub cost_limit: i128,
}

/// Checks that a contract has the key of `own` on their side and starts at a price
/// that the oracle signed, that is recent and that is near `current_price`.
pub(crate) fn check_start(
    contract: &Contract,
    own: (Side, &str),
    oracle: &Oracle,
    current_price: i64,
    now_seconds: i64,
) -> Result<PriceMessage> {
    let (side, public_key) = own;
    if contract.public_key(side) != public_key {
        bail!(
            "The contract does not have your key on the {} side.",
            side.as_str()
        );
    }
    let signed = SignedPrice {
        message_hex: contract.starting_oracle_message.clone(),
        signature_hex: contract.starting_oracle_signature.clone(),
    };
    let start = check_signed_price_age(
        &signed,
        &oracle.public_key,
        now_seconds,
        MAX_MATCHED_PRICE_AGE_SECONDS,
    )?;
    check_price_move(start.price, current_price)?;
    Ok(start)
}

/// Checks that a contract the matcher made out of `order` has the terms of its
/// series, starts at a price the oracle signed that is recent and near
/// `current_price`, is no larger than the order and pays out to the signer's
/// own key.
pub fn check_matched_contract(
    contract: &Contract,
    order: &OwnOrder,
    oracle: &Oracle,
    current_price: i64,
    now_seconds: i64,
) -> Result<AgreedContract> {
    let own = (order.side, order.public_key);
    let start = check_start(contract, own, oracle, current_price, now_seconds)?;
    let shape = offer_shape_for_series(&parse_series_id(order.series_id)?, oracle);
    let lots = contract.nominal_units / shape.nominal_units_per_lot as f64;
    if lots.fract() != 0.0 || !(1.0..=order.lots as f64).contains(&lots) {
        bail!(
            "The contract is for {lots} lots; you ordered {}.",
            order.lots
        );
    }
    let amounts = hedge_amounts(&shape, start.price, lots as i64);
    let script = hedge_redeem_script(
        &shape,
        &amounts,
        start.timestamp,
        &Party::from_public_key(contract.public_key(Side::Short))?,
        &Party::from_public_key(contract.public_key(Side::Long))?,
    )?;
    if address_to_locking_bytecode(&contract.contract_address)? != p2sh32_locking_bytecode(&script)
    {
        bail!(
            "The contract does not have the terms of {}.",
            order.series_id
        );
    }
    Ok(AgreedContract {
        start,
        payout_sats: amounts.payout_sats,
        cost_limit: cost_limit(order.side, &amounts, order.limit_premium_bps, MAX_FEE_BPS),
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckedFunding {
    pub transaction: Transaction,
    /// Everything the signer's coins pay, miner fees included.
    pub pays: i128,
}

/// The coins a signer committed to a contract and where its change goes.
#[derive(Debug, Clone, Copy)]
pub struct OwnCoins<'a> {
    pub coins: &'a [Coin],
    pub change_address: &'a str,
}

/// Checks a two-party funding transaction before one side signs it: `contract`,
/// which passed as `agreed`, gets its full amount, and the signer pays no more
/// than it agreed to.
pub fn check_prepared_funding(
    contract: &Contract,
    unsigned_transaction_hex: &str,
    agreed: &AgreedContract,
    own: &OwnCoins,
) -> Result<CheckedFunding> {
    let transaction = read_prepared(unsigned_transaction_hex)?;

    // The other half of the contract's coins may only be promised, so the
    // contract output itself has to be right: a transaction without the other
    // side's coins is not valid.
    let locking = address_to_locking_bytecode(&contract.contract_address)?;
    let held: i128 = transaction
        .outputs
        .iter()
        .filter(|output| output.locking_field == locking)
        .map(TxOutput::sats)
        .sum();
    let needed =
        agreed.payout_sats + crate::ANYHEDGE_DUST + Parameters::of(contract)?.payout_miner_fee();
    if held != needed {
        bail!("The transaction puts {held} sats into the contract instead of {needed}.");
    }

    let mut wanted: BTreeSet<String> = own.coins.iter().map(Coin::outpoint).collect();
    if wanted.is_empty() || wanted.len() != own.coins.len() {
        bail!("Funding a contract needs at least one coin, each named once.");
    }
    for input in &transaction.inputs {
        wanted.remove(&input.outpoint());
    }
    if let Some(missing) = wanted.first() {
        bail!("The transaction does not spend your coin {missing}.");
    }
    let spent: i128 = own.coins.iter().map(|coin| i128::from(coin.satoshis)).sum();
    let change = address_to_locking_bytecode(own.change_address)?;
    let returned: i128 = transaction
        .outputs
        .iter()
        .filter(|output| output.locking_field == change)
        .map(TxOutput::sats)
        .sum();
    let pays = spent - returned;
    let limit = agreed.cost_limit;
    if pays > limit {
        bail!("The contract costs you {pays} sats; at most {limit} is right.");
    }
    Ok(CheckedFunding { transaction, pays })
}

/// Rebuilds the early close the server proposes. The caller shows
/// [`ClosePlan::payouts`] and signs only the returned plan. The contract coin
/// need not be checked: a signature for a wrong amount is worthless.
pub fn check_prepared_close(
    contract: &Contract,
    close: &MutualClose,
    own_public_key: &str,
) -> Result<ClosePlan> {
    if ![Side::Short, Side::Long]
        .iter()
        .any(|&side| contract.public_key(side) == own_public_key)
    {
        bail!("Your key is not one of the contract's.");
    }
    let plan = plan_mutual_close(contract, close.kind, close.settlement_price)?;
    check_same(&plan.unsigned.transaction, &close.unsigned_transaction_hex)?;
    Ok(plan)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::address::Network;
    use crate::anyhedge::{create_contract, NewContract};
    use crate::crypto::Key;
    use crate::fees::FeeConfig;
    use crate::funding::plan_funding;
    use crate::offer::{build_offer_cancel, OfferCoin};
    use crate::offer_series::{build_offer_terms, OfferTermsRequest, OnchainOfferStatus};
    use crate::oracle::public_oracles;
    use crate::oracle::tests::signed_price;
    use crate::types::{FundingInput, FundingSide, Mode, MutualCloseKind, PerSide, SessionStatus};

    const NOW: i64 = 1_800_000_000;
    const SERIES: &str = "USD-LONG_4X-7D";
    const PRICE: i32 = 40_000;

    fn key(byte: u8) -> Key {
        Key::from_secret(&[byte; 32]).unwrap()
    }

    fn own_address(key: &Key) -> String {
        locking_bytecode_to_address("bchtest", &key.p2pkh_locking_bytecode()).unwrap()
    }

    fn oracle() -> Oracle {
        Oracle {
            public_key: key(1).public_key_hex(),
            ..public_oracles().remove(0)
        }
    }

    fn coin(owner: &Key, byte: u8, satoshis: i64) -> Coin {
        Coin {
            txid: hex::encode([byte; 32]),
            vout: 0,
            satoshis,
            locking_bytecode: owner.p2pkh_locking_bytecode(),
        }
    }

    fn offer(side: Side) -> OnchainOffer {
        let shape = offer_shape_for_series(&parse_series_id(SERIES).unwrap(), &oracle());
        let terms = build_offer_terms(&OfferTermsRequest {
            shape: &shape,
            side,
            owner_pubkey: &key(5).public_key_hex(),
            lots: 10,
            min_fill_lots: None,
            limit_premium_bps: 25,
            reference_price: PRICE.into(),
            price_range_bps: 500,
            now_seconds: NOW,
            valid_for_seconds: 3_600,
            fee_bps: 60,
        })
        .unwrap();
        OnchainOffer {
            id: format!("{}:0", hex::encode([7; 32])),
            series_id: SERIES.into(),
            original_lots: 10,
            status: OnchainOfferStatus::Open,
            txid: hex::encode([7; 32]),
            vout: 0,
            satoshis: terms.required_satoshis() as i64,
            address: String::new(),
            seq: 1,
            created_at_ms: NOW * 1_000,
            fills: Vec::new(),
            closed_txid: None,
            terms,
        }
    }

    /// The fill an honest server prepares, starting at `start`.
    fn prepare(offer: &OnchainOffer, start: &SignedPrice, coins: &[Coin], fee: i64) -> String {
        let taker = key(6);
        let coin: OfferCoin = offer.coin();
        let leg = FillLeg::Coins {
            party: Party::from_public_key(&taker.public_key_hex()).unwrap(),
            coins,
            change_locking_bytecode: taker.p2pkh_locking_bytecode(),
        };
        let (short, long) = legs_for_take(&offer.terms, &coin, leg);
        let fee_output = TxOutput::new(fee, key(8).p2pkh_locking_bytecode()).unwrap();
        let plan = build_fill(FillRequest {
            shape: &offer.terms.shape,
            short,
            long,
            start,
            lots: 4,
            premium_bps: 25,
            fee_outputs: vec![fee_output],
        })
        .unwrap();
        plan.unsigned.transaction.encode_hex()
    }

    fn check(offer: &OnchainOffer, hex: &str, coins: &[Coin], price: i64) -> Result<CheckedTake> {
        let taker = key(6);
        check_prepared_take(&TakeCheck {
            offer,
            unsigned_transaction_hex: hex,
            taker_public_key: &taker.public_key_hex(),
            lots: 4,
            coins,
            change_address: &own_address(&taker),
            oracle: &oracle(),
            current_price: price,
            max_fee_bps: MAX_FEE_BPS,
            now_seconds: NOW + 30,
        })
    }

    #[test]
    fn an_honest_take_passes_on_both_sides() {
        let start = signed_price(&key(1), NOW, 5, PRICE);
        for side in [Side::Short, Side::Long] {
            let offer = offer(side);
            let coins = [coin(&key(6), 9, 20_000_000)];
            let hex = prepare(&offer, &start, &coins, 20_000);
            let checked = check(&offer, &hex, &coins, PRICE.into()).unwrap();
            assert_eq!(checked.fee_satoshis, 20_000);
            assert!(checked.contract_address.starts_with("bchtest:p"));
            let amounts = offer.terms.amounts(PRICE.into(), 4);
            let premium = amounts.sats_at_start * 25 / 10_000;
            let due = match taker_side(&offer.terms) {
                Side::Short => amounts.short_input + premium + 20_000,
                Side::Long => amounts.long_input - premium,
            };
            assert!((due..due + 2_600).contains(&checked.taker_pays));
        }
    }

    #[test]
    fn a_take_is_refused_when_anything_is_not_as_shown() {
        let start = signed_price(&key(1), NOW, 5, PRICE);
        let offer = offer(Side::Long);
        let coins = [coin(&key(6), 9, 20_000_000)];
        let good = prepare(&offer, &start, &coins, 20_000);
        let refused = |hex: &str, price: i64| check(&offer, hex, &coins, price).unwrap_err();

        // The current price may be 1% away, not more.
        assert!(check(&offer, &good, &coins, 39_604).is_ok());
        assert!(refused(&good, 39_603).to_string().contains("1% away"));
        // A fee above 1% of 4 lots (10,000,000 sats at the start) goes over the limit.
        let dear = prepare(&offer, &start, &coins, 104_600);
        assert!(refused(&dear, PRICE.into()).to_string().contains("at most"));
        // Not the oracle's signature: only the signer can tell when the offer is no covenant.
        let forged = signed_price(&key(2), NOW, 5, PRICE);
        let mut unsigned = Transaction::decode_hex(&good).unwrap();
        let input = &mut unsigned.inputs[1].unlocking_bytecode;
        let position = input
            .windows(64)
            .position(|part| hex::encode(part) == start.signature_hex)
            .unwrap();
        input[position..position + 64]
            .copy_from_slice(&hex::decode(&forged.signature_hex).unwrap());
        assert!(check(&offer, &unsigned.encode_hex(), &coins, PRICE.into()).is_err());
        // Somebody took three lots since the taker looked.
        let mut left = offer.clone();
        left.txid = hex::encode([8; 32]);
        left.terms.lots = 7;
        left.satoshis = left.terms.required_satoshis() as i64;
        let newer = prepare(&left, &start, &coins, 20_000);
        assert_eq!(refused(&newer, PRICE.into()).to_string(), OFFER_HAS_CHANGED);
        // One satoshi less change than the terms give.
        let mut skimmed = Transaction::decode_hex(&good).unwrap();
        skimmed.outputs[1].value -= 1;
        let error = refused(&skimmed.encode_hex(), PRICE.into());
        assert!(error.to_string().contains("different transaction"));
        // The offer's own terms are not those of its series.
        let mut other = offer.clone();
        other.series_id = "USD-LONG_2X-7D".into();
        assert!(check(&other, &good, &coins, PRICE.into()).is_err());
        // A cancel is not a fill.
        let cancel = build_offer_cancel(&offer.terms, &offer.coin()).unwrap();
        let hex = cancel.transaction.encode_hex();
        assert!(refused(&hex, PRICE.into())
            .to_string()
            .contains("other than a fill"));
    }

    /// A matched contract at `price` with its funding transaction.
    struct Matched {
        contract: Contract,
        short: Key,
        coins: Vec<Coin>,
        hex: String,
    }

    fn party(owner: &Key, coin: &Coin) -> FundingSide {
        FundingSide {
            inputs: vec![FundingInput {
                txid: coin.txid.clone(),
                vout: coin.vout,
                satoshis: coin.satoshis,
                locking_bytecode_hex: hex::encode(&coin.locking_bytecode),
            }],
            change_address: own_address(owner),
            submitted_at_ms: 0,
            signed: false,
            signed_transaction_hex: None,
        }
    }

    fn matched(high_multiplier: f64, premium_bps: i64) -> Matched {
        let (short, long) = (key(2), key(3));
        let nominal_x_sats = 4_000 * crate::SATS_PER_BCH;
        let premium =
            crate::series::premium_satoshis(nominal_x_sats, PRICE.into(), premium_bps) as i64;
        let terms = NewContract {
            offer_id: "test".into(),
            unit_code: "USD".into(),
            oracle_public_key: oracle().public_key,
            attestation_scaling: 100,
            mode: Mode::Long,
            maker_side: Side::Short,
            short_payout_address: own_address(&short),
            long_payout_address: own_address(&long),
            short_public_key: short.public_key_hex(),
            long_public_key: long.public_key_hex(),
            enable_mutual_redemption: true,
            nominal_units: 4_000.0,
            start: signed_price(&key(1), NOW, 5, PRICE),
            maturity_timestamp: NOW + 7 * 86_400,
            low_multiplier: 0.75,
            high_multiplier,
            maker_premium_bps: premium_bps,
            premium_satoshis: Some(premium),
            bch_usd_price: None,
        };
        let contract = create_contract(&terms, &FeeConfig::default(), Network::Chipnet, 1).unwrap();
        let coins = vec![coin(&short, 9, 20_000_000)];
        let other = coin(&long, 10, 20_000_000);
        let plan = plan_funding(
            &contract,
            premium,
            &party(&short, &coins[0]),
            &party(&long, &other),
        )
        .unwrap();
        Matched {
            hex: plan.unsigned_hex(),
            contract,
            short,
            coins,
        }
    }

    impl Matched {
        fn check(&self, hex: &str, order: &OwnOrder, now: i64) -> Result<CheckedFunding> {
            let own = OwnCoins {
                coins: &self.coins,
                change_address: &own_address(&self.short),
            };
            self.check_at(hex, order, &own, PRICE.into(), now)
        }

        fn check_at(
            &self,
            hex: &str,
            order: &OwnOrder,
            own: &OwnCoins,
            current: i64,
            now: i64,
        ) -> Result<CheckedFunding> {
            let contract = &self.contract;
            let agreed = check_matched_contract(contract, order, &oracle(), current, now)?;
            check_prepared_funding(contract, hex, &agreed, own)
        }
    }

    #[test]
    fn a_matched_order_is_signed_only_on_its_own_terms() {
        let good = matched(10.0, 25);
        let public_key = good.short.public_key_hex();
        let order = OwnOrder {
            series_id: SERIES,
            side: Side::Short,
            public_key: &public_key,
            lots: 4,
            limit_premium_bps: 25,
        };
        assert!(good.check(&good.hex, &order, NOW + 3_600).is_ok());
        assert!(good.check(&good.hex, &order, NOW + 3_601).is_err());
        let own = OwnCoins {
            coins: &good.coins,
            change_address: &own_address(&good.short),
        };
        for (current, near) in [
            (39_603, false),
            (39_604, true),
            (40_404, true),
            (40_405, false),
            (0, false),
        ] {
            let result = good.check_at(&good.hex, &order, &own, current, NOW);
            assert_eq!(result.is_ok(), near, "current price {current}");
        }

        let with = |change: &dyn Fn(&mut OwnOrder)| {
            let mut order = order;
            change(&mut order);
            good.check(&good.hex, &order, NOW)
        };
        assert!(with(&|o| o.lots = 3).is_err());
        assert!(with(&|o| o.lots = 5).is_ok());
        assert!(with(&|o| o.series_id = "USD-LONG_4X-1D").is_err());
        assert!(with(&|o| o.side = Side::Long).is_err());
        // 10,000,000 sats at the start: 1% for the fee and 4,600 sats hide a
        // premium up to 1.046% above the limit, never more.
        assert!(with(&|o| o.limit_premium_bps = 25 - 110).is_err());

        // Not signed by the oracle, or other liquidation prices than the series has.
        let mut forged = matched(10.0, 25);
        forged.contract.starting_oracle_signature =
            signed_price(&key(4), NOW, 5, PRICE).signature_hex;
        assert!(forged.check(&forged.hex, &order, NOW).is_err());
        let reshaped = matched(9.0, 25);
        assert!(reshaped.check(&reshaped.hex, &order, NOW).is_err());
        let dear = matched(10.0, 25 + 110);
        assert!(dear.check(&dear.hex, &order, NOW).is_err());
    }

    #[test]
    fn an_order_counts_only_with_the_signers_own_signature() {
        let mut order = Order {
            id: "o-1".into(),
            series_id: SERIES.into(),
            side: Side::Short,
            lots: 4,
            limit_premium_bps: 25,
            trader_pubkey: key(2).public_key_hex(),
            received_at_ms: 7,
            seq: 9,
            funding_outpoints: vec![format!("{}:0", hex::encode([9; 32]))],
            signature: String::new(),
        };
        let digest = order_signing_digest(&order);
        order.signature = hex::encode(key(2).sign_digest_der(&digest));
        let own = key(2).public_key_hex();
        let terms = OwnOrder::from_signed(&order, &own).unwrap();
        assert_eq!((terms.lots, terms.limit_premium_bps), (4, 25));
        assert!(OwnOrder::from_signed(&order, &key(3).public_key_hex()).is_err());
        let changes: [fn(&mut Order); 5] = [
            |o| o.lots += 1,
            |o| o.limit_premium_bps += 1,
            |o| o.side = Side::Long,
            |o| o.funding_outpoints[0].push('1'),
            |o| o.series_id = "USD-LONG_4X-1D".into(),
        ];
        for change in changes {
            let mut changed = order.clone();
            change(&mut changed);
            assert!(OwnOrder::from_signed(&changed, &own).is_err());
        }
    }

    #[test]
    fn funding_transactions_have_to_fill_the_contract_and_spend_only_what_was_committed() {
        let good = matched(10.0, 25);
        let public_key = good.short.public_key_hex();
        let order = OwnOrder {
            series_id: SERIES,
            side: Side::Short,
            public_key: &public_key,
            lots: 4,
            limit_premium_bps: 25,
        };
        let changed = |change: &dyn Fn(&mut Transaction)| {
            let mut transaction = Transaction::decode_hex(&good.hex).unwrap();
            change(&mut transaction);
            good.check(&transaction.encode_hex(), &order, NOW)
        };
        assert!(changed(&|_| ()).is_ok());
        assert!(changed(&|tx| tx.outputs[0].value -= 1).is_err());
        assert!(changed(&|tx| tx.outputs[0].value += 1).is_err());
        assert!(changed(&|tx| tx.outputs[1].value = 546).is_err());
        assert!(changed(&|tx| {
            tx.inputs.remove(0);
        })
        .is_err());
    }

    #[test]
    fn an_early_close_is_rebuilt_before_signing() {
        let mut contract = matched(10.0, 0).contract;
        contract.funding_tx_id = Some(hex::encode([0xcd; 32]));
        contract.funding_output_index = Some(0);
        contract.funding_satoshis = Some(contract.output_satoshis() as i64);
        let kind = MutualCloseKind::EarlyMaturation;
        let plan = plan_mutual_close(&contract, kind, Some(41_000)).unwrap();
        let mut close = MutualClose {
            status: SessionStatus::CollectingSignatures,
            kind,
            settlement_price: Some(41_000),
            short_payout_satoshis: 0,
            long_payout_satoshis: 0,
            unsigned_transaction_hex: plan.unsigned_hex(),
            wallet_connect_requests: PerSide {
                short: String::new(),
                long: String::new(),
            },
            proposed_by: Side::Short,
            proposed_at_ms: 0,
            expires_at_ms: 0,
            short_signed: false,
            long_signed: false,
            short_signature_hex: None,
            long_signature_hex: None,
            tx_id: None,
            error: None,
        };
        let short = key(2).public_key_hex();
        assert_eq!(check_prepared_close(&contract, &close, &short), Ok(plan));
        let stranger = key(4).public_key_hex();
        assert!(check_prepared_close(&contract, &close, &stranger).is_err());
        close.settlement_price = Some(40_999);
        assert!(check_prepared_close(&contract, &close, &short).is_err());
    }
}
