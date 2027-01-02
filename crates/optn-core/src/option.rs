// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! Options that read no price (`contracts/option.cash`): covered calls and
//! cash-secured puts. The writer locks the whole collateral, a buyer pays a
//! premium for it once and becomes the holder, who may swap the strike for the
//! collateral at any time. After the end anyone may do that swap and give the
//! holder a share of the collateral that falls with time, so a holder is paid
//! out without doing anything. The format is described in `docs/options.md`.
//!
//! A covered call can have a way out before its end (`contracts/market_hedge.cash`):
//! an early auction, in which anyone delivers somewhat fewer dollars and gives
//! the holder a share that falls with the age of the coin. Hedges are made of
//! these, see `docs/market-hedge.md`.

use crate::crypto::parse_public_key;
use crate::draft::{
    largest_first, locking_bytecode_of_key, Draft, Holding, WalletCoin, TOKEN_OUTPUT_SATOSHIS,
};
use crate::offer::{
    check_range, code, is_lower_hex_key, CHANGE_DUST, SEQUENCE_LOCKTIME, SIGNATURE_PLACEHOLDER,
    UINT31,
};
use crate::script::{
    p2sh32_locking_bytecode, p2sh32_of_hash, push_data, push_number, read_pushes, read_vm_number,
    vm_number, OP_RETURN,
};
use crate::tx::{Assets, TokenAmount, TxOutput, SEQUENCE_FINAL};
use crate::wallet_connect::ContractCall;
use crate::{bail, Error, Result, SATS_PER_BCH};
use serde::{Deserialize, Serialize};

const OPTION_CODE_HEX: &str = include_str!("option_covenant.hex");
const HEDGE_CODE_HEX: &str = include_str!("market_hedge_covenant.hex");
pub const ANNOUNCEMENT_TAG: &[u8] = b"OOO3";
const ANNOUNCEMENT_BYTES: usize = 137;
/// The same for an option with a way out before its end. Two more fields say which.
pub const HEDGE_ANNOUNCEMENT_TAG: &[u8] = b"OMH1";
const HEDGE_ANNOUNCEMENT_BYTES: usize = ANNOUNCEMENT_BYTES + 8 + 33;
/// What the covenant lets the miner fee of a reclaim be.
pub const MAX_RECLAIM_FEE: i64 = 1_000;
/// Satoshis under the tokens of a put. They pay for the way home.
pub const PUT_SATOSHIS: i64 = 2_000;
/// The least BCH an option is about: the collateral of a call, the strike of a put.
pub const MIN_SATOSHIS: i64 = 10_000;
const MAX_SATOSHIS: i64 = 21_000_000 * SATS_PER_BCH as i64;
/// The least that an offer asks as a fee. Less would hardly pay for moving it.
pub const LEAST_FEE: i64 = 1_000;
/// Smaller numbers would be block heights to the script.
const MIN_TIME: i64 = 500_000_000;
/// The shortest time between the end of an offer and the end of the option. An
/// offer can still be bought a while after its end, and the buyer needs time too.
pub const MIN_HOLD_SECONDS: i64 = 7_200;
/// How long after its end an option can be settled. In that time the holder's
/// share falls from the whole collateral to nothing.
pub const SETTLE_SECONDS: i64 = 43_200;
/// Offers one transaction can make, and offers or options it can spend.
pub const MAX_LOTS: usize = 20;

/// The age of a coin counts in steps of so many seconds (BIP68).
pub const AGE_STEP_SECONDS: i64 = 512;
/// A sequence number with this bit says an age in time and not in blocks.
const AGE_IN_TIME: u32 = 1 << 22;
/// An early auction is open for so many steps, which are 9 hours and 6 minutes.
pub const EARLY_STEPS: i64 = 64;
/// For the first of them, two hours, the holder's share is everything.
pub const HOLD_STEPS: i64 = 14;
/// After that it is the eighth power of what is left of so many steps. So it is 1% in the last step
/// of the auction, and never falls by more than an eighth of itself from one to the next: that is
/// the most that whoever settles first can keep of what the holder is due.
const CURVE_STEPS: i64 = 112;
/// Blocks can take so many steps, 68 minutes, until the coin of an auction begins to age.
const SLOW_BLOCK_STEPS: i64 = 8;
/// A coin rests for so many steps before an early auction starts: 5 hours and 58 minutes.
pub const REST_STEPS: i64 = 42;
/// What the covenant lets the miners have of a coin that goes back to rest after an early auction.
pub const MAX_MOVE_FEE: i64 = 1_150;
/// The least BCH in an option with a way out before its end. Every early auction that nobody takes
/// costs the coin about 1,050 satoshis, and whoever starts one pays about 1,320.
pub const EARLY_MIN_SATOSHIS: i64 = 1_000_000;

/// What a buyer pays next to the premium, to the site on which the offer was made.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OptionFee {
    #[serde(with = "crate::number::text")]
    pub satoshis: i64,
    /// It goes to the P2SH32 address of this hash, as the script has it.
    pub script_hash: String,
}

impl OptionFee {
    fn hash_bytes(&self) -> Result<[u8; 32]> {
        let is_lower = self.script_hash == self.script_hash.to_ascii_lowercase();
        let bytes = hex::decode(&self.script_hash).ok();
        let bytes = bytes.and_then(|bytes| bytes.try_into().ok());
        let bytes = bytes.filter(|_| is_lower);
        bytes.ok_or_else(|| Error::new("The fee of an option goes to a script hash of 32 bytes."))
    }

    fn output(&self) -> Result<TxOutput> {
        let script = p2sh32_of_hash(&self.hash_bytes()?);
        TxOutput::new(self.satoshis, script)
    }
}

/// What the writer commits to. The collateral is not part of it: it is what the
/// offer's coin holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OptionTerms {
    /// Cancels the offer. Premium, strike and unused collateral go to its P2PKH address.
    pub writer_pubkey: String,
    /// Paid once by whoever buys the option.
    #[serde(with = "crate::number::text")]
    pub premium_satoshis: i64,
    /// From this median time past on (unix seconds), anyone may send an unsold offer home.
    pub offer_end: i64,
    /// The end of the option: from this median time past on, anyone may settle it.
    pub expiry: i64,
    /// What the holder delivers to the writer for the collateral.
    pub strike: Assets,
    /// The covenant makes every buyer pay it, whatever software they use.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fee: Option<OptionFee>,
    /// A way out before the end, for covered calls.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub early: Option<EarlyEnd>,
}

/// How an option can end before its end: in an auction that the writer or the
/// watch key starts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EarlyEnd {
    /// The tokens that the writer gets in an auction that the watch key starts.
    /// They themselves can start one for less.
    #[serde(with = "crate::number::text")]
    pub tokens: i64,
    /// Can start an auction for the writer, and nothing else.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watch_pubkey: Option<String>,
    /// The tokens that the writer gets in the auction that is on. None is on while it is zero.
    /// This is the one part of the terms that changes while an option runs.
    #[serde(default, with = "crate::number::text", skip_serializing_if = "is_zero")]
    pub running: i64,
}

fn is_zero(number: &i64) -> bool {
    *number == 0
}

/// What the share of the holder falls with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Clock {
    /// The option is over, and this is the time of the network.
    Time(i64),
    /// An early auction is on, and its coin is so many steps of [`AGE_STEP_SECONDS`] old.
    Age(i64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OptionKind {
    /// Covered call: the holder may buy the writer's BCH for tokens.
    Call,
    /// Cash-secured put: the holder may sell BCH to the writer for tokens.
    Put,
}

/// The coin of an offer or an option, and what its script says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OptionCoin {
    pub terms: OptionTerms,
    pub coin: Holding,
}

impl OptionCoin {
    /// The BCH that the option is about.
    pub fn satoshis(&self) -> i64 {
        self.terms.satoshis(&self.coin.assets)
    }
}

/// How the coin of an offer or an option was spent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OptionSpend {
    Take {
        buyer_pubkey: String,
    },
    Cancel,
    Exercise,
    Reclaim,
    Settle,
    /// In an early auction.
    SettleEarly,
    /// An early auction starts, in which the writer gets so many tokens.
    Start {
        tokens: i64,
    },
    /// Nobody took part in it in time.
    Resume,
}

impl OptionTerms {
    pub fn kind(&self) -> OptionKind {
        match self.strike.token {
            Some(_) => OptionKind::Call,
            None => OptionKind::Put,
        }
    }

    /// The BCH that the option is about.
    pub fn satoshis(&self, collateral: &Assets) -> i64 {
        match self.kind() {
            OptionKind::Put => self.strike.satoshis,
            OptionKind::Call => collateral.satoshis,
        }
    }

    /// The dollars that the option swaps for BCH. They are on one side only.
    pub fn dollars<'a>(&'a self, collateral: &'a Assets) -> Option<&'a TokenAmount> {
        self.strike.token.as_ref().or(collateral.token.as_ref())
    }

    /// What a buyer pays in all: the premium and the fee.
    pub fn cost(&self) -> i64 {
        self.premium_satoshis + self.fee.as_ref().map_or(0, |fee| fee.satoshis)
    }

