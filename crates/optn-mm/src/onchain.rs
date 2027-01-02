// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! Offers on the chain. The bot keeps one on each side of the series that it is
//! told to. Such an offer holds its coins itself, and anybody can fill it, also
//! while the bot is off. When its time is over the coins go home by themselves.

use crate::{choose_coin, quote_limits, read, Bot};
use optn_core::draft::Draft;
use optn_core::fees::FeeConfig;
use optn_core::offer::{build_offer_cancel, build_offer_funding, sign_coins, Coin, CANCEL_CALL};
use optn_core::offer_series::{
    build_offer_terms, max_offer_window_seconds, offer_fee_bps, offer_shape_for_series,
    OfferTermsRequest, OnchainOffer,
};
use optn_core::series::{parse_series_id, Side};
use serde_json::json;
use std::collections::HashSet;

/// How far from the price of now an offer can still be filled.
const PRICE_RANGE_BPS: i64 = 500;
/// An offer is made anew when the price has moved farther than this.
const MOVED_BPS: i64 = 300;
const OFFER_SECONDS: i64 = 12 * 3_600;
/// An offer that ends sooner is made anew.
const RENEW_SECONDS: i64 = 2 * 3_600;
/// What the coin behind an offer holds beyond it, for the miner fee.
const FEE_ROOM: i128 = 5_000;

/// The offers that the bot keeps on the chain.
#[derive(Debug, Clone)]
pub struct Board {
    pub series: Vec<String>,
    pub lots: i64,
}

/// Whether an offer of the bot can stay as it is. One that is filled by more than half cannot.
pub fn is_current(
    offer: &OnchainOffer,
    lots: i64,
    limit_bps: i64,
    price: i64,
    now_seconds: i64,
) -> bool {
    let terms = &offer.terms;
    let middle = (terms.min_start_price + terms.max_start_price) / 2;
    let moved = (price - middle).abs() * 10_000 / middle.max(1);
    terms.limit_premium_bps == limit_bps
        && terms.lots <= lots
        && terms.lots * 2 >= lots
        && moved <= MOVED_BPS
        && terms.valid_until - now_seconds > RENEW_SECONDS
}

impl Bot {
    pub(crate) fn my_onchain_offers(&self) -> Result<Vec<OnchainOffer>, String> {
        let value = self.call("GET", "/api/v1/onchain-offers?status=open", None)?;
        let mut offers: Vec<OnchainOffer> = read(&value["offers"], "on-chain offers")?;
        let me = self.key.public_key_hex();
        offers.retain(|offer| offer.terms.owner_pubkey == me);
        Ok(offers)
    }

    /// Takes back offers that do not fit any more and puts up the missing ones.
    pub fn post_offers(&self, now_seconds: i64) -> Result<Vec<String>, String> {
        let mut log = Vec::new();
        let mut own = self.my_onchain_offers()?;
        let limits = quote_limits(self.config.mid_bps, self.config.half_spread_bps);
        let mut missing = Vec::new();
        for series in self.config.board.iter().flat_map(|board| &board.series) {
            let lots = self.config.board.as_ref().map_or(0, |board| board.lots);
            let price = self.current_price(self.oracle_of(series)?, now_seconds)?;
            for (side, limit) in [(Side::Short, limits.0), (Side::Long, limits.1)] {
                let place = own.iter().position(|offer| {
                    let is_there = offer.series_id == *series && offer.terms.side == side;
                    is_there && is_current(offer, lots, limit.into(), price, now_seconds)
                });
                match place {
                    Some(place) => drop(own.swap_remove(place)),
                    None => missing.push((series.as_str(), side, i64::from(limit), price)),
                }
            }
        }
        for old in own {
            log.push(match self.take_offer_back(&old) {
                Ok(()) => format!("took back the on-chain offer {}", old.id),
                Err(e) => format!("taking back {} failed: {e}", old.id),
            });
        }
        if missing.is_empty() {
            return Ok(log);
        }
        let coins = self.coins()?;
        let mut reserved = self.reserved_coins(&self.my_open_orders()?)?;
        for (series, side, limit, price) in missing {
            let what = format!("{series} {}", side.as_str());
            let coins = (coins.as_slice(), &mut reserved);
            log.push(
                match self.post_offer(series, side, limit, price, coins, now_seconds) {
                    Ok(satoshis) => {
                        format!("offers {what} on the chain at {limit} bps, {satoshis} sats")
                    }
                    Err(e) => format!("an on-chain offer for {what} failed: {e}"),
                },
            );
        }
        Ok(log)
    }

