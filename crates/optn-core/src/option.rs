//! Options that read no price (`contracts/option.cash`): covered calls and
//! cash-secured puts. The writer locks the whole collateral, a buyer pays a
//! premium for it once, and only the buyer decides whether the strike is paid.
//! The format is described in `docs/options.md`.

use crate::crypto::parse_public_key;
use crate::draft::{
    largest_first, locking_bytecode_of_key, Draft, Holding, SignedCall, WalletCoin,
    TOKEN_OUTPUT_SATOSHIS,
};
use crate::offer::{
    check_range, code, is_lower_hex_key, CHANGE_DUST, SEQUENCE_LOCKTIME, SIGNATURE_PLACEHOLDER,
    UINT31,
};
use crate::script::{p2sh32_locking_bytecode, push_data, push_number, read_pushes, OP_RETURN};
use crate::tx::{Assets, TokenAmount, TxOutput, SEQUENCE_FINAL};
use crate::{bail, Error, Result, SATS_PER_BCH};
use serde::{Deserialize, Serialize};

const OPTION_CODE_HEX: &str = include_str!("option_covenant.hex");
const CONTRACT_NAME: &str = "OptnOption";
pub const ANNOUNCEMENT_TAG: &[u8] = b"OOO1";
const ANNOUNCEMENT_BYTES: usize = 97;
/// What the covenant lets the miner fee of a reclaim be.
pub const MAX_RECLAIM_FEE: i64 = 1_000;
/// Satoshis under the tokens of a put. They pay for the way home.
pub const PUT_SATOSHIS: i64 = 2_000;
/// The least BCH an option is about: the collateral of a call, the strike of a put.
pub const MIN_SATOSHIS: i64 = 10_000;
const MAX_SATOSHIS: i64 = 21_000_000 * SATS_PER_BCH as i64;
/// Smaller numbers would be block heights to the script.
const MIN_TIME: i64 = 500_000_000;
/// The shortest time between the end of an offer and the end of the option. An
/// offer can still be bought a while after its end, and the buyer needs time too.
pub const MIN_HOLD_SECONDS: i64 = 7_200;
/// Equal offers one transaction can make.
pub const MAX_LOTS: usize = 20;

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
    /// From this median time past on, anyone may send the collateral of an option home.
    pub expiry: i64,
    /// What the holder delivers to the writer for the collateral.
    pub strike: Assets,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OptionKind {
    /// Covered call: the holder may buy the writer's BCH for tokens.
    Call,
    /// Cash-secured put: the holder may sell BCH to the writer for tokens.
    Put,
}

/// How the coin of an offer or an option was spent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OptionSpend {
    Take { buyer_pubkey: String },
    Cancel,
    Exercise,
    Reclaim,
}

impl OptionTerms {
    pub fn kind(&self) -> OptionKind {
        match self.strike.token {
            Some(_) => OptionKind::Call,
            None => OptionKind::Put,
        }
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
        Ok(())
    }