    pub fn validate(&self) -> Result<()> {
        let writer = &self.writer_pubkey;
        if !is_lower_hex_key(writer) || parse_public_key(writer).is_err() {
            bail!("Option writerPubkey must be a compressed public key.");
        }
        let (least, most) = match &self.strike.token {
            Some(token) => {
                check_token(token)?;
                (TOKEN_OUTPUT_SATOSHIS, TOKEN_OUTPUT_SATOSHIS)
            }
            None => (MIN_SATOSHIS, MAX_SATOSHIS),
        };
        let first_expiry = self.offer_end.saturating_add(MIN_HOLD_SECONDS);
        let premium = self.premium_satoshis;
        let checks = [
            ("premiumSatoshis", premium, CHANGE_DUST as i64, MAX_SATOSHIS),
            ("offerEnd", self.offer_end, MIN_TIME, UINT31),
            ("expiry", self.expiry, first_expiry, UINT31),
            ("strike satoshis", self.strike.satoshis, least, most),
        ];
        for (name, value, min, max) in checks {
            check_range(&format!("Option {name}"), value, min, max)?;
        }
        if let Some(fee) = &self.fee {
            fee.hash_bytes()?;
            check_range("Option fee", fee.satoshis, LEAST_FEE, MAX_SATOSHIS)?;
        }
        if let Some(early) = &self.early {
            let Some(strike) = &self.strike.token else {
                bail!("Only the right to buy BCH can end early.");
            };
            check_range("Early strike", early.tokens, 1, strike.amount)?;
            check_range("Strike of the auction", early.running, 0, early.tokens)?;
            let is_key = |key: &String| is_lower_hex_key(key) && parse_public_key(key).is_ok();
            if !early.watch_pubkey.as_ref().is_none_or(is_key) {
                bail!("Option watchPubkey must be a compressed public key.");
            }
        }
        Ok(())
    }

    fn contract_name(&self) -> &'static str {
        match self.early {
            Some(_) => "OptnMarketHedge",
            None => "OptnOption",
        }
    }

    /// The same option with an auction on in which the writer gets `tokens`, or with none at zero.
    fn with_auction(&self, tokens: i64) -> Result<OptionTerms> {
        let mut next = self.clone();
        let Some(early) = &mut next.early else {
            bail!("This option has no way out before its end.");
        };
        early.running = tokens;
        next.validate()?;
        Ok(next)
    }

    /// What the writer gets in the early auction that is on.
    pub fn auction(&self) -> Option<Assets> {
        let running = self.early.as_ref()?.running;
        let token = self.strike.token.as_ref().filter(|_| running > 0)?;
        Some(Assets {
            satoshis: self.strike.satoshis,
            token: Some(TokenAmount {
                category: token.category.clone(),
                amount: running,
            }),
        })
    }

    /// Whether an early auction that starts at this time is over before the option ends. Nobody
    /// else should have two ways to settle it at once, one of them for next to nothing.
    pub fn has_time_for_auction(&self, time: i64) -> bool {
        time <= self.last_start()
    }

    /// The last time at which an early auction should start.
    pub fn last_start(&self) -> i64 {
        self.expiry - (EARLY_STEPS + SLOW_BLOCK_STEPS) * AGE_STEP_SECONDS
    }

    /// What the holder delivers to use the option now.
    pub fn strike_now(&self) -> Assets {
        self.auction().unwrap_or_else(|| self.strike.clone())
    }

    /// What somebody delivers who settles the option.
    pub fn strike_at(&self, clock: Clock) -> Result<Assets> {
        match clock {
            Clock::Time(_) => Ok(self.strike.clone()),
            Clock::Age(_) => self
                .auction()
                .ok_or_else(|| Error::new("No early auction is on.")),
        }
    }

    /// Whether a coin can be the collateral of these terms.
    pub fn check_collateral(&self, held: &Assets) -> Result<()> {
        let least = match (self.kind(), &held.token) {
            (OptionKind::Call, None) if self.early.is_some() => EARLY_MIN_SATOSHIS,
            (OptionKind::Call, None) => MIN_SATOSHIS,
            (OptionKind::Put, Some(token)) => {
                check_token(token)?;
                PUT_SATOSHIS
            }
            (OptionKind::Call, Some(_)) => bail!("The collateral of a call is BCH alone."),
            (OptionKind::Put, None) => bail!("The collateral of a put is a token."),
        };
        check_range("Collateral satoshis", held.satoshis, least, MAX_SATOSHIS)
    }

    /// From this median time past on, anyone may send the coin home.
    pub fn home_time(&self, is_bought: bool) -> i64 {
        if is_bought {
            self.expiry + SETTLE_SECONDS
        } else {
            self.offer_end
        }
    }

    /// The least that the holder gets from whoever settles the option. After the
    /// end that is the part of `collateral` that the square of the time left is of
    /// the square of `SETTLE_SECONDS`. In an early auction it is everything for
    /// `HOLD_STEPS`, and then the eighth power of what is left of `CURVE_STEPS`. It
    /// is never less than nodes relay.
    pub fn holder_share(&self, collateral: &Assets, clock: Clock) -> Result<Assets> {
        let (left, whole, power) = match clock {
            Clock::Time(time) => {
                let last = self.home_time(true) - 1;
                check_range("The time of a settlement", time, self.expiry, last)?;
                (self.home_time(true) - time, SETTLE_SECONDS, 2)
            }
            Clock::Age(age) => {
                self.strike_at(clock)?;
                check_range("The age of an early auction", age, 0, EARLY_STEPS - 1)?;
                let left = CURVE_STEPS + HOLD_STEPS - age;
                (left.min(CURVE_STEPS), CURVE_STEPS, 8)
            }
        };
        let part = |amount: i64| {
            let (left, whole) = (i128::from(left).pow(power), i128::from(whole).pow(power));
            ((i128::from(amount) * left + whole - 1) / whole) as i64
        };
        let token = collateral.token.as_ref().map(|token| TokenAmount {
            category: token.category.clone(),
            amount: part(token.amount),
        });
        Ok(Assets {
            satoshis: part(collateral.satoshis).max(least_satoshis(collateral)),
            token,
        })
    }

    /// The script of the offer, or with a `holder` that of the option they bought.
    pub fn redeem_script(&self, holder: Option<&str>) -> Result<Vec<u8>> {
        self.validate()?;
        if holder.is_none() && self.auction().is_some() {
            bail!("An offer has no early auction.");
        }
        let holder = holder.map(key_bytes).transpose()?.unwrap_or_default();
        let (category, tokens) = match &self.strike.token {
            Some(token) => (token.category_bytes()?.to_vec(), token.amount),
            None => (Vec::new(), 0),
        };
        let (fee_hash, fee) = match &self.fee {
            Some(fee) => (fee.hash_bytes()?.to_vec(), fee.satoshis),
            None => (Vec::new(), 0),
        };
        let mut script = Vec::new();
        push_data(&mut script, &holder);
        if let Some(early) = &self.early {
            push_data(&mut script, &early.running.to_le_bytes());
        }
        push_data(&mut script, &fee_hash);
        push_number(&mut script, fee.into());
        if let Some(early) = &self.early {
            push_data(&mut script, &early.watch_bytes()?);
            push_number(&mut script, early.tokens.into());
        }
        push_data(&mut script, &category);
        for number in [
            tokens,
            self.strike.satoshis,
            self.expiry,
            self.offer_end,
            self.premium_satoshis,
        ] {
            push_number(&mut script, number.into());
        }
        push_data(&mut script, &key_bytes(&self.writer_pubkey)?);
        script.extend(code(match self.early {
            Some(_) => HEDGE_CODE_HEX,
            None => OPTION_CODE_HEX,
        }));
        Ok(script)
    }

    pub fn locking_bytecode(&self, holder: Option<&str>) -> Result<Vec<u8>> {
        Ok(p2sh32_locking_bytecode(&self.redeem_script(holder)?))
    }

    pub fn writer_locking_bytecode(&self) -> Result<Vec<u8>> {
        locking_bytecode_of_key(&self.writer_pubkey)
    }

    /// The `OP_RETURN` next to the offer's coin that says what its script is:
    /// with it anybody can find the offer on the chain and buy it.
    pub fn announcement(&self) -> Result<Vec<u8>> {
        self.validate()?;
        if self.auction().is_some() {
            bail!("An offer has no early auction.");
        }
        let mut data = key_bytes(&self.writer_pubkey)?;
        data.extend_from_slice(&self.premium_satoshis.to_le_bytes());
        for time in [self.offer_end, self.expiry] {
            data.extend_from_slice(&(time as u32).to_le_bytes());
        }
        data.extend_from_slice(&self.strike.satoshis.to_le_bytes());
        let (amount, category) = match &self.strike.token {
            Some(token) => (token.amount, token.category_bytes()?),
            None => (0, [0; 32]),
        };
        data.extend_from_slice(&amount.to_le_bytes());
        data.extend_from_slice(&category);
        let (fee, fee_hash) = match &self.fee {
            Some(fee) => (fee.satoshis, fee.hash_bytes()?),
            None => (0, [0; 32]),
        };
        data.extend_from_slice(&fee.to_le_bytes());
        data.extend_from_slice(&fee_hash);
        if let Some(early) = &self.early {
            data.extend_from_slice(&early.tokens.to_le_bytes());
            let mut watch = early.watch_bytes()?;
            watch.resize(33, 0);
            data.extend_from_slice(&watch);
        }
        let mut script = announcement_header(self.early.is_some());
        script.extend(data);
        Ok(script)
    }

    /// The unlocking script of function `selector`. The first argument lies at the
    /// bottom of the stack, and is the last one of the function.
    fn unlocking(
        &self,
        holder: Option<&str>,
        selector: i128,
        arguments: &[&[u8]],
    ) -> Result<Vec<u8>> {
        let mut unlocking = Vec::new();
        for argument in arguments {
            push_data(&mut unlocking, argument);
        }
        push_number(&mut unlocking, selector);
        push_data(&mut unlocking, &self.redeem_script(holder)?);
        Ok(unlocking)
    }
}

