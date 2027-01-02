// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! Spot orders of the bot's own (`contracts/spot_order.cash`): one that sells BCH a
//! little above the signed price, and one that buys a little below it. So there is
//! always something that others can swap with, also in the transaction that uses
//! an option.
//!
//! When BCH moves, a new order takes the place of the old one in the same
//! transaction. After ten minutes without a price the bot takes both back, and so
//! does a bot that is told to have none any more. Whoever knows better than the
//! signed price where BCH goes can still trade with it at its price, and that is what it can
//! lose. `most_satoshis` limits how much it sells more than it buys in a day, and the other way round.

use crate::keeper::{dollar_among, in_token_units};
use crate::{read, Bot, Failure};
use optn_core::draft::{Draft, WalletCoin};
use optn_core::oracle::Oracle;
use optn_core::spot::{
    build_cancel, build_order, SpotFee, SpotOrder, SpotSide, SpotTerms, MAX_ORDERS, MIN_SATOSHIS,
};
use optn_core::tokens::DollarToken;
use optn_core::tx::{TokenAmount, TxOutput};
use serde::Deserialize;
use serde_json::json;

/// How long an order stands at most.
const ORDER_SECONDS: i64 = 6 * 3_600;
/// An order that ends sooner than this is written anew.
const RENEW_SECONDS: i64 = 90 * 60;
/// How long the bot leaves a side alone that it could not trade.
const REST_SECONDS: i64 = 600;
const DAY_MS: i64 = 86_400_000;
const PATH: &str = "/api/v1/spot";

/// The orders that the bot keeps on offer.
#[derive(Debug, Clone, Copy)]
pub struct Stand {
    /// The dollar they are in. Without one it is the first that the server names.
    pub dollar: Option<&'static DollarToken>,
    /// BCH of each order.
    pub satoshis: i64,
    /// How far from the signed price they are, in hundredths of a percent.
    pub spread_bps: u32,
    /// Most BCH to sell more than to buy in 24 hours, and to buy more than to sell.
    pub most_satoshis: i64,
}

/// What an order on the server has to name.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Rules {
    dollars: Vec<String>,
    fee: Option<SpotFee>,
    #[serde(with = "optn_core::number::text")]
    least_satoshis: i64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Trade {
    #[serde(with = "optn_core::number::text")]
    satoshis: i64,
    at_ms: i64,
}

/// An order of the bot, as the server lists it.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OwnOrder {
    /// The coin it began as.
    id: String,
    #[serde(flatten)]
    order: SpotOrder,
    status: String,
    /// Anybody can place an order in the bot's name, and trade with it as they like.
    #[serde(default)]
    signed_by_maker: bool,
    trades: Vec<Trade>,
}

/// An order that the bot has signed, until the server says that it is over.
pub(crate) struct Placed {
    id: String,
    end: i64,
    transaction_hex: String,
}

fn name(side: SpotSide) -> &'static str {
    match side {
        SpotSide::Sell => "sell",
        SpotSide::Buy => "buy",
    }
}

/// How much more BCH orders of this side have moved in the last 24 hours than those of the other.
fn moved(own: &[OwnOrder], side: SpotSide, now_seconds: i64) -> i64 {
    let is_recent = |trade: &&Trade| trade.at_ms > now_seconds * 1_000 - DAY_MS;
    let sum = |one: &OwnOrder| {
        let recent = one.trades.iter().filter(is_recent);
        recent.map(|trade| trade.satoshis).sum::<i64>()
    };
    let own = own.iter().filter(|one| one.signed_by_maker);
    let moved = own.map(|one| match one.order.terms.side == side {
        true => sum(one),
        false => -sum(one),
    });
    moved.sum()
}

impl Stand {
    pub fn validate(&self) -> Result<(), String> {
        if self.satoshis < MIN_SATOSHIS {
            return Err(format!("an order is about {MIN_SATOSHIS} sats at least"));
        }
        if !(1..=5_000).contains(&self.spread_bps) {
            return Err("the distance from the price is 1 to 5000".into());
        }
        if self.most_satoshis < self.satoshis {
            return Err("the most BCH for a day is less than one order has".into());
        }
        Ok(())
    }

