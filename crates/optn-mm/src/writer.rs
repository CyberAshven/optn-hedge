// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! Writing options (`contracts/option.cash`). The bot keeps rights to sell and
//! rights to buy BCH on offer, at a few round prices near the one of now and for
//! a few end dates, so that the market for them has two sides.
//!
//! It asks what a right is about worth, and a margin. When BCH moves, an offer
//! becomes too cheap or too dear, and a new one takes its place in the same
//! transaction. After ten minutes without a price the bot takes all of them back,
//! and so does a bot that is told to write none any more. While it is off, the server sends them
//! home at their end. With both of them off nobody does, and they stay on sale
//! at the price of yesterday.
//!
//! The premium is all that a writer can earn. For a sold option they give up what
//! the swap gains for its holder, and that has no limit but the collateral. The
//! bot does nothing against this risk but to limit how much BCH its options are
//! about. It knows them from its server, which has to be one it can trust. If
//! that loses some of them, the bot tells it again.

use crate::hedges::Listed;
use crate::keeper::in_token_units;
use crate::{read, Bot, Failure};
use optn_core::draft::{Draft, Holding, WalletCoin, TOKEN_OUTPUT_SATOSHIS};
use optn_core::option::{
    build_cancel, build_offers, OptionCoin, OptionFee, OptionKind, OptionTerms, MAX_LOTS,
    MIN_SATOSHIS, PUT_SATOSHIS,
};
use optn_core::oracle::{Oracle, MAX_SIGNED_PRICE_AGE_SECONDS};
use optn_core::premium::{premium, round_prices, usual_end, worth};
use optn_core::tokens::DollarToken;
use optn_core::tx::{Assets, TokenAmount};
use optn_core::SATS_PER_BCH;
use serde::Deserialize;
use serde_json::json;

/// How long an offer stands at most.
const OFFER_SECONDS: i64 = 6 * 3_600;
/// An offer that ends sooner than this is written anew.
const RENEW_SECONDS: i64 = 90 * 60;
/// How long the bot leaves offers alone that it could not take back. Somebody
/// may have bought one, and the server sees that within half a minute.
const REST_SECONDS: i64 = 60;
/// How long offers stand after the last price, or after the bot has started. A
/// server that has just started has no price for a moment. That is no reason to
/// take everything back, because the miners want a fee for it.
const PATIENCE_SECONDS: i64 = MAX_SIGNED_PRICE_AGE_SECONDS;
/// Transactions in one round at most. Matched contracts wait for the bot meanwhile.
const MAX_PER_ROUND: usize = 6;
const LEAST_MARGIN_BPS: u32 = 50;
/// The miner gets about 800 sats every time the bot puts one option in the place of another.
const LEAST_MARGIN_SATOSHIS: i64 = 2_000;
/// Options of each kind. The server lists no more of them for one key.
const MAX_OPTIONS: i64 = 1_000;
const DAY: i64 = 86_400;

/// Which options the bot keeps on offer.
#[derive(Debug, Clone)]
pub struct Shelf {
    /// How many days they run at least. Each number makes one end date.
    pub days: Vec<i64>,
    /// The dollar they are in. Without one it is the first that the server names.
    pub dollar: Option<&'static DollarToken>,
    /// BCH that one option is about.
    pub satoshis: i64,
    /// Equal options at each price.
    pub lots: usize,
    /// Prices of each kind at each end date.
    pub prices: usize,
    /// How far BCH moves in a year, in percent, as the bot expects.
    pub volatility: u32,
    /// What it asks besides, as a part of the BCH, in hundredths of a percent.
    pub margin_bps: u32,
    /// Most BCH that its options of each kind are about, on offer and sold.
    pub most_satoshis: i64,
}

/// What one option gives its holder: to sell or to buy the BCH of it for so many
/// dollars, in the smallest unit of the token, until a date.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Right {
    pub kind: OptionKind,
    pub dollars: i64,
    pub expiry: i64,
}

/// The bot's options in one round.
#[derive(Debug, Clone, Default)]
pub struct Book {
    /// On offer. New ones can take the place of these.
    pub offers: Vec<OptionCoin>,
    /// On offer, but they go back with nothing in their place.
    pub apart: Vec<OptionCoin>,
    /// Sold, or not to be touched for a while. They only take up room.
    pub fixed: Vec<OptionCoin>,
}

/// One transaction of the bot.
#[derive(Debug, PartialEq, Eq)]
pub struct Step {
    /// The right it offers, and how often. `None` when it only takes offers back.
    pub new: Option<(Right, usize)>,
    /// The offers it takes back.
    pub old: Vec<OptionCoin>,
}

/// Offers that the bot has made in one transaction and that are not over, as far as it knows.
pub(crate) struct Written {
    transaction_hex: String,
    offers: Vec<OptionCoin>,
}

/// An option in the name of the bot's key, as the server lists it.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OwnOption {
    /// The coin it was offered with.
    id: String,
    #[serde(flatten)]
    held: OptionCoin,
    status: String,
    signed_by_writer: bool,
    created_at_ms: i64,
}

