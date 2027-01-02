// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! On-chain offers (`contracts/offer.template.cash`). The trader locks coins
//! once; anyone may fill the offer into an AnyHedge contract that has the
//! signed terms. The format is described in `docs/onchain-offers.md`.

use crate::anyhedge::ANYHEDGE_CODE_HEX;
use crate::crypto::{hash160, parse_public_key, Key};
use crate::oracle::{parse_price_message, PriceMessage, SignedPrice};
use crate::script::{
    p2pkh_locking_bytecode, p2sh32_locking_bytecode, push_data, push_number, read_pushes,
    read_vm_number, OP_0, OP_1, OP_RETURN,
};
use crate::tx::{parse_txid, varint_size, Transaction, TxInput, TxOutput, SEQUENCE_FINAL};
use crate::types::{other_side, Side};
use crate::wallet_connect::ContractCall;
use crate::{bail, Error, Result, ANYHEDGE_DUST, SATS_PER_BCH};
use serde::{Deserialize, Serialize};

/// Terms a trader commits to on chain. Prices are oracle units, basis points are of the value named.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OfferTerms {
    /// Cancels the offer, receives change and payouts (P2PKH), co-signs early closes.
    pub owner_pubkey: String,
    pub side: Side,
    #[serde(flatten)]
    pub shape: OfferShape,
    /// Of the nominal value. The short pays at most this, the long receives at least this.
    pub limit_premium_bps: i64,
    /// Most a filler may take from this side for fee outputs, of the nominal value.
    pub fee_bps: i64,
    /// Most a filler may take per fill on top: miner fees and contract dust.
    pub fixed_cost_satoshis: i64,
    pub min_start_price: i64,
    pub max_start_price: i64,
    /// Window the start price has to be signed in (unix seconds).
    pub valid_from: i64,
    pub valid_until: i64,
    /// From this median time past on, anyone may send the coins back to the owner.
    pub refund_time: i64,
    pub min_fill_lots: i64,
    pub lots: i64,
}

/// The contract terms two sides must share to be matched.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OfferShape {
    pub oracle_public_key: String,
    /// Oracle units of one lot: currency units times the attestation scaling.
    pub nominal_units_per_lot: i64,
    /// Liquidation prices as basis points of the start price.
    pub low_liquidation_bps: i64,
    pub high_liquidation_bps: i64,
    pub is_simple_hedge: bool,
    pub duration_in_seconds: i64,
}

/// Offer covenant bytecode without its arguments, written by `contracts/build.mjs`.
const OFFER_CODE_HEX: &str = include_str!("offer_covenant.hex");
pub const ANNOUNCEMENT_TAG: &[u8] = b"OHO1";
const ANNOUNCEMENT_BYTES: usize = 117;
const BPS: i128 = 10_000;
/// Size of the AnyHedge payout transaction without the redeem script, at 1 sat per byte.
pub const PAYOUT_BASE_BYTES: i128 = 289;
pub const MAX_REFUND_FEE_SATOSHIS: i128 = 2_500;
/// The covenant only asks for a change output from this value on.
pub const CHANGE_DUST: i128 = 546;
const P2SH32_DUST: i128 = 576;
/// A P2PKH input signed with DER; with Schnorr it is 7 bytes shorter.
pub const P2PKH_INPUT_BYTES: i128 = 148;
pub const P2PKH_OUTPUT_BYTES: i128 = 34;
const P2SH32_OUTPUT_BYTES: i128 = 44;
pub(crate) const SEQUENCE_LOCKTIME: u32 = 0xffff_fffe;
pub const MAX_LOTS: i64 = 100_000;
pub const MAX_FEE_BPS: i64 = 1_000;
/// Covers a side's covenant input, change output and share of the common bytes.
const TX_COST_SATOSHIS: i64 = 2_000;
/// The long side also funds the payout miner fee and the contract's dust.
const LONG_EXTRA_COST_SATOSHIS: i64 = 2_100;
pub(crate) const UINT31: i64 = 0x7fff_ffff;

/// What a side has to allow per fill on top of collateral, premium and fees.
pub fn fixed_cost_satoshis(side: Side) -> i64 {
    match side {
        Side::Short => TX_COST_SATOSHIS,
        Side::Long => TX_COST_SATOSHIS + LONG_EXTRA_COST_SATOSHIS,
    }
}

pub(crate) fn check_range(name: &str, value: i64, min: i64, max: i64) -> Result<()> {
    if value < min || value > max {
        bail!("{name} must be an integer from {min} to {max}, got {value}.");
    }
    Ok(())
}

