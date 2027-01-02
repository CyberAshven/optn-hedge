// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! Ending hedges before their BCH are worth less than their dollars
//! (`contracts/market_hedge.cash`). A hedger names the key of somebody who watches
//! the price for them. When that is this bot, it starts the early auction in time.
//! All that the key can do is start one, in which the hedger gets the dollars that
//! they have agreed to, and the bot pays the miners for it. Whoever delivers them is
//! found in the auction (see [`crate::keeper`]), and that may be this bot as well.

use crate::hedges::REST_SECONDS;
use crate::keeper::{dollar_of, in_token_units};
use crate::{read, Bot, Failure};
use optn_core::market_hedge::MarketHedge;
use optn_core::option::{build_start, OptionCoin, AGE_STEP_SECONDS, REST_STEPS};
use optn_core::oracle::Oracle;
use optn_core::SATS_PER_BCH;
use serde::Deserialize;

/// Below this part of the early dollars, in percent, nobody would take the BCH for them
/// within hours, and every try costs the miner fees and hours of rest. When BCH comes back
/// this far, an auction can still find somebody.
const LEAST_WORTH_PERCENT: i128 = 102;

/// A hedge that somebody bought and that this bot watches.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Watched {
    id: String,
    #[serde(flatten)]
    held: OptionCoin,
    holder_pubkey: String,
    /// From when on the age of its coin counts. Nothing while that is in no block.
    aged_from: Option<i64>,
}

impl Watched {
    /// Whether the covenant lets an auction start at this time of the network, and it is over
    /// before the hedge ends. `now_seconds` is what a clock says, which is ahead of the network.
    fn can_start(&self, median_time_past: i64, now_seconds: i64) -> bool {
        let rested = self
            .aged_from
            .is_some_and(|from| from + REST_STEPS * AGE_STEP_SECONDS <= median_time_past);
        let terms = &self.held.terms;
        let latest = median_time_past.max(now_seconds);
        rested && terms.auction().is_none() && terms.has_time_for_auction(latest)
    }
}

/// Whether the BCH of a hedge are worth so little more than its dollars that it should
/// end, and still enough for somebody to take them.
fn is_due(hedge: &MarketHedge, price: i64) -> bool {
    let Some(early) = hedge.early.filter(|_| hedge.is_running_short(price)) else {
        return false;
    };
    let worth = i128::from(hedge.collateral) * i128::from(price) * 100;
    worth >= i128::from(early.dollars) * SATS_PER_BCH * LEAST_WORTH_PERCENT
}

impl Bot {
    /// Starts the early auction of every hedge that names this bot and is due. `oracle`
    /// signs the price the bot goes by.
    pub fn watch_hedges(
        &mut self,
        oracle: &Oracle,
        now_seconds: i64,
    ) -> Result<Vec<String>, String> {
        let mut log = Vec::new();
        let me = self.key.public_key_hex();
        let path = format!("/api/v1/options?status=bought&watchedBy={me}");
        let answer = self.call("GET", &path, None)?;
        let mut watched: Vec<Watched> = read(&answer["options"], "hedges to watch")?;
        watched.retain(|hedge| !self.resting.contains(&hedge.id, now_seconds));
        if watched.is_empty() {
            return Ok(log);
        }
        let price = self.current_price(oracle, now_seconds)?;
        let tip = self.call("GET", "/api/v1/chain/tip", None)?;
        let now: i64 = read(&tip["medianTimePast"], "the network's clock")?;
        let mut wallet = None;
        for hedge in watched {
            let Some(dollar) = dollar_of(self.config.network, &hedge.held) else {
                continue;
            };
            let price = in_token_units(price, oracle, dollar);
            let can_start = hedge.can_start(now, now_seconds);
            let found = MarketHedge::read(&hedge.held).filter(|_| can_start);
            let due = found.filter(|found| is_due(found, price));
            let Some(early) = due.and_then(|due| due.early) else {
                continue;
            };
            let wallet = match &mut wallet {
                Some(wallet) => wallet,
                none => none.insert(self.wallet()?),
            };
            let OptionCoin { terms, coin } = &hedge.held;
            let holder = &hedge.holder_pubkey;
            let started = build_start(terms, holder, coin, early.dollars, &me, wallet)
                .map_err(Failure::from)
                .and_then(|draft| self.submit("/api/v1/options/submit", draft, wallet));
            let id = hedge.id;
            log.push(match started {
                Ok(()) => format!("started the early auction of hedge {id}"),
                Err(e) => {
                    self.resting.add(id.clone(), now_seconds, REST_SECONDS);
                    format!("start the early auction of hedge {id} failed: {e}")
                }
            });
        }
        Ok(log)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use optn_core::market_hedge::HedgeWish;

    #[test]
    fn an_auction_starts_in_time_and_not_too_late() {
        let wish = HedgeWish {
            satoshis: 100_000_000,
            price: 20_000,
            fall_percent: 20,
            seconds: 7 * 86_400,
            premium_bps: Some(0),
            ends_early: true,
        };
        let mut hedge = wish.preview().unwrap().hedge;
        // 1.25 BCH for 200 dollars: 8% more than that at 172.80, and 102% of 198 at 161.568.
        for (price, expected) in [
            (20_000, false),
            (17_281, false),
            (17_280, true),
            (16_157, true),
            (16_156, false),
        ] {
            assert_eq!(is_due(&hedge, price), expected, "{price}");
        }
        hedge.early = None;
        assert!(!is_due(&hedge, 16_500));
    }
}
