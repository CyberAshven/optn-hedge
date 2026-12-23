//! Writing options (`contracts/option.cash`). The bot keeps rights to sell and
//! rights to buy BCH on offer, at a few round prices near the one of now and for
//! a few end dates, so that the market for them has two sides.
//!
//! It asks what a right is about worth, and a margin. When BCH moves, an offer
//! becomes too cheap or too dear, and a new one takes its place in the same
//! transaction. Without the bot all of them end within hours, so nobody can take
//! one at the price of yesterday.
//!
//! The premium is all that a writer can earn. For a sold option they give up what
//! the swap gains for its holder, and that has no limit but the collateral. The
//! bot does nothing against this risk but to limit how much BCH its options are
//! about.

use crate::keeper::in_token_units;
use crate::{read, Bot};
use optn_core::draft::{Holding, WalletCoin, TOKEN_OUTPUT_SATOSHIS};
use optn_core::option::{
    build_cancel, build_offers, OptionCoin, OptionKind, OptionTerms, MAX_LOTS, MIN_SATOSHIS,
    PUT_SATOSHIS,
};
use optn_core::oracle::Oracle;
use optn_core::premium::{fair_share, premium, usual_end};
use optn_core::tokens::{dollar_tokens, DollarToken};
use optn_core::tx::{Assets, TokenAmount};
use optn_core::SATS_PER_BCH;
use serde::Deserialize;
use serde_json::json;

/// How long an offer stands at most.
const OFFER_SECONDS: i64 = 6 * 3_600;
/// An offer that ends sooner than this is written anew.
const RENEW_SECONDS: i64 = 90 * 60;
/// Transactions in one round at most. Matched contracts wait for the bot meanwhile.
const MAX_PER_ROUND: usize = 6;
const LEAST_MARGIN_BPS: u32 = 20;
const DAY: i64 = 86_400;

/// Which options the bot keeps on offer.
#[derive(Debug, Clone)]
pub struct Shelf {
    /// How many days they run at least. Each number makes one end date.
    pub days: Vec<i64>,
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

/// What the bot has to do about its offers.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Chores {
    /// Offers that are not good any more.
    pub stale: Vec<OptionCoin>,
    /// Rights that are missing, and how many of each.
    pub missing: Vec<(Right, usize)>,
}

/// An option in the name of the bot's key, as the server lists it.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OwnOption {
    #[serde(flatten)]
    held: OptionCoin,
    signed_by_writer: bool,
    created_at_ms: i64,
}

/// The BCH that an option is about.
fn satoshis_of(option: &OptionCoin) -> i64 {
    match option.terms.kind() {
        OptionKind::Put => option.terms.strike.satoshis,
        OptionKind::Call => option.coin.assets.satoshis,
    }
}

/// Prices of options are multiples of this: 1, 2 or 5 and zeros, and at least 2%
/// of what BCH costs. Whoever writes at round prices meets others there.
fn price_step(price: i64) -> i64 {
    let mut unit = 1;
    loop {
        let steps = [unit, 2 * unit, 5 * unit];
        if let Some(step) = steps.into_iter().find(|step| step * 50 >= price) {
            return step;
        }
        unit *= 10;
    }
}

/// The round prices a kind is written at. The first is the nearest one at which
/// the right is worth something now, and the others are farther and farther away.
pub fn round_prices(kind: OptionKind, price: i64, count: usize) -> Vec<i64> {
    let step = price_step(price);
    let nth = |n: i64| match kind {
        OptionKind::Put => ((price + step - 1) / step - n) * step,
        OptionKind::Call => (price / step + n) * step,
    };
    let prices = (0..count as i64).map(nth);
    prices.filter(|price| *price > 0).collect()
}