pub(crate) fn is_lower_hex_key(text: &str) -> bool {
    text.len() == 66
        && (text.starts_with("02") || text.starts_with("03"))
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn liquidation_price(start_price: i128, bps: i64) -> i128 {
    (start_price * i128::from(bps) + BPS / 2) / BPS
}

impl OfferTerms {
    /// Refuses terms the covenant could not honour. Every value also has to
    /// survive the script's own arithmetic, and the AnyHedge script only takes
    /// prices of more than one byte, hence the lowest price.
    pub fn validate(&self) -> Result<()> {
        if !is_lower_hex_key(&self.owner_pubkey) {
            bail!("Offer ownerPubkey must be a compressed public key.");
        }
        let shape = &self.shape;
        if !is_lower_hex_key(&shape.oracle_public_key) {
            bail!("Offer oraclePublicKey must be a compressed public key.");
        }
        let checks = [
            ("nominalUnitsPerLot", shape.nominal_units_per_lot, 1, UINT31),
            ("lowLiquidationBps", shape.low_liquidation_bps, 1, 9_999),
            (
                "highLiquidationBps",
                shape.high_liquidation_bps,
                10_001,
                1_000_000,
            ),
            (
                "durationInSeconds",
                shape.duration_in_seconds,
                7_200,
                UINT31,
            ),
            ("limitPremiumBps", self.limit_premium_bps, -10_000, 10_000),
            ("feeBps", self.fee_bps, 0, MAX_FEE_BPS),
            ("fixedCostSatoshis", self.fixed_cost_satoshis, 0, 100_000),
            ("minStartPrice", self.min_start_price, 1, UINT31),
            (
                "maxStartPrice",
                self.max_start_price,
                self.min_start_price,
                UINT31,
            ),
            ("validFrom", self.valid_from, 500_000_000, UINT31),
            ("validUntil", self.valid_until, self.valid_from, UINT31),
            ("refundTime", self.refund_time, self.valid_until, UINT31),
            ("lots", self.lots, 1, MAX_LOTS),
            ("minFillLots", self.min_fill_lots, 1, MAX_LOTS),
        ];
        for (name, value, min, max) in checks {
            check_range(&format!("Offer {name}"), value, min, max)?;
        }
        // A filler may pick any price signed in the window. Keeping the window inside half the contract's life
        // means nobody can fill with a start price whose maturity price is already known. A later price in the
        // window may still liquidate the new contract at once, which `max_window_seconds` keeps unlikely.
        if (self.refund_time - self.valid_from) * 2 > shape.duration_in_seconds {
            bail!("Offer window (validFrom to refundTime) must be at most half the contract duration.");
        }
        let start = i128::from(self.min_start_price);
        let lowest = liquidation_price(start, shape.low_liquidation_bps);
        if lowest <= 16 {
            bail!("Offer minStartPrice is too low for this liquidation price.");
        }
        if lowest >= start {
            bail!("Offer low liquidation price must be below the start price.");
        }
        Ok(())
    }

    /// The covenant with these terms. `lots` is a push of fixed width, so a partial fill can replace it.
    pub fn redeem_script(&self) -> Result<Vec<u8>> {
        let shape = &self.shape;
        let mut script = vec![4];
        script.extend_from_slice(&uint32(self.lots)?);
        for value in [
            self.min_fill_lots,
            self.refund_time,
            self.valid_until,
            self.valid_from,
            self.max_start_price,
            self.min_start_price,
            self.fixed_cost_satoshis,
            self.fee_bps,
            self.limit_premium_bps,
            shape.duration_in_seconds,
            i64::from(shape.is_simple_hedge),
            shape.high_liquidation_bps,
            shape.low_liquidation_bps,
        ] {
            push_number(&mut script, value.into());
        }
        push_number(
            &mut script,
            i128::from(shape.nominal_units_per_lot) * SATS_PER_BCH,
        );
        push_data(&mut script, &parse_public_key(&shape.oracle_public_key)?);
        push_number(&mut script, i128::from(self.side == Side::Long));
        push_data(&mut script, &parse_public_key(&self.owner_pubkey)?);
        script.extend(code(OFFER_CODE_HEX));
        Ok(script)
    }

    pub fn locking_bytecode(&self) -> Result<Vec<u8>> {
        Ok(p2sh32_locking_bytecode(&self.redeem_script()?))
    }

    /// The owner's own address, where change and payouts go.
    pub fn owner_locking_bytecode(&self) -> Result<Vec<u8>> {
        Ok(p2pkh_locking_bytecode(&hash160(&parse_public_key(
            &self.owner_pubkey,
        )?)))
    }

    /// The `OP_RETURN` that carries the terms next to the coins: with it anyone can rebuild the book from the
    /// chain, and the owner can cancel without a server.
    pub fn announcement(&self) -> Result<Vec<u8>> {
        let shape = &self.shape;
        let mut data = Vec::with_capacity(ANNOUNCEMENT_BYTES);
        data.extend_from_slice(&parse_public_key(&self.owner_pubkey)?);
        data.push(u8::from(self.side == Side::Long) | u8::from(shape.is_simple_hedge) << 1);
        data.extend_from_slice(&parse_public_key(&shape.oracle_public_key)?);
        data.extend_from_slice(&uint32(shape.nominal_units_per_lot)?);
        data.extend_from_slice(&uint16(shape.low_liquidation_bps)?);
        data.extend_from_slice(&uint32(shape.high_liquidation_bps)?);
        data.extend_from_slice(&uint32(shape.duration_in_seconds)?);
        let premium = i16::try_from(self.limit_premium_bps)
            .map_err(|_| Error::new("the premium does not fit an announcement"))?;
        data.extend_from_slice(&premium.to_le_bytes());
        data.extend_from_slice(&uint16(self.fee_bps)?);
        for value in [
            self.fixed_cost_satoshis,
            self.min_start_price,
            self.max_start_price,
            self.valid_from,
            self.valid_until,
            self.refund_time,
            self.min_fill_lots,
            self.lots,
        ] {
            data.extend_from_slice(&uint32(value)?);
        }
        let mut script = announcement_header();
        script.extend(data);
        Ok(script)
    }

    pub fn amounts(&self, start_price: i64, lots: i64) -> HedgeAmounts {
        hedge_amounts(&self.shape, start_price, lots)
    }

    /// Fee outputs a filler may charge this offer for a fill, on top of `fixed_cost_satoshis`.
    pub fn fee_allowance(&self, start_price: i64, lots: i64) -> i128 {
        self.amounts(start_price, lots).sats_at_start * i128::from(self.fee_bps) / BPS
    }

    /// The most a fill of `lots` at `start_price` can take out of the offer; the covenant enforces it.
    pub fn spend_limit(&self, start_price: i64, lots: i64) -> i128 {
        let amounts = self.amounts(start_price, lots);
        let costs = i128::from(self.fixed_cost_satoshis) + self.fee_allowance(start_price, lots);
        let premium = premium_of(amounts.sats_at_start, self.limit_premium_bps);
        match self.side {
            Side::Short => costs + amounts.short_input + premium,
            Side::Long => costs + amounts.long_input - premium,
        }
    }

    /// Coins to lock so that every fill in the price range is covered, however it is split. Collateral in sats is
    /// largest at the lowest accepted price; what a fill does not use comes back as change.
    pub fn required_satoshis(&self) -> i128 {
        // Every fill but the last takes at least `min_fill_lots`.
        let most_fills = i128::from(self.lots).div_euclid(i128::from(self.min_fill_lots))
            + i128::from(self.lots % self.min_fill_lots != 0);
        let one_fill = self.spend_limit(self.min_start_price, self.lots);
        // Each extra fill pays the fixed costs again and may round a few sats up.
        one_fill + (most_fills - 1) * i128::from(self.fixed_cost_satoshis) + most_fills * 4
    }

    /// Why the offer cannot be filled with this price and size, or `None` when the covenant would accept it.
    pub fn fill_rejection(
        &self,
        start: &PriceMessage,
        lots: i64,
        satoshis: i64,
    ) -> Option<&'static str> {
        if start.timestamp < self.valid_from {
            Some("price message is older than the offer window")
        } else if start.timestamp > self.valid_until {
            Some("offer window has ended")
        } else if start.price < self.min_start_price {
            Some("price is below the offer range")
        } else if start.price > self.max_start_price {
            Some("price is above the offer range")
        } else if lots < 1 || lots > self.lots {
            Some("size exceeds the offer")
        } else if lots != self.lots && lots < self.min_fill_lots {
            Some("size is below the minimum fill")
        } else if self.spend_limit(start.price, lots) > satoshis.into() {
            Some("offer does not hold enough coins")
        } else {
            None
        }
    }

    /// Whether this side accepts a premium of `bps`.
    pub fn accepts_premium(&self, bps: i64) -> bool {
        match self.side {
            Side::Short => bps <= self.limit_premium_bps,
            Side::Long => bps >= self.limit_premium_bps,
        }
    }

    fn cancel_unlocking(&self, signature: &[u8]) -> Result<Vec<u8>> {
        let mut script = Vec::new();
        push_data(&mut script, signature);
        script.push(OP_1);
        push_data(&mut script, &self.redeem_script()?);
        Ok(script)
    }

    fn refund_unlocking(&self) -> Result<Vec<u8>> {
        let mut script = vec![OP_1 + 1];
        push_data(&mut script, &self.redeem_script()?);
        Ok(script)
    }

    fn fill_unlocking(&self, start: &SignedPrice, other: &Party, lots: i64) -> Result<Vec<u8>> {
        let bytes = |text: &str| {
            hex::decode(text).map_err(|_| Error::new("the start price message is not hex"))
        };
        let mut script = Vec::new();
        push_number(&mut script, lots.into());
        push_data(&mut script, &other.public_key_hash);
        push_data(&mut script, &other.public_key);
        push_data(&mut script, &bytes(&start.signature_hex)?);
        push_data(&mut script, &bytes(&start.message_hex)?);
        script.push(OP_0);
        push_data(&mut script, &self.redeem_script()?);
        Ok(script)
    }
}

