// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! What an offer says about the price of BCH: for how much somebody could sell
//! or buy it by taking that offer. These prices are for looking at. No contract
//! settles on one, and none is liquidated by one. `docs/market.md` explains them.

use crate::option::{OptionCoin, OptionKind, OptionTerms};
use crate::tx::Assets;
use crate::SATS_PER_BCH;
use serde::{Deserialize, Serialize};

/// What somebody does with BCH who takes an offer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Deal {
    Sell,
    Buy,
}

/// So much BCH can be had at a price for one BCH, in the smallest unit of the currency.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Level {
    pub price: i64,
    pub satoshis: i64,
}

/// Rounded against whoever takes the offer, so that nobody is shown more than they get.
fn price(deal: Deal, money: i128, satoshis: i128) -> Option<i64> {
    if money <= 0 || satoshis <= 0 {
        return None;
    }
    let up = match deal {
        Deal::Sell => 0,
        Deal::Buy => satoshis - 1,
    };
    let price = i64::try_from((money + up) / satoshis).ok()?;
    (price > 0).then_some(price)
}

/// In a contract with an oracle that starts at `start_price`, when the side that
/// sells BCH pays `premium_bps` of it to the other. A negative premium is paid to it.
pub fn hedge_price(deal: Deal, start_price: i64, premium_bps: i32) -> Option<i64> {
    let sold = 10_000 + i128::from(premium_bps);
    price(deal, i128::from(start_price) * 10_000, sold)
}

/// What changes hands when somebody buys an option and uses it.
struct Used {
    deal: Deal,
    money: i128,
    /// The BCH the right is for, and what a holder parts with or gets once
    /// everything is paid.
    satoshis: i64,
    moved: i128,
}

fn used(terms: &OptionTerms, collateral: &Assets) -> Option<Used> {
    let (given, premium) = (&terms.strike, i128::from(terms.cost()));
    let (deal, tokens, satoshis, moved) = match terms.kind() {
        // The satoshis under the dollars a holder gets pay for the way there.
        OptionKind::Put => {
            let moved = i128::from(given.satoshis) + premium;
            (Deal::Sell, &collateral.token, given.satoshis, moved)
        }
        // The satoshis under the dollars a holder pays are theirs too.
        OptionKind::Call => {
            let moved = i128::from(collateral.satoshis - given.satoshis) - premium;
            (Deal::Buy, &given.token, collateral.satoshis, moved)
        }
    };
    Some(Used {
        deal,
        money: i128::from(tokens.as_ref()?.amount) * SATS_PER_BCH,
        satoshis,
        moved,
    })
}

/// For whoever buys an option and uses it. Who does not need to use it did
/// better than this price: it is the least they sell for, or the most they buy for.
pub fn option_level(terms: &OptionTerms, collateral: &Assets) -> Option<(Deal, Level)> {
    let Used {
        deal,
        money,
        satoshis,
        moved,
    } = used(terms, collateral)?;
    let price = price(deal, money, moved)?;
    Some((deal, Level { price, satoshis }))
}

/// The price of `option_level` for options that somebody buys together.
pub fn options_price(options: &[OptionCoin]) -> Option<i64> {
    let used = options.iter().map(|o| used(&o.terms, &o.coin.assets));
    let used: Vec<Used> = used.collect::<Option<_>>()?;
    let deal = used.first()?.deal;
    if used.iter().any(|one| one.deal != deal) {
        return None;
    }
    let money = used.iter().map(|one| one.money).sum();
    price(deal, money, used.iter().map(|one| one.moved).sum())
}