impl EarlyEnd {
    fn watch_bytes(&self) -> Result<Vec<u8>> {
        let key = self.watch_pubkey.as_deref();
        Ok(key.map(key_bytes).transpose()?.unwrap_or_default())
    }
}

fn check_token(token: &TokenAmount) -> Result<()> {
    token.category_bytes()?;
    if token.category != token.category.to_ascii_lowercase() {
        bail!("A token category is written in lower case.");
    }
    check_range("Token amount", token.amount, 1, i64::MAX)
}

/// What nodes ask for on an output that holds the same kind of coin.
fn least_satoshis(held: &Assets) -> i64 {
    match held.token {
        Some(_) => TOKEN_OUTPUT_SATOSHIS,
        None => CHANGE_DUST as i64,
    }
}

/// A holder's key comes from the chain, so nothing but its length is checked.
fn key_bytes(public_key: &str) -> Result<Vec<u8>> {
    let bytes = hex::decode(public_key).ok();
    bytes
        .filter(|bytes| bytes.len() == 33)
        .ok_or_else(|| Error::new(format!("Invalid public key \"{public_key}\".")))
}

fn announcement_header(is_early: bool) -> Vec<u8> {
    let (tag, size) = match is_early {
        true => (HEDGE_ANNOUNCEMENT_TAG, HEDGE_ANNOUNCEMENT_BYTES),
        false => (ANNOUNCEMENT_TAG, ANNOUNCEMENT_BYTES),
    };
    let mut header = vec![OP_RETURN];
    push_data(&mut header, tag);
    header.extend_from_slice(&[0x4c, size as u8]);
    header
}

/// Terms from an announcement output; `None` when it is something else or its terms are not valid.
pub fn decode_announcement(locking_bytecode: &[u8]) -> Option<OptionTerms> {
    let data_of = |is_early| locking_bytecode.strip_prefix(&*announcement_header(is_early));
    let (data, size) = match data_of(true) {
        Some(data) => (data, HEDGE_ANNOUNCEMENT_BYTES),
        None => (data_of(false)?, ANNOUNCEMENT_BYTES),
    };
    if data.len() != size {
        return None;
    }
    let number = |at: usize| i64::from_le_bytes(data[at..at + 8].try_into().unwrap_or_default());
    let time = |at: usize| {
        let bytes = data[at..at + 4].try_into().unwrap_or_default();
        i64::from(u32::from_le_bytes(bytes))
    };
    let mut category = data[65..97].to_vec();
    category.reverse();
    let token = category.iter().any(|&byte| byte != 0).then(|| TokenAmount {
        category: hex::encode(&category),
        amount: number(57),
    });
    let early = (size == HEDGE_ANNOUNCEMENT_BYTES).then(|| {
        let watch = &data[145..];
        EarlyEnd {
            tokens: number(137),
            watch_pubkey: watch.iter().any(|&b| b != 0).then(|| hex::encode(watch)),
            running: 0,
        }
    });
    let terms = OptionTerms {
        writer_pubkey: hex::encode(&data[..33]),
        premium_satoshis: number(33),
        offer_end: time(41),
        expiry: time(45),
        strike: Assets {
            satoshis: number(49),
            token,
        },
        fee: (number(97) != 0).then(|| OptionFee {
            satoshis: number(97),
            script_hash: hex::encode(&data[105..137]),
        }),
        early,
    };
    // Also refuses an amount without a category, or an address without a fee.
    (terms.announcement().ok()? == locking_bytecode).then_some(terms)
}

/// What the script makes of a push that says yes or no. Every zero is a no, however it is written.
fn is_true(push: &[u8]) -> bool {
    let Some((last, others)) = push.split_last() else {
        return false;
    };
    others.iter().any(|&byte| byte != 0) || !matches!(last, 0 | 0x80)
}

/// What an input does to an offer or an option. An error for every other input.
pub fn decode_spend(unlocking_bytecode: &[u8]) -> Result<OptionSpend> {
    let pushes = read_pushes(unlocking_bytecode)
        .map_err(|_| Error::new("The option's input is not push-only."))?;
    let Some((script, arguments)) = pushes.split_last() else {
        bail!("The input is empty.");
    };
    if script.ends_with(&code(HEDGE_CODE_HEX)) {
        match arguments {
            [is_early, selector] if selector.as_slice() == [4] => {
                return Ok(match is_true(is_early) {
                    true => OptionSpend::SettleEarly,
                    false => OptionSpend::Settle,
                })
            }
            [_, _, tokens, selector] if selector.as_slice() == [5] => {
                let tokens = i64::try_from(read_vm_number(tokens)?);
                let tokens = tokens.map_err(|_| Error::new("The strike is too large."))?;
                return Ok(OptionSpend::Start { tokens });
            }
            [selector] if selector.as_slice() == [6] => return Ok(OptionSpend::Resume),
            [selector] if selector.as_slice() == [4] => bail!("Unknown option spend."),
            _ => {}
        }
    } else if !script.ends_with(&code(OPTION_CODE_HEX)) {
        bail!("The input does not spend an option.");
    }
    match arguments {
        [buyer, selector] if selector.is_empty() => Ok(OptionSpend::Take {
            buyer_pubkey: hex::encode(buyer),
        }),
        [_, selector] if selector.as_slice() == [1] => Ok(OptionSpend::Cancel),
        [_, selector] if selector.as_slice() == [2] => Ok(OptionSpend::Exercise),
        [selector] if selector.as_slice() == [3] => Ok(OptionSpend::Reclaim),
        [selector] if selector.as_slice() == [4] => Ok(OptionSpend::Settle),
        _ => bail!("Unknown option spend."),
    }
}

// ---------------------------------------------------------------------------
// Transactions
//
// What the option in input i owes is in outputs 2i and 2i + 1, and the fee of
// an offer in input i in the output i before the last.

fn check_lots(count: usize) -> Result<()> {
    if !(1..=MAX_LOTS).contains(&count) {
        bail!("One transaction is for 1 to {MAX_LOTS} options.");
    }
    Ok(())
}

/// Locks `collateral` in each of `lots` equal offers, next to one announcement.
/// They take the place of `old` ones by the same writer, which pay for them first.
pub fn build_offers(
    terms: &OptionTerms,
    collateral: &Assets,
    lots: usize,
    old: &[OptionCoin],
    wallet: &[WalletCoin],
) -> Result<Draft> {
    terms.check_collateral(collateral)?;
    check_lots(lots)?;
    let offer = terms.locking_bytecode(None)?;
    let mut draft = Draft::new(0);
    if old.len() > MAX_LOTS {
        bail!("New offers take the place of at most {MAX_LOTS} old ones.");
    }
    for OptionCoin { terms: other, coin } in old {
        if other.writer_pubkey != terms.writer_pubkey {
            bail!("Only the writer of an offer can take it back.");
        }
        take_back(&mut draft, other, coin)?;
    }
    for _ in 0..lots {
        draft.pay(collateral, &offer)?;
    }
    let announcement = TxOutput::new(0, terms.announcement()?)?;
    draft.unsigned.transaction.outputs.push(announcement);
    draft.complete(wallet, &terms.writer_locking_bytecode()?)
}

/// Buys all of `offers` at once, those with a fee first. The wallet's largest
/// BCH coin says who the holder is: the covenant wants a coin of the buyer as the
/// last input. The terms do not say how much is locked or in which token, so the
/// caller compares the coins with what the buyer agreed to.
pub fn build_take(offers: &[OptionCoin], wallet: &[WalletCoin]) -> Result<Draft> {
    check_lots(offers.len())?;
    let (with_fee, without): (Vec<_>, Vec<_>) =
        offers.iter().partition(|offer| offer.terms.fee.is_some());
    let Some(first) = largest_first(wallet, None).into_iter().next() else {
        bail!("The wallet holds no BCH to pay the premium with.");
    };
    let buyer = first.public_key.as_str();
    let mut draft = Draft::new(0);
    for OptionCoin { terms, coin } in with_fee.iter().chain(&without) {
        terms.check_collateral(&coin.assets)?;
        let offer = terms.locking_bytecode(None)?;
        let unlocking = terms.unlocking(None, 0, &[&key_bytes(buyer)?])?;
        draft.spend(coin, &offer, unlocking, SEQUENCE_FINAL)?;
        draft.pay(&coin.assets, &terms.locking_bytecode(Some(buyer))?)?;
        let premium = Assets {
            satoshis: terms.premium_satoshis,
            token: None,
        };
        draft.pay(&premium, &terms.writer_locking_bytecode()?)?;
    }
    let fees = with_fee.iter().filter_map(|offer| offer.terms.fee.as_ref());
    let fees = fees.map(OptionFee::output).rev();
    let fees: Vec<_> = fees.collect::<Result<_>>()?;
    draft.unsigned.transaction.outputs.extend(fees);
    draft.spend_wallet_coin(first)?;
    let mut draft = draft.complete(wallet, &locking_bytecode_of_key(buyer)?)?;
    draft.move_to_end(offers.len());
    // The covenant counts the places of the fees from the end, so the change goes in front of them.
    let behind_pairs = &mut draft.unsigned.transaction.outputs[2 * offers.len()..];
    behind_pairs.rotate_left(with_fee.len());
    Ok(draft)
}

/// Delivers the strike of each of `options` to its writer. The collateral, and
/// what the wallet's coins hold beyond the strikes, goes to the holder's address.
pub fn build_exercise(
    options: &[OptionCoin],
    holder: &str,
    wallet: &[WalletCoin],
) -> Result<Draft> {
    exercise_head(options, holder)?.complete(wallet, &locking_bytecode_of_key(holder)?)
}