    fn post_offer(
        &self,
        series: &str,
        side: Side,
        limit_premium_bps: i64,
        price: i64,
        (coins, reserved): (&[Coin], &mut HashSet<String>),
        now_seconds: i64,
    ) -> Result<i64, String> {
        let shape = offer_shape_for_series(&parse_series_id(series)?, self.oracle_of(series)?);
        let longest = max_offer_window_seconds(&shape, side);
        let terms = build_offer_terms(&OfferTermsRequest {
            shape: &shape,
            side,
            owner_pubkey: &self.key.public_key_hex(),
            lots: self.config.board.as_ref().map_or(0, |board| board.lots),
            min_fill_lots: Some(1),
            limit_premium_bps,
            reference_price: price,
            price_range_bps: PRICE_RANGE_BPS,
            now_seconds,
            valid_for_seconds: OFFER_SECONDS.min(longest),
            fee_bps: offer_fee_bps(&shape, &FeeConfig::default()),
        })?;
        let needed = terms.required_satoshis() + FEE_ROOM;
        let coin = choose_coin(coins, reserved, needed);
        let coin = coin.ok_or_else(|| format!("no free coin of {needed} sats"))?;
        reserved.insert(coin.outpoint());
        let coin = std::slice::from_ref(coin);
        let own = self.key.p2pkh_locking_bytecode();
        let funding = build_offer_funding(&terms, coin, &own, None)?;
        let mut transaction = funding.unsigned.transaction;
        sign_coins(&mut transaction, coin, &self.key)?;
        let signed = json!({ "transactionHex": transaction.encode_hex() });
        self.call("POST", "/api/v1/onchain-offers", Some(signed))?;
        Ok(funding.satoshis)
    }

    fn take_offer_back(&self, offer: &OnchainOffer) -> Result<(), String> {
        let draft = Draft {
            unsigned: build_offer_cancel(&offer.terms, &offer.coin())?,
            signers: vec![(0, self.key.public_key_hex())],
            call: Some(CANCEL_CALL),
        };
        let path = format!("/api/v1/onchain-offers/{}/submit", offer.id);
        Ok(self.submit(&path, draft, &mut Vec::new())?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use optn_core::oracle::public_oracles;

    #[test]
    fn an_offer_stays_until_it_does_not_fit_any_more() {
        const NOW: i64 = 1_790_000_000;
        let series = parse_series_id("USD-HEDGE-7D").unwrap();
        let oracles = public_oracles();
        let oracle = oracles.iter().find(|oracle| oracle.unit_code == "USD");
        let shape = offer_shape_for_series(&series, oracle.unwrap());
        let terms = build_offer_terms(&OfferTermsRequest {
            shape: &shape,
            side: Side::Short,
            owner_pubkey: &hex::encode([2; 33]),
            lots: 10,
            min_fill_lots: Some(1),
            limit_premium_bps: -25,
            reference_price: 40_000,
            price_range_bps: PRICE_RANGE_BPS,
            now_seconds: NOW,
            valid_for_seconds: OFFER_SECONDS,
            fee_bps: 100,
        });
        let offer = serde_json::from_value::<OnchainOffer>(json!({
            "id": "ab:0", "seriesId": "USD-HEDGE-7D", "terms": terms.unwrap(), "originalLots": 10,
            "status": "open", "txid": "ab", "vout": 0, "satoshis": "1", "address": "", "seq": 1,
            "createdAtMs": 0, "fills": [],
        }));
        let offer = offer.unwrap();
        let at_price = |price| is_current(&offer, 10, -25, price, NOW);
        // 300 of 10,000 parts away from 40,000, and one unit more.
        assert!(at_price(40_000) && at_price(41_203) && at_price(38_797));
        assert!(!at_price(41_204) && !at_price(38_796));
        // More than half of it is filled, or the settings ask for something else.
        assert!(is_current(&offer, 20, -25, 40_000, NOW));
        assert!(!is_current(&offer, 21, -25, 40_000, NOW));
        assert!(!is_current(&offer, 9, -25, 40_000, NOW));
        assert!(!is_current(&offer, 10, -24, 40_000, NOW));
        let last = offer.terms.valid_until - RENEW_SECONDS;
        assert!(is_current(&offer, 10, -25, 40_000, last - 1));
        assert!(!is_current(&offer, 10, -25, 40_000, last));
    }
}