impl Shelf {
    pub fn validate(&self) -> Result<(), String> {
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
                "with a margin below 20 the bot would write its options anew all the time",
            ),
            (
                self.most_satoshis >= self.satoshis,
                "the most BCH of all options is less than one of them needs",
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
                    let dollars = i128::from(each) * i128::from(self.satoshis) / SATS_PER_BCH;
                    let dollars = dollars as i64;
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
        let market = price as f64 * self.satoshis as f64 / SATS_PER_BCH as f64;
        let level = right.dollars as f64 / market;
        let fair = fair_share(right.kind, level, right.expiry - now, self.volatility);
        premium(self.satoshis, fair + margin)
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
        };
        (terms, collateral)
    }

    /// The right that one of the bot's offers gives. `None` when these settings do not make such offers.
    fn right_of(&self, offer: &OptionCoin, dollar: &DollarToken) -> Option<Right> {
        let (terms, held) = (&offer.terms, &offer.coin.assets);
        let kind = terms.kind();
        let token = match kind {
            OptionKind::Put => held.token.as_ref(),
            OptionKind::Call => terms.strike.token.as_ref(),
        };
        let token = token.filter(|token| token.category == dollar.category)?;
        (satoshis_of(offer) == self.satoshis).then_some(Right {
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

    /// Which of the bot's `offers` have to go, and what is missing. Its `sold`
    /// options take up a part of what it may write.
    pub fn chores(
        &self,
        offers: Vec<OptionCoin>,
        sold: &[OptionCoin],
        dollar: &DollarToken,
        price: i64,
        now: i64,
    ) -> Chores {
        let mut chores = Chores::default();
        let mut standing = Vec::new();
        for offer in offers {
            let right = self.right_of(&offer, dollar);
            match right.filter(|right| self.is_good(&offer, right, price, now)) {
                Some(right) => standing.push(right),
                None => chores.stale.push(offer),
            }
        }
        // A good offer stays when BCH has moved on to other round prices, and
        // takes its part of the room until it ends.
        let room = |kind| {
            let sold = sold.iter().filter(|option| option.terms.kind() == kind);
            let sold: i64 = sold.map(satoshis_of).sum();
            let count = standing.iter().filter(|right| right.kind == kind).count() as i64;
            let left = self.most_satoshis - sold - count * self.satoshis;
            (left / self.satoshis).max(0) as usize
        };
        let (mut puts, mut calls) = (room(OptionKind::Put), room(OptionKind::Call));
        for right in self.rights(price, now) {
            let room = match right.kind {
                OptionKind::Put => &mut puts,
                OptionKind::Call => &mut calls,
            };
            let count = standing.iter().filter(|other| **other == right).count();
            let lots = self.lots.saturating_sub(count).min(*room);
            *room -= lots;
            if lots > 0 {
                chores.missing.push((right, lots));
            }
        }
        chores
    }
}

impl Bot {
    /// Keeps the shelf filled: takes back what is too cheap, too dear or about to
    /// end, and writes what is missing. `oracle` signs the price the bot goes by.
    pub fn write_options(
        &mut self,
        oracle: &Oracle,
        now_seconds: i64,
    ) -> Result<Vec<String>, String> {
        let mut log = Vec::new();
        let Some(shelf) = &self.config.shelf else {
            return Ok(log);
        };
        let dollar = dollar_tokens(self.config.network).first();
        let dollar = dollar.ok_or("options need a dollar token, and this network has none")?;
        let price = in_token_units(self.current_price(oracle, now_seconds)?, oracle, dollar);
        let offers = self.own_options("open")?.into_iter();
        let offers = offers.map(|option| option.held).collect();
        let sold = self.sold_options(now_seconds)?;
        let chores = shelf.chores(offers, &sold, dollar, price, now_seconds);
        let Chores { mut stale, missing } = chores;
        let is_resting = |coin: &Holding| self.resting.contains(&coin.outpoint(), now_seconds);
        stale.retain(|offer| !is_resting(&offer.coin));
        if stale.is_empty() && missing.is_empty() {
            return Ok(log);
        }
        let mut wallet = self.wallet()?;
        let (mut sent, mut failed) = (0, Vec::new());
        for (right, lots) in missing.into_iter().take(MAX_PER_ROUND) {
            // Old offers of the same kind hold what the new ones need.
            let is_same_kind = |offer: &OptionCoin| offer.terms.kind() == right.kind;
            let (mut old, rest): (Vec<_>, Vec<_>) = stale.into_iter().partition(is_same_kind);
            stale = old.split_off(old.len().min(MAX_LOTS));
            stale.extend(rest);
            let me = &self.key.public_key_hex();
            let (terms, collateral) = shelf.offer(&right, dollar, me, price, now_seconds);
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
            match self.offer(&terms, &collateral, lots, &old, &mut wallet) {
                Ok(()) => {
                    sent += 1;
                    let (premium, count) = (terms.premium_satoshis, old.len());
                    log.push(format!(
                        "wrote {what} at {premium} sats, in the place of {count}"
                    ));
                }
                Err(e) => {
                    log.push(format!("write {what} failed: {e}"));
                    // One of the old ones may be the reason, so they go back alone.
                    failed.extend(old);
                }
            }
        }
        stale.extend(failed);
        // What one transaction offered has the same terms, and goes back together.
        let same_terms = stale.chunk_by(|a, b| a.terms == b.terms);
        for same in same_terms.take(MAX_PER_ROUND - sent) {
            let same = &same[..same.len().min(MAX_LOTS)];
            let first = same[0].coin.outpoint();
            log.push(match self.take_back(same, &mut wallet) {
                Ok(()) => format!("took back {} options from {first} on", same.len()),
                Err(e) => {
                    for offer in same {
                        self.resting.add(offer.coin.outpoint(), now_seconds);
                    }
                    format!("take back {first} failed: {e}")
                }
            });
        }
        Ok(log)
    }

    /// Locks what new options need, in the place of `old` ones.
    fn offer(
        &self,
        terms: &OptionTerms,
        collateral: &Assets,
        lots: usize,
        old: &[OptionCoin],
        wallet: &mut Vec<WalletCoin>,
    ) -> Result<(), String> {
        if let Some(TokenAmount { category, amount }) = &collateral.token {
            let in_old = old.iter().filter_map(|o| o.coin.assets.token.as_ref());
            let in_old: i64 = in_old.map(|token| token.amount).sum();
            let missing = TokenAmount {
                category: category.clone(),
                amount: amount * lots as i64 - in_old,
            };
            self.fill_up_dollars(&missing, wallet)?;
        }
        let draft = build_offers(terms, collateral, lots, old, wallet)?;
        let signed = self.submit("/api/v1/options", "transactionHex", draft, wallet)?;
        if !old.is_empty() {
            // The server would find out by itself, but a little later.
            let spends = json!({ "signedTransactionHex": signed });
            let noted = self.call("POST", "/api/v1/options/submit", Some(spends));
            noted.map_err(|e| format!("they went out, but the old ones are still listed: {e}"))?;
        }
        Ok(())
    }

    /// Ends offers of the same terms that nothing takes the place of.
    fn take_back(&self, same: &[OptionCoin], wallet: &mut Vec<WalletCoin>) -> Result<(), String> {
        let coins: Vec<_> = same.iter().map(|offer| offer.coin.clone()).collect();
        let draft = build_cancel(&same[0].terms, &coins)?;
        let field = "signedTransactionHex";
        self.submit("/api/v1/options/submit", field, draft, wallet)?;
        Ok(())
    }

    /// The options that the bot wrote. Anybody can write others in its name. They
    /// cost it nothing, and what is left of them goes to the bot by itself.
    fn own_options(&self, status: &str) -> Result<Vec<OwnOption>, String> {
        let me = self.key.public_key_hex();
        let path = format!("/api/v1/options?publicKeys={me}&status={status}");
        let value = self.call("GET", &path, None)?;
        let mut options: Vec<OwnOption> = read(&value["options"], "own options")?;
        options.retain(|o| o.signed_by_writer && o.held.terms.writer_pubkey == me);
        Ok(options)
    }

    /// The options of the bot that somebody holds, and those that were used
    /// within a day. Without the second part a buyer who uses every option at
    /// once could go on until the bot has nothing left, and test dollars are free.
    fn sold_options(&self, now_seconds: i64) -> Result<Vec<OptionCoin>, String> {
        let mut sold = self.own_options("bought")?;
        for status in ["exercised", "settled"] {
            let mut used = self.own_options(status)?;
            used.retain(|option| option.created_at_ms > (now_seconds - DAY) * 1_000);
            sold.extend(used);
        }
        Ok(sold.into_iter().map(|option| option.held).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use optn_core::address::Network;

    /// One BCH costs 182.55 dollars on Wednesday, 23 December 2026, at 18:00 UTC.
    const PRICE: i64 = 18_255;
    const NOW: i64 = 1_798_048_800;
    const THIS_FRIDAY: i64 = 1_798_200_000;
    const NEXT_FRIDAY: i64 = 1_798_804_800;

    fn shelf() -> Shelf {
        Shelf {
            days: vec![1, 7],
            satoshis: 1_000_000,
            lots: 5,
            prices: 3,
            volatility: 70,
            margin_bps: 100,
            most_satoshis: 100_000_000,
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

    /// So many offers of a right, as the shelf makes them.
    fn offers(shelf: &Shelf, right: Right, count: usize) -> Vec<OptionCoin> {
        let (terms, assets) = shelf.offer(&right, dollar(), "02", PRICE, NOW);
        let coin = Holding {
            txid: "ab".repeat(32),
            vout: 0,
            assets,
        };
        vec![OptionCoin { terms, coin }; count]
    }

    fn chores(shelf: &Shelf, offers: Vec<OptionCoin>, sold: &[OptionCoin]) -> Chores {
        shelf.chores(offers, sold, dollar(), PRICE, NOW)
    }

    #[test]
    fn prices_are_round_and_near_the_one_of_now() {
        let puts = |price, count| round_prices(OptionKind::Put, price, count);
        let calls = |price, count| round_prices(OptionKind::Call, price, count);
        assert_eq!(puts(18_255, 3), [18_500, 18_000, 17_500]);
        assert_eq!(calls(18_255, 3), [18_000, 18_500, 19_000]);
        // On a round price both begin there, and beside it one of them moves on.
        for (price, put, call) in [
            (17_999, 18_000, 17_500),
            (18_000, 18_000, 18_000),
            (18_001, 18_500, 18_000),
        ] {
            assert_eq!((puts(price, 1), calls(price, 1)), (vec![put], vec![call]));
        }
        // The distance is 1, 2 or 5 with zeros, and 2% of the price at least.
        for (price, step) in [
            (10_000, 200),
            (10_001, 500),
            (25_000, 500),
            (25_001, 1_000),
            (50_000, 1_000),
            (50_001, 2_000),
        ] {
            let calls = calls(price, 2);
            assert_eq!(calls[1] - calls[0], step, "{price}");
        }
        // Nobody sells BCH for nothing.
        assert_eq!(puts(2, 5), [2, 1]);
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
    fn an_offer_says_what_the_right_gives() {
        let shelf = shelf();
        for (right, fair) in [
            (
                put(180),
                fair_share(OptionKind::Put, 180.0 / 182.55, 151_200, 70),
            ),
            (
                call(190),
                fair_share(OptionKind::Call, 190.0 / 182.55, 151_200, 70),
            ),
        ] {
            let (terms, held) = shelf.offer(&right, dollar(), "02", PRICE, NOW);
            assert_eq!(terms.kind(), right.kind);
            assert_eq!((terms.offer_end, terms.expiry), (NOW + 21_600, THIS_FRIDAY));
            // 1% of 0.01 BCH more than it is worth, and rounded up.
            let above = terms.premium_satoshis as f64 - fair * 1e6 - 10_000.0;
            assert!((0.0..100.0).contains(&above), "{above}");
            assert_eq!(terms.premium_satoshis % 100, 0);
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
        let empty = chores(&shelf, vec![], &[]);
        let all: Vec<_> = rights.iter().map(|right| (*right, 5)).collect();
        assert_eq!((empty.stale, empty.missing), (vec![], all));

        let of_all = |count| {
            rights
                .iter()
                .flat_map(move |r| offers(&self::shelf(), *r, count))
        };
        assert_eq!(chores(&shelf, of_all(5).collect(), &[]), Chores::default());
        assert_eq!(chores(&shelf, of_all(6).collect(), &[]), Chores::default());
        let mut standing: Vec<_> = of_all(5).collect();
        standing.drain(..2);
        let two = chores(&shelf, standing, &[]);
        assert_eq!((two.stale, two.missing), (vec![], vec![(rights[0], 2)]));
    }

    #[test]
    fn an_offer_stays_while_it_earns_enough_and_not_too_much() {
        let shelf = shelf();
        for right in [put(180), call(190)] {
            let level = right.dollars as f64 / 182.55;
            let fair = fair_share(right.kind, level, THIS_FRIDAY - NOW, 70);
            let (least, most) = (
                premium(1_000_000, fair + 0.005),
                premium(1_000_000, fair + 0.02),
            );
            for (premium, stays) in [
                (least - 1, false),
                (least, true),
                (most, true),
                (most + 1, false),
            ] {
                let mut offer = offers(&shelf, right, 1);
                offer[0].terms.premium_satoshis = premium;
                let chores = chores(&shelf, offer, &[]);
                assert_eq!(chores.stale.is_empty(), stays, "{right:?} at {premium}");
                let lots = if stays { 4 } else { 5 };
                assert!(chores.missing.contains(&(right, lots)));
            }
        }
    }

    #[test]
    fn an_offer_is_written_anew_before_it_ends() {
        let shelf = shelf();
        for (left, stays) in [(5_400, true), (5_399, false), (-1, false)] {
            let mut offer = offers(&shelf, put(180), 1);
            offer[0].terms.offer_end = NOW + left;
            let is_kept = chores(&shelf, offer, &[]).stale.is_empty();
            assert_eq!(is_kept, stays, "{left}");
        }
    }

    #[test]
    fn what_the_settings_do_not_make_goes() {
        let shelf = shelf();
        let good = offers(&shelf, put(180), 1).remove(0);
        let stale = |offer: &OptionCoin| chores(&shelf, vec![offer.clone()], &[]).stale;
        assert_eq!(stale(&good), []);
        let mut larger = good.clone();
        larger.terms.strike.satoshis += 1;
        let mut foreign = good.clone();
        foreign.coin.assets.token.as_mut().unwrap().category = "cd".repeat(32);
        for other in [larger, foreign] {
            assert_eq!(stale(&other), [other]);
        }
    }

    /// The market moves on to other round prices faster than it makes an offer a bad one.
    #[test]
    fn a_good_offer_at_another_price_stays_and_takes_room() {
        let shelf = Shelf {
            most_satoshis: 6_000_000,
            ..shelf()
        };
        let far = put(170);
        let chores = chores(&shelf, offers(&shelf, far, 2), &[]);
        assert_eq!(chores.stale, []);
        let puts = chores
            .missing
            .iter()
            .filter(|(r, _)| r.kind == OptionKind::Put);
        assert_eq!(puts.collect::<Vec<_>>(), [&(put(185), 4)]);
    }

    #[test]
    fn its_options_are_about_so_much_bch_at_most() {
        let sold = |right, count| offers(&shelf(), right, count);
        for (most, sold, puts, calls) in [
            (7_000_000, vec![], [5, 2], [5, 2]),
            (6_999_999, vec![], [5, 1], [5, 1]),
            (7_000_000, sold(put(150), 3), [4, 0], [5, 2]),
            (7_000_000, sold(call(250), 6), [5, 2], [1, 0]),
            // It could write more before it got these settings.
            (7_000_000, sold(call(250), 8), [5, 2], [0, 0]),
        ] {
            let shelf = Shelf {
                most_satoshis: most,
                ..shelf()
            };
            let missing = chores(&shelf, vec![], &sold).missing;
            let of = |kind| {
                let own = missing.iter().filter(move |(right, _)| right.kind == kind);
                let mut lots: Vec<_> = own.map(|(_, lots)| *lots).collect();
                lots.resize(2, 0);
                lots
            };
            assert_eq!(of(OptionKind::Put), puts, "{most}, {}", sold.len());
            assert_eq!(of(OptionKind::Call), calls, "{most}, {}", sold.len());
        }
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
            (|s| s.satoshis = 10_000, |s| s.satoshis = 9_999),
            (|s| s.lots = 1, |s| s.lots = 0),
            (|s| s.lots = 20, |s| s.lots = 21),
            (|s| s.prices = 1, |s| s.prices = 0),
            (|s| s.prices = 20, |s| s.prices = 21),
            (|s| s.volatility = 1, |s| s.volatility = 0),
            (|s| s.margin_bps = 20, |s| s.margin_bps = 19),
            (
                |s| s.most_satoshis = 1_000_000,
                |s| s.most_satoshis = 999_999,
            ),
        ] {
            assert!(is_fine(fine) && !is_fine(wrong));
        }
    }
}
