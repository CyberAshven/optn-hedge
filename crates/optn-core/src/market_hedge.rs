// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! A hedge that the market settles, made with an option (`contracts/option.cash`).
//! The hedger writes the right to buy all BCH of the contract for the dollars that
//! the BCH they protect are worth now. The long side buys that right, and its
//! premium goes back to the hedger in the same transaction. So each side has in
//! the contract what it would have in one that an oracle settles.
//!
//! At the end somebody pays the hedger the dollars and takes BCH for them. No
//! price is read. If BCH is worth less than the dollars then, nobody does that, and
//! the hedger gets all the BCH: their own and what the long side paid.
//!
//! With a way out before the end (`contracts/market_hedge.cash`) it does not come to
//! that. Somebody who watches the price starts an auction while the BCH is still
//! worth a little more than the dollars, and the hedger gets [`EARLY_COST_PERCENT`]
//! less of them. They can also start one themselves at any time. So nobody should
//! pay them for the time that is left: a fair premium is what the BCH is worth
//! above the dollars now.

use crate::fees::usual_long_fee;
use crate::offer::check_range;
use crate::option::{
    OptionCoin, OptionKind, AGE_STEP_SECONDS, EARLY_MIN_SATOSHIS, EARLY_STEPS, HOLD_STEPS,
    REST_STEPS,
};
use crate::premium::{worth, USUAL_VOLATILITY};
use crate::{bail, Error, Result, SATS_PER_BCH};
use serde::{Deserialize, Serialize};

/// The least and the greatest fall of BCH, in percent, down to which a hedge keeps its value.
pub const FALL_PERCENT: (i64, i64) = (15, 80);
/// What a hedger can pay the long side at the start, in bps of the BCH protected.
/// Below zero they get it. That is the usual thing in a long hedge, because its
/// long side cannot be thrown out by a dip.
pub const PREMIUM_BPS: (i64, i64) = (-1_000, 250);
/// The same with a way out before the end. A hedger who gets more than that could sell
/// a hedge, end it at once and keep the difference.
pub const EARLY_PREMIUM_BPS: (i64, i64) = (-100, 250);
/// The early auction of a hedge begins when its BCH are worth so many percent of its dollars.
/// The long side has two hours then, and about five more go by until the auction has found the price.
pub const EARLY_START_PERCENT: i64 = 108;
/// A hedger who starts one when there is less asks for so much that the BCH are worth so many
/// percent of it. Nobody brings dollars for less than that within the hours of an auction.
const ASK_PERCENT: i64 = 105;
/// The shortest hedge with a way out before its end. A shorter one would be over before it can do much:
/// the coin has to rest, and the auction takes nine hours.
const EARLY_LEAST_SECONDS: i64 = 2 * 86_400;
/// The part of their dollars that a hedger gives up in an early auction, in percent.
pub const EARLY_COST_PERCENT: i64 = 1;
/// What the usual premium leaves for whoever takes the other side, in bps.
const LONG_EARNS_BPS: f64 = 30.0;
/// The least of that, in satoshis: the miners get about 2,000 from buying the right
/// and settling it, and our bot takes no hedge that earns less.
const LONG_EARNS_LEAST: f64 = 3_000.0;
/// Premiums are shown in steps of so many bps.
const PREMIUM_STEP: i64 = 5;
/// A right that costs at least this part of its BCH, in percent, is shown as a hedge.
/// That is below the least fall, because the hedger may pay the long side something.
const LEAST_PREMIUM_PERCENT: i128 = 10;
/// Prices at which a preview says what each side gets.
const PREVIEW_STEPS: i128 = 48;

/// What a hedger wants.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HedgeWish {
    /// The BCH whose value they keep.
    #[serde(with = "crate::number::text")]
    pub satoshis: i64,
    /// What one BCH costs now, in the smallest unit of the dollar token.
    pub price: i64,
    pub fall_percent: i64,
    /// From now to the end.
    pub seconds: i64,
    /// What they pay the long side at the start, in bps of `satoshis`: the usual
    /// premium unless they say something else.
    pub premium_bps: Option<i64>,
    /// Whether it has a way out before its end.
    #[serde(default)]
    pub ends_early: bool,
}

