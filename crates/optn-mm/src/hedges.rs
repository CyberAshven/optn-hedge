// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! Taking the other side of hedges that the market settles (`optn_core::market_hedge`).
//! The hedger offers the right to buy their BCH for a fixed number of dollars. The
//! bot buys it when it costs no more than it is worth, less what the bot wants to
//! earn, and the fee that the offer names counts as a part of the cost.
//!
//! What it pays is all that it can lose, and it does lose all of that when BCH falls
//! far enough. Where the hedger can end a hedge early, the bot pays nothing for the time
//! that is left. `most_satoshis` limits how much is at stake at a time. At the end the
//! bot settles its own hedges like those of anybody else (see [`crate::keeper`]).

use crate::keeper::{dollar_of, in_token_units};
use crate::{read, Bot};
use optn_core::address::Network;
use optn_core::draft::WalletCoin;
use optn_core::market_hedge::MarketHedge;
use optn_core::option::{build_take, OptionCoin, OptionKind};
use optn_core::oracle::Oracle;
use optn_core::premium::worth;
use optn_core::tx::TokenAmount;
use serde::Deserialize;

/// Hedges taken in one round at most. Matched contracts wait for the bot meanwhile.
const MAX_PER_ROUND: usize = 5;
/// How long the bot leaves a hedge alone that it could not take.
pub(crate) const REST_SECONDS: i64 = 600;
/// Buying a right and settling it later costs the bot about so much for the miners.
const LEAST_MARGIN_SATOSHIS: f64 = 2_000.0;
/// The longest that the page offers. A longer one would tie up the coins of the bot.
const MOST_SECONDS: i64 = 90 * 86_400;

/// What the bot goes by when it takes the other side of a hedge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LongSide {
    /// Most satoshis to have paid for hedges that are not over yet.
    pub most_satoshis: i64,
    /// What the bot wants to earn, in bps of the BCH that the hedger protects.
    pub margin_bps: u32,
    /// How far BCH moves in a year, in percent.
    pub volatility: u32,
}

impl LongSide {
    /// What the other side of a hedge may cost the bot, while one BCH costs `price`
    /// in the smallest unit of the dollar token. Nothing for one that runs too long.
    pub fn most_to_pay(&self, hedge: &MarketHedge, price: i64, seconds_left: i64) -> i64 {
        if seconds_left > MOST_SECONDS {
            return 0;
        }
        let worth = worth(
            OptionKind::Call,
            hedge.collateral,
            hedge.dollars as f64,
            price as f64,
            seconds_left,
            self.volatility,
        );
        // The hedger can end it at once, and then this is all that is left for the other side.
        let worth = match hedge.early {
            Some(_) => worth.min(hedge.above_dollars(price) as f64),
            None => worth,
        };
        let margin = hedge.hedger_pays as f64 * f64::from(self.margin_bps) / 10_000.0;
        (worth - margin.max(LEAST_MARGIN_SATOSHIS)) as i64
    }
}

/// An option as the server lists it.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Listed {
    pub(crate) id: String,
    #[serde(flatten)]
    held: OptionCoin,
    holder_pubkey: Option<String>,
}

/// A hedge whose other side is worth its cost.
struct Good {
    offer: Listed,
    cost: i64,
    /// What it could cost more.
    gain: i64,
}

/// Why the bot could not pay `wanted` and then still for all the rights it holds.
pub(crate) fn missing_dollars(
    wanted: &TokenAmount,
    rights: &[Listed],
    wallet: &[WalletCoin],
) -> Option<String> {
    let sum = |tokens: &mut dyn Iterator<Item = &TokenAmount>| -> i128 {
        let same = tokens.filter(|token| token.category == wanted.category);
        same.map(|token| i128::from(token.amount)).sum()
    };
    let strikes = rights
        .iter()
        .filter_map(|r| r.held.terms.strike.token.as_ref());
    let needed = sum(&mut strikes.chain([wanted]));
    let held = sum(&mut wallet.iter().filter_map(|c| c.coin.assets.token.as_ref()));
    let text = || format!("it takes {needed} units of the dollar token, and the bot has {held}");
    (held < needed).then(text)
}