    /// What the bot asks or pays for one BCH that costs `price`.
    fn price(&self, side: SpotSide, price: i64) -> i64 {
        let (price, spread) = (i128::from(price), i128::from(self.spread_bps));
        let exact = match side {
            SpotSide::Sell => (price * (10_000 + spread) + 9_999) / 10_000,
            SpotSide::Buy => price * (10_000 - spread) / 10_000,
        };
        exact as i64
    }

    /// Whether an order can stay where a new one would be about `satoshis`: it is as
    /// far from the price as it should be, or half as much more or less, at least half
    /// of it is left, and it is not larger by a whole fill. In between nothing is
    /// done, because every change costs a miner fee. With an NFT in it nobody sees it.
    fn is_good(
        &self,
        order: &SpotOrder,
        wanted: &SpotTerms,
        satoshis: i64,
        price: i64,
        now_seconds: i64,
    ) -> bool {
        let SpotOrder { terms, coin, nft } = order;
        let most = i128::from(price) * i128::from(self.spread_bps) / 20_000;
        let is_near = i128::from((terms.price - wanted.price).abs()) <= most;
        let open = terms.open_satoshis(&coin.assets);
        let same = SpotTerms {
            price: wanted.price,
            end: wanted.end,
            ..terms.clone()
        };
        nft.is_none()
            && is_near
            && same == *wanted
            && terms.end >= now_seconds + RENEW_SECONDS
            && (satoshis / 2..satoshis + wanted.min_satoshis).contains(&open)
    }
}