/// What the two sides of a hedge have in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketHedge {
    /// What the hedger keeps, in the smallest unit of the dollar token.
    #[serde(with = "crate::number::text")]
    pub dollars: i64,
    /// All BCH of the contract. The hedger locks them until somebody takes the other side.
    #[serde(with = "crate::number::text")]
    pub collateral: i64,
    /// What the long side pays in. It goes to the hedger at once.
    #[serde(with = "crate::number::text")]
    pub long_pays: i64,
    /// What is the hedger's in it once that is paid.
    #[serde(with = "crate::number::text")]
    pub hedger_pays: i64,
    /// The price of one BCH down to which the hedger has the full value.
    pub lowest_price: i64,
    /// Only with a way out before the end.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub early: Option<EarlyAuction>,
}

/// The auction that ends a hedge before its BCH are worth less than its dollars.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EarlyAuction {
    /// It begins when one BCH costs no more than this.
    pub price: i64,
    /// What the hedger gets in it.
    #[serde(with = "crate::number::text")]
    pub dollars: i64,
}

/// What each side gets when BCH ends at this price, in satoshis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct HedgePayout {
    pub price: i64,
    pub hedger: i64,
    pub long: i64,
}

/// A hedge before somebody signs it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HedgePreview {
    #[serde(flatten)]
    pub hedge: MarketHedge,
    pub premium_bps: i64,
    /// From the lowest price to the highest.
    pub payouts: Vec<HedgePayout>,
}

/// How a hedge that somebody bought can end early, for whoever looks at it now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EarlyState {
    /// Whether an auction is on.
    pub is_on: bool,
    /// What the hedger gets in it, or should ask for in one that they start now.
    #[serde(with = "crate::number::text")]
    pub dollars: i64,
    /// The time of the network when the auction closes, or from which one can start.
    /// `None` while the coin is in no block.
    pub until: Option<i64>,
    /// Until then the long side gets everything in the auction that is on, whoever brings the dollars.
    pub whole_until: Option<i64>,
    /// From then on none should start, because it would not be over before the end of the hedge.
    pub last_start: i64,
}

fn whole(amount: i128) -> Result<i64> {
    i64::try_from(amount).map_err(|_| Error::new("The amount is too large."))
}

impl HedgeWish {
    /// About what makes this a fair deal for the long side, who also pays the fee
    /// of OPTN and wants to earn something.
    fn usual_premium(&self, dollars: i64, collateral: i64) -> i64 {
        let own = self.satoshis as f64;
        let (price, dollars) = (self.price as f64, dollars as f64);
        let right = OptionKind::Call;
        let volatility = USUAL_VOLATILITY;
        let worth = match self.ends_early {
            true => collateral as f64 - own,
            false => worth(right, collateral, dollars, price, self.seconds, volatility),
        };
        let fee = usual_long_fee(collateral, collateral - self.satoshis, self.seconds);
        let earned = (own * LONG_EARNS_BPS / 10_000.0).max(LONG_EARNS_LEAST);
        let paid = worth - fee as f64 - earned;
        let bps = ((collateral as f64 - own - paid) / own * 10_000.0) as i64;
        let (least, most) = self.premium_limits();
        let bps = (bps + PREMIUM_STEP).div_euclid(PREMIUM_STEP) * PREMIUM_STEP;
        bps.clamp(least, most)
    }

    fn premium_limits(&self) -> (i64, i64) {
        match self.ends_early {
            true => EARLY_PREMIUM_BPS,
            false => PREMIUM_BPS,
        }
    }

    pub fn preview(&self) -> Result<HedgePreview> {
        let (least, most) = FALL_PERCENT;
        check_range("The fall in percent", self.fall_percent, least, most)?;
        if self.satoshis <= 0 || self.price <= 0 || self.seconds <= 0 {
            bail!("A hedge needs an amount of BCH, a price and an end.");
        }
        let own = i128::from(self.satoshis);
        let left = i128::from(100 - self.fall_percent);
        let collateral = whole((own * 100 + left - 1) / left)?;
        let dollars = (own * i128::from(self.price) + SATS_PER_BCH / 2) / SATS_PER_BCH;
        let dollars = whole(dollars)?;
        if dollars == 0 {
            bail!("This is worth less than the smallest amount of the dollar token.");
        }
        let premium_bps = match self.premium_bps {
            Some(bps) => bps,
            None => self.usual_premium(dollars, collateral),
        };
        let (least, most) = self.premium_limits();
        check_range("The premium in bps", premium_bps, least, most)?;
        let premium = own * i128::from(premium_bps) / 10_000;
        let long_pays = whole(i128::from(collateral) - own - premium)?;
        let mut hedge = MarketHedge::new(dollars, collateral, long_pays)?;
        if self.ends_early {
            if self.seconds < EARLY_LEAST_SECONDS {
                bail!("A hedge that can end early runs for at least 2 days.");
            }
            if collateral < EARLY_MIN_SATOSHIS {
                bail!("A hedge that can end early locks at least 0.01 BCH.");
            }
            let less = i128::from(100 - EARLY_COST_PERCENT);
            hedge.end_early_for(whole(i128::from(dollars) * less / 100)?)?;
        }
        Ok(HedgePreview {
            hedge,
            premium_bps,
            payouts: hedge.payouts(self.price),
        })
    }
}

