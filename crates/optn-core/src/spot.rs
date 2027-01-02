// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! Spot orders (`contracts/spot_order.cash`): BCH against a dollar token, at a
//! price that the maker names. An order is one coin. Filling it swaps in place,
//! in the output with the number of its input, so orders and pools that keep the
//! same rule fit into one transaction. The format is described in `docs/spot.md`.

use crate::crypto::parse_public_key;
use crate::draft::{locking_bytecode_of_key, Draft, Holding, WalletCoin, TOKEN_OUTPUT_SATOSHIS};
use crate::market::{Deal, Level};
use crate::offer::{
    check_range, code, is_lower_hex_key, CHANGE_DUST, SEQUENCE_LOCKTIME, SIGNATURE_PLACEHOLDER,
    UINT31,
};
use crate::script::{p2sh32_locking_bytecode, push_data, push_number, read_pushes, OP_RETURN};
use crate::solver::{complete_with, Leg, Source};
use crate::tx::{Assets, NftData, TokenAmount, TxOutput, NFT_CAPABILITY_NONE, SEQUENCE_FINAL};
use crate::wallet_connect::ContractCall;
use crate::{bail, Error, Result, SATS_PER_BCH};
use serde::{Deserialize, Serialize};

const SPOT_CODE_HEX: &str = include_str!("spot_order_covenant.hex");
const CONTRACT_NAME: &str = "OptnSpotOrder";
pub const ANNOUNCEMENT_TAG: &[u8] = b"OSO1";
const ANNOUNCEMENT_BYTES: usize = 122;
/// So many terms stand before the code in the script of an order.
const TERMS_IN_SCRIPT: usize = 8;
/// Satoshis that stay in an order next to what it trades. They carry the tokens
/// and pay for the way home.
pub const RESERVE: i64 = 2_000;
/// What the covenant lets the miner fee of the way home be.
pub const MAX_HOME_FEE: i64 = 1_000;
/// The covenant asks for no fee below this.
pub const LEAST_FEE: i64 = 1_000;
/// A fee counts in millionths of the satoshis that change hands.
pub const RATE_UNIT: i64 = 1_000_000;
/// One part in a hundred.
const MAX_RATE: i64 = 10_000;
/// The least that an order trades, and the least that it lets one fill be.
pub const MIN_SATOSHIS: i64 = 10_000;
const MAX_SATOSHIS: i64 = 21_000_000 * SATS_PER_BCH as i64;
/// More than any price of a BCH in a token with 6 decimals.
const MAX_PRICE: i64 = 1_000_000_000_000_000;
/// Smaller numbers would be block heights to the script.
const MIN_TIME: i64 = 500_000_000;
/// Orders that one transaction can fill or take back.
pub const MAX_ORDERS: usize = 20;

/// What the maker does with BCH.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SpotSide {
    /// The order holds BCH and wants the token.
    Sell,
    /// The order holds the token and wants BCH.
    Buy,
}

/// What whoever fills an order pays to the site on which it was made.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpotFee {
    /// Millionths of the satoshis that change hands.
    pub rate: i64,
    /// It goes to the P2SH32 address of this hash, as the script has it.
    pub script_hash: String,
}

/// What the maker commits to. How much they trade is what the order's coin holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpotTerms {
    /// Takes the order back. Everything goes to its P2PKH address.
    pub maker_pubkey: String,
    pub side: SpotSide,
    /// The dollar token, in display order like a txid.
    pub category: String,
    /// The smallest units of the token for one BCH.
    #[serde(with = "crate::number::text")]
    pub price: i64,
    /// The least that one fill swaps, unless it takes all that is left.
    #[serde(with = "crate::number::text")]
    pub min_satoshis: i64,
    /// From this median time past on (unix seconds), anyone may send the order home.
    pub end: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fee: Option<SpotFee>,
}

/// The coin of an order, and what its script says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpotOrder {
    pub terms: SpotTerms,
    pub coin: Holding,
    /// The commitment of an NFT that somebody has put into the coin with a fill. It has
    /// no rights of its own, because the contract refuses one that has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nft: Option<String>,
}

/// What changes hands between an order and whoever fills it. The fee comes on top.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Swap {
    #[serde(with = "crate::number::text")]
    pub satoshis: i64,
    #[serde(with = "crate::number::text")]
    pub tokens: i64,
    #[serde(with = "crate::number::text")]
    pub fee: i64,
}

/// A part of an order, or all of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpotFill {
    pub order: SpotOrder,
    /// What the maker sells or buys in this fill. Rounded to what the tokens can express.
    #[serde(with = "crate::number::text")]
    pub satoshis: i64,
}

/// How the coin of an order was spent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpotSpend {
    Fill,
    Cancel,
    Home,
}

pub(crate) fn divide_up(amount: i128, by: i128) -> i128 {
    (amount + by - 1) / by
}

pub(crate) fn fit(amount: i128) -> i64 {
    i64::try_from(amount).unwrap_or(i64::MAX)
}

impl SpotFee {
    pub(crate) fn hash_bytes(&self) -> Result<[u8; 32]> {
        let is_lower = self.script_hash == self.script_hash.to_ascii_lowercase();
        let bytes = hex::decode(&self.script_hash).ok();
        let bytes = bytes.and_then(|bytes| bytes.try_into().ok());
        let bytes = bytes.filter(|_| is_lower);
        bytes.ok_or_else(|| Error::new("The fee of an order goes to a script hash of 32 bytes."))
    }