/// What the contract asks for when the holder uses options, and nothing else.
pub(crate) fn exercise_head(options: &[OptionCoin], holder: &str) -> Result<Draft> {
    check_lots(options.len())?;
    let home = locking_bytecode_of_key(holder)?;
    let mut draft = Draft::new(0);
    draft.call = Some(ContractCall {
        contract_name: options[0].terms.contract_name(),
        function: "exercise",
        signature_arguments: &["holderSignature"],
    });
    for (index, OptionCoin { terms, coin }) in options.iter().enumerate() {
        if index > 0 {
            // Every other output is free. It takes the collateral of the option before.
            draft.pay(&options[index - 1].coin.assets, &home)?;
        }
        let option = terms.locking_bytecode(Some(holder))?;
        let unlocking = terms.unlocking(Some(holder), 2, &[&SIGNATURE_PLACEHOLDER])?;
        draft.signers.push((index, holder.to_string()));
        draft.spend(coin, &option, unlocking, SEQUENCE_FINAL)?;
        draft.pay(&terms.strike_now(), &terms.writer_locking_bytecode()?)?;
    }
    Ok(draft)
}

/// Takes unsold offers back that hold the same kind of coin. The writer signs.
pub fn build_cancel(terms: &OptionTerms, coins: &[Holding]) -> Result<Draft> {
    check_lots(coins.len())?;
    let mut draft = Draft::new(0);
    for coin in coins {
        take_back(&mut draft, terms, coin)?;
    }
    send_home(terms, draft)
}

/// Spends an unsold offer with the signature of its writer, who may do whatever
/// they like with it.
fn take_back(draft: &mut Draft, terms: &OptionTerms, coin: &Holding) -> Result<()> {
    draft.call = Some(ContractCall {
        contract_name: terms.contract_name(),
        function: "cancel",
        signature_arguments: &["writerSignature"],
    });
    let index = draft.unsigned.sources.len();
    draft.signers.push((index, terms.writer_pubkey.clone()));
    let offer = terms.locking_bytecode(None)?;
    let unlocking = terms.unlocking(None, 1, &[&SIGNATURE_PLACEHOLDER])?;
    draft.spend(coin, &offer, unlocking, SEQUENCE_FINAL)
}

/// Sends the collateral of an unsold offer or an unused option home after its
/// end. Anyone may do it, and nobody signs.
pub fn build_reclaim(terms: &OptionTerms, holder: Option<&str>, coin: &Holding) -> Result<Draft> {
    let option = terms.locking_bytecode(holder)?;
    let unlocking = terms.unlocking(holder, 3, &[])?;
    let mut draft = Draft::new(terms.home_time(holder.is_some()) as u32);
    draft.spend(coin, &option, unlocking, SEQUENCE_LOCKTIME)?;
    send_home(terms, draft)
}

/// Settles an option after its end, or in its early auction: the strike comes from
/// the wallet, the holder gets `payout` of what the option holds, and the wallet's
/// key `keeper` the rest. Nobody but the wallet signs. `payout` counts tokens for
/// a put and satoshis for a call, and is at least [`OptionTerms::holder_share`].
pub fn build_settle(
    terms: &OptionTerms,
    holder: &str,
    coin: &Holding,
    payout: i64,
    clock: Clock,
    wallet: &[WalletCoin],
    keeper: &str,
) -> Result<Draft> {
    settle_head(terms, holder, coin, payout, clock)?
        .complete(wallet, &locking_bytecode_of_key(keeper)?)
}

/// What the contract asks for when somebody settles an option, and nothing else.
pub(crate) fn settle_head(
    terms: &OptionTerms,
    holder: &str,
    coin: &Holding,
    payout: i64,
    clock: Clock,
) -> Result<Draft> {
    let mut share = terms.holder_share(&coin.assets, clock)?;
    let most = coin.assets.amount();
    check_range("What the holder gets", payout, share.amount(), most)?;
    match &mut share.token {
        Some(token) => token.amount = payout,
        None => share.satoshis = payout,
    }
    let option = terms.locking_bytecode(Some(holder))?;
    let (locktime, sequence, is_early) = match clock {
        Clock::Time(time) => (time as u32, SEQUENCE_LOCKTIME, 0),
        Clock::Age(age) => (0, AGE_IN_TIME | age as u32, 1),
    };
    let is_early = vm_number(is_early);
    let arguments: &[&[u8]] = match terms.early {
        Some(_) => &[&is_early],
        None => &[],
    };
    let unlocking = terms.unlocking(Some(holder), 4, arguments)?;
    let mut draft = Draft::new(locktime);
    draft.spend(coin, &option, unlocking, sequence)?;
    draft.pay(&terms.strike_at(clock)?, &terms.writer_locking_bytecode()?)?;
    draft.pay(&share, &locking_bytecode_of_key(holder)?)?;
    Ok(draft)
}

/// Starts an early auction, in which whoever delivers `tokens` to the writer takes
/// the coin and leaves the holder their share. `signer` is the writer, or the watch
/// key for exactly the early strike, and pays the miners out of their `wallet`. The
/// coin has to be [`REST_STEPS`] old.
pub fn build_start(
    terms: &OptionTerms,
    holder: &str,
    coin: &Holding,
    tokens: i64,
    signer: &str,
    wallet: &[WalletCoin],
) -> Result<Draft> {
    let next = terms.with_auction(tokens)?;
    if terms.auction().is_some() || next.auction().is_none() {
        bail!("An early auction starts when none is on, and for some tokens.");
    }
    let early = terms.early.as_ref();
    let is_watch = early.is_some_and(|early| {
        early.watch_pubkey.as_deref() == Some(signer) && early.tokens == tokens
    });
    if signer != terms.writer_pubkey && !is_watch {
        bail!("Only the writer starts an early auction, or the watch key at the early strike.");
    }
    let arguments = [
        &SIGNATURE_PLACEHOLDER[..],
        &key_bytes(signer)?,
        &vm_number(tokens.into()),
    ];
    let unlocking = terms.unlocking(Some(holder), 5, &arguments)?;
    let mut draft = move_on(terms, &next, holder, coin, unlocking, REST_STEPS)?;
    draft.signers.push((0, signer.to_string()));
    draft.call = Some(ContractCall {
        contract_name: terms.contract_name(),
        function: "start",
        signature_arguments: &["signature"],
    });
    draft.complete(wallet, &locking_bytecode_of_key(signer)?)
}

/// Brings a coin back to rest whose early auction nobody took part in. It has to
/// be [`EARLY_STEPS`] old, and pays the miners itself. Anyone may do it, and nobody signs.
pub fn build_resume(terms: &OptionTerms, holder: &str, coin: &Holding) -> Result<Draft> {
    if terms.auction().is_none() {
        bail!("No early auction is on.");
    }
    let unlocking = terms.unlocking(Some(holder), 6, &[])?;
    let next = terms.with_auction(0)?;
    let mut draft = move_on(terms, &next, holder, coin, unlocking, EARLY_STEPS)?;
    let left = coin.assets.satoshis - draft.signed_size() as i64;
    if left < least_satoshis(&coin.assets) {
        bail!("The coin holds too little to move it.");
    }
    draft.unsigned.transaction.outputs[0].value = left as u64;
    Ok(draft)
}

/// Moves a bought coin into the same script with another auction. Nobody pays the miners yet.
fn move_on(
    terms: &OptionTerms,
    next: &OptionTerms,
    holder: &str,
    coin: &Holding,
    unlocking: Vec<u8>,
    age: i64,
) -> Result<Draft> {
    let mut draft = Draft::new(0);
    let sequence = AGE_IN_TIME | age as u32;
    let option = terms.locking_bytecode(Some(holder))?;
    draft.spend(coin, &option, unlocking, sequence)?;
    draft.pay(&coin.assets, &next.locking_bytecode(Some(holder))?)?;
    Ok(draft)
}

/// Everything the inputs hold goes to the writer in one output, less the miner fee.
fn send_home(terms: &OptionTerms, mut draft: Draft) -> Result<Draft> {
    let (satoshis, tokens) = draft.left_over()?;
    let mut tokens = tokens.into_iter();
    let token = tokens.next().map(|(category, amount)| TokenAmount {
        category,
        amount: i64::try_from(amount).unwrap_or_default(),
    });
    if tokens.next().is_some() {
        bail!("Offers of different tokens are taken back one after the other.");
    }
    let mut held = Assets {
        satoshis: i64::try_from(satoshis).unwrap_or_default(),
        token,
    };
    let least = least_satoshis(&held);
    draft.pay(&held, &terms.writer_locking_bytecode()?)?;
    held.satoshis -= draft.signed_size() as i64;
    if held.satoshis < least {
        bail!("The coin holds too little to send home.");
    }
    draft.unsigned.transaction.outputs[0].value = held.satoshis as u64;
    Ok(draft)
}