pub(crate) fn code(hex_text: &str) -> Vec<u8> {
    hex::decode(hex_text.trim()).expect("the build writes valid hex")
}

fn uint32(value: i64) -> Result<[u8; 4]> {
    u32::try_from(value)
        .map(u32::to_le_bytes)
        .map_err(|_| Error::new(format!("{value} does not fit 4 bytes")))
}

fn uint16(value: i64) -> Result<[u8; 2]> {
    u16::try_from(value)
        .map(u16::to_le_bytes)
        .map_err(|_| Error::new(format!("{value} does not fit 2 bytes")))
}

fn announcement_header() -> Vec<u8> {
    let mut header = vec![OP_RETURN];
    push_data(&mut header, ANNOUNCEMENT_TAG);
    header.extend_from_slice(&[0x4c, ANNOUNCEMENT_BYTES as u8]);
    header
}

/// Terms from an announcement output; `None` when it is something else or its terms are not valid.
pub fn decode_announcement(locking_bytecode: &[u8]) -> Option<OfferTerms> {
    let data: &[u8; ANNOUNCEMENT_BYTES] = locking_bytecode
        .strip_prefix(announcement_header().as_slice())?
        .try_into()
        .ok()?;
    let word = |at: usize| {
        i64::from(u32::from_le_bytes([
            data[at],
            data[at + 1],
            data[at + 2],
            data[at + 3],
        ]))
    };
    let half = |at: usize| [data[at], data[at + 1]];
    let flags = data[33];
    if flags > 3 {
        return None;
    }
    let terms = OfferTerms {
        owner_pubkey: hex::encode(&data[..33]),
        side: if flags & 1 != 0 {
            Side::Long
        } else {
            Side::Short
        },
        shape: OfferShape {
            oracle_public_key: hex::encode(&data[34..67]),
            nominal_units_per_lot: word(67),
            low_liquidation_bps: u16::from_le_bytes(half(71)).into(),
            high_liquidation_bps: word(73),
            is_simple_hedge: flags & 2 != 0,
            duration_in_seconds: word(77),
        },
        limit_premium_bps: i16::from_le_bytes(half(81)).into(),
        fee_bps: u16::from_le_bytes(half(83)).into(),
        fixed_cost_satoshis: word(85),
        min_start_price: word(89),
        max_start_price: word(93),
        valid_from: word(97),
        valid_until: word(101),
        refund_time: word(105),
        min_fill_lots: word(109),
        lots: word(113),
    };
    terms.validate().ok()?;
    Some(terms)
}

// ---------------------------------------------------------------------------
// Amounts and script of the contract an offer turns into

/// AnyHedge v0.12 amounts, rounded exactly as the contract and the covenant round them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HedgeAmounts {
    pub nominal_units_x_sats: i128,
    pub low_liquidation_price: i128,
    pub high_liquidation_price: i128,
    pub sats_at_start: i128,
    pub sats_at_high: i128,
    pub payout_sats: i128,
    pub short_input: i128,
    pub long_input: i128,
}

/// Prices below 1 count as 1; a real price is never that low.
pub fn hedge_amounts(shape: &OfferShape, start_price: i64, lots: i64) -> HedgeAmounts {
    let start = i128::from(start_price.max(1));
    let nominal = i128::from(shape.nominal_units_per_lot) * i128::from(lots) * SATS_PER_BCH;
    let low = liquidation_price(start, shape.low_liquidation_bps).max(1);
    let high = liquidation_price(start, shape.high_liquidation_bps).max(1);
    let sats_at_start = nominal / start;
    let sats_at_high = if shape.is_simple_hedge {
        0
    } else {
        nominal / high
    };
    let payout_sats = nominal / low - sats_at_high;
    let short_input = sats_at_start - sats_at_high;
    HedgeAmounts {
        nominal_units_x_sats: nominal,
        low_liquidation_price: low,
        high_liquidation_price: high,
        sats_at_start,
        sats_at_high,
        payout_sats,
        short_input,
        long_input: payout_sats - short_input,
    }
}