    /// What the covenant asks for when so much changes hands.
    pub fn on(&self, satoshis: i64) -> i64 {
        let fee = i128::from(satoshis) * i128::from(self.rate) / i128::from(RATE_UNIT);
        if fee < LEAST_FEE.into() {
            return 0;
        }
        fit(fee)
    }

    /// The smallest swap on which there is a fee. An order that allows smaller
    /// ones can be filled around it.
    pub fn least_swap(&self) -> i64 {
        let least = i128::from(LEAST_FEE) * i128::from(RATE_UNIT);
        fit(divide_up(least, i128::from(self.rate.max(1))))
    }
}

impl SpotTerms {
    pub fn validate(&self) -> Result<()> {
        let maker = &self.maker_pubkey;
        if !is_lower_hex_key(maker) || parse_public_key(maker).is_err() {
            bail!("The makerPubkey of an order must be a compressed public key.");
        }
        self.tokens(1).category_bytes()?;
        if self.category != self.category.to_ascii_lowercase() {
            bail!("A token category is written in lower case.");
        }
        let checks = [
            ("price", self.price, 1, MAX_PRICE),
            ("minSatoshis", self.min_satoshis, MIN_SATOSHIS, MAX_SATOSHIS),
            ("end", self.end, MIN_TIME, UINT31),
        ];
        for (name, value, min, max) in checks {
            check_range(&format!("Order {name}"), value, min, max)?;
        }
        if let Some(fee) = &self.fee {
            fee.hash_bytes()?;
            check_range("Order fee rate", fee.rate, 1, MAX_RATE)?;
        }
        Ok(())
    }

    fn tokens(&self, amount: i64) -> TokenAmount {
        TokenAmount {
            category: self.category.clone(),
            amount,
        }
    }

    /// Tokens that so many satoshis cost at the price, rounded down.
    fn worth(&self, satoshis: i64) -> i128 {
        i128::from(satoshis) * i128::from(self.price) / SATS_PER_BCH
    }

    /// The least satoshis that so many tokens buy from a buyer, rounded up.
    pub(crate) fn cost(&self, tokens: i128) -> i128 {
        divide_up(tokens * SATS_PER_BCH, self.price.into())
    }

    /// Whether a coin can be an order of these terms, a fresh one or one that is partly filled.
    pub fn check_coin(&self, held: &Assets) -> Result<()> {
        if let Some(token) = &held.token {
            if token.category != self.category {
                bail!("The order holds another token than the one it names.");
            }
            check_range("Tokens in an order", token.amount, 1, i64::MAX)?;
        }
        let least = match (self.side, &held.token) {
            (SpotSide::Buy, None) => bail!("The order holds no tokens to buy with."),
            (SpotSide::Sell, _) => RESERVE + self.min_satoshis,
            (SpotSide::Buy, _) => RESERVE,
        };
        check_range("Satoshis in an order", held.satoshis, least, MAX_SATOSHIS)?;
        if self.is_filled(held) {
            bail!("The order is for less than it lets one fill be.");
        }
        Ok(())
    }

    /// What a new order locks that sells `satoshis`, or buys them.
    pub fn coin_for(&self, satoshis: i64) -> Result<Assets> {
        self.validate()?;
        check_range("An order", satoshis, self.min_satoshis, MAX_SATOSHIS)?;
        let held = match self.side {
            SpotSide::Sell => Assets {
                satoshis: satoshis + RESERVE,
                token: None,
            },
            SpotSide::Buy => Assets {
                satoshis: RESERVE,
                token: Some(self.tokens(fit(self.worth(satoshis)))),
            },
        };
        self.check_coin(&held)?;
        Ok(held)
    }

    /// The BCH that the order still sells or buys.
    pub fn open_satoshis(&self, held: &Assets) -> i64 {
        match (self.side, &held.token) {
            (SpotSide::Sell, _) => (held.satoshis - RESERVE).max(0),
            (SpotSide::Buy, Some(token)) => fit(self.cost(token.amount.into())),
            (SpotSide::Buy, None) => 0,
        }
    }

    /// Whether so little is left that anyone may send the order home.
    pub fn is_filled(&self, held: &Assets) -> bool {
        let tokens = held.token.as_ref().map_or(0, |token| token.amount);
        match self.side {
            SpotSide::Sell => held.satoshis - RESERVE < self.min_satoshis,
            SpotSide::Buy => {
                i128::from(tokens) * SATS_PER_BCH
                    < i128::from(self.min_satoshis) * i128::from(self.price)
            }
        }
    }

    /// What somebody swaps who wants to buy or sell `satoshis` here. Tokens come
    /// in whole units only: they get as much as their last unit pays for, and
    /// never pay for more than that.
    pub fn swap(&self, held: &Assets, satoshis: i64) -> Result<Swap> {
        let open = self.open_satoshis(held);
        check_range("What an order is filled with", satoshis, 1, open)?;
        let (satoshis, tokens) = match self.side {
            SpotSide::Sell => {
                let worth = i128::from(satoshis) * i128::from(self.price);
                let tokens = divide_up(worth, SATS_PER_BCH);
                let bought = tokens * SATS_PER_BCH / i128::from(self.price);
                (bought.min(open.into()), tokens)
            }
            SpotSide::Buy => {
                let most = held.token.as_ref().map_or(0, |token| token.amount);
                let tokens = self.worth(satoshis).min(most.into());
                // Rounding must not take the swap below what the order allows.
                let least = satoshis.min(self.min_satoshis);
                (self.cost(tokens).max(least.into()), tokens)
            }
        };
        let (satoshis, tokens) = (fit(satoshis), fit(tokens));
        if tokens == 0 {
            bail!("So little BCH is worth less than one unit of the token.");
        }
        let is_all = match self.side {
            SpotSide::Sell => satoshis == open,
            SpotSide::Buy => held.token.as_ref().is_some_and(|t| t.amount == tokens),
        };
        if satoshis < self.min_satoshis && !is_all {
            bail!(
                "This order is filled with {} sats or more at once, or with all of it.",
                self.min_satoshis
            );
        }
        let fee = self.fee.as_ref().map_or(0, |fee| fee.on(satoshis));
        Ok(Swap {
            satoshis,
            tokens,
            fee,
        })
    }