impl OwnOption {
    /// Whether it takes up room: on offer, sold, or used within a day after it
    /// was written. Without the last part a buyer who uses every option at once
    /// could go on until the bot has nothing left, and test dollars are free.
    /// Anybody can write options in the name of the bot. They cost it nothing,
    /// and what is left of them goes to the bot by itself.
    fn counts(&self, now_seconds: i64) -> bool {
        let is_recent = self.created_at_ms > (now_seconds - DAY) * 1_000;
        let is_there = match &*self.status {
            "open" | "bought" => true,
            "exercised" => is_recent,
            _ => false,
        };
        is_there && self.signed_by_writer
    }
}

/// Takes the first of these offers back, and those after it with the same terms.
fn first_back<'a>(offers: impl Iterator<Item = &'a OptionCoin>) -> Option<Step> {
    let mut offers = offers.peekable();
    let terms = &offers.peek()?.terms;
    let same = offers.take_while(|offer| offer.terms == *terms);
    let old = same.take(MAX_LOTS).cloned().collect();
    Some(Step { new: None, old })
}

impl Book {
    /// The BCH that all options of one kind are about.
    fn satoshis(&self, kind: OptionKind) -> i64 {
        let all = self.offers.iter().chain(&self.apart).chain(&self.fixed);
        let of_kind = all.filter(|option| option.terms.kind() == kind);
        of_kind.map(OptionCoin::satoshis).sum()
    }

    fn remove(&mut self, gone: &[OptionCoin]) {
        for offers in [&mut self.offers, &mut self.apart] {
            offers.retain(|offer| gone.iter().all(|gone| gone.coin != offer.coin));
        }
    }
}

impl Shelf {
    pub fn validate(&self) -> Result<(), String> {
        let margin = i128::from(self.satoshis) * i128::from(self.margin_bps) / 10_000;
        let checks = [
            (
                self.days.iter().all(|days| (1..=300).contains(days)),
                "an option runs for 1 to 300 days",
            ),
            (
                self.satoshis >= MIN_SATOSHIS,
                "an option is about 10,000 sats at least",
            ),
            (
                (1..=MAX_LOTS).contains(&self.lots),
                "one transaction writes 1 to 20 options",
            ),
            (
                (1..=20).contains(&self.prices),
                "options are written at 1 to 20 prices",
            ),
            (
                self.volatility > 0,
                "without volatility no option is worth anything",
            ),
            (
                self.margin_bps >= LEAST_MARGIN_BPS,
                "with a margin below 50 the bot would write its options anew all the time",
            ),
            (
                margin >= LEAST_MARGIN_SATOSHIS.into(),
                "the margin has to be 2,000 sats for each option at least, or the miner fees take all of it",
            ),
            (
                self.most_satoshis >= self.satoshis,
                "the most BCH of all options is less than one of them needs",
            ),
            (
                self.most_satoshis / self.satoshis.max(1) <= MAX_OPTIONS,
                "the most BCH is enough for more than 1,000 options, which the bot cannot keep track of",
            ),
        ];
        let wrong = checks.into_iter().find(|(is_right, _)| !is_right);
        wrong.map_or(Ok(()), |(_, reason)| Err(reason.into()))
    }

    /// Everything that belongs on the shelf while one BCH costs `price`.
    pub fn rights(&self, price: i64, now: i64) -> Vec<Right> {
        let mut rights = Vec::new();
        for &days in &self.days {
            let expiry = usual_end(now + OFFER_SECONDS, days);
            for kind in [OptionKind::Put, OptionKind::Call] {
                for each in round_prices(kind, price, self.prices) {
                    // To the nearest cent, as the page does it.
                    let dollars = i128::from(each) * i128::from(self.satoshis);
                    let dollars = ((dollars + SATS_PER_BCH / 2) / SATS_PER_BCH) as i64;
                    let right = Right {
                        kind,
                        dollars,
                        expiry,
                    };
                    // Two numbers of days can lead to the same Friday.
                    if dollars > 0 && !rights.contains(&right) {
                        rights.push(right);
                    }
                }
            }
        }
        rights
    }

    /// What the bot asks for one of these when its margin is `margin` of the BCH.
    fn ask(&self, right: &Right, price: i64, now: i64, margin: f64) -> i64 {
        let Right {
            kind,
            dollars,
            expiry,
        } = *right;
        let (dollars, price) = (dollars as f64, price as f64);
        let left = expiry - now;
        let worth = worth(kind, self.satoshis, dollars, price, left, self.volatility);
        premium(worth + margin * self.satoshis as f64)
    }