/// The best price at which at least `least` satoshis are on offer, how much there
/// is up to that price, and the offer it comes from. A tiny offer cannot set it alone.
pub fn best<T>(deal: Deal, mut offers: Vec<(Level, T)>, least: i64) -> Option<(Level, T)> {
    offers.sort_by_key(|(level, _)| match deal {
        Deal::Sell => -level.price,
        Deal::Buy => level.price,
    });
    let mut satoshis = 0i64;
    let mut found: Option<(Level, T)> = None;
    for (level, offer) in offers {
        match &found {
            Some((last, _)) if last.price == level.price => {}
            Some(_) if satoshis >= least => break,
            _ => found = Some((level, offer)),
        }
        satoshis = satoshis.saturating_add(level.satoshis);
    }
    let (Level { price, .. }, offer) = found.filter(|_| satoshis >= least)?;
    Some((Level { price, satoshis }, offer))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::draft::Holding;
    use crate::option::PUT_SATOSHIS;
    use crate::tx::TokenAmount;

    fn dollars(amount: i64) -> Option<TokenAmount> {
        let category = "ab".repeat(32);
        Some(TokenAmount { category, amount })
    }

    fn terms(strike: Assets, premium_satoshis: i64) -> OptionTerms {
        OptionTerms {
            writer_pubkey: String::new(),
            premium_satoshis,
            offer_end: 1_800_000_000,
            expiry: 1_800_100_000,
            strike,
            fee: None,
            early: None,
        }
    }

    /// The right to sell this many satoshis for this many cents.
    fn put(satoshis: i64, cents: i64, premium: i64) -> Option<(Deal, Level)> {
        let strike = Assets {
            satoshis,
            token: None,
        };
        let collateral = Assets {
            satoshis: PUT_SATOSHIS,
            token: dollars(cents),
        };
        option_level(&terms(strike, premium), &collateral)
    }

    /// The right to buy this many satoshis for this many cents.
    fn call(satoshis: i64, cents: i64, premium: i64) -> Option<(Deal, Level)> {
        let strike = Assets {
            satoshis: 1_000,
            token: dollars(cents),
        };
        let collateral = Assets {
            satoshis,
            token: None,
        };
        option_level(&terms(strike, premium), &collateral)
    }

    fn level(price: i64, satoshis: i64) -> Level {
        Level { price, satoshis }
    }

    #[test]
    fn the_premium_of_a_hedge_moves_the_price_and_rounding_never_helps_the_taker() {
        // Who sells and pays a quarter of a percent on top got 180.23 / 1.0025 for one BCH.
        assert_eq!(hedge_price(Deal::Sell, 18_023, 25), Some(17_978));
        assert_eq!(hedge_price(Deal::Buy, 18_023, 25), Some(17_979));
        assert_eq!(hedge_price(Deal::Buy, 18_023, -25), Some(18_069));
        assert_eq!(hedge_price(Deal::Sell, 18_023, -25), Some(18_068));
        for deal in [Deal::Sell, Deal::Buy] {
            assert_eq!(hedge_price(deal, 18_023, 0), Some(18_023));
        }
    }

    #[test]
    fn a_hedge_without_a_price_has_none() {
        assert_eq!(hedge_price(Deal::Buy, 18_023, -9_999), Some(180_230_000));
        assert_eq!(hedge_price(Deal::Buy, 18_023, -10_000), None);
        assert_eq!(hedge_price(Deal::Buy, 18_023, -10_001), None);
        assert_eq!(hedge_price(Deal::Sell, 0, 0), None);
        assert_eq!(hedge_price(Deal::Sell, 1, 1), None);
    }

    #[test]
    fn a_put_sells_for_the_strike_less_what_the_premium_adds() {
        // 0.01 BCH for 1.62 dollars, for 17,200 satoshis: 1.62 / 0.010172.
        let sell = put(1_000_000, 162, 17_200);
        assert_eq!(sell, Some((Deal::Sell, level(15_926, 1_000_000))));
        // 2 dollars for exactly 0.01 BCH, premium included, and for one satoshi more.
        let price = |premium| put(990_000, 200, premium).map(|(_, level)| level.price);
        assert_eq!(price(10_000), Some(20_000));
        assert_eq!(price(10_001), Some(19_999));
        assert_eq!(price(9_999), Some(20_000));
    }

    #[test]
    fn a_call_buys_for_the_strike_and_what_the_premium_adds() {
        // 0.01 BCH for 1.89 dollars, for 36,500 satoshis and the 1,000 under the
        // dollars: 1.89 / 0.009625.
        let buy = call(1_000_000, 189, 36_500);
        assert_eq!(buy, Some((Deal::Buy, level(19_637, 1_000_000))));
        let price = |premium| call(1_000_000, 180, premium).map(|(_, level)| level.price);
        assert_eq!(price(99_000), Some(20_000));
        assert_eq!(price(99_001), Some(20_001));
        assert_eq!(price(98_999), Some(20_000));
    }

    #[test]
    fn an_option_that_costs_everything_it_gives_has_no_price() {
        assert_eq!(
            call(1_000_000, 180, 998_999),
            Some((Deal::Buy, level(18_000_000_000, 1_000_000)))
        );
        assert_eq!(call(1_000_000, 180, 999_000), None);
        assert_eq!(call(1_000_000, 180, 2_000_000), None);
        // Less than one cent for a whole BCH.
        assert_eq!(put(200_000_000, 1, 546), None);
    }

    #[test]
    fn options_bought_together_have_one_price() {
        let coin = |terms: OptionTerms, assets: Assets| {
            let coin = Holding {
                txid: String::new(),
                vout: 0,
                assets,
            };
            OptionCoin { terms, coin }
        };
        let bch = |satoshis| Assets {
            satoshis,
            token: None,
        };
        let put = |premium| {
            let collateral = Assets {
                satoshis: PUT_SATOSHIS,
                token: dollars(162),
            };
            coin(terms(bch(1_000_000), premium), collateral)
        };
        let call = |premium| {
            let strike = Assets {
                satoshis: 1_000,
                token: dollars(189),
            };
            coin(terms(strike, premium), bch(1_000_000))
        };
        assert_eq!(options_price(&[put(17_170)]), Some(15_926));
        assert_eq!(options_price(&[call(36_500)]), Some(19_637));
        // 3.24 dollars for 0.0204 BCH, and 3.78 dollars for 0.01958 BCH.
        assert_eq!(options_price(&[put(10_000), put(30_000)]), Some(15_882));
        assert_eq!(options_price(&[call(10_000), call(30_000)]), Some(19_306));
        assert_eq!(options_price(&[put(10_000), call(10_000)]), None);
        assert_eq!(options_price(&[]), None);
    }

    #[test]
    fn the_best_price_is_one_that_enough_can_be_traded_at() {
        let offers = || {
            vec![
                (level(100, 5), "far"),
                (level(103, 3), "tiny"),
                (level(102, 4), "next"),
                (level(102, 6), "same price"),
            ]
        };
        let sell = |least| best(Deal::Sell, offers(), least);
        assert_eq!(sell(1), Some((level(103, 3), "tiny")));
        assert_eq!(sell(3), Some((level(103, 3), "tiny")));
        // Everything at the price that completes the amount counts.
        assert_eq!(sell(4), Some((level(102, 13), "next")));
        assert_eq!(sell(13), Some((level(102, 13), "next")));
        assert_eq!(sell(14), Some((level(100, 18), "far")));
        assert_eq!(sell(18), Some((level(100, 18), "far")));
        assert_eq!(sell(19), None);

        let buy = |least| best(Deal::Buy, offers(), least);
        assert_eq!(buy(5), Some((level(100, 5), "far")));
        assert_eq!(buy(6), Some((level(102, 15), "next")));
        assert_eq!(buy(16), Some((level(103, 18), "tiny")));
        assert_eq!(best::<()>(Deal::Buy, Vec::new(), 0), None);
    }

    #[test]
    fn amounts_that_cannot_be_do_not_overflow() {
        let huge = vec![(level(1, i64::MAX), ()), (level(1, i64::MAX), ())];
        assert_eq!(best(Deal::Sell, huge, 1), Some((level(1, i64::MAX), ())));
        assert_eq!(
            call(i64::MAX, i64::MAX, 546),
            Some((Deal::Buy, level(100_000_001, i64::MAX)))
        );
        assert_eq!(call(i64::MAX, i64::MAX, i64::MAX - 1_001), None);
    }
}