    /// What the order holds after a swap.
    pub(crate) fn after(&self, held: &Assets, swap: &Swap) -> Assets {
        let tokens = held.token.as_ref().map_or(0, |token| token.amount);
        let (satoshis, tokens) = match self.side {
            SpotSide::Sell => (held.satoshis - swap.satoshis, tokens + swap.tokens),
            SpotSide::Buy => (held.satoshis + swap.satoshis, tokens - swap.tokens),
        };
        Assets {
            satoshis,
            token: (tokens > 0).then(|| self.tokens(tokens)),
        }
    }

    /// The price for whoever fills the order, with the fee in it, and how much
    /// there is. They buy from a seller and sell to a buyer.
    pub fn level(&self, held: &Assets) -> Option<(Deal, Level)> {
        let satoshis = self.open_satoshis(held);
        let rate = self.fee.as_ref().map_or(0, |fee| i128::from(fee.rate));
        let (price, unit) = (i128::from(self.price), i128::from(RATE_UNIT));
        let (deal, price) = match self.side {
            SpotSide::Sell => (Deal::Buy, divide_up(price * unit, unit - rate)),
            SpotSide::Buy => (Deal::Sell, price * unit / (unit + rate)),
        };
        let price = i64::try_from(price).ok()?;
        (satoshis > 0 && price > 0).then_some((deal, Level { price, satoshis }))
    }

    pub fn redeem_script(&self) -> Result<Vec<u8>> {
        self.validate()?;
        let (rate, hash) = match &self.fee {
            Some(fee) => (fee.rate, fee.hash_bytes()?),
            None => (0, [0; 32]),
        };
        let mut script = Vec::new();
        push_data(&mut script, &hash);
        for number in [rate, self.end, self.min_satoshis, self.price] {
            push_number(&mut script, number.into());
        }
        push_data(&mut script, &self.tokens(1).category_bytes()?);
        push_number(&mut script, i128::from(self.side == SpotSide::Sell));
        push_data(&mut script, &self.maker_bytes()?);
        script.extend(code(SPOT_CODE_HEX));
        Ok(script)
    }

    pub fn locking_bytecode(&self) -> Result<Vec<u8>> {
        Ok(p2sh32_locking_bytecode(&self.redeem_script()?))
    }

    pub fn maker_locking_bytecode(&self) -> Result<Vec<u8>> {
        locking_bytecode_of_key(&self.maker_pubkey)
    }

    fn maker_bytes(&self) -> Result<Vec<u8>> {
        hex::decode(&self.maker_pubkey).map_err(|_| Error::new("Invalid key of a maker."))
    }

    /// The `OP_RETURN` next to the order's coin that says what its script is:
    /// with it anybody can find the order on the chain and fill it.
    pub fn announcement(&self) -> Result<Vec<u8>> {
        self.validate()?;
        let (rate, hash) = match &self.fee {
            Some(fee) => (fee.rate, fee.hash_bytes()?),
            None => (0, [0; 32]),
        };
        let mut script = announcement_header();
        script.extend(self.maker_bytes()?);
        script.push(u8::from(self.side == SpotSide::Sell));
        script.extend_from_slice(&self.tokens(1).category_bytes()?);
        script.extend_from_slice(&self.price.to_le_bytes());
        script.extend_from_slice(&self.min_satoshis.to_le_bytes());
        script.extend_from_slice(&(self.end as u32).to_le_bytes());
        script.extend_from_slice(&(rate as u32).to_le_bytes());
        script.extend_from_slice(&hash);
        Ok(script)
    }

    /// The unlocking script of function `selector`, in the order the script reads it.
    pub(crate) fn unlocking(&self, selector: i128, signature: Option<&[u8]>) -> Result<Vec<u8>> {
        let mut unlocking = Vec::new();
        if let Some(signature) = signature {
            push_data(&mut unlocking, signature);
        }
        push_number(&mut unlocking, selector);
        push_data(&mut unlocking, &self.redeem_script()?);
        Ok(unlocking)
    }
}

fn announcement_header() -> Vec<u8> {
    let mut header = vec![OP_RETURN];
    push_data(&mut header, ANNOUNCEMENT_TAG);
    header.extend_from_slice(&[0x4c, ANNOUNCEMENT_BYTES as u8]);
    header
}

/// Terms from an announcement output; `None` when it is something else or its terms are not valid.
pub fn decode_announcement(locking_bytecode: &[u8]) -> Option<SpotTerms> {
    let data = locking_bytecode.strip_prefix(announcement_header().as_slice())?;
    if data.len() != ANNOUNCEMENT_BYTES {
        return None;
    }
    let long = |at: usize| i64::from_le_bytes(data[at..at + 8].try_into().unwrap_or_default());
    let short = |at: usize| {
        let bytes = data[at..at + 4].try_into().unwrap_or_default();
        i64::from(u32::from_le_bytes(bytes))
    };
    let mut category = data[34..66].to_vec();
    category.reverse();
    let rate = short(86);
    let terms = SpotTerms {
        maker_pubkey: hex::encode(&data[..33]),
        side: match data[33] {
            1 => SpotSide::Sell,
            _ => SpotSide::Buy,
        },
        category: hex::encode(category),
        price: long(66),
        min_satoshis: long(74),
        end: short(82),
        fee: (rate != 0).then(|| SpotFee {
            rate,
            script_hash: hex::encode(&data[90..]),
        }),
    };
    // Also refuses a side that is neither, or an address without a fee.
    (terms.announcement().ok()? == locking_bytecode).then_some(terms)
}