    /// The terms the bot offers one of these on, and what it locks.
    pub fn offer(
        &self,
        right: &Right,
        dollar: &DollarToken,
        writer: &str,
        price: i64,
        now: i64,
    ) -> (OptionTerms, Assets) {
        let bitcoin = Assets {
            satoshis: self.satoshis,
            token: None,
        };
        let dollars = |satoshis| Assets {
            satoshis,
            token: Some(TokenAmount {
                category: dollar.category.into(),
                amount: right.dollars,
            }),
        };
        let (strike, collateral) = match right.kind {
            OptionKind::Put => (bitcoin, dollars(PUT_SATOSHIS)),
            OptionKind::Call => (dollars(TOKEN_OUTPUT_SATOSHIS), bitcoin),
        };
        let margin = f64::from(self.margin_bps) / 10_000.0;
        let terms = OptionTerms {
            writer_pubkey: writer.into(),
            premium_satoshis: self.ask(right, price, now, margin),
            offer_end: now + OFFER_SECONDS,
            expiry: right.expiry,
            strike,
            fee: None,
            early: None,
        };
        (terms, collateral)
    }

    /// The right that one of the bot's offers gives. `None` when these settings do not make such offers.
    fn right_of(&self, offer: &OptionCoin, dollar: &DollarToken) -> Option<Right> {
        let (terms, held) = (&offer.terms, &offer.coin.assets);
        let kind = terms.kind();
        let token = terms.dollars(held);
        let token = token.filter(|token| token.category == dollar.category)?;
        (offer.satoshis() == self.satoshis).then_some(Right {
            kind,
            dollars: token.amount,
            expiry: terms.expiry,
        })
    }

    /// Whether an offer can stay: it stands for a while yet, and earns at least
    /// half of the margin and at most twice as much. In between nothing is done,
    /// because every change costs a miner fee.
    fn is_good(&self, offer: &OptionCoin, right: &Right, price: i64, now: i64) -> bool {
        let margin = f64::from(self.margin_bps) / 10_000.0;
        let ask = |margin| self.ask(right, price, now, margin);
        let fair = ask(margin / 2.0)..=ask(margin * 2.0);
        offer.terms.offer_end >= now + RENEW_SECONDS && fair.contains(&offer.terms.premium_satoshis)
    }

    /// What the bot does next, one transaction, so that everything that belongs
    /// on the shelf is there and nothing else. `None` when that is so. It writes
    /// none of the rights in `skip`. At no time are the options of one kind about
    /// more BCH than allowed.
    pub fn next_step(
        &self,
        book: &Book,
        skip: &[Right],
        dollar: &DollarToken,
        price: i64,
        now: i64,
    ) -> Option<Step> {
        let (mut standing, mut stale) = (Vec::new(), Vec::new());
        for offer in &book.offers {
            let right = self.right_of(offer, dollar);
            match right.filter(|right| self.is_good(offer, right, price, now)) {
                // It stays when BCH has moved on to other round prices, and takes up room.
                Some(right) => standing.push(right),
                None => stale.push(offer),
            }
        }
        let mut wanted = self.rights(price, now);
        wanted.retain(|right| !skip.contains(right));
        for right in wanted {
            // Old offers of the same kind hold what the new ones need.
            let same_kind = stale.iter().filter(|o| o.terms.kind() == right.kind);
            let old: Vec<_> = same_kind.take(MAX_LOTS).map(|o| (*o).clone()).collect();
            let freed: i64 = old.iter().map(OptionCoin::satoshis).sum();
            let room = self.most_satoshis - book.satoshis(right.kind) + freed;
            let room = (room / self.satoshis).max(0) as usize;
            let count = standing.iter().filter(|other| **other == right).count();
            let lots = self.lots.saturating_sub(count).min(room);
            if lots > 0 {
                let new = Some((right, lots));
                return Some(Step { new, old });
            }
        }
        first_back(book.apart.iter().chain(stale))
    }
}

