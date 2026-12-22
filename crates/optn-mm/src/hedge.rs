//! On-chain offers: AnyHedge v0.12 amounts and script, which offers the bot
//! takes, and the check it makes before it signs a take.
//!
//! The check does not trust the server that prepared the transaction. It
//! recomputes the contract the coins go into (oracle, prices, maturity, both
//! payout addresses) and what the bot pays. Same formulas as
//! `packages/shared/src/offerCovenant.ts`; `tests/vectors/take.json` holds
//! both to it.

use crate::bch::{
    hash160, hash256, outpoint_string, p2pkh_locking_bytecode, sha256, verify_schnorr, Key,
    Transaction,
};
use crate::Coin;
use serde::Deserialize;

/// AnyHedge v0.12 bytecode without constructor arguments, written by `contracts/build.mjs`.
const ANYHEDGE_V012_CODE_HEX: &str = include_str!("../../optn-core/src/anyhedge_v012.hex");
const SATS_PER_BCH: i128 = 100_000_000;
const BPS: i128 = 10_000;
/// Dust the contract carries, returned to the sides at settlement.
const ANYHEDGE_DUST: u64 = 1_332;
/// Size of the payout transaction without the redeem script; the contract carries it as miner fee.
const PAYOUT_BASE_BYTES: u64 = 289;
/// Allowance for miner fees and change too small to send back.
const MINER_ALLOWANCE: u64 = 2_500;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OfferTerms {
    pub owner_pubkey: String,
    pub side: String,
    pub oracle_public_key: String,
    pub nominal_units_per_lot: u64,
    pub low_liquidation_bps: u64,
    pub high_liquidation_bps: u64,
    pub is_simple_hedge: bool,
    pub duration_in_seconds: u64,
    pub limit_premium_bps: i32,
    pub min_start_price: u64,
    pub max_start_price: u64,
    pub valid_from: u64,
    pub valid_until: u64,
    pub min_fill_lots: u64,
    pub lots: u64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OnchainOffer {
    pub id: String,
    pub series_id: String,
    pub terms: OfferTerms,
    pub status: String,
    pub txid: String,
    pub vout: u32,
}

/// Oldest start price the bot accepts, and how far ahead of its clock one may
/// be. The signature proves a price is real; the server could still pick an old one.
const MAX_PRICE_AGE_SECONDS: u64 = 300;

/// Public oracle key and scaling per currency, as in `packages/shared/src/oracles.ts`.
fn oracle_of(unit: &str) -> Option<(&'static str, u64)> {
    Some(match unit {
        "USD" => (
            "02d09db08af1ff4e8453919cc866a4be427d7bfe18f2c05e5444c196fcf6fd2818",
            100,
        ),
        "EUR" => (
            "02bb9b3324df889a66a57bc890b3452b84a2a74ba753f8842b06bba03e0fa0dfc5",
            100,
        ),
        "CNY" => (
            "030654b9598186fe4bc9e1b0490c6b85b13991cdb9a7afa34af1bbeee22a35487a",
            100,
        ),
        "XAU" => (
            "021f8338ccd45a7790025de198a266f252ac43c95bf81d2469feff110beeac89dd",
            100_000,
        ),
        "XAG" => (
            "02712c349ebb7555b17bdbbe9f7aad5a337fa4179d0680eec3f6c8d77bac9cfa79",
            1_000,
        ),
        "BTC" => (
            "0245a107de5c6aabc9e7b976f26625b01474f90d1a7d11c180bec990b6938e731e",
            1_000_000,
        ),
        "ETH" => (
            "038ab22e37cf020f6bbef40111ddc51083a936f0821de56ac01f799cf15b87904d",
            100_000,
        ),
        "INR" => (
            "02e82ad82eb88fcdfd02fd5e2e0a67bc6ef4139bbcb63ce0b107a7604deb9f7ce1",
            1,
        ),
        "PHP" => (
            "02891f242b141f43f0c983ad00a1bebb3578f092d7c7051c5b4415cf80ff609f90",
            1,
        ),
        _ => return None,
    })
}

/// Whether the terms really are those of `series_id`: oracle, lot size,
/// liquidation prices and duration. The label itself comes from the server.
pub fn has_terms_of_series(terms: &OfferTerms, series_id: &str) -> bool {
    let mut parts = series_id.splitn(3, '-');
    let (Some(unit), Some(product), Some(tenor)) = (parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    let Some((oracle, scaling)) = oracle_of(unit) else {
        return false;
    };
    let (low, high) = match product {
        "HEDGE" | "LONG_2X" => (5_000, 100_000),
        "LONG_4X" => (7_500, 100_000),
        "SHORT_2X" => (5_000, 20_000),
        _ => return false,
    };
    let days = match tenor {
        "1D" => 1,
        "7D" => 7,
        "30D" => 30,
        "90D" => 90,
        _ => return false,
    };
    terms.oracle_public_key == oracle
        && terms.nominal_units_per_lot == 10 * scaling
        && terms.low_liquidation_bps == low
        && terms.high_liquidation_bps == high
        && terms.is_simple_hedge == (product == "HEDGE")
        && terms.duration_in_seconds == days * 86_400
}

/// How many lots of `offer` to take, if its premium is at least as good as
/// the bot's own quotes: `limits` is `(short limit, long limit)`.
pub fn lots_to_take(
    offer: &OnchainOffer,
    my_pubkey: &str,
    series: &[String],
    limits: (i32, i32),
    max_lots: u64,
    now_seconds: u64,
) -> Option<u64> {
    let terms = &offer.terms;
    let premium_is_good = match terms.side.as_str() {
        // The short pays at most its limit; the bot takes the long side and receives it.
        "short" => terms.limit_premium_bps >= limits.1,
        // The long accepts its limit; the bot takes the short side and pays it.
        "long" => terms.limit_premium_bps <= limits.0,
        _ => false,
    };
    let lots = terms.lots.min(max_lots);
    let size_is_allowed = lots > 0 && (lots == terms.lots || lots >= terms.min_fill_lots);
    (offer.status == "open"
        && terms.owner_pubkey != my_pubkey
        && series.contains(&offer.series_id)
        && now_seconds >= terms.valid_from
        && now_seconds < terms.valid_until
        && premium_is_good
        && size_is_allowed)
        .then_some(lots)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Amounts {
    pub low_price: i128,
    pub high_price: i128,
    pub nominal_x_sats: i128,
    pub sats_at_start: i128,
    pub sats_at_high: i128,
    pub payout: i128,
    pub short_input: i128,
}

pub fn hedge_amounts(terms: &OfferTerms, start_price: u64, lots: u64) -> Option<Amounts> {
    let price = i128::from(start_price);
    let liquidation = |bps: u64| (price * i128::from(bps) + BPS / 2) / BPS;
    let (low_price, high_price) = (
        liquidation(terms.low_liquidation_bps),
        liquidation(terms.high_liquidation_bps),
    );
    if price <= 0 || low_price <= 0 || high_price <= 0 {
        return None;
    }
    let nominal_x_sats = i128::from(terms.nominal_units_per_lot)
        .checked_mul(i128::from(lots))?
        .checked_mul(SATS_PER_BCH)?;
    let sats_at_start = nominal_x_sats / price;
    let sats_at_high = if terms.is_simple_hedge {
        0
    } else {
        nominal_x_sats / high_price
    };
    Some(Amounts {
        low_price,
        high_price,
        nominal_x_sats,
        sats_at_start,
        sats_at_high,
        payout: nominal_x_sats / low_price - sats_at_high,
        short_input: sats_at_start - sats_at_high,
    })
}

fn push_data(script: &mut Vec<u8>, data: &[u8]) {
    match data {
        [] => script.push(0),
        [n @ 1..=16] => script.push(0x50 + n),
        [0x81] => script.push(0x4f),
        _ => {
            assert!(data.len() <= 75, "only short pushes are used here");
            script.push(data.len() as u8);
            script.extend_from_slice(data);
        }
    }
}

/// Pushes a non-negative number the way the VM encodes it.
fn push_number(script: &mut Vec<u8>, value: i128) {
    debug_assert!(value >= 0);
    let mut bytes = value.to_le_bytes().to_vec();
    while bytes.last() == Some(&0) {
        bytes.pop();
    }
    if bytes.last().is_some_and(|top| top & 0x80 != 0) {
        bytes.push(0);
    }
    push_data(script, &bytes);
}

/// The AnyHedge redeem script for these terms.
pub fn hedge_script(
    terms: &OfferTerms,
    amounts: &Amounts,
    start_timestamp: u64,
    short_pubkey: &[u8],
    long_pubkey: &[u8],
) -> Result<Vec<u8>, String> {
    let mut script = Vec::with_capacity(400);
    push_number(
        &mut script,
        i128::from(start_timestamp + terms.duration_in_seconds),
    );
    push_number(&mut script, i128::from(start_timestamp));
    push_number(&mut script, amounts.high_price);
    push_number(&mut script, amounts.low_price);
    push_number(&mut script, amounts.payout);
    push_number(&mut script, amounts.sats_at_high);
    push_number(&mut script, amounts.nominal_x_sats);
    let oracle = hex::decode(&terms.oracle_public_key).map_err(|e| format!("oracle key: {e}"))?;
    if oracle.len() != 33 {
        return Err("oracle key is not 33 bytes".into());
    }
    push_data(&mut script, &oracle);
    push_data(&mut script, &p2pkh_locking_bytecode(&hash160(long_pubkey)));
    push_data(&mut script, &p2pkh_locking_bytecode(&hash160(short_pubkey)));
    script.push(0x51); // mutual redemption enabled
    push_data(&mut script, long_pubkey);
    push_data(&mut script, short_pubkey);
    script
        .extend(hex::decode(ANYHEDGE_V012_CODE_HEX.trim()).map_err(|e| format!("contract: {e}"))?);
    Ok(script)
}

fn p2sh32_locking_bytecode(redeem_script: &[u8]) -> Vec<u8> {
    let mut script = vec![0xaa, 0x20];
    script.extend_from_slice(&hash256(redeem_script));
    script.push(0x87);
    script
}

/// A price message as the oracle signed it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SignedPrice {
    pub timestamp: u64,
    pub price: u64,
}

/// Reads a price message after checking the oracle's signature and its age.
pub fn check_signed_price(
    message: &[u8],
    signature: &[u8],
    oracle_public_key: &[u8],
    now_seconds: u64,
) -> Result<SignedPrice, String> {
    let oracle: &[u8; 33] = oracle_public_key
        .try_into()
        .map_err(|_| "oracle key is not 33 bytes")?;
    let message: &[u8; 16] = message.try_into().map_err(|_| "no price message")?;
    if !verify_schnorr(oracle, &sha256(message), signature) {
        return Err("the start price is not signed by the oracle".into());
    }
    let word = |at: usize| i32::from_le_bytes(message[at..at + 4].try_into().unwrap());
    let (timestamp, price_sequence, price) = (word(0), word(8), word(12));
    if timestamp <= 0 || price_sequence <= 0 || price <= 0 {
        return Err("the start message is not a price".into());
    }
    let (timestamp, price) = (timestamp as u64, price as u64);
    if timestamp + MAX_PRICE_AGE_SECONDS < now_seconds {
        return Err(format!(
            "the start price is {} seconds old",
            now_seconds - timestamp
        ));
    }
    if timestamp > now_seconds + MAX_PRICE_AGE_SECONDS {
        return Err(format!(
            "the start price is {} seconds ahead of the clock",
            timestamp - now_seconds
        ));
    }
    Ok(SignedPrice { timestamp, price })
}

/// `(message, signature)` of a fill's unlocking script, whose pushes are
/// lots, payout hash, key, signature, message, ...
fn start_message(unlocking: &[u8]) -> Result<(&[u8], &[u8]), String> {
    let mut rest = unlocking;
    let mut signature: &[u8] = &[];
    for index in 0.. {
        let (&opcode, tail) = rest.split_first().ok_or("the offer input is not a fill")?;
        let length = if opcode <= 75 { opcode as usize } else { 0 };
        if tail.len() < length {
            return Err("the offer input is cut short".into());
        }
        let (data, tail) = tail.split_at(length);
        match index {
            3 => signature = data,
            4 => return Ok((data, signature)),
            _ => {}
        }
        rest = tail;
    }
    unreachable!()
}

/// Largest amount the bot can end up paying to take `lots` at `start_price`.
pub fn most_to_pay(
    terms: &OfferTerms,
    start_price: u64,
    lots: u64,
    max_fee_bps: u64,
) -> Option<u64> {
    let amounts = hedge_amounts(terms, start_price, lots)?;
    let premium = amounts.sats_at_start * i128::from(terms.limit_premium_bps) / BPS;
    let due = if terms.side == "long" {
        // The bot is the short side: collateral, premium and the settlement fee.
        amounts.short_input + premium + amounts.sats_at_start * i128::from(max_fee_bps) / BPS
    } else {
        amounts.payout - amounts.short_input - premium
            + i128::from(ANYHEDGE_DUST + PAYOUT_BASE_BYTES + 400)
    };
    u64::try_from(due + i128::from(MINER_ALLOWANCE)).ok()
}

/// Checks a prepared take: the first output is the contract the offer
/// describes with the bot on the other side, and the bot pays no more than it
/// should. Returns what the bot pays, miner fee included.
pub fn check_take(
    tx: &Transaction,
    offer: &OnchainOffer,
    lots: u64,
    key: &Key,
    coin: &Coin,
    max_fee_bps: u64,
    now_seconds: u64,
) -> Result<u64, String> {
    let terms = &offer.terms;
    let offer_index = if terms.side == "short" { 0 } else { 1 };
    if tx.inputs.len() != 2 {
        return Err(format!(
            "expected the offer and one coin, got {} inputs",
            tx.inputs.len()
        ));
    }
    if outpoint_string(&tx.inputs[offer_index]) != format!("{}:{}", offer.txid, offer.vout) {
        return Err("the transaction does not spend the offer".into());
    }
    if outpoint_string(&tx.inputs[1 - offer_index]) != coin.outpoint() {
        return Err("the transaction spends a different coin".into());
    }
    let oracle = hex::decode(&terms.oracle_public_key).map_err(|e| format!("oracle key: {e}"))?;
    let (message, signature) = start_message(&tx.inputs[offer_index].unlocking_bytecode)?;
    let SignedPrice { timestamp, price } =
        check_signed_price(message, signature, &oracle, now_seconds)?;
    if price < terms.min_start_price || price > terms.max_start_price {
        return Err(format!("start price {price} is outside the offer's range"));
    }
    if timestamp < terms.valid_from || timestamp > terms.valid_until {
        return Err("the start price was signed outside the offer's window".into());
    }
    let owner = hex::decode(&terms.owner_pubkey).map_err(|e| format!("owner key: {e}"))?;
    if owner.len() != 33 {
        return Err("owner key is not 33 bytes".into());
    }
    let (short, long): (&[u8], &[u8]) = if terms.side == "short" {
        (&owner, &key.public_key)
    } else {
        (&key.public_key, &owner)
    };
    let amounts = hedge_amounts(terms, price, lots).ok_or("the offer's amounts overflow")?;
    let script = hedge_script(terms, &amounts, timestamp, short, long)?;
    let contract = tx.outputs.first().ok_or("the transaction has no outputs")?;
    let value =
        amounts.payout + i128::from(ANYHEDGE_DUST + PAYOUT_BASE_BYTES + script.len() as u64);
    if contract.locking_field != p2sh32_locking_bytecode(&script)
        || i128::from(contract.value) != value
    {
        return Err("the first output is not the contract this offer describes".into());
    }

    let own_lock = key.p2pkh_locking_bytecode();
    let change = tx
        .outputs
        .iter()
        .filter(|output| output.locking_field == own_lock)
        .try_fold(0u64, |sum, output| sum.checked_add(output.value))
        .ok_or("output values overflow")?;
    let pays = coin
        .sats()
        .checked_sub(change)
        .ok_or("the change is larger than the coin")?;
    let most =
        most_to_pay(terms, price, lots, max_fee_bps).ok_or("the offer's amounts overflow")?;
    if pays > most {
        return Err(format!(
            "the take costs {pays} sats; at most {most} is right"
        ));
    }
    Ok(pays)
}