fn premium_of(sats_at_start: i128, bps: i64) -> i128 {
    sats_at_start * i128::from(bps) / BPS
}

/// Who ends up on one side of the AnyHedge contract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Party {
    /// Co-signs a mutual close.
    pub public_key: [u8; 33],
    /// The payout goes to P2PKH of this hash.
    pub public_key_hash: [u8; 20],
}

impl Party {
    pub fn from_public_key(public_key_hex: &str) -> Result<Party> {
        let public_key = parse_public_key(public_key_hex)?;
        Ok(Party {
            public_key,
            public_key_hash: hash160(&public_key),
        })
    }
}

/// The AnyHedge redeem script a fill has to create.
pub fn hedge_redeem_script(
    shape: &OfferShape,
    amounts: &HedgeAmounts,
    start_timestamp: i64,
    short: &Party,
    long: &Party,
) -> Result<Vec<u8>> {
    let mut script = Vec::with_capacity(400);
    for value in [
        i128::from(start_timestamp + shape.duration_in_seconds),
        i128::from(start_timestamp),
        amounts.high_liquidation_price,
        amounts.low_liquidation_price,
        amounts.payout_sats,
        amounts.sats_at_high,
        amounts.nominal_units_x_sats,
    ] {
        push_number(&mut script, value);
    }
    push_data(&mut script, &parse_public_key(&shape.oracle_public_key)?);
    push_data(&mut script, &p2pkh_locking_bytecode(&long.public_key_hash));
    push_data(&mut script, &p2pkh_locking_bytecode(&short.public_key_hash));
    script.push(OP_1); // mutual redemption is on
    push_data(&mut script, &long.public_key);
    push_data(&mut script, &short.public_key);
    script.extend(code(ANYHEDGE_CODE_HEX));
    Ok(script)
}

// ---------------------------------------------------------------------------
// How an offer input was spent

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OfferSpend {
    Fill {
        lots: i64,
        start: SignedPrice,
        counterparty: Party,
    },
    Cancel,
    Refund,
}

pub fn decode_offer_spend(unlocking_bytecode: &[u8]) -> Result<OfferSpend> {
    let pushes =
        read_pushes(unlocking_bytecode).map_err(|_| Error::new("Offer input is not push-only."))?;
    let unknown = || Error::new("Unknown offer spend.");
    match pushes.as_slice() {
        [_, selector, _] if selector.as_slice() == [1] => Ok(OfferSpend::Cancel),
        [selector, _] if selector.as_slice() == [2] => Ok(OfferSpend::Refund),
        [lots, hash, key, signature, message, selector, _] if selector.is_empty() => {
            Ok(OfferSpend::Fill {
                lots: i64::try_from(read_vm_number(lots)?).map_err(|_| unknown())?,
                counterparty: Party {
                    public_key_hash: hash.as_slice().try_into().map_err(|_| unknown())?,
                    public_key: key.as_slice().try_into().map_err(|_| unknown())?,
                },
                start: SignedPrice {
                    message_hex: hex::encode(message),
                    signature_hex: hex::encode(signature),
                },
            })
        }
        _ => Err(unknown()),
    }
}

// ---------------------------------------------------------------------------
// Transactions

/// A coin and the script it is locked to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Coin {
    pub txid: String,
    pub vout: u32,
    pub satoshis: i64,
    pub locking_bytecode: Vec<u8>,
}

impl Coin {
    pub fn outpoint(&self) -> String {
        format!("{}:{}", self.txid, self.vout)
    }
}

/// Signs the inputs of `transaction` that spend `coins`, which `key` owns. Each
/// coin has to be spent; the other inputs are left as they are.
pub fn sign_coins(transaction: &mut Transaction, coins: &[Coin], key: &Key) -> Result<()> {
    let mut sources = vec![TxOutput::new(0, Vec::new())?; transaction.inputs.len()];
    for coin in coins {
        let outpoint = coin.outpoint();
        let index = transaction
            .inputs
            .iter()
            .position(|input| input.outpoint() == outpoint)
            .ok_or_else(|| Error::new(format!("The transaction does not spend {outpoint}.")))?;
        sources[index] = TxOutput::new(coin.satoshis, coin.locking_bytecode.clone())?;
        transaction.sign_p2pkh_input(index, key, &sources)?;
    }
    Ok(())
}

/// The coin that holds an offer. Its script follows from the terms.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OfferCoin {
    pub txid: String,
    pub vout: u32,
    pub satoshis: i64,
}

/// A transaction with the coins its inputs spend, in input order. An input
/// with an empty unlocking script still needs its owner's signature.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unsigned {
    pub transaction: Transaction,
    pub sources: Vec<TxOutput>,
}

impl Unsigned {
    pub(crate) fn new(
        inputs: Vec<(TxInput, TxOutput)>,
        outputs: Vec<TxOutput>,
        locktime: u32,
    ) -> Unsigned {
        let (inputs, sources) = inputs.into_iter().unzip();
        Unsigned {
            transaction: Transaction {
                version: 2,
                inputs,
                outputs,
                locktime,
            },
            sources,
        }
    }

    /// What the inputs hold and the outputs do not.
    pub fn miner_fee(&self) -> i128 {
        let sum = |outputs: &[TxOutput]| outputs.iter().map(TxOutput::sats).sum::<i128>();
        sum(&self.sources) - sum(&self.transaction.outputs)
    }
}

pub(crate) fn input_of(
    txid: &str,
    vout: u32,
    satoshis: i64,
    locking_bytecode: Vec<u8>,
    unlocking_bytecode: Vec<u8>,
    sequence: u32,
) -> Result<(TxInput, TxOutput)> {
    Ok((
        TxInput {
            prev_txid: parse_txid(txid)?,
            prev_vout: vout,
            unlocking_bytecode,
            sequence,
        },
        TxOutput::new(satoshis, locking_bytecode)?,
    ))
}

fn unsigned_input(coin: &Coin) -> Result<(TxInput, TxOutput)> {
    input_of(
        &coin.txid,
        coin.vout,
        coin.satoshis,
        coin.locking_bytecode.clone(),
        Vec::new(),
        SEQUENCE_FINAL,
    )
}