impl Bot {
    /// Keeps one order on each side of the price on offer, and takes back what
    /// does not belong there. `oracle` signs the price the bot goes by.
    pub fn trade_spot(&mut self, oracle: &Oracle, now_seconds: i64) -> Result<Vec<String>, String> {
        let mut log = Vec::new();
        let own = self.own_orders(now_seconds)?;
        let is_resting = |id: &str| self.resting.contains(id, now_seconds);
        let open = own.iter().filter(|one| one.status == "open");
        let open = open.filter(|one| !is_resting(&one.id));
        let mut open: Vec<SpotOrder> = open.map(|one| one.order.clone()).collect();
        let goal = match self.config.stand {
            Some(stand) => {
                let rules: Rules = read(&self.call("GET", PATH, None)?, "the rules of orders")?;
                let chosen = dollar_among(self.config.network, &rules.dollars, stand.dollar)?;
                chosen.map(|dollar| (stand, rules, dollar))
            }
            None => None,
        };
        let price = match &goal {
            Some((_, _, dollar)) => {
                let price =
                    self.price_for_offers(oracle, now_seconds, !open.is_empty(), &mut log)?;
                price.map(|price| in_token_units(price, oracle, dollar))
            }
            None => None,
        };
        let mut wallet = None;
        if let (Some((stand, rules, dollar)), Some(price)) = (goal, price) {
            for side in [SpotSide::Sell, SpotSide::Buy] {
                let terms = SpotTerms {
                    maker_pubkey: self.key.public_key_hex(),
                    side,
                    category: dollar.category.into(),
                    price: stand.price(side, price),
                    min_satoshis: rules.least_satoshis,
                    end: now_seconds + ORDER_SECONDS,
                    fee: rules.fee.clone(),
                };
                let room = stand.most_satoshis - moved(&own, side, now_seconds);
                let satoshis = stand.satoshis.min(room);
                // What is still on offer goes back then.
                if satoshis < terms.min_satoshis {
                    continue;
                }
                let is_good =
                    |order: &SpotOrder| stand.is_good(order, &terms, satoshis, price, now_seconds);
                if let Some(good) = open.iter().position(is_good) {
                    open.remove(good);
                    continue;
                }
                let what = format!("spot order to {} BCH", name(side));
                if self.resting.contains(&what, now_seconds) {
                    continue;
                }
                let is_old = |order: &&SpotOrder| {
                    order.terms.side == side && order.terms.category == terms.category
                };
                let old: Vec<_> = open
                    .iter()
                    .filter(is_old)
                    .take(MAX_ORDERS)
                    .cloned()
                    .collect();
                let wallet = match &mut wallet {
                    Some(wallet) => wallet,
                    none => none.insert(self.wallet()?),
                };
                let draft = self.draft_order(&terms, satoshis, &old, wallet);
                match draft.and_then(|draft| self.place(draft, &terms, wallet)) {
                    Ok(id) => {
                        open.retain(|order| !old.contains(order));
                        log.push(format!(
                            "{what}: {satoshis} sats at {} units of {} in the place of {} others: {id}",
                            terms.price,
                            dollar.symbol,
                            old.len()
                        ));
                    }
                    Err(Failure::Refused(e)) => {
                        log.push(format!("{what} failed: {e}"));
                        self.resting.add(what, now_seconds, REST_SECONDS);
                    }
                    // The next round asks again. Until then nothing may build on it.
                    Err(Failure::Unclear(e)) => {
                        log.push(format!("it is not clear whether there is a {what}: {e}"));
                        return Ok(log);
                    }
                }
            }
        }
        if open.is_empty() {
            return Ok(log);
        }
        let mut wallet = match wallet {
            Some(wallet) => wallet,
            None => self.wallet()?,
        };
        // One transaction takes back orders in one token.
        open.sort_by(|one, other| one.terms.category.cmp(&other.terms.category));
        let same = open.chunk_by(|one, other| one.terms.category == other.terms.category);
        let mut groups: Vec<_> = same.flat_map(|same| same.chunks(MAX_ORDERS)).collect();
        while let Some(group) = groups.pop() {
            let count = group.len();
            log.push(match self.take_back_spot(group, &mut wallet) {
                Ok(()) => format!("took back {count} spot orders"),
                // One of them has changed, and the others can still go back.
                Err(Failure::Refused(e)) if count > 1 => {
                    groups.extend(group.chunks(1));
                    format!("take back {count} spot orders at once failed: {e}")
                }
                Err(e) => {
                    for one in own.iter().filter(|one| group.contains(&one.order)) {
                        self.resting.add(one.id.clone(), now_seconds, REST_SECONDS);
                    }
                    format!("take back {count} spot orders failed: {e}")
                }
            });
        }
        Ok(log)
    }

    fn take_back_spot(
        &self,
        orders: &[SpotOrder],
        wallet: &mut Vec<WalletCoin>,
    ) -> Result<(), Failure> {
        self.submit("/api/v1/spot/submit", build_cancel(orders)?, wallet)
    }

    /// The bot's orders. What it has signed and the server does not list, it tells
    /// the server again: an answer can get lost, and a server can go back to older data.
    fn own_orders(&mut self, now_seconds: i64) -> Result<Vec<OwnOrder>, String> {
        let path = format!("{PATH}?publicKeys={}", self.key.public_key_hex());
        let list = |bot: &Bot| -> Result<Vec<OwnOrder>, String> {
            read(&bot.call("GET", &path, None)?["orders"], "own spot orders")
        };
        let mut own = list(self)?;
        let mut has_news = false;
        for placed in std::mem::take(&mut self.placed) {
            let known = own.iter().find(|one| one.id == placed.id);
            let is_there = match known {
                Some(one) => ["open", "filled"].contains(&&*one.status),
                None => match self.tell_order(&placed, now_seconds) {
                    Ok(()) => {
                        has_news = true;
                        true
                    }
                    Err(Failure::Refused(_)) => false,
                    Err(Failure::Unclear(e)) => {
                        self.placed.push(placed);
                        return Err(format!("it is not clear what became of a spot order: {e}"));
                    }
                },
            };
            if is_there {
                self.placed.push(placed);
            }
        }
        if has_news {
            own = list(self)?;
        }
        Ok(own)
    }