/// What an input does to an order. An error for every other input.
pub fn decode_spend(unlocking_bytecode: &[u8]) -> Result<SpotSpend> {
    let pushes = read_pushes(unlocking_bytecode)
        .map_err(|_| Error::new("The order's input is not push-only."))?;
    let Some((script, arguments)) = pushes.split_last() else {
        bail!("The input is empty.");
    };
    if !script.ends_with(&code(SPOT_CODE_HEX)) {
        bail!("The input does not spend a spot order.");
    }
    match arguments {
        [selector] if selector.is_empty() => Ok(SpotSpend::Fill),
        [_, selector] if selector.as_slice() == [1] => Ok(SpotSpend::Cancel),
        [selector] if selector.as_slice() == [2] => Ok(SpotSpend::Home),
        _ => bail!("Unknown spend of an order."),
    }
}

/// The maker who took an order back with this input, and the locking script of the
/// order. Only when the coin that it spends has that script, the maker has signed: other
/// coins can take the same words and ask for nothing.
pub fn taken_back_by(unlocking_bytecode: &[u8]) -> Option<(String, Vec<u8>)> {
    if decode_spend(unlocking_bytecode) != Ok(SpotSpend::Cancel) {
        return None;
    }
    let script = read_pushes(unlocking_bytecode).ok()?.pop()?;
    let terms = script.strip_suffix(code(SPOT_CODE_HEX).as_slice())?;
    // The script begins with its terms, and the key of the maker is the last one.
    let terms = read_pushes(terms).ok()?;
    let maker = terms.last().filter(|_| terms.len() == TERMS_IN_SCRIPT)?;
    Some((hex::encode(maker), p2sh32_locking_bytecode(&script)))
}

// ---------------------------------------------------------------------------
// Transactions

fn check_count(count: usize) -> Result<()> {
    if !(1..=MAX_ORDERS).contains(&count) {
        bail!("One transaction is for 1 to {MAX_ORDERS} orders.");
    }
    Ok(())
}

/// Puts an order for `satoshis` on offer, next to its announcement. It takes the
/// place of `old` ones by the same maker, which pay for it first.
pub fn build_order(
    terms: &SpotTerms,
    satoshis: i64,
    old: &[SpotOrder],
    wallet: &[WalletCoin],
) -> Result<Draft> {
    let held = terms.coin_for(satoshis)?;
    if old.len() > MAX_ORDERS {
        bail!("A new order takes the place of at most {MAX_ORDERS} old ones.");
    }
    let mut draft = Draft::new(0);
    for order in old {
        if order.terms.maker_pubkey != terms.maker_pubkey {
            bail!("Only the maker of an order can take it back.");
        }
        take_back(&mut draft, order)?;
    }
    draft.pay(&held, &terms.locking_bytecode()?)?;
    let announcement = TxOutput::new(0, terms.announcement()?)?;
    draft.unsigned.transaction.outputs.push(announcement);
    draft.complete(wallet, &terms.maker_locking_bytecode()?)
}

/// Fills all of `fills` at once. What the orders give, and what the wallet's
/// coins hold beyond what they want, goes to the wallet's key `taker`. Orders
/// that sell and orders that buy may stand side by side and pay each other.
pub fn build_fill(fills: &[SpotFill], taker: &str, wallet: &[WalletCoin]) -> Result<Draft> {
    check_count(fills.len())?;
    let mut legs = Vec::new();
    for SpotFill { order, satoshis } in fills {
        legs.push(Leg {
            source: Source::Order(order),
            deal: order.deal(),
            swap: order.terms.swap(&order.coin.assets, *satoshis)?,
        });
    }
    complete_with(
        Draft::new(0),
        &legs,
        None,
        wallet,
        &locking_bytecode_of_key(taker)?,
    )
}

/// Takes orders of one maker back. The maker signs, and gets everything they hold.
pub fn build_cancel(orders: &[SpotOrder]) -> Result<Draft> {
    check_count(orders.len())?;
    let mut draft = Draft::new(0);
    for order in orders {
        if order.terms.maker_pubkey != orders[0].terms.maker_pubkey {
            bail!("Orders of different makers are taken back one after the other.");
        }
        take_back(&mut draft, order)?;
    }
    send_home(&orders[0].terms, draft, None)
}

/// An output of an order or of its maker, with the NFT that somebody has put in.
fn output_with(
    nft: Option<&String>,
    terms: &SpotTerms,
    held: &Assets,
    locking_bytecode: &[u8],
) -> Result<TxOutput> {
    let Some(commitment) = nft else {
        return TxOutput::holding(held, locking_bytecode);
    };
    let nft = NftData {
        category: terms.category.clone(),
        capability: NFT_CAPABILITY_NONE,
        commitment_hex: commitment.clone(),
        amount: held.token.as_ref().map_or(0, |token| token.amount),
    };
    TxOutput::holding_nft(held.satoshis, &nft, locking_bytecode)
}