impl Bot {
    /// Takes the other side of hedges on offer, those that earn most first, and a
    /// few in each round. `oracle` signs the price the bot goes by.
    pub fn take_hedges(
        &mut self,
        oracle: &Oracle,
        now_seconds: i64,
    ) -> Result<Vec<String>, String> {
        let mut log = Vec::new();
        let Some(long_side) = self.config.long_side else {
            return Ok(log);
        };
        let good = self.good_hedges(&long_side, oracle, now_seconds)?;
        if good.is_empty() {
            return Ok(log);
        }
        let mut rights = self.own_rights()?;
        let paid: i64 = rights.iter().map(|right| right.held.terms.cost()).sum();
        let mut left = long_side.most_satoshis - paid;
        let mut wallet = self.wallet()?;
        let mut sent = 0;
        for Good { offer, cost, .. } in good {
            if cost > left {
                continue;
            }
            let id = &offer.id;
            // Test dollars are free, and the bot gets them when it needs them.
            let is_free = self.config.network == Network::Chipnet;
            let strike = offer.held.terms.strike.token.as_ref();
            let missing = strike.and_then(|strike| missing_dollars(strike, &rights, &wallet));
            if let Some(e) = missing.filter(|_| !is_free) {
                log.push(format!("hedge {id} is left alone: {e}"));
                self.resting.add(offer.id, now_seconds, REST_SECONDS);
                continue;
            }
            let draft = build_take(std::slice::from_ref(&offer.held), &wallet);
            let result = match draft {
                Ok(draft) => {
                    sent += 1;
                    // Without a clear answer it may have been taken all the same.
                    left -= cost;
                    self.submit("/api/v1/options/submit", draft, &mut wallet)
                }
                Err(e) => Err(e.into()),
            };
            log.push(match result {
                Ok(()) => format!("took the other side of hedge {id} for {cost} sats"),
                Err(e) => {
                    let line = format!("take the other side of hedge {id} failed: {e}");
                    self.resting
                        .add(offer.id.clone(), now_seconds, REST_SECONDS);
                    line
                }
            });
            rights.push(offer);
            if sent == MAX_PER_ROUND {
                break;
            }
        }
        Ok(log)
    }

    /// The hedges on offer that are worth their cost now, the best ones first.
    fn good_hedges(
        &self,
        long_side: &LongSide,
        oracle: &Oracle,
        now_seconds: i64,
    ) -> Result<Vec<Good>, String> {
        let me = self.key.public_key_hex();
        let answer = self.call("GET", "/api/v1/options?status=open", None)?;
        let offers: Vec<Listed> = read(&answer["options"], "options on offer")?;
        let is_open = |offer: &Listed| {
            offer.held.terms.writer_pubkey != me
                && offer.held.terms.offer_end > now_seconds
                && !self.resting.contains(&offer.id, now_seconds)
        };
        let hedges: Vec<_> = offers
            .into_iter()
            .filter(is_open)
            .filter_map(|offer| {
                let hedge = MarketHedge::read(&offer.held)?;
                let dollar = dollar_of(self.config.network, &offer.held)?;
                Some((offer, hedge, dollar))
            })
            .collect();
        if hedges.is_empty() {
            return Ok(Vec::new());
        }
        let price = self.current_price(oracle, now_seconds)?;
        let good = hedges.into_iter().filter_map(|(offer, hedge, dollar)| {
            let price = in_token_units(price, oracle, dollar);
            let terms = &offer.held.terms;
            let most = long_side.most_to_pay(&hedge, price, terms.expiry - now_seconds);
            let cost = terms.cost();
            let gain = most - cost;
            (gain >= 0).then_some(Good { offer, cost, gain })
        });
        let mut good: Vec<Good> = good.collect();
        good.sort_by_key(|good| std::cmp::Reverse(good.gain));
        Ok(good)
    }

    /// The rights that the bot keeps dollars for. None where it gets them for free.
    pub(crate) fn rights_to_save_for(&self) -> Result<Vec<Listed>, String> {
        match self.config.network {
            Network::Chipnet => Ok(Vec::new()),
            Network::Mainnet => self.own_rights(),
        }
    }