    /// Whether a coin can be the collateral of these terms.
    pub fn check_collateral(&self, held: &Assets) -> Result<()> {
        let least = match (self.kind(), &held.token) {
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

    /// The script of the offer, or with a `holder` that of the option they bought.
    pub fn redeem_script(&self, holder: Option<&str>) -> Result<Vec<u8>> {
        self.validate()?;
        let holder = holder.map(key_bytes).transpose()?.unwrap_or_default();
        let (category, tokens) = match &self.strike.token {
            Some(token) => (token.category_bytes()?.to_vec(), token.amount),
            None => (Vec::new(), 0),
        };
        let mut script = Vec::new();
        push_data(&mut script, &holder);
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
        script.extend(code(OPTION_CODE_HEX));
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
        let mut script = announcement_header();
        script.extend(data);
        Ok(script)
    }

    /// The unlocking script of function `selector`, in the order the script reads it.
    fn unlocking(
        &self,
        holder: Option<&str>,
        selector: i128,
        argument: Option<&[u8]>,
    ) -> Result<Vec<u8>> {
        let mut unlocking = Vec::new();
        if let Some(argument) = argument {
            push_data(&mut unlocking, argument);
        }
        push_number(&mut unlocking, selector);
        push_data(&mut unlocking, &self.redeem_script(holder)?);
        Ok(unlocking)
    }
}

fn check_token(token: &TokenAmount) -> Result<()> {
    token.category_bytes()?;
    if token.category != token.category.to_ascii_lowercase() {
        bail!("A token category is written in lower case.");
    }
    check_range("Token amount", token.amount, 1, i64::MAX)
}

/// A holder's key comes from the chain, so nothing but its length is checked.
fn key_bytes(public_key: &str) -> Result<Vec<u8>> {
    let bytes = hex::decode(public_key).ok();
    bytes
        .filter(|bytes| bytes.len() == 33)
        .ok_or_else(|| Error::new(format!("Invalid public key \"{public_key}\".")))
}

fn announcement_header() -> Vec<u8> {
    let mut header = vec![OP_RETURN];
    push_data(&mut header, ANNOUNCEMENT_TAG);
    header.extend_from_slice(&[0x4c, ANNOUNCEMENT_BYTES as u8]);
    header
}

/// Terms from an announcement output; `None` when it is something else or its terms are not valid.
pub fn decode_announcement(locking_bytecode: &[u8]) -> Option<OptionTerms> {
    let data = locking_bytecode.strip_prefix(announcement_header().as_slice())?;
    if data.len() != ANNOUNCEMENT_BYTES {
        return None;
    }
    let number = |at: usize| i64::from_le_bytes(data[at..at + 8].try_into().unwrap_or_default());
    let time = |at: usize| {
        let bytes = data[at..at + 4].try_into().unwrap_or_default();
        i64::from(u32::from_le_bytes(bytes))
    };
    let mut category = data[65..].to_vec();
    category.reverse();
    let token = category.iter().any(|&byte| byte != 0).then(|| TokenAmount {
        category: hex::encode(&category),
        amount: number(57),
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
    };
    // Also refuses an amount without a category.
    (terms.announcement().ok()? == locking_bytecode).then_some(terms)
}

/// What the input that spent an offer or an option did.
pub fn decode_spend(unlocking_bytecode: &[u8]) -> Result<OptionSpend> {
    let pushes = read_pushes(unlocking_bytecode)
        .map_err(|_| Error::new("The option's input is not push-only."))?;
    match pushes.as_slice() {
        [buyer, selector, _] if selector.is_empty() => Ok(OptionSpend::Take {
            buyer_pubkey: hex::encode(buyer),
        }),
        [_, selector, _] if selector.as_slice() == [1] => Ok(OptionSpend::Cancel),
        [_, selector, _] if selector.as_slice() == [2] => Ok(OptionSpend::Exercise),
        [selector, _] if selector.as_slice() == [3] => Ok(OptionSpend::Reclaim),
        _ => bail!("Unknown option spend."),
    }
}

// ---------------------------------------------------------------------------
// Transactions

/// Locks `collateral` in each of `lots` equal offers, next to one announcement.
pub fn build_offers(
    terms: &OptionTerms,
    collateral: &Assets,
    lots: usize,
    wallet: &[WalletCoin],
) -> Result<Draft> {
    terms.check_collateral(collateral)?;
    if !(1..=MAX_LOTS).contains(&lots) {
        bail!("One transaction makes 1 to {MAX_LOTS} offers.");
    }
    let offer = terms.locking_bytecode(None)?;
    let mut draft = Draft::new(0);
    for _ in 0..lots {
        draft.pay(collateral, &offer)?;
    }
    let announcement = TxOutput::new(0, terms.announcement()?)?;
    draft.unsigned.transaction.outputs.push(announcement);
    draft.complete(wallet, &terms.writer_locking_bytecode()?)
}

/// Buys the offer in `coin`. The wallet's largest BCH coin says who the holder
/// is: the covenant wants a coin of the buyer next to its own. The terms do not
/// say how much is locked or in which token, so the caller compares the coin
/// with what the buyer agreed to.
pub fn build_take(terms: &OptionTerms, coin: &Holding, wallet: &[WalletCoin]) -> Result<Draft> {
    terms.check_collateral(&coin.assets)?;
    let Some(first) = largest_first(wallet, None).into_iter().next() else {
        bail!("The wallet holds no BCH to pay the premium with.");
    };
    let buyer = first.public_key.as_str();
    let unlocking = terms.unlocking(None, 0, Some(&key_bytes(buyer)?))?;
    let mut draft = Draft::new(0);
    draft.spend(
        coin,
        &terms.locking_bytecode(None)?,
        unlocking,
        SEQUENCE_FINAL,
    )?;
    draft.spend_wallet_coin(first)?;
    draft.pay(&coin.assets, &terms.locking_bytecode(Some(buyer))?)?;
    let premium = TxOutput::new(terms.premium_satoshis, terms.writer_locking_bytecode()?)?;
    draft.unsigned.transaction.outputs.push(premium);
    draft.complete(wallet, &locking_bytecode_of_key(buyer)?)
}

/// Delivers the strike to the writer. The collateral, and what the wallet's
/// coins hold beyond the strike, goes to the holder's address.
pub fn build_exercise(
    terms: &OptionTerms,
    holder: &str,
    coin: &Holding,
    wallet: &[WalletCoin],
) -> Result<Draft> {
    let unlocking = terms.unlocking(Some(holder), 2, Some(&SIGNATURE_PLACEHOLDER))?;
    let option = terms.locking_bytecode(Some(holder))?;
    let mut draft = Draft::new(0);
    draft.signers.push((0, holder.to_string()));
    draft.call = Some(SignedCall {
        contract: CONTRACT_NAME,
        function: "exercise",
        signature: "holderSignature",
    });
    draft.spend(coin, &option, unlocking, SEQUENCE_FINAL)?;
    draft.pay(&terms.strike, &terms.writer_locking_bytecode()?)?;
    draft.complete(wallet, &locking_bytecode_of_key(holder)?)
}

/// Takes an unsold offer back. The writer signs.
pub fn build_cancel(terms: &OptionTerms, coin: &Holding) -> Result<Draft> {
    let unlocking = terms.unlocking(None, 1, Some(&SIGNATURE_PLACEHOLDER))?;
    let mut draft = Draft::new(0);
    draft.signers.push((0, terms.writer_pubkey.clone()));
    draft.call = Some(SignedCall {
        contract: CONTRACT_NAME,
        function: "cancel",
        signature: "writerSignature",
    });
    draft.spend(
        coin,
        &terms.locking_bytecode(None)?,
        unlocking,
        SEQUENCE_FINAL,
    )?;
    send_home(terms, coin, draft)
}

/// Sends the collateral of an unsold offer or an unused option home after its
/// end. Anyone may do it, and nobody signs.
pub fn build_reclaim(terms: &OptionTerms, holder: Option<&str>, coin: &Holding) -> Result<Draft> {
    let end = holder.map_or(terms.offer_end, |_| terms.expiry);
    let unlocking = terms.unlocking(holder, 3, None)?;
    let mut draft = Draft::new(end as u32);
    draft.spend(
        coin,
        &terms.locking_bytecode(holder)?,
        unlocking,
        SEQUENCE_LOCKTIME,
    )?;
    send_home(terms, coin, draft)
}

/// Everything in `coin` goes to the writer, less the miner fee.
fn send_home(terms: &OptionTerms, coin: &Holding, mut draft: Draft) -> Result<Draft> {
    draft.pay(&coin.assets, &terms.writer_locking_bytecode()?)?;
    let fee = draft.signed_size();
    let value = i128::from(coin.assets.satoshis) - fee;
    let least = match coin.assets.token {
        Some(_) => i128::from(TOKEN_OUTPUT_SATOSHIS),
        None => CHANGE_DUST,
    };
    if value < least {
        bail!("The coin holds too little to send home.");
    }
    draft.unsigned.transaction.outputs[0].value = value as u64;
    Ok(draft)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::anyhedge::tests::key;

    const NOW: i64 = 1_800_000_000;
    const FAR: &str = "abababababababababababababababababababababababababababababababab";

    fn dollars(amount: i64) -> TokenAmount {
        TokenAmount {
            category: format!("01{}", "cd".repeat(31)),
            amount,
        }
    }

    fn call() -> (OptionTerms, Assets) {
        let terms = OptionTerms {
            writer_pubkey: key(2).public_key_hex(),
            premium_satoshis: 150_000,
            offer_end: NOW + 86_400,
            expiry: NOW + 7 * 86_400,
            strike: Assets {
                satoshis: TOKEN_OUTPUT_SATOSHIS,
                token: Some(dollars(60_000)),
            },
        };
        (terms, sats(100_000_000))
    }

    fn put() -> (OptionTerms, Assets) {
        let (call, _) = call();
        let strike = sats(100_000_000);
        let collateral = Assets {
            satoshis: PUT_SATOSHIS,
            token: Some(dollars(40_000)),
        };
        (OptionTerms { strike, ..call }, collateral)
    }

    fn sats(satoshis: i64) -> Assets {
        let token = None;
        Assets { satoshis, token }
    }

    fn holding(n: u8, assets: Assets) -> Holding {
        Holding {
            txid: hex::encode([n; 32]),
            vout: u32::from(n),
            assets,
        }
    }

    fn coin(owner: u8, n: u8, assets: Assets) -> WalletCoin {
        WalletCoin {
            public_key: key(owner).public_key_hex(),
            coin: holding(n, assets),
        }
    }

    /// What a draft moves to `locking`: satoshis and tokens.
    fn paid_to(draft: &Draft, locking: &[u8]) -> (i64, i64) {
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
    fn check_balance(draft: &Draft) {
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
        for (terms, _) in [call(), put()] {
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
        let draft = build_offers(&terms, &collateral, 3, &wallet).unwrap();
        check_balance(&draft);
        assert_eq!(draft.signers, [(0, key(5).public_key_hex())]);
        let offer = terms.locking_bytecode(None).unwrap();
        assert_eq!(paid_to(&draft, &offer), (300_000_000, 0));
        assert!(paid_to(&draft, &writer).0 > 199_990_000);
        let outputs = &draft.unsigned.transaction.outputs;
        let announced = decode_announcement(&outputs[3].locking_field);
        assert_eq!((outputs[3].value, announced), (0, Some(terms.clone())));
        assert!(build_offers(&terms, &collateral, 0, &wallet).is_err());
        assert!(build_offers(&terms, &sats(10_000), 20, &wallet).is_ok());
        assert!(build_offers(&terms, &sats(10_000), 21, &wallet).is_err());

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
        let draft = build_offers(&terms, &collateral, 1, &wallet).unwrap();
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
            |tokens, satoshis| build_offers(&terms, &collateral, 1, &wallet(tokens, satoshis));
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
            build_offers(&terms, &collateral, 1, &wallet).unwrap()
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
        let build = |satoshis| build_offers(&terms, &sats(satoshis), 1, &wallet);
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
            let offer = holding(9, collateral.clone());
            let wallet = [coin(3, 1, sats(100_000)), coin(4, 2, sats(120_000))];
            let draft = build_take(&terms, &offer, &wallet).unwrap();
            check_balance(&draft);
            let buyer = key(4).public_key_hex();
            assert_eq!(
                draft.signers,
                [(1, buyer.clone()), (2, key(3).public_key_hex())]
            );
            let transaction = &draft.unsigned.transaction;
            let option =
                TxOutput::holding(&collateral, &terms.locking_bytecode(Some(&buyer)).unwrap());
            assert_eq!(transaction.outputs[0], option.unwrap());
            assert_eq!(transaction.outputs[1].value, 150_000);
            assert_eq!(
                transaction.outputs[1].locking_field,
                key(2).p2pkh_locking_bytecode()
            );
            assert!(paid_to(&draft, &key(4).p2pkh_locking_bytecode()).0 > 60_000);
            let spend = decode_spend(&transaction.inputs[0].unlocking_bytecode);
            assert_eq!(
                spend,
                Ok(OptionSpend::Take {
                    buyer_pubkey: buyer
                })
            );
            assert!(build_take(&terms, &offer, &wallet[..1]).is_err());
            assert!(build_take(&terms, &offer, &[]).is_err());
        }
    }

    #[test]
    fn the_holder_swaps_the_strike_for_the_collateral() {
        let holder = key(3).public_key_hex();
        let (home, writer) = (
            key(3).p2pkh_locking_bytecode(),
            key(2).p2pkh_locking_bytecode(),
        );

        // A call: the collateral pays the miner fee, so tokens are all the holder needs.
        let (terms, collateral) = call();
        let option = holding(9, collateral);
        let tokens = |amount| Assets {
            satoshis: 1_000,
            token: Some(dollars(amount)),
        };
        let wallet = [coin(4, 1, tokens(60_500))];
        let draft = build_exercise(&terms, &holder, &option, &wallet).unwrap();
        check_balance(&draft);
        assert_eq!(
            draft.signers,
            [(0, holder.clone()), (1, key(4).public_key_hex())]
        );
        assert_eq!(paid_to(&draft, &writer), (1_000, 60_000));
        let (satoshis, rest) = paid_to(&draft, &home);
        assert_eq!(rest, 500);
        assert!(satoshis > 99_998_000);
        assert!(build_exercise(&terms, &holder, &option, &[coin(4, 1, tokens(59_999))]).is_err());

        // A put: the holder brings BCH and gets the tokens.
        let (terms, collateral) = put();
        let option = holding(9, collateral);
        let wallet = [coin(4, 1, sats(100_100_000))];
        let draft = build_exercise(&terms, &holder, &option, &wallet).unwrap();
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
    fn what_is_not_sold_or_not_used_goes_home() {
        let writer = key(2).p2pkh_locking_bytecode();
        let holder = key(3).public_key_hex();
        for (terms, collateral) in [call(), put()] {
            let tokens = collateral.token.as_ref().map_or(0, |token| token.amount);
            let coin = holding(9, collateral.clone());
            let cancel = build_cancel(&terms, &coin).unwrap();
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
            for (draft, end) in [(unsold, terms.offer_end), (unused, terms.expiry)] {
                assert!(draft.signers.is_empty());
                let transaction = &draft.unsigned.transaction;
                assert_eq!(i64::from(transaction.locktime), end);
                assert_ne!(transaction.inputs[0].sequence, SEQUENCE_FINAL);
            }
        }
        assert!(decode_spend(&[]).is_err());
        assert!(decode_spend(&[0x54, 0x51]).is_err());
        assert!(decode_spend(&[0x51, 0x76]).is_err());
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
            ..terms
        };
        // No collateral takes more bytes than tokens do.
        let held = Assets {
            satoshis: MAX_SATOSHIS,
            token: Some(dollars(i64::MAX)),
        };
        let draft = build_reclaim(&largest, Some(&holder), &holding(9, held)).unwrap();
        let fee = draft.unsigned.miner_fee();
        assert_eq!(fee, 497);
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
                    build_cancel(&terms, &coin),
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
        let coin = holding(0xab, collateral);
        let request = build_cancel(&terms, &coin)
            .unwrap()
            .request("Take it back")
            .unwrap();
        let request: serde_json::Value = serde_json::from_str(&request).unwrap();
        let source = &request["sourceOutputs"][0];
        let category = format!("<Uint8Array: 0x{}>", dollars(1).category);
        assert_eq!(source["token"]["category"], category);
        assert_eq!(source["token"]["amount"], "<bigint: 40000n>");
        assert_eq!(
            source["outpointTransactionHash"],
            format!("<Uint8Array: 0x{FAR}>")
        );
        let locking = hex::encode(terms.locking_bytecode(None).unwrap());
        assert_eq!(
            source["lockingBytecode"],
            format!("<Uint8Array: 0x{locking}>")
        );
        let contract = &source["contract"];
        assert_eq!(contract["artifact"]["contractName"], "OptnOption");
        assert_eq!(contract["abiFunction"]["name"], "cancel");
        assert_eq!(
            contract["abiFunction"]["inputs"][0]["name"],
            "writerSignature"
        );
        let script = hex::encode(terms.redeem_script(None).unwrap());
        assert_eq!(
            contract["redeemScript"],
            format!("<Uint8Array: 0x{script}>")
        );

        let wallet = [self::coin(3, 1, sats(500_000))];
        let request = build_take(&terms, &coin, &wallet)
            .unwrap()
            .request("Buy")
            .unwrap();
        let request: serde_json::Value = serde_json::from_str(&request).unwrap();
        assert_eq!(request["sourceOutputs"][0].get("contract"), None);
        assert_eq!(request["sourceOutputs"][1].get("token"), None);
    }
}