    fn draft_order(
        &self,
        terms: &SpotTerms,
        satoshis: i64,
        old: &[SpotOrder],
        wallet: &mut Vec<WalletCoin>,
    ) -> Result<Draft, Failure> {
        if let Some(TokenAmount { category, amount }) = terms.coin_for(satoshis)?.token {
            let in_old = old.iter().filter_map(|o| o.coin.assets.token.as_ref());
            let in_old: i64 = in_old.map(|token| token.amount).sum();
            let missing = TokenAmount {
                category,
                amount: amount - in_old,
            };
            self.have_dollars(&missing, &self.rights_to_save_for()?, wallet)?;
        }
        Ok(build_order(terms, satoshis, old, wallet)?)
    }

    /// Signs an order and sends it. The bot remembers it first: from then on it can
    /// be on the chain, whatever the answer is.
    fn place(
        &mut self,
        draft: Draft,
        terms: &SpotTerms,
        wallet: &mut Vec<WalletCoin>,
    ) -> Result<String, Failure> {
        let transaction = draft.sign(&self.key)?;
        let script = terms.locking_bytecode()?;
        let is_it = |output: &TxOutput| {
            output
                .contents()
                .is_ok_and(|(_, locking)| locking == script)
        };
        let vout = transaction.outputs.iter().position(is_it);
        let vout = vout.ok_or_else(|| "the order is missing in its transaction".to_string())?;
        let placed = Placed {
            id: format!("{}:{vout}", transaction.txid()),
            end: terms.end,
            transaction_hex: transaction.encode_hex(),
        };
        let answer = self.tell_order(&placed, terms.end - ORDER_SECONDS);
        let id = placed.id.clone();
        if !matches!(answer, Err(Failure::Refused(_))) {
            self.placed.push(placed);
        }
        answer?;
        self.has_sent(&transaction, wallet);
        Ok(id)
    }