fn take_back(draft: &mut Draft, SpotOrder { terms, coin, nft }: &SpotOrder) -> Result<()> {
    draft.call = Some(ContractCall {
        contract_name: CONTRACT_NAME,
        function: "cancel",
        signature_arguments: &["makerSignature"],
    });
    let index = draft.unsigned.sources.len();
    draft.signers.push((index, terms.maker_pubkey.clone()));
    let unlocking = terms.unlocking(1, Some(&SIGNATURE_PLACEHOLDER))?;
    let source = output_with(
        nft.as_ref(),
        terms,
        &coin.assets,
        &terms.locking_bytecode()?,
    )?;
    draft.spend_output(coin, source, unlocking, SEQUENCE_FINAL)
}

/// Sends an order home that is filled or over. Anyone may do it, and nobody signs.
pub fn build_home(SpotOrder { terms, coin, nft }: &SpotOrder) -> Result<Draft> {
    let locktime = match terms.is_filled(&coin.assets) {
        true => 0,
        false => terms.end as u32,
    };
    let mut draft = Draft::new(locktime);
    let unlocking = terms.unlocking(2, None)?;
    let (nft, held) = (nft.as_ref(), &coin.assets);
    let source = output_with(nft, terms, held, &terms.locking_bytecode()?)?;
    draft.spend_output(coin, source, unlocking, SEQUENCE_LOCKTIME)?;
    // The contract wants the category of the order back in the output. Without dollars
    // only the NFT shows it.
    send_home(terms, draft, nft.filter(|_| held.token.is_none()))
}