#[cfg(test)]
#[path = "early_tests.rs"]
mod early_tests;

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::anyhedge::tests::key;

    pub(super) const NOW: i64 = 1_800_000_000;
    const FAR: &str = "abababababababababababababababababababababababababababababababab";

    pub(super) fn dollars(amount: i64) -> TokenAmount {
        TokenAmount {
            category: format!("01{}", "cd".repeat(31)),
            amount,
        }
    }

    pub(super) fn call() -> (OptionTerms, Assets) {
        let terms = OptionTerms {
            writer_pubkey: key(2).public_key_hex(),
            premium_satoshis: 150_000,
            offer_end: NOW + 86_400,
            expiry: NOW + 7 * 86_400,
            strike: Assets {
                satoshis: TOKEN_OUTPUT_SATOSHIS,
                token: Some(dollars(60_000)),
            },
            fee: None,
            early: None,
        };
        (terms, sats(100_000_000))
    }

    pub(super) fn fee(satoshis: i64) -> OptionFee {
        OptionFee {
            satoshis,
            script_hash: FAR.into(),
        }
    }

    pub(super) fn put() -> (OptionTerms, Assets) {
        let (call, _) = call();
        let strike = sats(100_000_000);
        let collateral = Assets {
            satoshis: PUT_SATOSHIS,
            token: Some(dollars(40_000)),
        };
        (OptionTerms { strike, ..call }, collateral)
    }

    pub(super) fn sats(satoshis: i64) -> Assets {
        let token = None;
        Assets { satoshis, token }
    }

    pub(super) fn holding(n: u8, assets: Assets) -> Holding {
        Holding {
            txid: hex::encode([n; 32]),
            vout: u32::from(n),
            assets,
        }
    }

    pub(super) fn coin(owner: u8, n: u8, assets: Assets) -> WalletCoin {
        WalletCoin {
            public_key: key(owner).public_key_hex(),
            coin: holding(n, assets),
        }
    }

    /// The coin of an offer or an option of `terms`.
    fn option(n: u8, (terms, collateral): (OptionTerms, Assets)) -> OptionCoin {
        let coin = holding(n, collateral);
        OptionCoin { terms, coin }
    }

    /// Dollars on a coin of their own.
    pub(super) fn tokens(amount: i64) -> Assets {
        Assets {
            satoshis: TOKEN_OUTPUT_SATOSHIS,
            token: Some(dollars(amount)),
        }
    }

    /// Where the outputs of a draft go, and what they hold.
    pub(super) fn outputs(draft: &Draft) -> Vec<(Vec<u8>, Assets)> {
        let outputs = draft.unsigned.transaction.outputs.iter();
        let held = |output: &TxOutput| {
            let (assets, script) = output.contents().unwrap();
            (script.to_vec(), assets)
        };
        outputs.map(held).collect()
    }

    /// What a draft moves to `locking`: satoshis and tokens.
    pub(super) fn paid_to(draft: &Draft, locking: &[u8]) -> (i64, i64) {
        let mut sum = (0, 0);
        for output in &draft.unsigned.transaction.outputs {
            let (assets, script) = output.contents().unwrap();
            if script == locking {
                sum.0 += assets.satoshis;
                sum.1 += assets.token.map_or(0, |token| token.amount);
            }
        }
        sum
    }

    /// No token is lost, and the miner gets one satoshi per byte, or the little that is no change.
    pub(super) fn check_balance(draft: &Draft) {
        let tokens = |outputs: &[TxOutput]| {
            let held = |output: &TxOutput| output.contents().unwrap().0.token;
            let amounts = outputs.iter().filter_map(held).map(|token| token.amount);
            amounts.sum::<i64>()
        };
        let unsigned = &draft.unsigned;
        assert_eq!(
            tokens(&unsigned.sources),
            tokens(&unsigned.transaction.outputs)
        );
        let extra = unsigned.miner_fee() - draft.signed_size();
        assert!((0..CHANGE_DUST + 34).contains(&extra), "{extra}");
    }

    #[test]
    fn an_announcement_holds_the_terms() {
        let mut with_fee = call();
        with_fee.0.fee = Some(fee(15_000));
        for (terms, _) in [call(), put(), with_fee.clone()] {
            let script = terms.announcement().unwrap();
            assert_eq!(decode_announcement(&script), Some(terms.clone()));
            assert_eq!(script.len(), 1 + 5 + 2 + ANNOUNCEMENT_BYTES);
            assert_eq!(decode_announcement(&script[..script.len() - 1]), None);
            assert_eq!(decode_announcement(&[&script[..], &[0]].concat()), None);
            let mut other = script.clone();
            other[2] ^= 1;
            assert_eq!(decode_announcement(&other), None);
        }
        // An amount of no token, and terms that are not valid.
        let amount_at = 8 + 57;
        let mut script = put().0.announcement().unwrap();
        script[amount_at] = 1;
        assert_eq!(decode_announcement(&script), None);
        let mut script = call().0.announcement().unwrap();
        script[amount_at..amount_at + 8].fill(0);
        assert_eq!(decode_announcement(&script), None);
        let mut script = call().0.announcement().unwrap();
        script[8] = 5;
        assert_eq!(decode_announcement(&script), None);
        // An address without a fee.
        let fee_at = 8 + 97;
        let mut script = with_fee.0.announcement().unwrap();
        script[fee_at..fee_at + 8].fill(0);
        assert_eq!(decode_announcement(&script), None);
    }

    #[test]
    fn terms_hold_on_both_sides_of_every_limit() {
        type Change = fn(&mut OptionTerms, i64);
        let limits: [(Change, i64, i64); 5] = [
            (|t, v| t.premium_satoshis = v, 546, MAX_SATOSHIS),
            (|t, v| t.offer_end = v, MIN_TIME, NOW + 7 * 86_400 - 7_200),
            (|t, v| t.expiry = v, NOW + 86_400 + 7_200, UINT31),
            (|t, v| t.strike = sats(v), 10_000, MAX_SATOSHIS),
            (|t, v| t.strike.satoshis = v, 1_000, 1_000),
        ];
        for (at, (change, min, max)) in limits.into_iter().enumerate() {
            for (value, is_valid) in [(min - 1, false), (min, true), (max, true), (max + 1, false)]
            {
                let (mut terms, _) = call();
                change(&mut terms, value);
                assert_eq!(terms.validate().is_ok(), is_valid, "{at}: {value}");
                assert_eq!(terms.redeem_script(None).is_ok(), is_valid);
                assert_eq!(terms.announcement().is_ok(), is_valid);
            }
        }
        for (satoshis, is_valid) in [
            (LEAST_FEE - 1, false),
            (LEAST_FEE, true),
            (MAX_SATOSHIS, true),
            (MAX_SATOSHIS + 1, false),
        ] {
            let (mut terms, _) = call();
            terms.fee = Some(fee(satoshis));
            assert_eq!(terms.validate().is_ok(), is_valid, "{satoshis}");
        }
        for wrong in [&FAR[2..], &FAR.to_uppercase(), &format!("{FAR}ab"), "xy"] {
            let (mut terms, _) = call();
            let script_hash = wrong.into();
            terms.fee = Some(OptionFee {
                script_hash,
                ..fee(LEAST_FEE)
            });
            assert!(terms.validate().is_err(), "{wrong}");
            assert!(terms.redeem_script(None).is_err());
        }
        let with_token = |token| {
            let (mut terms, _) = call();
            terms.strike.token = Some(token);
            terms.validate()
        };
        assert!(with_token(dollars(1)).is_ok());
        assert!(with_token(dollars(i64::MAX)).is_ok());
        assert!(with_token(dollars(0)).is_err());
        let mut upper = dollars(1);
        upper.category = upper.category.to_uppercase();
        assert!(with_token(upper).is_err());
        let no_point = format!("02{}", "00".repeat(32));
        for writer in [no_point, key(2).public_key_hex().to_uppercase()] {
            let (mut terms, _) = call();
            terms.writer_pubkey = writer;
            assert!(terms.validate().is_err());
        }
    }

    #[test]
    fn the_collateral_fits_the_kind_of_option() {
        let (call, bitcoin) = call();
        let (put, tokens) = put();
        assert_eq!(
            (call.kind(), put.kind()),
            (OptionKind::Call, OptionKind::Put)
        );
        assert!(call.check_collateral(&bitcoin).is_ok());
        assert!(put.check_collateral(&tokens).is_ok());
        assert!(call.check_collateral(&tokens).is_err());
        assert!(put.check_collateral(&bitcoin).is_err());
        assert!(call.check_collateral(&sats(MIN_SATOSHIS)).is_ok());
        assert!(call.check_collateral(&sats(MIN_SATOSHIS - 1)).is_err());
        let with_sats = |satoshis| Assets {
            satoshis,
            ..tokens.clone()
        };
        assert!(put.check_collateral(&with_sats(PUT_SATOSHIS)).is_ok());
        assert!(put.check_collateral(&with_sats(PUT_SATOSHIS - 1)).is_err());
    }

    #[test]
    fn buying_only_puts_the_holder_in_front_of_the_script() {
        let (terms, _) = call();
        let holder = key(3).public_key_hex();
        let offer = terms.redeem_script(None).unwrap();
        let option = terms.redeem_script(Some(&holder)).unwrap();
        assert_eq!(offer[0], 0);
        assert_eq!(option[0], 33);
        assert_eq!(option[1..34], key(3).public_key);
        assert_eq!(option[34..], offer[1..]);
        assert!(terms.redeem_script(Some(&holder[2..])).is_err());
    }

    #[test]
    fn offers_lock_the_collateral_and_say_so() {
        let writer = key(2).p2pkh_locking_bytecode();
        let (terms, collateral) = call();
        let wallet = [
            coin(2, 1, sats(90_000_000)),
            coin(5, 2, sats(500_000_000)),
            coin(
                2,
                3,
                Assets {
                    satoshis: 700,
                    token: Some(dollars(7)),
                },
            ),
        ];
        let draft = build_offers(&terms, &collateral, 3, &[], &wallet).unwrap();
        check_balance(&draft);
        assert_eq!(draft.signers, [(0, key(5).public_key_hex())]);
        let offer = terms.locking_bytecode(None).unwrap();
        assert_eq!(paid_to(&draft, &offer), (300_000_000, 0));
        assert!(paid_to(&draft, &writer).0 > 199_990_000);
        let outputs = &draft.unsigned.transaction.outputs;
        let announced = decode_announcement(&outputs[3].locking_field);
        assert_eq!((outputs[3].value, announced), (0, Some(terms.clone())));
        assert!(build_offers(&terms, &collateral, 0, &[], &wallet).is_err());
        assert!(build_offers(&terms, &sats(10_000), 20, &[], &wallet).is_ok());
        assert!(build_offers(&terms, &sats(10_000), 21, &[], &wallet).is_err());

        // The tokens of a put come from two coins, and the rest goes back.
        let (terms, collateral) = put();
        let held = |amount| Assets {
            satoshis: 800,
            token: Some(dollars(amount)),
        };
        let wallet = [
            coin(2, 1, held(25_000)),
            coin(2, 2, held(30_000)),
            coin(2, 3, sats(50_000)),
            coin(2, 4, held(9)),
        ];
        let draft = build_offers(&terms, &collateral, 1, &[], &wallet).unwrap();
        check_balance(&draft);
        let spent: Vec<_> = draft
            .unsigned
            .transaction
            .inputs
            .iter()
            .map(|i| i.prev_vout)
            .collect();
        assert_eq!(spent, [2, 1, 3]);
        let offer = terms.locking_bytecode(None).unwrap();
        assert_eq!(paid_to(&draft, &offer), (PUT_SATOSHIS, 40_000));
        assert_eq!(paid_to(&draft, &writer).1, 15_000);
    }

    #[test]
    fn a_wallet_that_is_one_unit_short_is_refused() {
        let (terms, collateral) = put();
        let wallet = |tokens, satoshis| {
            let token = Some(dollars(tokens));
            let tokens = Assets {
                satoshis: 1_000,
                token,
            };
            [coin(2, 1, tokens), coin(2, 2, sats(satoshis))]
        };
        let build =
            |tokens, satoshis| build_offers(&terms, &collateral, 1, &[], &wallet(tokens, satoshis));
        assert!(build(40_000, 100_000).is_ok());
        let error = build(39_999, 100_000).unwrap_err().to_string();
        assert!(error.contains("1 are missing"), "{error}");

        let draft = build(40_000, 100_000).unwrap();
        let with_change = draft.unsigned.transaction.outputs.len();
        // Exactly the collateral's sats and the fee of a transaction without change.
        let exact = (PUT_SATOSHIS - 1_000) as i128 + draft.signed_size() - 34;
        let least = build(40_000, exact as i64).unwrap();
        assert_eq!(least.unsigned.transaction.outputs.len(), with_change - 1);
        assert_eq!(least.unsigned.miner_fee(), least.signed_size());
        let error = build(40_000, exact as i64 - 1).unwrap_err().to_string();
        assert!(error.contains("1 sats are missing"), "{error}");
    }

    #[test]
    fn change_is_paid_out_from_the_smallest_coin_nodes_relay() {
        let (terms, collateral) = call();
        let build = |satoshis| {
            let wallet = [coin(2, 1, sats(satoshis))];
            build_offers(&terms, &collateral, 1, &[], &wallet).unwrap()
        };
        let writer = key(2).p2pkh_locking_bytecode();
        let size = build(200_000_000).signed_size() as i64;
        let least = collateral.satoshis + size + CHANGE_DUST as i64;
        assert_eq!(paid_to(&build(least), &writer).0, CHANGE_DUST as i64);
        assert_eq!(build(least).unsigned.miner_fee(), size.into());
        // One less, and all of it is left to the miner.
        assert_eq!(paid_to(&build(least - 1), &writer).0, 0);
        let fee = build(least - 1).unsigned.miner_fee();
        assert_eq!(fee, i128::from(size) + CHANGE_DUST - 1);
    }

    #[test]
    fn a_transaction_takes_a_hundred_coins_of_the_wallet_at_most() {
        let (terms, _) = call();
        let wallet: Vec<_> = (0..150).map(|n| coin(2, n, sats(10_000))).collect();
        let build = |satoshis| build_offers(&terms, &sats(satoshis), 1, &[], &wallet);
        // With change, which the largest offer that a hundred coins pay for does not have.
        let size = build(980_000).unwrap().signed_size() as i64 - 34;
        let most = 1_000_000 - size;
        let draft = build(most).unwrap();
        assert_eq!(draft.unsigned.transaction.inputs.len(), 100);
        assert_eq!(draft.unsigned.miner_fee(), size.into());
        let error = build(most + 1).unwrap_err().to_string();
        assert!(error.contains("more than 100 coins"), "{error}");
    }

    #[test]
    fn the_buyer_pays_the_premium_and_becomes_the_holder() {
        for (terms, collateral) in [call(), put()] {
            let offer = [option(9, (terms.clone(), collateral.clone()))];
            let wallet = [coin(3, 1, sats(100_000)), coin(4, 2, sats(120_000))];
            let draft = build_take(&offer, &wallet).unwrap();
            check_balance(&draft);
            let buyer = key(4).public_key_hex();
            // The coin that names the holder comes last.
            assert_eq!(
                draft.signers,
                [(2, buyer.clone()), (1, key(3).public_key_hex())]
            );
            let home = key(4).p2pkh_locking_bytecode();
            assert_eq!(draft.unsigned.sources[2].locking_field, home);
            let bought = terms.locking_bytecode(Some(&buyer)).unwrap();
            let outputs = outputs(&draft);
            assert_eq!(outputs[0], (bought, collateral));
            let writer = key(2).p2pkh_locking_bytecode();
            assert_eq!(outputs[1], (writer, sats(150_000)));
            assert!(paid_to(&draft, &home).0 > 60_000);
            let spend = decode_spend(&draft.unsigned.transaction.inputs[0].unlocking_bytecode);
            assert_eq!(
                spend,
                Ok(OptionSpend::Take {
                    buyer_pubkey: buyer
                })
            );
            assert!(build_take(&offer, &wallet[..1]).is_err());
            assert!(build_take(&offer, &[]).is_err());
        }
    }

    #[test]
    fn one_purchase_takes_offers_of_every_kind_and_writer() {
        let mut other = call();
        other.0.writer_pubkey = key(6).public_key_hex();
        other.0.premium_satoshis = 70_000;
        let offers = [option(7, call()), option(8, put()), option(9, other)];
        let wallet = [coin(4, 1, sats(300_000)), coin(3, 2, sats(100_000))];
        let draft = build_take(&offers, &wallet).unwrap();
        check_balance(&draft);
        let buyer = key(4).public_key_hex();
        assert_eq!(
            draft.signers,
            [(4, buyer.clone()), (3, key(3).public_key_hex())]
        );
        let spent = draft.unsigned.transaction.inputs.iter();
        let spent: Vec<_> = spent.map(|input| input.prev_vout).collect();
        assert_eq!(spent, [7, 8, 9, 2, 1]);
        for (index, OptionCoin { terms, coin }) in offers.iter().enumerate() {
            let bought = terms.locking_bytecode(Some(&buyer)).unwrap();
            let premium = sats(terms.premium_satoshis);
            let writer = terms.writer_locking_bytecode().unwrap();
            let owed = [(bought, coin.assets.clone()), (writer, premium)];
            assert_eq!(outputs(&draft)[2 * index..][..2], owed);
        }
    }

    #[test]
    fn a_buyer_pays_the_fee_that_each_offer_names() {
        let with_fee = |n, (terms, collateral): (OptionTerms, Assets), fee| {
            option(n, (OptionTerms { fee, ..terms }, collateral))
        };
        let offers = [
            with_fee(6, call(), None),
            with_fee(7, call(), Some(fee(15_000))),
            with_fee(8, put(), None),
            with_fee(9, put(), Some(fee(1_000))),
        ];
        assert_eq!(offers[1].terms.cost(), 165_000);
        assert_eq!(offers[0].terms.cost(), 150_000);
        let site = p2sh32_of_hash(&hex::decode(FAR).unwrap().try_into().unwrap());
        assert_eq!(hex::encode(&site), format!("aa20{FAR}87"));
        // With change, and with a wallet that has just enough.
        let build = |held| build_take(&offers, &[coin(4, 1, sats(held))]);
        let size = build(1_000_000).unwrap().signed_size() as i64 - 34;
        let least = 4 * 150_000 + 16_000 + size;
        assert!(build(least - 1).is_err());
        for (held, count) in [(1_000_000, 11), (least, 10)] {
            let draft = build(held).unwrap();
            check_balance(&draft);
            // Offers with a fee come first. That of input i is in the output i before the last.
            let spent = draft.unsigned.transaction.inputs.iter();
            let spent: Vec<_> = spent.map(|input| input.prev_vout).collect();
            assert_eq!(spent, [7, 9, 6, 8, 1]);
            let outputs = outputs(&draft);
            assert_eq!(outputs.len(), count);
            assert_eq!(outputs[count - 1], (site.clone(), sats(15_000)));
            assert_eq!(outputs[count - 2], (site.clone(), sats(1_000)));
            assert_eq!(paid_to(&draft, &site), (16_000, 0));
            for (index, at) in [1, 3, 0, 2].into_iter().enumerate() {
                assert_eq!(outputs[2 * index].1, offers[at].coin.assets);
                assert_eq!(outputs[2 * index + 1].1, sats(150_000));
            }
            assert_eq!(draft.signers, [(4, key(4).public_key_hex())]);
        }
    }

    #[test]
    fn one_transaction_spends_twenty_options_at_most() {
        let mut lot = call();
        lot.0.premium_satoshis = 1_000;
        lot.1 = sats(10_000);
        let holder = key(3).public_key_hex();
        let lots: Vec<_> = (1..=21).map(|n| option(n, lot.clone())).collect();
        let coins: Vec<_> = lots.iter().map(|lot| lot.coin.clone()).collect();
        let wallet = [
            coin(3, 30, sats(1_000_000)),
            coin(3, 31, tokens(21 * 60_000)),
        ];
        let is_built = |count: usize| {
            let drafts = [
                build_take(&lots[..count], &wallet),
                build_exercise(&lots[..count], &holder, &wallet),
                build_cancel(&lot.0, &coins[..count]),
            ];
            drafts.map(|draft| draft.is_ok())
        };
        assert_eq!(is_built(0), [false; 3]);
        assert_eq!(is_built(1), [true; 3]);
        assert_eq!(is_built(20), [true; 3]);
        assert_eq!(is_built(21), [false; 3]);
    }

    #[test]
    fn the_holder_swaps_the_strike_for_the_collateral() {
        let holder = key(3).public_key_hex();
        let (home, writer) = (
            key(3).p2pkh_locking_bytecode(),
            key(2).p2pkh_locking_bytecode(),
        );

        // A call: the collateral pays the miner fee, so tokens are all the holder needs.
        let options = [option(9, call())];
        let wallet = [coin(4, 1, tokens(60_500))];
        let draft = build_exercise(&options, &holder, &wallet).unwrap();
        check_balance(&draft);
        assert_eq!(
            draft.signers,
            [(0, holder.clone()), (1, key(4).public_key_hex())]
        );
        assert_eq!(paid_to(&draft, &writer), (1_000, 60_000));
        let (satoshis, rest) = paid_to(&draft, &home);
        assert_eq!(rest, 500);
        assert!(satoshis > 99_998_000);
        assert!(build_exercise(&options, &holder, &[coin(4, 1, tokens(59_999))]).is_err());

        // A put: the holder brings BCH and gets the tokens.
        let options = [option(9, put())];
        let wallet = [coin(4, 1, sats(100_100_000))];
        let draft = build_exercise(&options, &holder, &wallet).unwrap();
        check_balance(&draft);
        assert_eq!(paid_to(&draft, &writer), (100_000_000, 0));
        assert_eq!(paid_to(&draft, &home).1, 40_000);
        let input = &draft.unsigned.transaction.inputs[0];
        assert_eq!(
            decode_spend(&input.unlocking_bytecode),
            Ok(OptionSpend::Exercise)
        );
    }

    #[test]
    fn several_options_are_used_at_once() {
        let holder = key(3).public_key_hex();
        let (home, writer) = (
            key(3).p2pkh_locking_bytecode(),
            key(2).p2pkh_locking_bytecode(),
        );
        let options = [option(7, put()), option(8, call()), option(9, call())];
        let wallet = [coin(4, 1, tokens(130_000)), coin(4, 2, sats(100_100_000))];
        let draft = build_exercise(&options, &holder, &wallet).unwrap();
        check_balance(&draft);
        let signers: Vec<_> = draft.signers.iter().map(|(index, _)| *index).collect();
        assert_eq!(signers, [0, 1, 2, 3, 4]);
        // The strike of input i has its place in output 2i.
        let outputs = outputs(&draft);
        for (index, option) in options.iter().enumerate() {
            let strike = option.terms.strike.clone();
            assert_eq!(outputs[2 * index], (writer.clone(), strike));
        }
        assert_eq!(outputs[1], (home.clone(), put().1));
        assert_eq!(outputs[3], (home.clone(), call().1));
        let (satoshis, rest) = paid_to(&draft, &home);
        assert_eq!(rest, 40_000 + 130_000 - 2 * 60_000);
        assert!(satoshis > 200_000_000);
    }

    #[test]
    fn the_share_of_the_holder_falls_with_the_square_of_the_time_left() {
        for (terms, collateral) in [call(), put()] {
            let share =
                |seconds| terms.holder_share(&collateral, Clock::Time(terms.expiry + seconds));
            assert_eq!(share(0), Ok(collateral.clone()));
            let whole = collateral.amount();
            assert_eq!(share(SETTLE_SECONDS / 2).unwrap().amount(), whole / 4);
            let late = share(SETTLE_SECONDS * 9 / 10).unwrap();
            assert_eq!(late.amount(), whole / 100);
            // Never less than nodes relay, and at least one token.
            let least = match collateral.token {
                Some(_) => tokens(1),
                None => sats(546),
            };
            assert_eq!(share(SETTLE_SECONDS - 1), Ok(least));
            for outside in [-1, SETTLE_SECONDS] {
                let error = share(outside).unwrap_err().to_string();
                assert!(error.contains("time of a settlement"), "{error}");
            }
        }
        // Rounded up, which is what the script comes to by multiplying.
        let (terms, _) = put();
        let half = Clock::Time(terms.expiry + SETTLE_SECONDS / 2);
        for (held, share) in [(40_000, 10_000), (40_001, 10_001), (40_004, 10_001)] {
            assert_eq!(terms.holder_share(&tokens(held), half), Ok(tokens(share)));
        }
        // The largest amount there is.
        let share = terms.holder_share(&tokens(i64::MAX), Clock::Time(terms.expiry));
        assert_eq!(share, Ok(tokens(i64::MAX)));
    }

    #[test]
    fn whoever_settles_an_option_pays_the_writer_and_the_holder() {
        let (writer, home) = (
            key(2).p2pkh_locking_bytecode(),
            key(3).p2pkh_locking_bytecode(),
        );
        let (holder, keeper) = (key(3).public_key_hex(), key(4).public_key_hex());
        for (terms, collateral) in [call(), put()] {
            let half = terms.expiry + SETTLE_SECONDS / 2;
            let held = holding(9, collateral.clone());
            let wallet = [coin(4, 1, tokens(60_000)), coin(4, 2, sats(100_100_000))];
            let settle = |payout, time| {
                let wallet = &wallet;
                let clock = Clock::Time(time);
                build_settle(&terms, &holder, &held, payout, clock, wallet, &keeper)
            };
            let whole = collateral.amount();
            let share = whole / 4;
            for payout in [share, share + 1, whole] {
                let draft = settle(payout, half).unwrap();
                check_balance(&draft);
                let transaction = &draft.unsigned.transaction;
                assert_eq!(i64::from(transaction.locktime), half);
                assert_eq!(transaction.inputs[0].sequence, SEQUENCE_LOCKTIME);
                let spend = decode_spend(&transaction.inputs[0].unlocking_bytecode);
                assert_eq!(spend, Ok(OptionSpend::Settle));
                assert!(draft.signers.iter().all(|(index, _)| *index > 0));
                let outputs = outputs(&draft);
                assert_eq!(outputs[0], (writer.clone(), terms.strike.clone()));
                assert_eq!((&outputs[1].0, outputs[1].1.amount()), (&home, payout));
                // What is left of the collateral is the keeper's.
                let rest = paid_to(&draft, &key(4).p2pkh_locking_bytecode());
                match terms.kind() {
                    OptionKind::Call => {
                        let gained = rest.0 - (whole - payout);
                        assert!((-5_000..=100_100_000).contains(&gained), "{gained}");
                    }
                    OptionKind::Put => assert_eq!(rest.1, whole - payout),
                }
            }
            for wrong in [share - 1, whole + 1] {
                let error = settle(wrong, half).unwrap_err().to_string();
                assert!(error.contains("What the holder gets"), "{error}");
            }
            assert!(settle(whole, terms.expiry).is_ok());
            assert!(settle(whole, terms.expiry - 1).is_err());
            assert!(settle(whole, terms.expiry + SETTLE_SECONDS - 1).is_ok());
            assert!(settle(whole, terms.expiry + SETTLE_SECONDS).is_err());
        }
    }

    #[test]
    fn what_is_not_sold_or_not_used_goes_home() {
        let writer = key(2).p2pkh_locking_bytecode();
        let holder = key(3).public_key_hex();
        for (terms, collateral) in [call(), put()] {
            let tokens = collateral.token.as_ref().map_or(0, |token| token.amount);
            let coin = holding(9, collateral.clone());
            let cancel = build_cancel(&terms, std::slice::from_ref(&coin)).unwrap();
            let unsold = build_reclaim(&terms, None, &coin).unwrap();
            let unused = build_reclaim(&terms, Some(&holder), &coin).unwrap();
            assert_eq!(cancel.signers, [(0, terms.writer_pubkey.clone())]);
            assert_eq!(cancel.unsigned.transaction.locktime, 0);
            let expected = [
                OptionSpend::Cancel,
                OptionSpend::Reclaim,
                OptionSpend::Reclaim,
            ];
            for (draft, spend) in [&cancel, &unsold, &unused].into_iter().zip(expected) {
                check_balance(draft);
                let transaction = &draft.unsigned.transaction;
                assert_eq!(transaction.outputs.len(), 1);
                let fee = draft.unsigned.miner_fee() as i64;
                assert!(fee <= MAX_RECLAIM_FEE);
                assert_eq!(paid_to(draft, &writer), (collateral.satoshis - fee, tokens));
                let unlocking = &transaction.inputs[0].unlocking_bytecode;
                assert_eq!(decode_spend(unlocking), Ok(spend));
            }
            let ends = [
                (unsold, terms.offer_end),
                (unused, terms.expiry + SETTLE_SECONDS),
            ];
            for (draft, end) in ends {
                assert!(draft.signers.is_empty());
                let transaction = &draft.unsigned.transaction;
                assert_eq!(i64::from(transaction.locktime), end);
                assert_ne!(transaction.inputs[0].sequence, SEQUENCE_FINAL);
            }
        }
    }

    #[test]
    fn only_inputs_of_the_option_script_are_its_spends() {
        let (terms, _) = call();
        let known = terms.unlocking(None, 3, &[]).unwrap();
        assert_eq!(decode_spend(&known), Ok(OptionSpend::Reclaim));
        for wrong in [
            terms.unlocking(None, 5, &[]).unwrap(),
            terms.unlocking(None, 3, &[&[7]]).unwrap(),
            terms.unlocking(None, 0, &[]).unwrap(),
            // Another script, a signature with its key, and nothing at all.
            vec![0x53, 0x51],
            [vec![65; 66], vec![33; 34]].concat(),
            Vec::new(),
        ] {
            assert!(decode_spend(&wrong).is_err());
        }
    }

    #[test]
    fn several_offers_come_back_in_one_coin() {
        let writer = key(2).p2pkh_locking_bytecode();
        for (terms, collateral) in [call(), put()] {
            let coins = [7, 8, 9].map(|n| holding(n, collateral.clone()));
            let draft = build_cancel(&terms, &coins).unwrap();
            check_balance(&draft);
            assert_eq!(draft.unsigned.transaction.outputs.len(), 1);
            let signers = [0, 1, 2].map(|index| (index, terms.writer_pubkey.clone()));
            assert_eq!(draft.signers, signers);
            let fee = draft.unsigned.miner_fee() as i64;
            let tokens = collateral.token.as_ref().map_or(0, |token| token.amount);
            let all = (3 * collateral.satoshis - fee, 3 * tokens);
            assert_eq!(paid_to(&draft, &writer), all);
        }
        // Coins that do not fit in one output: two tokens, or too many of one.
        let (terms, _) = put();
        let other = TokenAmount {
            category: FAR.into(),
            amount: 1,
        };
        for token in [other, dollars(i64::MAX)] {
            let mut second = holding(9, tokens(1));
            second.assets.token = Some(token);
            let coins = [holding(8, tokens(1)), second];
            assert!(build_cancel(&terms, &coins).is_err());
        }
    }

    #[test]
    fn new_offers_take_the_place_of_old_ones() {
        let writer = key(2);
        let home = writer.p2pkh_locking_bytecode();
        for (terms, collateral) in [call(), put()] {
            let dearer = OptionTerms {
                premium_satoshis: terms.premium_satoshis + 1,
                ..terms.clone()
            };
            let old = [(7, &terms), (8, &dearer)].map(|(n, terms)| OptionCoin {
                terms: terms.clone(),
                coin: holding(n, collateral.clone()),
            });
            // What the old ones hold pays for as many new ones, and the wallet only for the miner.
            let wallet = [coin(2, 1, sats(10_000)), coin(2, 2, tokens(500))];
            let draft = build_offers(&terms, &collateral, 2, &old, &wallet).unwrap();
            check_balance(&draft);
            let signers = [0, 1, 2].map(|index| (index, terms.writer_pubkey.clone()));
            assert_eq!(draft.signers, signers);
            let inputs = &draft.unsigned.transaction.inputs;
            assert_eq!(inputs[2].outpoint(), wallet[0].coin.outpoint());
            for input in &inputs[..2] {
                let spend = decode_spend(&input.unlocking_bytecode);
                assert_eq!(spend, Ok(OptionSpend::Cancel));
            }
            let offer = (terms.locking_bytecode(None).unwrap(), collateral.clone());
            assert_eq!(outputs(&draft)[..2], [offer.clone(), offer.clone()]);
            assert_eq!(outputs(&draft)[2].0, terms.announcement().unwrap());

            // The signatures of the core fit both kinds of input.
            let sources = draft.unsigned.sources.clone();
            assert!(draft.clone().sign(&key(3)).is_err());
            let signed = draft.sign(&writer).unwrap();
            assert!(signed.verify_p2pkh_input(2, &sources).is_ok());
            for input in &signed.inputs[..2] {
                let pushes = read_pushes(&input.unlocking_bytecode).unwrap();
                assert_eq!((pushes[0].len(), pushes[0][64]), (65, 0x61));
                assert_ne!(pushes[0][..64], [0; 64]);
            }

            // What is left over goes to the writer.
            let draft = build_offers(&terms, &collateral, 1, &old, &wallet).unwrap();
            check_balance(&draft);
            assert_eq!(outputs(&draft)[0], offer);
            let tokens = collateral.token.as_ref().map_or(0, |token| token.amount);
            assert_eq!(paid_to(&draft, &home).1, tokens);

            let stranger = OptionTerms {
                writer_pubkey: key(3).public_key_hex(),
                ..terms.clone()
            };
            assert!(build_offers(&stranger, &collateral, 1, &old, &wallet).is_err());
            let many = vec![old[0].clone(); MAX_LOTS + 1];
            let build = |old| build_offers(&terms, &collateral, 1, old, &wallet);
            assert!(build(&many).is_err());
            assert!(build(&many[..MAX_LOTS]).is_ok());
        }
    }

    #[test]
    fn the_way_home_never_costs_more_than_the_covenant_allows() {
        let holder = key(3).public_key_hex();
        let (terms, _) = call();
        let largest = OptionTerms {
            premium_satoshis: MAX_SATOSHIS,
            offer_end: UINT31 - MIN_HOLD_SECONDS,
            expiry: UINT31,
            strike: Assets {
                satoshis: TOKEN_OUTPUT_SATOSHIS,
                token: Some(dollars(i64::MAX)),
            },
            fee: Some(fee(MAX_SATOSHIS)),
            ..terms
        };
        // No collateral takes more bytes than tokens do.
        let held = Assets {
            satoshis: MAX_SATOSHIS,
            token: Some(dollars(i64::MAX)),
        };
        let draft = build_reclaim(&largest, Some(&holder), &holding(9, held)).unwrap();
        let fee = draft.unsigned.miner_fee();
        assert_eq!(fee, 737);
        assert!(fee <= MAX_RECLAIM_FEE.into());
    }

    #[test]
    fn a_coin_goes_home_only_if_nodes_relay_what_is_left() {
        for (terms, collateral) in [call(), put()] {
            let least = match collateral.token {
                Some(_) => TOKEN_OUTPUT_SATOSHIS,
                None => CHANGE_DUST as i64,
            };
            let holding_sats = |satoshis| {
                let token = collateral.token.clone();
                holding(9, Assets { satoshis, token })
            };
            let build = |satoshis| {
                let coin = holding_sats(satoshis);
                [
                    build_cancel(&terms, std::slice::from_ref(&coin)),
                    build_reclaim(&terms, None, &coin),
                ]
            };
            let drafts = build(collateral.satoshis).map(|draft| draft.unwrap());
            for (at, draft) in drafts.iter().enumerate() {
                let exact = least + draft.unsigned.miner_fee() as i64;
                let sent = build(exact)[at].clone().unwrap();
                assert_eq!(sent.unsigned.transaction.outputs[0].value, least as u64);
                let error = build(exact - 1)[at].clone().unwrap_err().to_string();
                assert!(error.contains("too little to send home"), "{error}");
            }
        }
    }

    #[test]
    fn a_wallet_is_told_about_tokens_and_the_contract() {
        let (terms, collateral) = put();
        let coins = [0xab, 0xcd].map(|n| holding(n, collateral.clone()));
        let ask = |draft: Result<Draft>| -> serde_json::Value {
            let request = draft.unwrap().request("What for").unwrap();
            serde_json::from_str(&request).unwrap()
        };
        let request = ask(build_cancel(&terms, &coins));
        assert_eq!(request["userPrompt"], "What for");
        let locking = hex::encode(terms.locking_bytecode(None).unwrap());
        let script = hex::encode(terms.redeem_script(None).unwrap());
        let bytes = |hex: &str| format!("<Uint8Array: 0x{hex}>");
        for (index, coin) in coins.iter().enumerate() {
            let source = &request["sourceOutputs"][index];
            assert_eq!(source["outpointTransactionHash"], bytes(&coin.txid));
            assert_eq!(source["token"]["category"], bytes(&dollars(1).category));
            assert_eq!(source["token"]["amount"], "<bigint: 40000n>");
            assert_eq!(source["lockingBytecode"], bytes(&locking));
            let contract = &source["contract"];
            assert_eq!(contract["artifact"]["contractName"], "OptnOption");
            let function = &contract["abiFunction"];
            assert_eq!(function["name"], "cancel");
            assert_eq!(function["inputs"][0]["name"], "writerSignature");
            assert_eq!(contract["redeemScript"], bytes(&script));
        }

        // The wallet's own coins next to it are no part of the contract.
        let options = [option(9, put())];
        let holder = key(3).public_key_hex();
        let wallet = [coin(3, 1, sats(100_500_000))];
        let request = ask(build_exercise(&options, &holder, &wallet));
        let sources = &request["sourceOutputs"];
        assert_eq!(sources[0]["contract"]["abiFunction"]["name"], "exercise");
        assert_eq!(sources[1].get("contract"), None);
        // Nothing of the contract is signed to buy an option.
        let request = ask(build_take(&options, &wallet));
        assert_eq!(request["sourceOutputs"][0].get("contract"), None);
        assert_eq!(request["sourceOutputs"][1].get("token"), None);
    }
}