impl Bot {
    /// Keeps the shelf filled: takes back what is too cheap, too dear or about to
    /// end, and writes what is missing. `oracle` signs the price the bot goes by.
    /// Without a price, and without a shelf, everything goes back.
    pub fn write_options(
        &mut self,
        oracle: &Oracle,
        now_seconds: i64,
    ) -> Result<Vec<String>, String> {
        let mut log = Vec::new();
        // Where nobody can offer options, what the bot has on offer goes back as well.
        let shelf = self.config.shelf.clone();
        let dollar = match &shelf {
            Some(shelf) => self.dollar_on_offer(shelf.dollar)?,
            None => None,
        };
        let shelf = shelf.zip(dollar);
        let (mut book, unclear) = self.own_book(now_seconds)?;
        let price = match &shelf {
            None => None,
            Some((_, dollar)) => {
                let has_offers = !book.offers.is_empty();
                let price = self.price_for_offers(oracle, now_seconds, has_offers, &mut log)?;
                price.map(|price| in_token_units(price, oracle, dollar))
            }
        };
        let goal = shelf.as_ref().zip(price);
        let mut skip = Vec::new();
        if goal.is_none() {
            book.apart.append(&mut book.offers);
        }
        if let (Some(reason), Some(((shelf, _), price))) = (unclear, goal) {
            log.push(format!(
                "no new options while it is not clear what became of others: {reason}"
            ));
            skip = shelf.rights(price, now_seconds);
        }
        let (mut wallet, mut rights) = (None, Vec::new());
        let mut sent = 0;
        while sent < MAX_PER_ROUND {
            let step = match goal {
                Some(((shelf, dollar), price)) => {
                    shelf.next_step(&book, &skip, dollar, price, now_seconds)
                }
                None => first_back(book.apart.iter()),
            };
            let Some(Step { new, old }) = step else {
                break;
            };
            let wallet = match &mut wallet {
                Some(wallet) => wallet,
                none => {
                    rights = self.rights_to_save_for()?;
                    none.insert(self.wallet()?)
                }
            };
            book.remove(&old);
            let (Some((right, lots)), Some(((shelf, dollar), price))) = (new, goal) else {
                sent += 1;
                log.push(self.take_back(&mut book, old, wallet, now_seconds));
                continue;
            };
            let me = self.key.public_key_hex();
            let (mut terms, collateral) = shelf.offer(&right, dollar, &me, price, now_seconds);
            let what = format!(
                "{lots} options to {} {} sats for {} units of {} until {}",
                match right.kind {
                    OptionKind::Put => "sell",
                    OptionKind::Call => "buy",
                },
                shelf.satoshis,
                right.dollars,
                dollar.symbol,
                right.expiry,
            );
            let draft = self.option_fee(&terms, &collateral).and_then(|fee| {
                terms.fee = fee;
                self.draft_offers(&terms, &collateral, lots, &old, &rights, wallet)
            });
            // What the bot cannot pay for does not cost the others their turn.
            sent += usize::from(draft.is_ok());
            let posted = draft
                .and_then(|draft| self.post(draft, &terms, &collateral, lots, wallet, now_seconds));
            match posted {
                Ok(new) => {
                    log.push(format!(
                        "wrote {what} at {} sats in the place of {} others: {}",
                        terms.premium_satoshis,
                        old.len(),
                        new[0].coin.txid,
                    ));
                    self.forget(&old);
                    book.offers.extend(new);
                }
                Err(Failure::Refused(e)) => {
                    log.push(format!("write {what} failed: {e}"));
                    skip.push(right);
                    // One of the old ones may be the reason, so they go back alone.
                    book.apart.extend(old);
                }
                // The next round asks again. Until then nothing may build on it.
                Err(Failure::Unclear(e)) => {
                    log.push(format!("it is not clear whether the bot wrote {what}: {e}"));
                    break;
                }
            }
        }
        Ok(log)
    }

    /// The price that the bot's offers go by. `None` when there has been none for a
    /// while: then they go back. Somebody else may know it, and take what is too cheap by now.
    pub(crate) fn price_for_offers(
        &mut self,
        oracle: &Oracle,
        now_seconds: i64,
        has_offers: bool,
        log: &mut Vec<String>,
    ) -> Result<Option<i64>, String> {
        let first_look = *self.first_look.get_or_insert(now_seconds);
        match self.recent_price(oracle, now_seconds) {
            Ok(price) => Ok(Some(price)),
            Err(e) if !has_offers => Err(e),
            // The server may have started just now too.
            Err(e) if self.last_price.is_none() && now_seconds < first_look + PATIENCE_SECONDS => {
                Err(e)
            }
            Err(e) => {
                log.push(format!("nothing is on offer without a price: {e}"));
                Ok(None)
            }
        }
    }

    /// The last signed price, if it is recent, also when the server has none.
    fn recent_price(&mut self, oracle: &Oracle, now_seconds: i64) -> Result<i64, String> {
        let price = self.signed_price(oracle, now_seconds).or_else(|e| {
            let oldest = now_seconds - PATIENCE_SECONDS;
            let last = self.last_price.filter(|last| last.timestamp >= oldest);
            last.ok_or(e)
        })?;
        self.last_price = Some(price);
        Ok(price.price)
    }

    /// The bot's options that take up room. The text says why it is not clear
    /// what became of some of them, if it is not.
    ///
    /// What the bot has written and the server does not list, it tells the server
    /// again: an answer can get lost, and a server can go back to older data.
    fn own_book(&mut self, now_seconds: i64) -> Result<(Book, Option<String>), String> {
        let mut own = self.own_options(now_seconds)?;
        let is_listed = |own: &[OwnOption], id: &str| own.iter().any(|option| option.id == id);
        let (mut has_news, mut unclear) = (false, None);
        for mut written in std::mem::take(&mut self.written) {
            let is_known = |offer: &OptionCoin| is_listed(&own, &offer.coin.outpoint());
            if !written.offers.iter().all(is_known) {
                let is_new = |o: &OwnOption| o.counts(now_seconds) && !is_listed(&own, &o.id);
                match self.tell(&written, now_seconds) {
                    Ok(told) if told.iter().any(is_new) => has_news = true,
                    Err(Failure::Unclear(reason)) => unclear = Some(reason),
                    // The others are over.
                    _ => written.offers.retain(is_known),
                }
            }
            if !written.offers.is_empty() {
                self.written.push(written);
            }
        }
        if has_news {
            own = self.own_options(now_seconds)?;
        }
        let mut book = Book::default();
        for option in own {
            let is_resting = self.resting.contains(&option.id, now_seconds);
            let can_go = option.status == "open" && !is_resting;
            let list = match can_go {
                true => &mut book.offers,
                false => &mut book.fixed,
            };
            list.push(option.held);
        }
        Ok((book, unclear))
    }