/// One side of a fill: a resting offer, or somebody's ordinary P2PKH coins.
#[derive(Debug, Clone)]
pub enum FillLeg<'a> {
    Offer {
        terms: &'a OfferTerms,
        coin: &'a OfferCoin,
    },
    Coins {
        party: Party,
        coins: &'a [Coin],
        change_locking_bytecode: Vec<u8>,
    },
}

/// Why a fill cannot be built, and the side whose offer is the reason, if one is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FillError {
    pub side: Option<Side>,
    pub message: Error,
}

impl From<Error> for FillError {
    fn from(message: Error) -> FillError {
        FillError {
            side: None,
            message,
        }
    }
}

impl From<FillError> for Error {
    fn from(error: FillError) -> Error {
        error.message
    }
}

impl FillError {
    fn of(side: Side, message: String) -> FillError {
        FillError {
            side: Some(side),
            message: Error::new(message),
        }
    }
}

/// An offer that stays open with fewer lots.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Remainder {
    pub terms: OfferTerms,
    pub vout: u32,
    pub satoshis: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FillPlan {
    pub unsigned: Unsigned,
    pub amounts: HedgeAmounts,
    pub hedge_script: Vec<u8>,
    pub start: PriceMessage,
    pub premium_satoshis: i128,
    /// What each side pays into the transaction, net of its change.
    pub short_pays: i128,
    pub long_pays: i128,
    pub short_remainder: Option<Remainder>,
    pub long_remainder: Option<Remainder>,
}

pub struct FillRequest<'a> {
    pub shape: &'a OfferShape,
    pub short: FillLeg<'a>,
    pub long: FillLeg<'a>,
    pub start: &'a SignedPrice,
    pub lots: i64,
    pub premium_bps: i64,
    pub fee_outputs: Vec<TxOutput>,
}

struct SettledLeg {
    inputs: Vec<(TxInput, TxOutput)>,
    change: Option<TxOutput>,
    paid: i128,
    remainder: Option<OfferTerms>,
}

fn total_of(coins: &[Coin]) -> i128 {
    coins.iter().map(|coin| i128::from(coin.satoshis)).sum()
}

/// What the leg puts in for `due` sats of contract and fees, its own inputs and
/// change, and `shared` bytes of what both sides use.
fn settle_leg(
    request: &FillRequest,
    side: Side,
    start_price: i64,
    counterparty: &Party,
    due: i128,
    shared: i128,
) -> std::result::Result<SettledLeg, FillError> {
    let leg = match side {
        Side::Short => &request.short,
        Side::Long => &request.long,
    };
    let name = side.as_str();
    match leg {
        FillLeg::Coins {
            coins,
            change_locking_bytecode,
            ..
        } => {
            let inputs = coins
                .iter()
                .map(unsigned_input)
                .collect::<Result<Vec<_>>>()?;
            let total = total_of(coins);
            let base = due + coins.len() as i128 * P2PKH_INPUT_BYTES + shared;
            if total < base {
                return Err(Error::new(format!(
                    "The {name} side needs {base} sats but its coins hold {total}."
                ))
                .into());
            }
            let change = total - base - P2PKH_OUTPUT_BYTES;
            if change < CHANGE_DUST {
                return Ok(SettledLeg {
                    inputs,
                    change: None,
                    paid: total,
                    remainder: None,
                });
            }
            Ok(SettledLeg {
                inputs,
                change: Some(TxOutput::new(change, change_locking_bytecode.clone())?),
                paid: total - change,
                remainder: None,
            })
        }
        FillLeg::Offer { terms, coin } => {
            let unlocking = terms.fill_unlocking(request.start, counterparty, request.lots)?;
            let length = unlocking.len();
            let input_bytes = 40 + varint_size(length) + length as i128;
            let partial = request.lots < terms.lots;
            let change_bytes = if partial {
                P2SH32_OUTPUT_BYTES
            } else {
                P2PKH_OUTPUT_BYTES
            };
            let cost = due + input_bytes + change_bytes + shared;
            let limit = terms.spend_limit(start_price, request.lots);
            if cost > limit {
                return Err(FillError::of(
                    side,
                    format!(
                        "The fill costs the {name} offer {cost} sats; its terms allow {limit}."
                    ),
                ));
            }
            let input = input_of(
                &coin.txid,
                coin.vout,
                coin.satoshis,
                terms.locking_bytecode()?,
                unlocking,
                SEQUENCE_FINAL,
            )?;
            let satoshis = i128::from(coin.satoshis);
            let change = satoshis - cost;
            let mut settled = SettledLeg {
                inputs: vec![input],
                change: None,
                paid: cost,
                remainder: None,
            };
            if partial {
                if change < P2SH32_DUST {
                    return Err(FillError::of(
                        side,
                        format!("The {name} offer's remainder would be dust."),
                    ));
                }
                let remainder = OfferTerms {
                    lots: terms.lots - request.lots,
                    ..(*terms).clone()
                };
                settled.change = Some(TxOutput::new(change, remainder.locking_bytecode()?)?);
                settled.remainder = Some(remainder);
            } else if change < CHANGE_DUST {
                settled.paid = satoshis;
            } else {
                settled.change = Some(TxOutput::new(change, terms.owner_locking_bytecode()?)?);
            }
            Ok(settled)
        }
    }
}

fn check_leg(
    request: &FillRequest,
    side: Side,
    start: &PriceMessage,
) -> std::result::Result<Party, FillError> {
    let name = side.as_str();
    let leg = match side {
        Side::Short => &request.short,
        Side::Long => &request.long,
    };
    match leg {
        FillLeg::Coins { party, coins, .. } => {
            if coins.is_empty() {
                return Err(Error::new(format!("The {name} side has no coins.")).into());
            }
            Ok(party.clone())
        }
        FillLeg::Offer { terms, coin } => {
            if terms.side != side {
                return Err(Error::new(format!(
                    "The {name} side was given a {} offer.",
                    terms.side.as_str()
                ))
                .into());
            }
            if terms.shape != *request.shape {
                return Err(FillError::of(
                    side,
                    format!("The {name} offer has different contract terms."),
                ));
            }
            if let Some(reason) = terms.fill_rejection(start, request.lots, coin.satoshis) {
                return Err(FillError::of(
                    side,
                    format!("The {name} offer cannot be filled: {reason}."),
                ));
            }
            if !terms.accepts_premium(request.premium_bps) {
                return Err(FillError::of(
                    side,
                    format!(
                        "Premium {} bps is outside the {name} offer's limit.",
                        request.premium_bps
                    ),
                ));
            }
            Ok(Party::from_public_key(&terms.owner_pubkey)?)
        }
    }
}