/// Everything the inputs hold goes to the maker in one output, less the miner fee. An
/// NFT stays out where it can: many wallets do not spend a coin with one.
fn send_home(terms: &SpotTerms, mut draft: Draft, nft: Option<&String>) -> Result<Draft> {
    let (satoshis, tokens) = draft.left_over()?;
    let mut tokens = tokens.into_iter();
    let token = tokens.next().map(|(category, amount)| TokenAmount {
        category,
        amount: fit(amount),
    });
    if tokens.next().is_some() {
        bail!("Orders in different tokens are taken back one after the other.");
    }
    let mut held = Assets {
        satoshis: fit(satoshis),
        token,
    };
    let output = output_with(nft, terms, &held, &terms.maker_locking_bytecode()?)?;
    let least = match output.has_token() {
        true => TOKEN_OUTPUT_SATOSHIS,
        false => CHANGE_DUST as i64,
    };
    draft.unsigned.transaction.outputs.push(output);
    held.satoshis -= draft.signed_size() as i64;
    if held.satoshis < least {
        bail!("The order holds too little to send home.");
    }
    draft.unsigned.transaction.outputs[0].value = held.satoshis as u64;
    Ok(draft)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::anyhedge::tests::key;

    const HASH: &str = "abababababababababababababababababababababababababababababababab";
    const BCH: i64 = SATS_PER_BCH as i64;

    fn terms(side: SpotSide) -> SpotTerms {
        SpotTerms {
            maker_pubkey: key(1).public_key_hex(),
            side,
            category: format!("01{}", "cd".repeat(31)),
            price: 18_463,
            min_satoshis: 1_000_000,
            end: 1_800_000_000,
            fee: Some(SpotFee {
                rate: 1_000,
                script_hash: HASH.into(),
            }),
        }
    }

    fn order(terms: &SpotTerms, assets: Assets) -> SpotOrder {
        SpotOrder {
            terms: terms.clone(),
            coin: coin(7, assets),
            nft: None,
        }
    }

    fn coin(vout: u32, assets: Assets) -> Holding {
        Holding {
            txid: "ef".repeat(32),
            vout,
            assets,
        }
    }

    fn wallet() -> Vec<WalletCoin> {
        let token = terms(SpotSide::Sell).tokens(100_000);
        let held = [
            (300_000_000, None),
            (50_000, None),
            (1_000, Some(token.clone())),
            (1_000, Some(token)),
        ];
        let coins = held.into_iter().zip(100..);
        let coins = coins.map(|((satoshis, token), vout)| WalletCoin {
            public_key: key(2).public_key_hex(),
            coin: coin(vout, Assets { satoshis, token }),
        });
        coins.collect()
    }

    fn outputs(draft: &Draft) -> Vec<(i64, i64, Vec<u8>)> {
        let outputs = draft.unsigned.transaction.outputs.iter();
        let read = outputs.map(|output| match output.contents() {
            Ok((held, script)) => {
                let tokens = held.token.map_or(0, |token| token.amount);
                (held.satoshis, tokens, script.to_vec())
            }
            Err(_) => (0, 0, Vec::new()),
        });
        read.collect()
    }

    #[test]
    fn an_announcement_holds_the_terms() {
        let mut free = terms(SpotSide::Buy);
        free.fee = None;
        for terms in [terms(SpotSide::Sell), terms(SpotSide::Buy), free.clone()] {
            let script = terms.announcement().unwrap();
            assert_eq!(decode_announcement(&script), Some(terms.clone()));
            assert_eq!(script.len(), 1 + 5 + 2 + ANNOUNCEMENT_BYTES);
            assert_eq!(decode_announcement(&script[..script.len() - 1]), None);
            assert_eq!(decode_announcement(&[&script[..], &[0]].concat()), None);
            let mut other = script.clone();
            other[2] ^= 1;
            assert_eq!(decode_announcement(&other), None);
        }
        // A side that is neither, an address without a fee, and a price of nothing.
        let script = free.announcement().unwrap();
        for (at, byte) in [(8 + 33, 2), (8 + 90, 1)] {
            let mut wrong = script.clone();
            wrong[at] = byte;
            assert_eq!(decode_announcement(&wrong), None, "{at}");
        }
        let mut wrong = script;
        wrong[8 + 66..8 + 74].fill(0);
        assert_eq!(decode_announcement(&wrong), None);
    }

    #[test]
    fn terms_hold_on_both_sides_of_every_limit() {
        type Change = fn(&mut SpotTerms, i64);
        let limits: [(Change, i64, i64); 4] = [
            (|t, v| t.price = v, 1, MAX_PRICE),
            (|t, v| t.min_satoshis = v, MIN_SATOSHIS, MAX_SATOSHIS),
            (|t, v| t.end = v, MIN_TIME, UINT31),
            (|t, v| t.fee.as_mut().unwrap().rate = v, 1, MAX_RATE),
        ];
        for (at, (change, min, max)) in limits.into_iter().enumerate() {
            for (value, is_valid) in [(min - 1, false), (min, true), (max, true), (max + 1, false)]
            {
                let mut terms = terms(SpotSide::Sell);
                change(&mut terms, value);
                assert_eq!(terms.validate().is_ok(), is_valid, "{at}: {value}");
                assert_eq!(terms.redeem_script().is_ok(), is_valid);
                assert_eq!(terms.announcement().is_ok(), is_valid);
            }
        }
        for wrong in [&HASH[2..], &HASH.to_uppercase(), "xy"] {
            let mut terms = terms(SpotSide::Sell);
            terms.fee.as_mut().unwrap().script_hash = wrong.into();
            assert!(terms.validate().is_err(), "{wrong}");
        }
        for wrong in [&HASH[2..], &HASH.to_uppercase(), "xy"] {
            let category = wrong.into();
            let terms = SpotTerms {
                category,
                ..terms(SpotSide::Sell)
            };
            assert!(terms.validate().is_err(), "{wrong}");
        }
    }

    #[test]
    fn nobody_gives_bch_for_nothing() {
        let mut buy = terms(SpotSide::Buy);
        (buy.min_satoshis, buy.fee) = (MIN_SATOSHIS, None);
        // The least fill buys one unit at this price, and less than one below it.
        for (price, is_ok) in [(9_999, false), (10_000, true)] {
            buy.price = price;
            let held = buy.coin_for(BCH).unwrap();
            let swap = buy.swap(&held, MIN_SATOSHIS);
            assert_eq!(swap.is_ok(), is_ok, "{price}");
            assert!(swap.is_err() || swap.unwrap().tokens == 1);
        }
    }

    #[test]
    fn a_coin_holds_what_is_traded_and_the_reserve() {
        let sell = terms(SpotSide::Sell);
        let held = sell.coin_for(BCH).unwrap();
        assert_eq!((held.satoshis, &held.token), (BCH + RESERVE, &None));
        assert_eq!(sell.open_satoshis(&held), BCH);
        let buy = terms(SpotSide::Buy);
        let held = buy.coin_for(BCH).unwrap();
        assert_eq!(held.satoshis, RESERVE);
        assert_eq!(held.token.as_ref().unwrap().amount, 18_463);
        assert_eq!(buy.open_satoshis(&held), BCH);

        for side in [SpotSide::Sell, SpotSide::Buy] {
            let terms = terms(side);
            assert!(terms.coin_for(terms.min_satoshis - 1).is_err());
        }
        assert!(sell.coin_for(sell.min_satoshis).is_ok());
        // 0.01 BCH cost 184.63 cents, and a coin of 184 would be filled from the start.
        assert!(buy.coin_for(buy.min_satoshis).is_err());
        assert!(buy.coin_for(1_002_004).is_err());
        assert!(buy.coin_for(1_002_005).is_ok());

        let mut foreign = held;
        foreign.token.as_mut().unwrap().category = HASH.into();
        assert!(buy.check_coin(&foreign).is_err());
        let mut poor = buy.coin_for(BCH).unwrap();
        poor.satoshis -= 1;
        assert!(buy.check_coin(&poor).is_err());
    }

    #[test]
    fn a_swap_is_never_below_the_price_of_the_maker() {
        for price in [1, 7, 18_463, 184_630_001, MAX_PRICE] {
            for side in [SpotSide::Sell, SpotSide::Buy] {
                let terms = SpotTerms {
                    price,
                    min_satoshis: MIN_SATOSHIS,
                    ..terms(side)
                };
                let Ok(held) = terms.coin_for(5 * BCH) else {
                    assert!(price == 1 || side == SpotSide::Buy, "{price} {side:?}");
                    continue;
                };
                let open = terms.open_satoshis(&held);
                for wish in [MIN_SATOSHIS, 10_001, 999_999, BCH, open - 1, open] {
                    // Less than one unit of the token.
                    let is_nothing = i128::from(wish) * i128::from(price) < SATS_PER_BCH;
                    let Ok(swap) = terms.swap(&held, wish) else {
                        assert!(is_nothing && side == SpotSide::Buy, "{price} {wish}");
                        continue;
                    };
                    assert!(swap.tokens > 0);
                    let (money, goods) = (
                        i128::from(swap.tokens) * SATS_PER_BCH,
                        i128::from(swap.satoshis) * i128::from(price),
                    );
                    match side {
                        SpotSide::Sell => assert!(money >= goods && swap.satoshis >= wish),
                        SpotSide::Buy => assert!(goods >= money && swap.satoshis <= wish),
                    }
                    let after = terms.after(&held, &swap);
                    let left = terms.open_satoshis(&after);
                    assert!(wish < open || left == 0, "{price} {side:?}: {left}");
                }
                assert!(terms.swap(&held, 0).is_err());
                assert!(terms.swap(&held, open + 1).is_err());
            }
        }
    }

    #[test]
    fn a_part_has_to_be_large_enough_and_the_rest_may_be_small() {
        for side in [SpotSide::Sell, SpotSide::Buy] {
            let terms = terms(side);
            let held = terms.coin_for(BCH).unwrap();
            let least = terms.min_satoshis;
            // A cent is 5,416 satoshis here. Less than one below the limit, the last cent reaches it.
            assert!(terms.swap(&held, least - 10_000).is_err(), "{side:?}");
            let swap = terms.swap(&held, least).unwrap();
            assert!(swap.satoshis >= least);
            assert!(!terms.is_filled(&held));
            // Nearly everything, and then the crumb that is left.
            let most = terms.swap(&held, BCH - 500_000).unwrap();
            let rest = terms.after(&held, &most);
            assert!(terms.is_filled(&rest));
            let open = terms.open_satoshis(&rest);
            assert!((490_000..510_000).contains(&open), "{open}");
            assert!(terms.swap(&rest, open - 10_000).is_err());
            let last = terms.swap(&rest, open).unwrap();
            assert_eq!(terms.open_satoshis(&terms.after(&rest, &last)), 0);
            assert_eq!(last.fee, 0);
        }
    }

    #[test]
    fn the_fee_begins_where_it_is_worth_moving() {
        let fee = terms(SpotSide::Sell).fee.unwrap();
        assert_eq!(fee.least_swap(), 1_000_000);
        assert_eq!(
            [999_999, 1_000_000, BCH].map(|s| fee.on(s)),
            [0, 1_000, 100_000]
        );
        for rate in [1, 3, 999, MAX_RATE] {
            let fee = SpotFee {
                rate,
                ..fee.clone()
            };
            let least = fee.least_swap();
            assert_eq!((fee.on(least - 1), fee.on(least)), (0, LEAST_FEE), "{rate}");
        }
    }

    #[test]
    fn the_price_for_a_taker_has_the_fee_in_it() {
        let level = |side, rate| {
            let mut terms = terms(side);
            terms.price = 20_000;
            terms.fee.as_mut().unwrap().rate = rate;
            let held = terms.coin_for(BCH).unwrap();
            let (deal, level) = terms.level(&held).unwrap();
            assert_eq!(level.satoshis, BCH);
            (deal, level.price)
        };
        assert_eq!(level(SpotSide::Sell, 1_000), (Deal::Buy, 20_021));
        assert_eq!(level(SpotSide::Buy, 1_000), (Deal::Sell, 19_980));
        let mut free = terms(SpotSide::Sell);
        free.fee = None;
        let held = free.coin_for(BCH).unwrap();
        assert_eq!(free.level(&held).unwrap().1.price, 18_463);
        let sold_out = Assets {
            satoshis: RESERVE,
            token: None,
        };
        assert_eq!(free.level(&sold_out), None);
    }

    #[test]
    fn a_fill_keeps_every_output_in_its_place() {
        let (sell, buy) = (terms(SpotSide::Sell), terms(SpotSide::Buy));
        let free = SpotTerms {
            fee: None,
            price: 18_000,
            ..buy.clone()
        };
        let fills = [
            SpotFill {
                order: order(&free, free.coin_for(BCH).unwrap()),
                satoshis: BCH,
            },
            SpotFill {
                order: order(&sell, sell.coin_for(2 * BCH).unwrap()),
                satoshis: BCH,
            },
            SpotFill {
                order: order(&buy, buy.coin_for(BCH).unwrap()),
                satoshis: BCH / 2,
            },
        ];
        let draft = build_fill(&fills, &key(2).public_key_hex(), &wallet()).unwrap();
        let paid = outputs(&draft);
        // Those with a fee come first, in the order they were named.
        let scripts = [&sell, &buy, &free].map(|terms| terms.locking_bytecode().unwrap());
        for (index, script) in scripts.iter().enumerate() {
            let source = &draft.unsigned.sources[index];
            assert_eq!(source.contents().unwrap().1, script, "{index}");
            let output = &draft.unsigned.transaction.outputs[index];
            assert_eq!(output.contents().unwrap().1, script, "{index}");
        }
        assert_eq!((paid[0].0, paid[0].1), (BCH + RESERVE, 18_463));
        assert_eq!(paid[2], (BCH + RESERVE, 0, scripts[2].clone()));
        let fee = crate::script::p2sh32_of_hash(&[0xab; 32]);
        let last = paid.len() - 1;
        assert_eq!((paid[last].0, &paid[last].2), (100_000, &fee));
        assert!(
            (49_990..=50_000).contains(&paid[last - 1].0),
            "{}",
            paid[last - 1].0
        );
        assert_eq!(paid[last - 1].2, fee);
        assert!(paid[3..last - 1]
            .iter()
            .all(|o| o.2 == key(2).p2pkh_locking_bytecode()));
        assert_eq!(draft.call, None);
        assert!(draft.signers.iter().all(|(index, _)| *index >= 3));

        let key2 = key(2).public_key_hex();
        assert!(build_fill(&[], &key2, &wallet()).is_err());
        let one = &fills[..1];
        let twenty: Vec<_> = one.iter().cycle().take(MAX_ORDERS + 1).cloned().collect();
        assert!(build_fill(&twenty, &key2, &wallet()).is_err());
    }

    #[test]
    fn an_order_goes_home_when_it_is_filled_or_over() {
        for side in [SpotSide::Sell, SpotSide::Buy] {
            let terms = terms(side);
            let fresh = order(&terms, terms.coin_for(BCH).unwrap());
            let over = build_home(&fresh).unwrap();
            assert_eq!(over.unsigned.transaction.locktime, terms.end as u32);
            assert_eq!(over.signers, []);
            let all = terms.swap(&fresh.coin.assets, BCH).unwrap();
            let filled = order(&terms, terms.after(&fresh.coin.assets, &all));
            let draft = build_home(&filled).unwrap();
            assert_eq!(draft.unsigned.transaction.locktime, 0);
            let paid = outputs(&draft);
            assert_eq!(paid.len(), 1);
            assert_eq!(paid[0].2, terms.maker_locking_bytecode().unwrap());
            let fee = filled.coin.assets.satoshis - paid[0].0;
            assert_eq!(i128::from(fee), draft.signed_size());
            assert!(fee <= MAX_HOME_FEE, "{side:?}: {fee}");
        }
    }

    #[test]
    fn a_new_order_takes_the_place_of_old_ones() {
        let (sell, buy) = (terms(SpotSide::Sell), terms(SpotSide::Buy));
        let old = [order(&buy, buy.coin_for(BCH).unwrap())];
        let maker = key(1).public_key_hex();
        let pot = WalletCoin {
            public_key: maker.clone(),
            coin: coin(
                9,
                Assets {
                    satoshis: 2 * BCH,
                    token: None,
                },
            ),
        };
        let draft = build_order(&sell, BCH, &old, std::slice::from_ref(&pot)).unwrap();
        assert_eq!(draft.signers[0], (0, maker));
        let paid = outputs(&draft);
        assert_eq!(
            paid[0],
            (BCH + RESERVE, 0, sell.locking_bytecode().unwrap())
        );
        let announced = &draft.unsigned.transaction.outputs[1].locking_field;
        assert_eq!(decode_announcement(announced), Some(sell.clone()));
        // The dollars of the old order come back.
        assert_eq!(paid[2].1, 18_463);

        let mut foreign = old.to_vec();
        foreign[0].terms.maker_pubkey = key(3).public_key_hex();
        assert!(build_order(&sell, BCH, &foreign, &[pot]).is_err());
        assert!(build_cancel(&[old[0].clone(), foreign[0].clone()]).is_err());
        let home = outputs(&build_cancel(&old).unwrap());
        assert_eq!((home.len(), home[0].1), (1, 18_463));
    }

    #[test]
    fn an_nft_is_in_what_the_maker_signs_and_goes_along_only_where_it_has_to() {
        let (sell, buy) = (terms(SpotSide::Sell), terms(SpotSide::Buy));
        let dollars = Some(sell.tokens(18_463));
        for (terms, satoshis, token) in [(&sell, RESERVE, dollars), (&buy, BCH + RESERVE, None)] {
            let held = Assets { satoshis, token };
            let order = SpotOrder {
                nft: Some("0badc0de".into()),
                ..order(terms, held.clone())
            };
            let nft_in = |output: &TxOutput| output.contents_beside_nft().unwrap().1;
            let home = build_home(&order).unwrap().unsigned;
            let cancel = build_cancel(std::slice::from_ref(&order)).unwrap().unsigned;
            for spend in [&home, &cancel] {
                let (assets, nft) = spend.sources[0].contents_beside_nft().unwrap();
                let nft = nft.unwrap();
                assert_eq!((assets, &*nft.commitment_hex), (held.clone(), "0badc0de"));
                assert_eq!(nft.category, terms.category);
            }
            let paid = &home.transaction.outputs[0];
            assert_eq!(nft_in(paid).is_some(), terms.side == SpotSide::Buy);
            assert_eq!(nft_in(&cancel.transaction.outputs[0]), None);
            for spend in [home, cancel] {
                let (assets, _) = spend.transaction.outputs[0].contents_beside_nft().unwrap();
                assert_eq!(assets.token, held.token);
                let fee = held.satoshis - assets.satoshis;
                assert!((200..MAX_HOME_FEE).contains(&fee), "{fee}");
            }
        }
    }

    #[test]
    fn every_spend_says_what_it_is() {
        let terms = terms(SpotSide::Sell);
        let signature = Some(&SIGNATURE_PLACEHOLDER[..]);
        for (selector, signature, spend) in [
            (0, None, SpotSpend::Fill),
            (1, signature, SpotSpend::Cancel),
            (2, None, SpotSpend::Home),
        ] {
            let unlocking = terms.unlocking(selector, signature).unwrap();
            assert_eq!(decode_spend(&unlocking), Ok(spend));
            let own = (
                terms.maker_pubkey.clone(),
                terms.locking_bytecode().unwrap(),
            );
            let is_his = (spend == SpotSpend::Cancel).then_some(own);
            assert_eq!(taken_back_by(&unlocking), is_his);
        }
        // A script that says more than an order does is none.
        let mut script = vec![0x51];
        script.extend(terms.redeem_script().unwrap());
        let mut longer = Vec::new();
        push_data(&mut longer, &[1; 65]);
        push_number(&mut longer, 1);
        push_data(&mut longer, &script);
        assert_eq!(decode_spend(&longer), Ok(SpotSpend::Cancel));
        assert_eq!(taken_back_by(&longer), None);
        assert!(decode_spend(&terms.unlocking(3, None).unwrap()).is_err());
        assert!(decode_spend(&[]).is_err());
        assert!(decode_spend(&[0x51]).is_err());
    }
}