    /// Tells the server about an order, for the first time or again.
    fn tell_order(&self, placed: &Placed, now_seconds: i64) -> Result<(), Failure> {
        // The server sends none that has ended. But it can look one up.
        let request = match now_seconds < placed.end {
            true => json!({ "transactionHex": placed.transaction_hex }),
            false => json!({ "txid": placed.id.split(':').next() }),
        };
        self.call("POST", PATH, Some(request)).map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use optn_core::address::Network;
    use optn_core::draft::Holding;
    use optn_core::tokens::dollar_tokens;

    const NOW: i64 = 1_800_000_000;
    const PRICE: i64 = 20_000;
    const STAND: Stand = Stand {
        dollar: None,
        satoshis: 10_000_000,
        spread_bps: 100,
        most_satoshis: 100_000_000,
    };

    fn terms(side: SpotSide, price: i64) -> SpotTerms {
        SpotTerms {
            maker_pubkey: format!("02{}", "ab".repeat(32)),
            side,
            category: dollar_tokens(Network::Chipnet)[0].category.into(),
            price,
            min_satoshis: 1_000_000,
            end: NOW + ORDER_SECONDS,
            fee: None,
        }
    }

    fn order(terms: &SpotTerms, satoshis: i64) -> SpotOrder {
        let coin = Holding {
            txid: "ab".repeat(32),
            vout: 0,
            assets: terms.coin_for(satoshis).unwrap(),
        };
        let terms = terms.clone();
        SpotOrder {
            terms,
            coin,
            nft: None,
        }
    }

    #[test]
    fn the_bot_asks_more_than_the_price_and_pays_less() {
        assert_eq!(STAND.price(SpotSide::Sell, PRICE), 20_200);
        assert_eq!(STAND.price(SpotSide::Buy, PRICE), 19_800);
        // Never a part of a cent in favour of the other side.
        assert_eq!(STAND.price(SpotSide::Sell, 20_001), 20_202);
        assert_eq!(STAND.price(SpotSide::Buy, 20_001), 19_800);
    }

    #[test]
    fn an_order_stays_until_it_is_too_near_too_far_too_small_or_too_old() {
        for side in [SpotSide::Sell, SpotSide::Buy] {
            let wanted = terms(side, STAND.price(side, PRICE));
            let full = STAND.satoshis;
            let stays = |terms: &SpotTerms, satoshis, now| {
                STAND.is_good(&order(terms, satoshis), &wanted, full, PRICE, now)
            };
            for (away, is_good) in [(-101, false), (-100, true), (100, true), (101, false)] {
                let moved = terms(side, wanted.price + away);
                assert_eq!(stays(&moved, full, NOW), is_good, "{away}");
            }
            assert!(stays(&wanted, full / 2 + 10_000, NOW));
            assert!(!stays(&wanted, full / 2 - 10_000, NOW));
            let last = wanted.end - RENEW_SECONDS;
            assert!(stays(&wanted, full, last) && !stays(&wanted, full, last + 1));
            // The server has other rules by now.
            let other = SpotTerms {
                min_satoshis: 2_000_000,
                ..wanted.clone()
            };
            assert!(!stays(&other, full, NOW));
            // Nobody else sees an order that somebody has put an NFT into.
            let with_nft = SpotOrder {
                nft: Some(String::new()),
                ..order(&wanted, full)
            };
            assert!(!STAND.is_good(&with_nft, &wanted, full, PRICE, NOW));
        }
    }

    #[test]
    fn what_it_sells_and_what_it_buys_in_a_day_count_against_each_other() {
        let own = |side, trades: &[(i64, i64)]| OwnOrder {
            id: String::new(),
            order: order(&terms(side, PRICE), STAND.satoshis),
            status: "open".into(),
            signed_by_maker: true,
            trades: trades
                .iter()
                .map(|&(satoshis, at)| Trade {
                    satoshis,
                    at_ms: at * 1_000,
                })
                .collect(),
        };
        let day = DAY_MS / 1_000;
        let all = [
            own(SpotSide::Sell, &[(500, NOW - day), (70, NOW - day + 1)]),
            own(SpotSide::Buy, &[(20, NOW)]),
        ];
        assert_eq!(moved(&all, SpotSide::Sell, NOW), 50);
        assert_eq!(moved(&all, SpotSide::Buy, NOW), -50);
        // What somebody else placed in the bot's name does not count.
        let mut forged = own(SpotSide::Sell, &[(1_000, NOW)]);
        forged.signed_by_maker = false;
        let all: Vec<_> = all.into_iter().chain([forged]).collect();
        assert_eq!(moved(&all, SpotSide::Sell, NOW), 50);
    }

    #[test]
    fn an_order_is_as_large_as_the_day_still_allows() {
        for side in [SpotSide::Sell, SpotSide::Buy] {
            let wanted = terms(side, STAND.price(side, PRICE));
            let stays = |satoshis, room| {
                let order = order(&wanted, satoshis);
                STAND.is_good(&order, &wanted, STAND.satoshis.min(room), PRICE, NOW)
            };
            let full = STAND.satoshis;
            // Less than half of a whole order, and all that is left of the day.
            assert!(stays(full / 4, full / 4));
            assert!(stays(full / 4, full / 2 - 20_000));
            assert!(!stays(full / 4, full / 2 + 20_000));
            // By less than one fill it may be larger than that.
            assert!(stays(full, full - wanted.min_satoshis + 20_000));
            assert!(!stays(full, full - wanted.min_satoshis - 20_000));
        }
    }

    #[test]
    fn a_stand_has_sensible_numbers() {
        assert_eq!(STAND.validate(), Ok(()));
        for wrong in [
            Stand {
                satoshis: MIN_SATOSHIS - 1,
                ..STAND
            },
            Stand {
                spread_bps: 0,
                ..STAND
            },
            Stand {
                most_satoshis: STAND.satoshis - 1,
                ..STAND
            },
        ] {
            assert!(wrong.validate().is_err());
        }
    }
}