/// Builds the transaction that turns two sides into one AnyHedge contract. The
/// short side pays its collateral, the premium and the fee outputs; the long
/// side pays its collateral, the payout miner fee and the contract's dust, less
/// the premium. Each side also pays for its own inputs, its change and half of
/// the shared bytes.
pub fn build_fill(request: FillRequest) -> std::result::Result<FillPlan, FillError> {
    let start = parse_price_message(&request.start.message_hex)?;
    if matches!(
        (&request.short, &request.long),
        (FillLeg::Coins { .. }, FillLeg::Coins { .. })
    ) {
        return Err(Error::new("A fill needs at least one offer.").into());
    }
    if !(1..=MAX_LOTS).contains(&request.lots) {
        return Err(Error::new("lots must be a positive integer.").into());
    }
    let short_party = check_leg(&request, Side::Short, &start)?;
    let long_party = check_leg(&request, Side::Long, &start)?;

    let amounts = hedge_amounts(request.shape, start.price, request.lots);
    let hedge_script = hedge_redeem_script(
        request.shape,
        &amounts,
        start.timestamp,
        &short_party,
        &long_party,
    )?;
    let contract = TxOutput::new(
        amounts.payout_sats + ANYHEDGE_DUST + PAYOUT_BASE_BYTES + hedge_script.len() as i128,
        p2sh32_locking_bytecode(&hedge_script),
    )?;
    let premium = premium_of(amounts.sats_at_start, request.premium_bps);
    let fee_total: i128 = request.fee_outputs.iter().map(TxOutput::sats).sum();
    let fee_bytes: i128 = request.fee_outputs.iter().map(TxOutput::size).sum();
    let shared = 10 + contract.size() + fee_bytes;
    let long_shared = shared / 2;

    let mut short = settle_leg(
        &request,
        Side::Short,
        start.price,
        &long_party,
        amounts.short_input + premium + fee_total,
        shared - long_shared,
    )?;
    let mut long = settle_leg(
        &request,
        Side::Long,
        start.price,
        &short_party,
        contract.sats() - amounts.short_input - premium,
        long_shared,
    )?;

    // Covenant rule: input 0 and output 1 belong to the short offer, input 1 and output 2 to the long offer.
    let mut inputs = vec![short.inputs.remove(0), long.inputs.remove(0)];
    inputs.append(&mut short.inputs);
    inputs.append(&mut long.inputs);
    let mut fees = request.fee_outputs.into_iter();
    let mut outputs = vec![contract];
    let remainder = |leg: &mut SettledLeg, vout: u32| match (leg.remainder.take(), &leg.change) {
        (Some(terms), Some(change)) => Some(Remainder {
            terms,
            vout,
            satoshis: change.value as i64,
        }),
        _ => None,
    };
    let short_remainder = remainder(&mut short, 1);
    let long_remainder = remainder(&mut long, 2);
    if let Some(change) = short.change {
        outputs.push(change);
    } else if long.change.is_some() {
        // Keeps the long side's change at index 2 when the short side has none.
        outputs.push(match fees.next() {
            Some(fee) => fee,
            None => TxOutput::new(0, vec![OP_RETURN])?,
        });
    }
    outputs.extend(long.change);
    outputs.extend(fees);

    Ok(FillPlan {
        unsigned: Unsigned::new(inputs, outputs, 0),
        amounts,
        hedge_script,
        start,
        premium_satoshis: premium,
        short_pays: short.paid,
        long_pays: long.paid,
        short_remainder,
        long_remainder,
    })
}

impl FillPlan {
    pub fn pays(&self, side: Side) -> i128 {
        match side {
            Side::Short => self.short_pays,
            Side::Long => self.long_pays,
        }
    }

    pub fn remainder(&self, side: Side) -> Option<&Remainder> {
        match side {
            Side::Short => self.short_remainder.as_ref(),
            Side::Long => self.long_remainder.as_ref(),
        }
    }
}

/// Puts an offer on one side and a taker's coins on the other: `(short, long)`.
pub fn legs_for_take<'a>(
    terms: &'a OfferTerms,
    coin: &'a OfferCoin,
    taker: FillLeg<'a>,
) -> (FillLeg<'a>, FillLeg<'a>) {
    let offer = FillLeg::Offer { terms, coin };
    match terms.side {
        Side::Short => (offer, taker),
        Side::Long => (taker, offer),
    }
}

/// Position of an offer's input in a fill.
pub fn offer_input_index(side: Side) -> usize {
    match side {
        Side::Short => 0,
        Side::Long => 1,
    }
}