impl MarketHedge {
    fn new(dollars: i64, collateral: i64, long_pays: i64) -> Result<MarketHedge> {
        // Rounded up: at this price the BCH are worth the dollars for certain.
        let (money, all) = (i128::from(dollars) * SATS_PER_BCH, i128::from(collateral));
        Ok(MarketHedge {
            dollars,
            collateral,
            long_pays,
            hedger_pays: collateral - long_pays,
            lowest_price: whole((money + all - 1) / all)?,
            early: None,
        })
    }

    /// Gives the hedge an early auction that pays so many dollars.
    fn end_early_for(&mut self, dollars: i64) -> Result<()> {
        if dollars == 0 {
            bail!("This is too small to end early.");
        }
        let start = i128::from(self.dollars) * i128::from(EARLY_START_PERCENT) * SATS_PER_BCH;
        self.early = Some(EarlyAuction {
            price: whole(start / 100 / i128::from(self.collateral))?,
            dollars,
        });
        Ok(())
    }

    /// Whether it is time for the early auction.
    pub fn is_running_short(&self, price: i64) -> bool {
        self.early.is_some_and(|early| price <= early.price)
    }

    /// What a hedger should ask for in an auction that they start at this price: the early
    /// dollars, or fewer when the BCH are worth too little for somebody to bring those.
    fn dollars_to_ask(&self, early: EarlyAuction, price: i64) -> i64 {
        let worth = i128::from(self.collateral) * i128::from(price) / SATS_PER_BCH;
        let taken = worth * 100 / i128::from(ASK_PERCENT);
        taken.min(early.dollars.into()) as i64
    }

    /// Where the early end of a bought option stands. `aged_from` is the time from which
    /// the age of its coin counts. `None` when it is no hedge, or has no early end.
    pub fn early_state(
        option: &OptionCoin,
        aged_from: Option<i64>,
        price: Option<i64>,
    ) -> Option<EarlyState> {
        let hedge = MarketHedge::read(option)?;
        let early = hedge.early?;
        let running = option.terms.auction().and_then(|strike| strike.token);
        let steps = running.as_ref().map_or(REST_STEPS, |_| EARLY_STEPS);
        let after = |steps| aged_from.map(|from| from + steps * AGE_STEP_SECONDS);
        Some(EarlyState {
            is_on: running.is_some(),
            whole_until: running.as_ref().and_then(|_| after(HOLD_STEPS)),
            last_start: option.terms.last_start(),
            dollars: match (running, price) {
                (Some(strike), _) => strike.amount,
                (None, Some(price)) => hedge.dollars_to_ask(early, price),
                (None, None) => early.dollars,
            },
            until: after(steps),
        })
    }

    /// What the BCH are worth above the dollars at this price, in satoshis. Nothing when
    /// they are worth less.
    pub fn above_dollars(&self, price: i64) -> i64 {
        self.payout_at(price).long
    }

    /// Below the lowest price nobody brings the dollars, and the hedger has all the BCH.
    fn payout_at(&self, price: i64) -> HedgePayout {
        let worth = i128::from(self.dollars) * SATS_PER_BCH / i128::from(price.max(1));
        let hedger = worth.min(self.collateral.into()) as i64;
        HedgePayout {
            price,
            hedger,
            long: self.collateral - hedger,
        }
    }

    /// From somewhat below the lowest price to as far above the one of now as
    /// that one is above the start of the list, with the lowest price itself.
    fn payouts(&self, now: i64) -> Vec<HedgePayout> {
        let first = i128::from(self.lowest_price) * 7 / 10;
        let last = 2 * i128::from(now) - first;
        let at = |step| (first + (last - first) * step / PREVIEW_STEPS) as i64;
        let mut prices: Vec<i64> = (0..=PREVIEW_STEPS).map(at).collect();
        prices.push(self.lowest_price);
        prices.sort_unstable();
        prices.dedup();
        let payouts = prices.into_iter().map(|price| self.payout_at(price));
        payouts.collect()
    }