    fn own_options(&self, now_seconds: i64) -> Result<Vec<OwnOption>, String> {
        let me = self.key.public_key_hex();
        let mut own = Vec::new();
        // In this order an option that moves on meanwhile is in one of the lists.
        for status in ["open", "bought", "exercised"] {
            let path = format!("/api/v1/options?publicKeys={me}&status={status}");
            let answer = self.call("GET", &path, None)?;
            let options: Vec<OwnOption> = read(&answer["options"], "own options")?;
            own.extend(options);
        }
        own.retain(|o| o.held.terms.writer_pubkey == me && o.counts(now_seconds));
        Ok(own)
    }

    /// What the server wants to have from whoever buys one of these.
    fn option_fee(
        &self,
        terms: &OptionTerms,
        collateral: &Assets,
    ) -> Result<Option<OptionFee>, Failure> {
        let request = json!({ "terms": terms, "collateral": collateral });
        let answer = self.call("POST", "/api/v1/options/fee", Some(request))?;
        read(&answer["fee"], "fee").map_err(Failure::Unclear)
    }

    /// New options in the place of `old` ones, for the bot to sign.
    fn draft_offers(
        &self,
        terms: &OptionTerms,
        collateral: &Assets,
        lots: usize,
        old: &[OptionCoin],
        rights: &[Listed],
        wallet: &mut Vec<WalletCoin>,
    ) -> Result<Draft, Failure> {
        if let Some(TokenAmount { category, amount }) = &collateral.token {
            let in_old = old.iter().filter_map(|o| o.coin.assets.token.as_ref());
            let in_old = in_old.filter(|token| token.category == *category);
            let in_old: i64 = in_old.map(|token| token.amount).sum();
            let missing = TokenAmount {
                category: category.clone(),
                amount: amount * lots as i64 - in_old,
            };
            self.have_dollars(&missing, rights, wallet)?;
        }
        Ok(build_offers(terms, collateral, lots, old, wallet)?)
    }

    /// Signs new offers and sends them. The bot remembers them first: from then
    /// on they can be on the chain, whatever the answer is.
    fn post(
        &mut self,
        draft: Draft,
        terms: &OptionTerms,
        collateral: &Assets,
        lots: usize,
        wallet: &mut Vec<WalletCoin>,
        now_seconds: i64,
    ) -> Result<Vec<OptionCoin>, Failure> {
        let transaction = draft.sign(&self.key)?;
        let txid = transaction.txid();
        let offer = |vout| OptionCoin {
            terms: terms.clone(),
            coin: Holding {
                txid: txid.clone(),
                vout,
                assets: collateral.clone(),
            },
        };
        let offers: Vec<_> = (0..lots as u32).map(offer).collect();
        let written = Written {
            transaction_hex: transaction.encode_hex(),
            offers: offers.clone(),
        };
        let answer = self.tell(&written, now_seconds);
        if !matches!(answer, Err(Failure::Refused(_))) {
            self.written.push(written);
        }
        answer?;
        self.has_sent(&transaction, wallet);
        Ok(offers)
    }

    /// Tells the server about offers, for the first time or again.
    fn tell(&self, written: &Written, now_seconds: i64) -> Result<Vec<OwnOption>, Failure> {
        let OptionCoin { terms, coin } = &written.offers[0];
        // The server sends none that have ended. But one that was sold can be looked up.
        let request = match now_seconds < terms.offer_end {
            true => json!({ "transactionHex": written.transaction_hex }),
            false => json!({ "txid": coin.txid }),
        };
        let answer = self.call("POST", "/api/v1/options", Some(request))?;
        read(&answer["options"], "own options").map_err(Failure::Unclear)
    }

    fn forget(&mut self, gone: &[OptionCoin]) {
        for written in &mut self.written {
            let offers = &mut written.offers;
            offers.retain(|offer| gone.iter().all(|gone| gone.coin != offer.coin));
        }
        self.written.retain(|written| !written.offers.is_empty());
    }