    /// The rights the bot has bought and that are not over yet.
    fn own_rights(&self) -> Result<Vec<Listed>, String> {
        let me = self.key.public_key_hex();
        let path = format!("/api/v1/options?publicKeys={me}&status=bought");
        let answer = self.call("GET", &path, None)?;
        let mut options: Vec<Listed> = read(&answer["options"], "own rights")?;
        options.retain(|option| option.holder_pubkey.as_ref() == Some(&me));
        Ok(options)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use optn_core::market_hedge::HedgeWish;
    use serde_json::json;

    const LONG_SIDE: LongSide = LongSide {
        most_satoshis: 100_000_000,
        margin_bps: 10,
        volatility: 70,
    };

    fn hedge(satoshis: i64, seconds: i64) -> MarketHedge {
        let wish = HedgeWish {
            satoshis,
            price: 18_400,
            fall_percent: 25,
            seconds,
            premium_bps: None,
            ends_early: false,
        };
        wish.preview().unwrap().hedge
    }

    /// What the bot keeps for itself of what the right is worth.
    fn margin(hedge: &MarketHedge, seconds: i64) -> i64 {
        let free = LongSide {
            margin_bps: 0,
            ..LONG_SIDE
        };
        let most = LONG_SIDE.most_to_pay(hedge, 18_400, seconds);
        free.most_to_pay(hedge, 18_400, seconds) + LEAST_MARGIN_SATOSHIS as i64 - most
    }

    #[test]
    fn a_small_hedge_has_to_earn_the_miner_fees() {
        let week = 7 * 86_400;
        // 10 bps of 0.02 BCH are 2,000 sats.
        for (protected, earned) in [(100_000, 2_000), (1_900_000, 2_000), (10_000_000, 10_000)] {
            let hedge = hedge(protected, week);
            let margin = margin(&hedge, week);
            assert!((margin - earned).abs() <= 400, "{margin} of {protected}");
            assert!(margin >= 2_000, "{margin} of {protected}");
        }
    }

    #[test]
    fn nothing_is_paid_for_time_that_the_hedger_can_end() {
        let wish = HedgeWish {
            satoshis: 100_000_000,
            price: 18_400,
            fall_percent: 25,
            seconds: 30 * 86_400,
            premium_bps: Some(0),
            ends_early: true,
        };
        let early = wish.preview().unwrap().hedge;
        // 1.33333334 BCH less 184 dollars, and 10 bps of the BCH that is protected.
        let most = LONG_SIDE.most_to_pay(&early, 18_400, wish.seconds);
        assert_eq!(most, 33_333_334 - 100_000);
        let ordinary = MarketHedge {
            early: None,
            ..early
        };
        // The time in an ordinary one is worth about 0.0079 BCH more.
        assert!(LONG_SIDE.most_to_pay(&ordinary, 18_400, wish.seconds) > most + 700_000);
        // When the time is worth nothing any more, both are the same.
        assert_eq!(
            LONG_SIDE.most_to_pay(&ordinary, 60_000, 1),
            LONG_SIDE.most_to_pay(&early, 60_000, 1)
        );
        // The usual premium leaves it enough to take one.
        let usual = HedgeWish {
            premium_bps: None,
            ..wish
        };
        let hedge = usual.preview().unwrap().hedge;
        assert!(LONG_SIDE.most_to_pay(&hedge, 18_400, wish.seconds) > hedge.long_pays);
    }

    #[test]
    fn real_dollars_have_to_be_there_for_every_right() {
        let (real, other) = ("ab".repeat(32), "cd".repeat(32));
        let coin = |category: &str, amount: i64| {
            let token = json!({ "category": category, "amount": amount.to_string() });
            json!({ "txid": "ef".repeat(32), "vout": 0, "satoshis": "1000", "token": token })
        };
        let right = |category: &str, amount| -> Listed {
            let mut strike = coin(category, amount);
            strike
                .as_object_mut()
                .unwrap()
                .retain(|key, _| key != "txid" && key != "vout");
            let terms = json!({
                "writerPubkey": "02", "premiumSatoshis": "1", "offerEnd": 1, "expiry": 2,
                "strike": strike,
            });
            let held = json!({ "txid": "ef".repeat(32), "vout": 1, "satoshis": "5000" });
            serde_json::from_value(json!({ "id": "1", "terms": terms, "coin": held })).unwrap()
        };
        let wallet = [(&real, 700), (&real, 300), (&other, 9_000)].map(|(category, amount)| {
            let coin = serde_json::from_value(coin(category, amount)).unwrap();
            WalletCoin {
                public_key: "02".into(),
                coin,
            }
        });
        let missing = |amount, rights: &[Listed]| {
            let wanted = right(&real, amount).held.terms.strike.token.unwrap();
            missing_dollars(&wanted, rights, &wallet).is_some()
        };
        assert!(!missing(1_000, &[]) && missing(1_001, &[]));
        let bought = [right(&real, 400), right(&other, 5_000)];
        assert!(!missing(600, &bought) && missing(601, &bought));
        // New offers can take less than what comes back from the old ones in their place.
        let bought = [right(&real, 1_100)];
        assert!(!missing(-100, &bought) && missing(-99, &bought));
    }

    #[test]
    fn a_hedge_of_more_than_ninety_days_is_left_alone() {
        let hedge = hedge(10_000_000, MOST_SECONDS);
        assert!(LONG_SIDE.most_to_pay(&hedge, 18_400, MOST_SECONDS) > hedge.long_pays / 2);
        assert_eq!(LONG_SIDE.most_to_pay(&hedge, 18_400, MOST_SECONDS + 1), 0);
    }
}