    /// The hedge that an option is, or `None` when it is an ordinary one.
    pub fn read(option: &OptionCoin) -> Option<MarketHedge> {
        if option.terms.kind() != OptionKind::Call {
            return None;
        }
        let dollars = option.terms.strike.token.as_ref()?.amount;
        let (premium, all) = (option.terms.premium_satoshis, option.satoshis());
        let is_hedge =
            premium < all && i128::from(premium) * 100 >= i128::from(all) * LEAST_PREMIUM_PERCENT;
        let mut hedge = is_hedge.then(|| MarketHedge::new(dollars, all, premium).ok())??;
        if let Some(early) = &option.terms.early {
            hedge.end_early_for(early.tokens).ok()?;
        }
        Some(hedge)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::draft::Holding;
    use crate::option::{EarlyEnd, OptionTerms};
    use crate::tx::{Assets, TokenAmount};

    const DAY: i64 = 86_400;

    fn wish(satoshis: i64, fall_percent: i64, premium_bps: i64) -> HedgeWish {
        HedgeWish {
            satoshis,
            price: 18_410,
            fall_percent,
            seconds: 7 * DAY,
            premium_bps: Some(premium_bps),
            ends_early: false,
        }
    }

    fn hedge(satoshis: i64, fall_percent: i64, premium_bps: i64) -> Result<MarketHedge> {
        let preview = wish(satoshis, fall_percent, premium_bps).preview();
        preview.map(|preview| preview.hedge)
    }

    fn option(hedge: &MarketHedge) -> OptionCoin {
        let token = Some(TokenAmount {
            category: "ab".repeat(32),
            amount: hedge.dollars,
        });
        OptionCoin {
            terms: OptionTerms {
                writer_pubkey: String::new(),
                premium_satoshis: hedge.long_pays,
                offer_end: 0,
                expiry: 0,
                strike: Assets {
                    satoshis: 1_000,
                    token,
                },
                fee: None,
                early: hedge.early.map(|early| EarlyEnd {
                    tokens: early.dollars,
                    watch_pubkey: None,
                    running: 0,
                }),
            },
            coin: Holding {
                txid: String::new(),
                vout: 0,
                assets: Assets {
                    satoshis: hedge.collateral,
                    token: None,
                },
            },
        }
    }

    #[test]
    fn a_hedge_of_one_bitcoin_down_to_a_quarter_less() {
        let even = hedge(100_000_000, 25, 0).unwrap();
        let expected = MarketHedge {
            dollars: 18_410,
            collateral: 133_333_334,
            long_pays: 33_333_334,
            hedger_pays: 100_000_000,
            lowest_price: 13_808,
            early: None,
        };
        assert_eq!(even, expected);
        assert_eq!(MarketHedge::read(&option(&even)), Some(even));
        // The hedger pays a quarter of a percent, or gets it.
        for (bps, long_pays) in [(25, 33_083_334), (-25, 33_583_334)] {
            let other = hedge(100_000_000, 25, bps).unwrap();
            assert_eq!(other.long_pays, long_pays);
            assert_eq!(other.hedger_pays, 133_333_334 - long_pays);
            assert_eq!((other.dollars, other.lowest_price), (18_410, 13_808));
        }
    }

    #[test]
    fn a_wish_has_limits_on_both_sides() {
        for (fall, is_fine) in [(14, false), (15, true), (80, true), (81, false)] {
            assert_eq!(hedge(1_000_000, fall, 0).is_ok(), is_fine, "{fall}");
        }
        for (bps, is_fine) in [(-1_001, false), (-1_000, true), (250, true), (251, false)] {
            let hedge = hedge(1_000_000, 15, bps);
            assert_eq!(hedge.is_ok(), is_fine, "{bps}");
            // The one with the smallest premium is still seen as a hedge.
            let is_seen = hedge.is_ok_and(|hedge| MarketHedge::read(&option(&hedge)).is_some());
            assert_eq!(is_seen, is_fine);
        }
        // Half a cent rounds up to one, and less is nothing.
        let dollars = |satoshis| hedge(satoshis, 25, 0).map(|hedge| hedge.dollars);
        assert_eq!(dollars(2_716).unwrap(), 1);
        assert!(dollars(2_715).is_err());
        assert!(dollars(0).is_err());
        assert!(dollars(i64::MAX).is_err());
        let good = wish(1_000_000, 25, 0);
        assert!(HedgeWish { price: 0, ..good }.preview().is_err());
        assert!(HedgeWish { seconds: 0, ..good }.preview().is_err());
        assert!(HedgeWish { seconds: 1, ..good }.preview().is_ok());
    }

    #[test]
    fn a_hedge_can_end_while_it_is_still_worth_its_dollars() {
        let early = |satoshis, fall_percent, premium_bps| {
            let wish = HedgeWish {
                ends_early: true,
                ..wish(satoshis, fall_percent, premium_bps)
            };
            wish.preview().map(|preview| preview.hedge)
        };
        let hedge = early(100_000_000, 25, 0).unwrap();
        // At 149.12 dollars 1.33333334 BCH are worth 108% of the 184.10 dollars, or just less.
        let auction = EarlyAuction {
            price: 14_912,
            dollars: 18_225,
        };
        assert_eq!(hedge.early, Some(auction));
        assert_eq!(MarketHedge::read(&option(&hedge)), Some(hedge));
        assert!(hedge.is_running_short(14_912) && !hedge.is_running_short(14_913));
        let ordinary = wish(100_000_000, 25, 0).preview().unwrap().hedge;
        assert!(!ordinary.is_running_short(1));
        let is_worth_more =
            |price: i128| i128::from(hedge.collateral) * price * 100 > 18_410 * 108 * SATS_PER_BCH;
        assert!(is_worth_more(14_913) && !is_worth_more(14_912));
        // It has to run long enough for the coin to rest and for an auction.
        for (seconds, is_fine) in [(2 * DAY - 1, false), (2 * DAY, true)] {
            let wish = HedgeWish {
                seconds,
                ends_early: true,
                ..wish(100_000_000, 25, 0)
            };
            assert_eq!(wish.preview().is_ok(), is_fine, "{seconds}");
        }

        // Whoever ends a hedge at once gives up one percent, so they cannot ask for more.
        for (bps, is_fine) in [(-101, false), (-100, true), (250, true), (251, false)] {
            assert_eq!(early(100_000_000, 25, bps).is_ok(), is_fine, "{bps}");
        }
        // The miners would take too much of a smaller one.
        assert!(early(750_000, 25, 0).is_ok());
        assert!(early(749_999, 25, 0).is_err());
        // One cent cannot pay for an auction. At this price that takes a lot of BCH.
        let cheap = |price| {
            let wish = HedgeWish {
                price,
                ends_early: true,
                ..wish(100_000_000, 25, 0)
            };
            wish.preview().is_ok()
        };
        assert!(!cheap(1) && cheap(2));
    }

    #[test]
    fn whoever_looks_at_a_hedge_sees_how_it_can_end() {
        let wish = HedgeWish {
            ends_early: true,
            ..wish(100_000_000, 25, 0)
        };
        let mut option = option(&wish.preview().unwrap().hedge);
        let state = |option: &OptionCoin, aged_from, price| {
            let state = MarketHedge::early_state(option, aged_from, price).unwrap();
            assert_eq!(state.last_start, option.terms.expiry - 72 * 512);
            assert_eq!(
                state.whole_until,
                aged_from
                    .filter(|_| state.is_on)
                    .map(|from| from + 14 * 512)
            );
            (state.is_on, state.dollars, state.until)
        };
        // 184.10 dollars less one percent, as long as 1.33333334 BCH are worth 5% more than that.
        assert_eq!(state(&option, None, None), (false, 18_225, None));
        for (price, dollars) in [
            (18_410, 18_225),
            (14_353, 18_225),
            (14_352, 18_224),
            (7_000, 8_888),
        ] {
            let rested = 1_000_000 + 42 * 512;
            let expected = (false, dollars, Some(rested));
            assert_eq!(state(&option, Some(1_000_000), Some(price)), expected);
        }
        // The auction that is on has its own strike, whatever BCH costs.
        option.terms.early.as_mut().unwrap().running = 9_000;
        let closes = 1_000_000 + 64 * 512;
        let expected = (true, 9_000, Some(closes));
        assert_eq!(state(&option, Some(1_000_000), Some(18_410)), expected);
        // One without that way out has no such state.
        option.terms.early = None;
        assert_eq!(MarketHedge::early_state(&option, None, None), None);
    }

    #[test]
    fn nobody_pays_for_time_that_the_hedger_can_end() {
        for days in [2, 7, 30, 90] {
            let wish = HedgeWish {
                premium_bps: None,
                seconds: days * DAY,
                ends_early: true,
                ..wish(100_000_000, 25, 0)
            };
            let HedgePreview {
                hedge, premium_bps, ..
            } = wish.preview().unwrap();
            let above = hedge.above_dollars(18_410);
            assert!((33_333_333..=33_333_335).contains(&above), "{above}");
            let fee = usual_long_fee(hedge.collateral, hedge.long_pays, wish.seconds);
            let earned = above - hedge.long_pays - fee;
            assert!((250_000..=360_000).contains(&earned), "{earned} in {days}");
            assert!((30..=250).contains(&premium_bps), "{premium_bps}");
        }
    }

    #[test]
    fn the_usual_premium_is_fair_to_the_long_side() {
        let usual_of = |satoshis, fall_percent, days| {
            let wish = HedgeWish {
                premium_bps: None,
                seconds: days * DAY,
                ..wish(satoshis, fall_percent, 0)
            };
            let preview = wish.preview().unwrap();
            assert_eq!(preview.premium_bps % PREMIUM_STEP, 0);
            let MarketHedge {
                collateral,
                dollars,
                long_pays,
                ..
            } = preview.hedge;
            let right = OptionKind::Call;
            let (dollars, price, volatility) = (dollars as f64, 18_410.0, USUAL_VOLATILITY);
            let worth = worth(right, collateral, dollars, price, wish.seconds, volatility);
            let fee = usual_long_fee(collateral, long_pays, wish.seconds);
            let earned = worth as i64 - long_pays - fee;
            (preview.premium_bps, earned)
        };
        let usual = |fall_percent, days| usual_of(100_000_000, fall_percent, days);
        // For a week the hedger pays about the fee and what the long side earns.
        let (bps, earned) = usual(25, 7);
        assert!((40..=60).contains(&bps), "{bps}");
        assert!((300_000..=360_000).contains(&earned), "{earned}");
        // For a month they get something, because the long side keeps its place in a dip.
        let (bps, earned) = usual(25, 30);
        assert!((-200..0).contains(&bps), "{bps}");
        assert!((300_000..=360_000).contains(&earned), "{earned}");
        // In a small one the long side still earns more than the miners get.
        for (satoshis, most) in [(1_000_000, 3_600), (200_000, 3_200)] {
            let (_, earned) = usual_of(satoshis, 25, 7);
            assert!((2_900..=most).contains(&earned), "{earned} of {satoshis}");
        }
        // It never leaves its limits.
        assert_eq!(usual(15, 365).0, PREMIUM_BPS.0);
    }

    #[test]
    fn the_preview_says_what_each_side_gets_at_every_price() {
        let HedgePreview { hedge, payouts, .. } = wish(100_000_000, 25, 0).preview().unwrap();
        assert!(payouts.is_sorted_by(|a, b| a.price < b.price));
        assert!(payouts[0].price < hedge.lowest_price);
        assert!(payouts.iter().any(|one| one.price == hedge.lowest_price));
        for HedgePayout {
            price,
            hedger,
            long,
        } in payouts
        {
            assert_eq!(hedger + long, hedge.collateral);
            assert_eq!(long == 0, price < hedge.lowest_price, "{price}");
            if long > 0 {
                let worth = i128::from(hedger) * i128::from(price) / SATS_PER_BCH;
                assert!((18_409..=18_410).contains(&worth), "{worth} at {price}");
            }
        }
    }

    #[test]
    fn an_ordinary_option_is_no_hedge() {
        let hedge = hedge(100_000_000, 25, 0).unwrap();
        let with_premium = |long_pays| {
            let other = MarketHedge { long_pays, ..hedge };
            MarketHedge::read(&option(&other)).is_some()
        };
        assert!(!with_premium(13_333_333));
        assert!(with_premium(13_333_334));
        assert!(with_premium(133_333_333));
        assert!(!with_premium(133_333_334));
        // The right to sell is none either.
        let mut put = option(&hedge);
        std::mem::swap(&mut put.terms.strike, &mut put.coin.assets);
        assert_eq!(MarketHedge::read(&put), None);
    }
}