    /// Ends offers of the same terms that nothing takes the place of. Says for
    /// the log what came of it.
    fn take_back(
        &mut self,
        book: &mut Book,
        same: Vec<OptionCoin>,
        wallet: &mut Vec<WalletCoin>,
        now_seconds: i64,
    ) -> String {
        let coins: Vec<_> = same.iter().map(|offer| offer.coin.clone()).collect();
        let first = coins[0].outpoint();
        let draft = build_cancel(&same[0].terms, &coins).map_err(Failure::from);
        let path = "/api/v1/options/submit";
        match draft.and_then(|draft| self.submit(path, draft, wallet)) {
            Ok(()) => {
                self.forget(&same);
                format!("took back {} options from {first} on", same.len())
            }
            Err(e) => {
                for coin in coins {
                    self.resting.add(coin.outpoint(), now_seconds, REST_SECONDS);
                }
                book.fixed.extend(same);
                format!("take back {first} failed: {e}")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use optn_core::address::Network;
    use optn_core::tokens::dollar_tokens;
    use std::sync::atomic::{AtomicU32, Ordering};

    /// One BCH costs 182.55 dollars on Wednesday, 23 December 2026, at 18:00 UTC.
    const PRICE: i64 = 18_255;
    const NOW: i64 = 1_798_048_800;
    const THIS_FRIDAY: i64 = 1_798_200_000;
    const NEXT_FRIDAY: i64 = 1_798_804_800;

    fn shelf() -> Shelf {
        Shelf {
            days: vec![1, 7],
            dollar: None,
            satoshis: 1_000_000,
            lots: 5,
            prices: 3,
            volatility: 70,
            margin_bps: 100,
            most_satoshis: 100_000_000,
        }
    }

    /// The same for this Friday alone.
    fn short_shelf() -> Shelf {
        Shelf {
            days: vec![1],
            ..shelf()
        }
    }

    fn dollar() -> &'static DollarToken {
        &dollar_tokens(Network::Chipnet)[0]
    }

    fn put(dollars: i64) -> Right {
        Right {
            kind: OptionKind::Put,
            dollars,
            expiry: THIS_FRIDAY,
        }
    }

    fn call(dollars: i64) -> Right {
        Right {
            kind: OptionKind::Call,
            ..put(dollars)
        }
    }

    /// So many offers of a right, as the shelf makes them. Each is a coin of its own.
    fn offers(shelf: &Shelf, right: Right, count: usize) -> Vec<OptionCoin> {
        static COINS: AtomicU32 = AtomicU32::new(0);
        let (terms, assets) = shelf.offer(&right, dollar(), "02", PRICE, NOW);
        let coin = |_| Holding {
            txid: "ab".repeat(32),
            vout: COINS.fetch_add(1, Ordering::Relaxed),
            assets: assets.clone(),
        };
        let coins = (0..count).map(coin);
        coins
            .map(|coin| OptionCoin {
                terms: terms.clone(),
                coin,
            })
            .collect()
    }

    /// Offers that end too soon to stay.
    fn old_offers(shelf: &Shelf, right: Right, count: usize) -> Vec<OptionCoin> {
        let mut old = offers(shelf, right, count);
        for offer in &mut old {
            offer.terms.offer_end = NOW + RENEW_SECONDS - 1;
        }
        old
    }

    fn on_offer(offers: Vec<OptionCoin>) -> Book {
        Book {
            offers,
            ..Book::default()
        }
    }

    /// Everything the bot does until nothing is left to do: what each transaction
    /// writes, and how many offers it takes back. After none of them are the
    /// options of a kind about more BCH than allowed.
    fn steps(
        shelf: &Shelf,
        book: &mut Book,
        skip: &[Right],
    ) -> Vec<(Option<(Right, usize)>, usize)> {
        let mut steps = Vec::new();
        while let Some(step) = shelf.next_step(book, skip, dollar(), PRICE, NOW) {
            let before = [OptionKind::Put, OptionKind::Call].map(|kind| book.satoshis(kind));
            book.remove(&step.old);
            if let Some((right, lots)) = step.new {
                book.offers.extend(offers(shelf, right, lots));
            }
            for (kind, before) in [OptionKind::Put, OptionKind::Call].into_iter().zip(before) {
                let now = book.satoshis(kind);
                assert!(now <= shelf.most_satoshis.max(before), "{now} sats");
            }
            steps.push((step.new, step.old.len()));
            assert!(steps.len() < 100, "it never ends: {steps:?}");
        }
        steps
    }

    #[test]
    fn a_shelf_has_rights_to_sell_and_to_buy_for_each_end() {
        let ladder = |expiry| {
            let puts = [185, 180, 175].map(put);
            let calls = [180, 185, 190].map(call);
            let rights = puts.into_iter().chain(calls);
            rights.map(move |right| Right { expiry, ..right })
        };
        let both: Vec<_> = ladder(THIS_FRIDAY).chain(ladder(NEXT_FRIDAY)).collect();
        assert_eq!(shelf().rights(PRICE, NOW), both);
        // 6 days end on the Wednesday before, and 8 on the same Friday as 7.
        let days = vec![1, 7, 6, 8];
        let more = Shelf { days, ..shelf() }.rights(PRICE, NOW);
        let ends: Vec<_> = more.iter().map(|right| right.expiry).collect();
        assert_eq!(more[..12], both);
        assert_eq!(ends[12..], [NEXT_FRIDAY - 2 * 86_400; 6]);
    }

    #[test]
    fn dollars_are_rounded_to_the_nearest_cent() {
        // 1.9055, 1.854 and 1.8025 dollars for 0.0103 BCH.
        let odd = Shelf {
            satoshis: 1_030_000,
            ..short_shelf()
        };
        assert_eq!(odd.rights(PRICE, NOW)[..3], [191, 185, 180].map(put));
        // Nobody can write a right for no dollars at all.
        let tiny = Shelf {
            satoshis: 2_600,
            ..short_shelf()
        };
        assert_eq!(tiny.rights(200, NOW), []);
    }

    /// The numbers are worked out with an exact normal distribution.
    #[test]
    fn an_offer_says_what_the_right_gives() {
        let shelf = shelf();
        for (right, premium) in [(put(180), 26_300), (call(185), 25_600)] {
            let (terms, held) = shelf.offer(&right, dollar(), "02", PRICE, NOW);
            assert_eq!(terms.kind(), right.kind);
            assert_eq!(terms.writer_pubkey, "02");
            assert_eq!((terms.offer_end, terms.expiry), (NOW + 21_600, THIS_FRIDAY));
            assert_eq!(terms.premium_satoshis, premium);
            let (dollars, bitcoin) = match right.kind {
                OptionKind::Put => (&held, &terms.strike),
                OptionKind::Call => (&terms.strike, &held),
            };
            let token = dollars.token.as_ref().unwrap();
            assert_eq!(
                (&*token.category, token.amount),
                (dollar().category, right.dollars)
            );
            assert_eq!((bitcoin.satoshis, &bitcoin.token), (1_000_000, &None));
        }
    }

    #[test]
    fn only_what_is_missing_is_written() {
        let shelf = shelf();
        let rights = shelf.rights(PRICE, NOW);
        let of_each = |count| {
            let all = rights.iter().map(|right| offers(&shelf, *right, count));
            all.flatten().collect::<Vec<_>>()
        };
        let all: Vec<_> = rights.iter().map(|right| (Some((*right, 5)), 0)).collect();
        assert_eq!(steps(&shelf, &mut Book::default(), &[]), all);
        assert_eq!(steps(&shelf, &mut on_offer(of_each(5)), &[]), []);
        assert_eq!(steps(&shelf, &mut on_offer(of_each(6)), &[]), []);
        let mut standing = of_each(5);
        standing.drain(..2);
        let two = [(Some((rights[0], 2)), 0)];
        assert_eq!(steps(&shelf, &mut on_offer(standing), &[]), two);
        // What could not be written is not tried again.
        assert_eq!(steps(&shelf, &mut Book::default(), &rights[1..]), [all[0]]);
    }

    #[test]
    fn an_offer_stays_while_it_earns_enough_and_not_too_much() {
        let shelf = shelf();
        // Half a percent and two percent of 0.01 BCH more than it is worth.
        for (right, least, most) in [(put(180), 21_300, 36_300), (call(185), 20_600, 35_600)] {
            for (premium, stays) in [
                (least - 1, false),
                (least, true),
                (most, true),
                (most + 1, false),
            ] {
                let mut offer = offers(&shelf, right, 1);
                offer[0].terms.premium_satoshis = premium;
                let steps = steps(&shelf, &mut on_offer(offer), &[]);
                let back: usize = steps.iter().map(|(_, old)| old).sum();
                assert_eq!(back == 0, stays, "{right:?} at {premium}");
                let lots = if stays { 4 } else { 5 };
                let of_right = steps.iter().filter_map(|(new, _)| *new);
                let of_right: Vec<_> = of_right.filter(|(new, _)| *new == right).collect();
                assert_eq!(of_right, [(right, lots)]);
            }
        }
    }

    #[test]
    fn an_offer_is_written_anew_before_it_ends() {
        let shelf = shelf();
        for (left, stays) in [(5_400, true), (5_399, false), (-1, false)] {
            let mut offer = offers(&shelf, put(180), 1);
            offer[0].terms.offer_end = NOW + left;
            let step = shelf.next_step(&on_offer(offer), &[], dollar(), PRICE, NOW);
            assert_eq!(step.unwrap().old.is_empty(), stays, "{left}");
        }
    }

    #[test]
    fn what_the_settings_do_not_make_goes() {
        let shelf = shelf();
        let good = offers(&shelf, put(180), 1).remove(0);
        let goes = |offer: &OptionCoin| {
            let book = on_offer(vec![offer.clone()]);
            let step = shelf.next_step(&book, &[], dollar(), PRICE, NOW);
            step.unwrap().old == [offer.clone()]
        };
        assert!(!goes(&good));
        let mut larger = good.clone();
        larger.terms.strike.satoshis += 1;
        let mut foreign = good.clone();
        foreign.coin.assets.token.as_mut().unwrap().category = "cd".repeat(32);
        assert!(goes(&larger) && goes(&foreign));
    }

    /// The market moves on to other round prices faster than it makes an offer a bad one.
    #[test]
    fn a_good_offer_at_another_price_stays_and_takes_room() {
        let shelf = Shelf {
            most_satoshis: 6_000_000,
            ..short_shelf()
        };
        let mut book = on_offer(offers(&shelf, put(170), 2));
        let steps = steps(&shelf, &mut book, &[]);
        let puts = steps
            .iter()
            .filter_map(|(new, old)| Some((*new.as_ref()?, old)));
        let puts: Vec<_> = puts
            .filter(|((r, _), _)| r.kind == OptionKind::Put)
            .collect();
        assert_eq!(puts, [((put(185), 4), &0)]);
    }

    /// The coins of old offers pay for the new ones, 20 of them at a time.
    #[test]
    fn new_offers_take_the_place_of_old_ones_of_their_kind() {
        let shelf = short_shelf();
        let old = |right, count| old_offers(&shelf, right, count);
        let mut book = on_offer([old(put(150), 65), old(put(160), 21), old(call(210), 7)].concat());
        let expected = [
            (Some((put(185), 5)), 20),
            (Some((put(180), 5)), 20),
            (Some((put(175), 5)), 20),
            (Some((call(180), 5)), 7),
            (Some((call(185), 5)), 0),
            (Some((call(190), 5)), 0),
            // What is left goes back, each time what has the same terms.
            (None, 5),
            (None, 20),
            (None, 1),
        ];
        assert_eq!(steps(&shelf, &mut book, &[]), expected);
    }

    #[test]
    fn what_is_set_apart_goes_back_with_nothing_in_its_place() {
        let shelf = short_shelf();
        let mut book = on_offer(old_offers(&shelf, put(185), 1));
        book.apart = offers(&shelf, put(180), 2);
        let rights = shelf.rights(PRICE, NOW);
        let expected = [(Some((put(185), 5)), 1), (None, 2)];
        assert_eq!(steps(&shelf, &mut book, &rights[1..]), expected);
    }

    #[test]
    fn its_options_are_about_so_much_bch_at_most() {
        let lots = |steps: &[(Option<(Right, usize)>, usize)], kind| {
            let new = steps.iter().filter_map(|(new, _)| *new);
            let of_kind = new.filter(|(right, _)| right.kind == kind);
            of_kind.map(|(_, lots)| lots).collect::<Vec<_>>()
        };
        let all = short_shelf();
        for (most, right, sold, puts, calls) in [
            (7_000_000, put(150), 0, vec![5, 2], vec![5, 2]),
            (6_999_999, put(150), 0, vec![5, 1], vec![5, 1]),
            (7_000_000, put(150), 3, vec![4], vec![5, 2]),
            (7_000_000, call(250), 6, vec![5, 2], vec![1]),
            // It could write more before it got these settings.
            (7_000_000, call(250), 8, vec![5, 2], vec![]),
        ] {
            let shelf = Shelf {
                most_satoshis: most,
                ..short_shelf()
            };
            // Whether it is sold, or could not be taken back a moment ago.
            let mut book = Book {
                fixed: offers(&all, right, sold),
                ..Book::default()
            };
            let done = steps(&shelf, &mut book, &[]);
            assert_eq!(lots(&done, OptionKind::Put), puts, "{most}, {sold}");
            assert_eq!(lots(&done, OptionKind::Call), calls, "{most}, {sold}");
        }
        // Offers that go back alone take up room until they are gone, and so does the rest.
        let shelf = Shelf {
            most_satoshis: 7_000_000,
            ..short_shelf()
        };
        let mut book = on_offer(old_offers(&all, put(150), 2));
        book.apart = offers(&all, put(160), 3);
        book.fixed = offers(&all, put(170), 1);
        let step = shelf.next_step(&book, &[], dollar(), PRICE, NOW).unwrap();
        assert_eq!((step.new, step.old.len()), (Some((put(185), 3)), 2));
    }

    #[test]
    fn settings_that_cannot_work_are_refused() {
        let is_fine = |change: fn(&mut Shelf)| {
            let mut shelf = shelf();
            change(&mut shelf);
            shelf.validate().is_ok()
        };
        assert!(is_fine(|_| ()));
        for (fine, wrong) in [
            (
                (|s| s.days = vec![1, 300]) as fn(&mut Shelf),
                (|s| s.days = vec![1, 301]) as fn(&mut Shelf),
            ),
            (|s| s.days = vec![1], |s| s.days = vec![0]),
            // 2,000 sats of margin for each option.
            (|s| s.satoshis = 200_000, |s| s.satoshis = 199_999),
            (
                |s| (s.satoshis, s.margin_bps, s.most_satoshis) = (10_000, 2_001, 10_000),
                |s| (s.satoshis, s.margin_bps, s.most_satoshis) = (9_999, 2_001, 10_000),
            ),
            (|s| s.satoshis = 200_000, |s| s.satoshis = 0),
            (|s| s.lots = 1, |s| s.lots = 0),
            (|s| s.lots = 20, |s| s.lots = 21),
            (|s| s.prices = 1, |s| s.prices = 0),
            (|s| s.prices = 20, |s| s.prices = 21),
            (|s| s.volatility = 1, |s| s.volatility = 0),
            (|s| s.margin_bps = 50, |s| s.margin_bps = 49),
            (
                |s| s.most_satoshis = 1_000_000,
                |s| s.most_satoshis = 999_999,
            ),
            // 1,000 options of each kind.
            (
                |s| s.most_satoshis = 1_000_999_999,
                |s| s.most_satoshis = 1_001_000_000,
            ),
        ] {
            assert!(is_fine(fine) && !is_fine(wrong));
        }
    }
}