/// The side a taker of `terms` is on.
pub fn taker_side(terms: &OfferTerms) -> Side {
    other_side(terms.side)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OfferFunding {
    pub unsigned: Unsigned,
    /// Coins locked in the offer.
    pub satoshis: i64,
}

/// Unsigned funding transaction of a new offer: the locked coins, the
/// announcement and the change. `satoshis` defaults to what the terms need.
pub fn build_offer_funding(
    terms: &OfferTerms,
    coins: &[Coin],
    change_locking_bytecode: &[u8],
    satoshis: Option<i64>,
) -> Result<OfferFunding> {
    terms.validate()?;
    if coins.is_empty() {
        bail!("Funding an offer needs at least one coin.");
    }
    let required = terms.required_satoshis();
    let locked = satoshis.map_or(required, i128::from);
    if locked < required {
        bail!("The offer needs {required} sats to be fillable at every accepted price.");
    }
    let mut outputs = vec![
        TxOutput::new(locked, terms.locking_bytecode()?)?,
        TxOutput::new(0, terms.announcement()?)?,
    ];
    let total = total_of(coins);
    let fee = 9
        + varint_size(coins.len())
        + coins.len() as i128 * P2PKH_INPUT_BYTES
        + outputs.iter().map(TxOutput::size).sum::<i128>();
    if total < locked + fee {
        bail!("The coins hold {total} sats; {} are needed.", locked + fee);
    }
    let change = total - locked - fee - P2PKH_OUTPUT_BYTES;
    if change >= CHANGE_DUST {
        outputs.push(TxOutput::new(change, change_locking_bytecode.to_vec())?);
    }
    let inputs = coins.iter().map(unsigned_input).collect::<Result<_>>()?;
    Ok(OfferFunding {
        unsigned: Unsigned::new(inputs, outputs, 0),
        satoshis: i64::try_from(locked).map_err(|_| Error::new("The offer is too large."))?,
    })
}

/// Placeholder a wallet replaces with its 65-byte signature.
pub const SIGNATURE_PLACEHOLDER: [u8; 65] = [0; 65];

fn send_back(
    terms: &OfferTerms,
    coin: &OfferCoin,
    unlocking: Vec<u8>,
    sequence: u32,
    locktime: u32,
) -> Result<Unsigned> {
    let input = input_of(
        &coin.txid,
        coin.vout,
        coin.satoshis,
        terms.locking_bytecode()?,
        unlocking,
        sequence,
    )?;
    let output = TxOutput::new(coin.satoshis, terms.owner_locking_bytecode()?)?;
    let mut unsigned = Unsigned::new(vec![input], vec![output], locktime);
    let fee = unsigned.transaction.encode().len() as i128;
    let value = i128::from(coin.satoshis) - fee;
    if value < CHANGE_DUST {
        bail!("The offer holds too little to send back.");
    }
    unsigned.transaction.outputs[0].value = value as u64;
    Ok(unsigned)
}

/// What the owner's wallet signs to cancel an offer.
pub const CANCEL_CALL: ContractCall = ContractCall {
    contract_name: "OptnHedgeOffer",
    function: "cancel",
    signature_arguments: &["ownerSignature"],
};

/// Sends an offer's coins back to the owner's address; the unlocking script
/// holds a placeholder until the owner signs.
pub fn build_offer_cancel(terms: &OfferTerms, coin: &OfferCoin) -> Result<Unsigned> {
    let unlocking = terms.cancel_unlocking(&SIGNATURE_PLACEHOLDER)?;
    send_back(terms, coin, unlocking, SEQUENCE_FINAL, 0)
}

/// Puts the owner's 65-byte signature into a cancel transaction.
pub fn sign_offer_cancel(
    unsigned: &Unsigned,
    terms: &OfferTerms,
    signature: &[u8],
) -> Result<Transaction> {
    let mut transaction = unsigned.transaction.clone();
    transaction.inputs[0].unlocking_bytecode = terms.cancel_unlocking(signature)?;
    Ok(transaction)
}

/// The refund of an expired offer. Anyone may send it; it needs no signature.
pub fn build_offer_refund(terms: &OfferTerms, coin: &OfferCoin) -> Result<Unsigned> {
    let locktime = u32::from_le_bytes(uint32(terms.refund_time)?);
    let unsigned = send_back(
        terms,
        coin,
        terms.refund_unlocking()?,
        SEQUENCE_LOCKTIME,
        locktime,
    )?;
    if unsigned.miner_fee() > MAX_REFUND_FEE_SATOSHIS {
        bail!("Refund fee is above the covenant limit.");
    }
    Ok(unsigned)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::crypto::Key;
    use crate::oracle::tests::signed_price;

    pub(crate) const NOW: i64 = 1_800_000_000;

    pub(crate) fn oracle_key() -> Key {
        Key::from_secret(&[1; 32]).unwrap()
    }

    pub(crate) fn terms(side: Side, owner: u8) -> OfferTerms {
        OfferTerms {
            owner_pubkey: Key::from_secret(&[owner; 32]).unwrap().public_key_hex(),
            side,
            shape: OfferShape {
                oracle_public_key: oracle_key().public_key_hex(),
                nominal_units_per_lot: 1_000,
                low_liquidation_bps: 7_500,
                high_liquidation_bps: 100_000,
                is_simple_hedge: false,
                duration_in_seconds: 604_800,
            },
            limit_premium_bps: 25,
            fee_bps: if side == Side::Short { 40 } else { 0 },
            fixed_cost_satoshis: fixed_cost_satoshis(side),
            min_start_price: 38_000,
            max_start_price: 42_000,
            valid_from: NOW,
            valid_until: NOW + 86_400,
            refund_time: NOW + 86_400,
            min_fill_lots: 2,
            lots: 10,
        }
    }

    fn offer_coin(terms: &OfferTerms, byte: u8) -> OfferCoin {
        OfferCoin {
            txid: hex::encode([byte; 32]),
            vout: 0,
            satoshis: terms.required_satoshis() as i64,
        }
    }

    fn fill<'a>(
        short: &'a (OfferTerms, OfferCoin),
        long: &'a (OfferTerms, OfferCoin),
        start: &'a SignedPrice,
        lots: i64,
    ) -> std::result::Result<FillPlan, FillError> {
        build_fill(FillRequest {
            shape: &short.0.shape,
            short: FillLeg::Offer {
                terms: &short.0,
                coin: &short.1,
            },
            long: FillLeg::Offer {
                terms: &long.0,
                coin: &long.1,
            },
            start,
            lots,
            premium_bps: 25,
            fee_outputs: Vec::new(),
        })
    }

    #[test]
    fn announcements_round_trip_and_refuse_changes_that_break_the_terms() {
        for side in [Side::Short, Side::Long] {
            let mut terms = terms(side, 3);
            terms.limit_premium_bps = -7;
            let script = terms.announcement().unwrap();
            assert_eq!(decode_announcement(&script), Some(terms));
            assert_eq!(decode_announcement(&script[..script.len() - 1]), None);
            let mut flagged = script.clone();
            flagged[announcement_header().len() + 33] |= 4;
            assert_eq!(decode_announcement(&flagged), None);
        }
    }

    #[test]
    fn terms_hold_on_both_sides_of_every_limit() {
        type Change = fn(&mut OfferTerms, i64);
        let limits: [(Change, i64, i64); 9] = [
            (|t, v| t.shape.low_liquidation_bps = v, 1, 9_999),
            (|t, v| t.shape.high_liquidation_bps = v, 10_001, 1_000_000),
            (|t, v| t.limit_premium_bps = v, -10_000, 10_000),
            (|t, v| t.fee_bps = v, 0, 1_000),
            (|t, v| t.fixed_cost_satoshis = v, 0, 100_000),
            (|t, v| t.lots = v, 1, 100_000),
            (|t, v| t.min_fill_lots = v, 1, 100_000),
            (|t, v| t.max_start_price = v, 38_000, UINT31),
            (|t, v| t.valid_until = v, NOW, NOW + 86_400),
        ];
        let valid = |change: Change, value| {
            let mut terms = terms(Side::Short, 3);
            // Leaves room for the lowest liquidation price.
            terms.min_start_price = 38_000;
            change(&mut terms, value);
            if terms.shape.low_liquidation_bps == 1 {
                terms.min_start_price = 1_000_000;
                terms.max_start_price = 1_000_000;
            }
            terms.validate().is_ok()
        };
        for (index, (change, min, max)) in limits.into_iter().enumerate() {
            assert!(valid(change, min), "{index} at its minimum");
            assert!(valid(change, max), "{index} at its maximum");
            assert!(!valid(change, min - 1), "{index} below its minimum");
            assert!(!valid(change, max + 1), "{index} above its maximum");
        }
        let mut window = terms(Side::Short, 3);
        window.refund_time = window.valid_from + window.shape.duration_in_seconds / 2;
        assert!(window.validate().is_ok());
        window.refund_time += 1;
        assert!(window.validate().is_err());
    }

    #[test]
    fn a_partial_fill_leaves_an_offer_with_the_rest() {
        let short = terms(Side::Short, 3);
        let mut long = terms(Side::Long, 4);
        long.lots = 4;
        let short = (short.clone(), offer_coin(&short, 0xaa));
        let long = (long.clone(), offer_coin(&long, 0xbb));
        let start = signed_price(&oracle_key(), NOW + 5, 9, 40_000);
        let plan = fill(&short, &long, &start, 4).unwrap();
        let rest = plan.remainder(Side::Short).unwrap();
        assert_eq!((rest.terms.lots, rest.vout), (6, 1));
        assert_eq!(plan.long_remainder, None);
        let outputs = &plan.unsigned.transaction.outputs;
        assert_eq!(
            outputs[1].locking_field,
            rest.terms.locking_bytecode().unwrap()
        );
        assert_eq!(
            outputs[2].locking_field,
            long.0.owner_locking_bytecode().unwrap()
        );
        let size = plan.unsigned.transaction.encode().len() as i128;
        assert!((size..size + 10).contains(&plan.unsigned.miner_fee()));
        match decode_offer_spend(&plan.unsigned.transaction.inputs[0].unlocking_bytecode) {
            Ok(OfferSpend::Fill {
                lots,
                start: used,
                counterparty,
            }) => {
                assert_eq!((lots, used), (4, start.clone()));
                assert_eq!(hex::encode(counterparty.public_key), long.0.owner_pubkey);
            }
            other => panic!("{other:?}"),
        }
        // One lot less than the minimum, and one more than the long offer has.
        for (lots, side) in [(1, Side::Short), (5, Side::Long)] {
            assert_eq!(
                fill(&short, &long, &start, lots).unwrap_err().side,
                Some(side)
            );
        }
        for (time, price, side) in [
            (NOW - 1, 40_000, Side::Short),
            (NOW + 86_401, 40_000, Side::Short),
            (NOW, 37_999, Side::Short),
            (NOW, 42_001, Side::Short),
        ] {
            let start = signed_price(&oracle_key(), time, 9, price);
            assert_eq!(fill(&short, &long, &start, 4).unwrap_err().side, Some(side));
        }
    }

    #[test]
    fn coins_locked_in_an_offer_cover_the_worst_split() {
        let mut offer = terms(Side::Long, 3);
        offer.min_fill_lots = 3;
        let each = i128::from(offer.fixed_cost_satoshis);
        // 10 lots in fills of at least 3: four fills at most.
        assert_eq!(
            offer.required_satoshis(),
            offer.spend_limit(offer.min_start_price, 10) + 3 * each + 16
        );
        offer.min_fill_lots = 10;
        assert_eq!(
            offer.required_satoshis(),
            offer.spend_limit(offer.min_start_price, 10) + 4
        );
    }

    #[test]
    fn funding_cancel_and_refund_pay_one_sat_per_byte() {
        let terms = terms(Side::Short, 3);
        let owner = Key::from_secret(&[3; 32]).unwrap();
        let required = terms.required_satoshis() as i64;
        let coin = |satoshis| Coin {
            txid: hex::encode([7; 32]),
            vout: 1,
            satoshis,
            locking_bytecode: owner.p2pkh_locking_bytecode(),
        };
        let change = owner.p2pkh_locking_bytecode();
        let fund = |satoshis| build_offer_funding(&terms, &[coin(satoshis)], &change, None);
        let funding = fund(required + 100_000).unwrap();
        let mut signed = funding.unsigned.transaction.clone();
        signed
            .sign_p2pkh_input(0, &owner, &funding.unsigned.sources)
            .unwrap();
        let size = signed.encode().len() as i128;
        assert!((size..size + 4).contains(&funding.unsigned.miner_fee()));
        let fee = funding.unsigned.miner_fee() as i64 - 34;
        assert_eq!(
            fund(required + fee)
                .unwrap()
                .unsigned
                .transaction
                .outputs
                .len(),
            2
        );
        assert!(fund(required + fee - 1).is_err());

        let offer = OfferCoin {
            txid: signed.txid(),
            vout: 0,
            satoshis: funding.satoshis,
        };
        for unsigned in [
            build_offer_cancel(&terms, &offer).unwrap(),
            build_offer_refund(&terms, &offer).unwrap(),
        ] {
            let size = unsigned.transaction.encode().len() as i128;
            assert_eq!(unsigned.miner_fee(), size);
        }
        let refund = build_offer_refund(&terms, &offer).unwrap().transaction;
        assert_eq!(i64::from(refund.locktime), terms.refund_time);
        assert_eq!(
            decode_offer_spend(&refund.inputs[0].unlocking_bytecode),
            Ok(OfferSpend::Refund)
        );
    }
}
