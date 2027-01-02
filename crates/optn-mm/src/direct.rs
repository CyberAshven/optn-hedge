// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! Offers with free terms. The bot keeps some of its own in the book, and takes
//! those of others that give it as much as it asks for itself.
//!
//! Neither making nor taking such an offer needs a signature or a coin, so
//! anybody can do that any number of times. The bot therefore names its coins for
//! a contract only after the other side has named theirs. The contract comes from
//! the server, and the bot rebuilds it from the terms before it signs anything.

use crate::{read, Bot};
use optn_core::checks::{check_prepared_funding, AgreedContract, OwnCoins};
use optn_core::direct::{cancel_offer_digest, check_direct_contract, DirectTerms};
use optn_core::offer::Coin;
use optn_core::oracle::Oracle;
use optn_core::types::{other_side, Contract, ContractStatus, Mode, SessionStatus, Side};
use serde::Deserialize;
use serde_json::json;
use std::cmp::Reverse;

/// How long an offer of the bot stands.
const OFFER_SECONDS: i64 = 6 * 3_600;
/// An offer that ends sooner is made anew.
const RENEW_MS: i64 = 30 * 60_000;
/// While so many contracts wait for coins, the bot takes no more offers.
const MAX_WAITING: usize = 5;
/// How long the bot leaves an offer alone that it could not take.
const REST_SECONDS: i64 = 600;
const LONGEST_SECONDS: i64 = 90 * 86_400;
/// The bot puts up no more than so many times what the other side does. Otherwise
/// somebody could lock all of its coins with hardly any of their own.
const MOST_TIMES_THEIRS: i128 = 5;
/// Coins for one contract at most. The server takes no more.
const MAX_COINS: usize = 20;
const UNIT: &str = "USD";

/// Which offers with free terms the bot makes and takes.
#[derive(Debug, Clone)]
pub struct Desk {
    /// How many hours its contracts run. For each number it makes an offer to
    /// those who protect a balance, and one to those who expect a rise.
    pub hours: Vec<i64>,
    /// What the bot puts up in each of its offers.
    pub collateral_bch: f64,
    /// What it asks the other side to pay, in hundredths of a percent of what the maker puts up.
    pub premium_bps: i64,
    /// Most satoshis for one contract.
    pub most_satoshis: i64,
}

impl Desk {
    pub fn offers(&self) -> Vec<DirectTerms> {
        let of_hours = |hours: &i64| {
            let hedge = DirectTerms {
                unit_code: UNIT.into(),
                maker_side: Side::Long,
                mode: Mode::Hedge,
                collateral_bch: self.collateral_bch,
                low_liquidation_price_multiplier: 0.75,
                high_liquidation_price_multiplier: 10.0,
                duration_in_seconds: hours * 3_600,
                maker_premium_bps: self.premium_bps,
            };
            let rise = DirectTerms {
                maker_side: Side::Short,
                mode: Mode::Long,
                low_liquidation_price_multiplier: 0.5,
                ..hedge.clone()
            };
            [hedge, rise]
        };
        self.hours.iter().flat_map(of_hours).collect()
    }

    /// Whether the terms of somebody else's offer suit the bot.
    pub fn takes(&self, terms: &DirectTerms) -> bool {
        terms.unit_code == UNIT
            && -terms.maker_premium_bps >= self.premium_bps
            && terms.duration_in_seconds <= LONGEST_SECONDS
    }

    /// What the bot pays at most when it takes such an offer. `None` when that is too much.
    fn cost_of(&self, terms: &DirectTerms, oracle: &Oracle, price: i64) -> Option<i128> {
        let theirs = terms.cost_limit(terms.maker_side, oracle, price);
        let own = terms.cost_limit(other_side(terms.maker_side), oracle, price);
        let is_fair = own <= MOST_TIMES_THEIRS * theirs;
        (is_fair && own <= self.most_satoshis.into()).then_some(own)
    }
}

/// An offer as the server lists it.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DirectOffer {
    id: String,
    maker_mutual_redeem_public_key: String,
    expires_at: i64,
    #[serde(flatten)]
    terms: DirectTerms,
}

/// The side of the bot in a contract that waits for coins and came out of an offer with free terms.
fn direct_side(contract: &Contract, me: &str) -> Option<Side> {
    let sides = [
        (Side::Short, &contract.short_order_id),
        (Side::Long, &contract.long_order_id),
    ];
    let own = sides.into_iter().find(|(side, order)| {
        let is_own = contract.public_key(*side) == me;
        is_own && order.is_none()
    });
    let waits = contract.status == ContractStatus::AwaitingFunding;
    own.filter(|_| waits).map(|(side, _)| side)
}

/// Coins that hold `required` satoshis together: the smallest one that does, or
/// else the largest ones.
pub fn choose_coins(free: &[Coin], required: i128) -> Option<Vec<Coin>> {
    let covers = |coin: &&Coin| i128::from(coin.satoshis) >= required;
    if let Some(coin) = free.iter().filter(covers).min_by_key(|coin| coin.satoshis) {
        return Some(vec![coin.clone()]);
    }
    let mut largest: Vec<&Coin> = free.iter().collect();
    largest.sort_by_key(|coin| Reverse(coin.satoshis));
    let (mut held, mut chosen) = (0, Vec::new());
    for coin in largest.into_iter().take(MAX_COINS) {
        held += i128::from(coin.satoshis);
        chosen.push(coin.clone());
        if held >= required {
            return Some(chosen);
        }
    }
    None
}

impl Bot {
    /// Coins that a new contract can use.
    fn coins_for_contracts(&self) -> Result<Vec<Coin>, String> {
        let free = self.free_coins(&self.my_open_orders()?)?;
        let coins = free.iter().map(|coin| coin.locked());
        Ok(coins.collect::<optn_core::Result<_>>()?)
    }

    /// Free coins that hold `satoshis` together.
    pub(crate) fn free_coins_worth(&self, satoshis: i128) -> Result<Vec<String>, String> {
        let coins = choose_coins(&self.coins_for_contracts()?, satoshis);
        let coins = coins.ok_or_else(|| format!("no free coins of {satoshis} sats"))?;
        Ok(coins.iter().map(Coin::outpoint).collect())
    }

    /// Keeps the bot's offers in the book and takes those of others that suit it.
    pub fn trade_directly(&mut self, now_ms: i64) -> Result<Vec<String>, String> {
        let value = self.call("GET", "/api/v1/offers", None)?;
        let listed: Vec<DirectOffer> = read(&value["offers"], "offers")?;
        let me = self.key.public_key_hex();
        let is_own = |offer: &DirectOffer| offer.maker_mutual_redeem_public_key == me;
        let (own, others): (Vec<_>, Vec<_>) = listed.into_iter().partition(is_own);
        let desk = self.config.desk.clone();
        if desk.is_none() && own.is_empty() {
            return Ok(Vec::new());
        }
        let free = self.coins_for_contracts()?;
        let mut log = self.keep_direct_offers(own, &free, now_ms)?;
        if let Some(desk) = desk {
            log.extend(self.take_direct_offers(&desk, others, &free, now_ms / 1_000)?);
        }
        Ok(log)
    }

    /// Takes back offers that are not in the settings, or end soon, or that the bot
    /// has no coins for any more, and makes the missing ones.
    fn keep_direct_offers(
        &self,
        own: Vec<DirectOffer>,
        free: &[Coin],
        now_ms: i64,
    ) -> Result<Vec<String>, String> {
        let mut log = Vec::new();
        let mut missing = Vec::new();
        if let Some(desk) = &self.config.desk {
            let oracle = self.oracle_in(UNIT)?;
            let price = self.current_price(oracle, now_ms / 1_000)?;
            missing = desk.offers();
            missing.retain(|terms| {
                let most = terms.cost_limit(terms.maker_side, oracle, price);
                choose_coins(free, most).is_some()
            });
        }
        for offer in own {
            let place = missing.iter().position(|terms| *terms == offer.terms);
            if let Some(place) = place.filter(|_| offer.expires_at > now_ms + RENEW_MS) {
                missing.swap_remove(place);
                continue;
            }
            let digest = cancel_offer_digest(&offer.id);
            let signature = hex::encode(self.key.sign_digest_der(&digest));
            let path = format!("/api/v1/offers/{}", offer.id);
            log.push(
                match self.call("DELETE", &path, Some(json!({ "signature": signature }))) {
                    Ok(_) => format!("took back the free-terms offer {}", offer.id),
                    Err(e) => format!("taking back {} failed: {e}", offer.id),
                },
            );
        }
        for terms in missing {
            log.push(match self.make_direct_offer(&terms) {
                Ok(id) => format!(
                    "offers a contract of {} h to the {} side: {id}",
                    terms.duration_in_seconds / 3_600,
                    other_side(terms.maker_side).as_str()
                ),
                Err(e) => format!("making a free-terms offer failed: {e}"),
            });
        }
        Ok(log)
    }

    fn make_direct_offer(&self, terms: &DirectTerms) -> Result<String, String> {
        let mut request = json!(terms);
        request["oraclePublicKey"] = json!(self.oracle_in(&terms.unit_code)?.public_key);
        request["makerAddress"] = json!(self.address);
        request["makerMutualRedeemPublicKey"] = json!(self.key.public_key_hex());
        request["expiresInSeconds"] = json!(OFFER_SECONDS);
        let made = self.call("POST", "/api/v1/offers", Some(request))?;
        read(&made["offer"]["id"], "the new offer")
    }

    fn take_direct_offers(
        &mut self,
        desk: &Desk,
        offers: Vec<DirectOffer>,
        free: &[Coin],
        now_seconds: i64,
    ) -> Result<Vec<String>, String> {
        let mut log = Vec::new();
        let is_wanted = |offer: &DirectOffer| {
            desk.takes(&offer.terms) && !self.resting.contains(&offer.id, now_seconds)
        };
        let offers: Vec<_> = offers.into_iter().filter(is_wanted).collect();
        if offers.is_empty() {
            return Ok(log);
        }
        let oracle = self.oracle_in(UNIT)?;
        let price = self.current_price(oracle, now_seconds)?;
        let me = self.key.public_key_hex();
        let contracts = self.contracts()?;
        let waiting = contracts.iter().filter_map(|c| direct_side(c, &me));
        let places = MAX_WAITING.saturating_sub(waiting.count());
        let affordable = |offer: &DirectOffer| {
            let most = desk.cost_of(&offer.terms, oracle, price);
            most.is_some_and(|most| choose_coins(free, most).is_some())
        };
        let chosen: Vec<_> = offers.into_iter().filter(affordable).take(places).collect();
        for offer in chosen {
            let id = offer.id;
            let request = json!({ "takerAddress": self.address, "takerMutualRedeemPublicKey": me });
            let taken = self.call("POST", &format!("/api/v1/offers/{id}/take"), Some(request));
            log.push(match taken {
                Ok(_) => {
                    self.taken.insert(id.clone(), offer.terms);
                    format!("took the free-terms offer {id}")
                }
                Err(e) => {
                    self.resting.add(id.clone(), now_seconds, REST_SECONDS);
                    format!("taking the free-terms offer {id} failed: {e}")
                }
            });
        }
        Ok(log)
    }

    /// The contract, if the bot made or took an offer with its terms.
    fn agreed_directly(
        &self,
        contract: &Contract,
        side: Side,
        now_seconds: i64,
    ) -> Result<AgreedContract, String> {
        let mut oracles = self.oracles.iter();
        let oracle = oracles.find(|oracle| oracle.public_key == contract.oracle_public_key);
        let oracle = oracle.ok_or("the bot does not know the oracle")?;
        let price = self.current_price(oracle, now_seconds)?;
        let me = self.key.public_key_hex();
        let own = self.config.desk.iter().flat_map(Desk::offers);
        let own = own.filter(|terms| terms.maker_side == side);
        let taken = self.taken.get(&contract.offer_id).cloned();
        let mut reason = "the bot made no such offer".to_string();
        for terms in taken.into_iter().chain(own) {
            match check_direct_contract(contract, &terms, side, &me, oracle, price, now_seconds) {
                Ok(agreed) => return Ok(agreed),
                Err(e) => reason = e.into(),
            }
        }
        Err(reason)
    }

    /// Does the next step for a contract out of an offer with free terms, if it is the bot's turn.
    pub(crate) fn fund_direct(
        &self,
        contract: &Contract,
        now_seconds: i64,
    ) -> Result<Option<String>, String> {
        let Some(side) = direct_side(contract, &self.key.public_key_hex()) else {
            return Ok(None);
        };
        let Some(session) = &contract.funding_session else {
            return Ok(None);
        };
        let (own, other) = (session.side(side), session.side(other_side(side)));
        match (session.status, own) {
            (SessionStatus::CollectingInputs, None) if other.is_some() => {
                let agreed = self.agreed_directly(contract, side, now_seconds)?;
                let coins = self.free_coins_worth(agreed.cost_limit)?;
                self.name_coins(contract, side, &coins).map(Some)
            }
            (SessionStatus::CollectingSignatures, Some(own)) if !own.signed => {
                let agreed = self.agreed_directly(contract, side, now_seconds)?;
                self.sign_funding(contract, side, &agreed).map(Some)
            }
            _ => Ok(None),
        }
    }

    /// Signs the bot's part of a funding transaction that it has checked.
    pub(crate) fn sign_funding(
        &self,
        contract: &Contract,
        side: Side,
        agreed: &AgreedContract,
    ) -> Result<String, String> {
        let session = contract.funding_session.as_ref().ok_or("no session")?;
        // The server says which coins the bot has named, and what they are worth. If it says
        // something else, the bot still pays no more than it agreed to, or its signature is void.
        let named = session.side(side).ok_or("the bot named no coins")?;
        let inputs = named.inputs.iter();
        let coins = inputs.map(|input| self.coin(&input.txid, input.vout, input.satoshis));
        let coins: Vec<Coin> = coins.collect();
        let unsigned = session.unsigned_transaction_hex.as_deref();
        let unsigned = unsigned.ok_or("session has no unsigned transaction")?;
        let own = OwnCoins {
            coins: &coins,
            change_address: &self.address,
        };
        let checked = check_prepared_funding(contract, unsigned, agreed, &own)?;
        let mut transaction = checked.transaction;
        optn_core::offer::sign_coins(&mut transaction, &coins, &self.key)?;
        let address = &contract.contract_address;
        let path = format!("/api/v1/contracts/{address}/funding/signature");
        let signed = json!({ "side": side, "signedTransactionHex": transaction.encode_hex() });
        self.call("POST", &path, Some(signed))?;
        let name = side.as_str();
        Ok(format!("signed {name} funding ({} sats) for", checked.pays))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn desk(premium_bps: i64) -> Desk {
        Desk {
            hours: vec![2, 24],
            collateral_bch: 0.1,
            premium_bps,
            most_satoshis: 1,
        }
    }

    #[test]
    fn it_takes_what_gives_as_much_as_it_asks_for() {
        let own = desk(25).offers();
        assert_eq!(own.len(), 4);
        assert!(own.iter().all(|terms| terms.maker_premium_bps == 25));
        let with = |change: &dyn Fn(&mut DirectTerms)| {
            let mut terms = own[0].clone();
            terms.maker_premium_bps = -25;
            change(&mut terms);
            desk(25).takes(&terms)
        };
        assert!(with(&|_| ()));
        assert!(with(&|terms| terms.maker_premium_bps = -26));
        assert!(!with(&|terms| terms.maker_premium_bps = -24));
        assert!(with(&|terms| terms.duration_in_seconds = LONGEST_SECONDS));
        assert!(!with(
            &|terms| terms.duration_in_seconds = LONGEST_SECONDS + 1
        ));
        assert!(!with(&|terms| terms.unit_code = "EUR".into()));
        assert!(!desk(25).takes(&own[0]) && desk(0).takes(&desk(0).offers()[0]));
    }

    #[test]
    fn it_puts_up_no_more_than_a_few_times_what_the_other_side_does() {
        let oracles = optn_core::oracle::public_oracles();
        let oracle = oracles.iter().find(|oracle| oracle.unit_code == UNIT);
        let oracle = oracle.unwrap();
        // Somebody who expects a rise puts up less, the nearer the price at which they are out.
        let rise = |low_liquidation_price_multiplier| DirectTerms {
            maker_side: Side::Long,
            mode: Mode::Long,
            low_liquidation_price_multiplier,
            ..desk(0).offers()[0].clone()
        };
        let cost = |low: f64, most_satoshis: i64| {
            let desk = Desk {
                most_satoshis,
                ..desk(0)
            };
            desk.cost_of(&rise(low), oracle, 40_000)
        };
        const MOST: i64 = 1_000_000_000;
        let own = cost(0.8, MOST).unwrap();
        assert!(cost(0.9, MOST).is_none());
        assert_eq!(cost(0.8, own as i64), Some(own));
        assert_eq!(cost(0.8, own as i64 - 1), None);
    }

    #[test]
    fn one_coin_pays_when_one_does() {
        let coin = |vout: u32, satoshis: i64| Coin {
            txid: "ab".repeat(32),
            vout,
            satoshis,
            locking_bytecode: Vec::new(),
        };
        let coins = [coin(0, 500), coin(1, 900), coin(2, 700), coin(3, 100)];
        let chosen = |required| {
            let chosen = choose_coins(&coins, required)?;
            Some(chosen.iter().map(|coin| coin.vout).collect::<Vec<_>>())
        };
        assert_eq!(chosen(500), Some(vec![0]));
        assert_eq!(chosen(501), Some(vec![2]));
        assert_eq!(chosen(901), Some(vec![1, 2]));
        assert_eq!(chosen(1_601), Some(vec![1, 2, 0]));
        assert_eq!(chosen(2_200), Some(vec![1, 2, 0, 3]));
        assert_eq!(chosen(2_201), None);
        let many: Vec<Coin> = (0..21).map(|vout| coin(vout, 10)).collect();
        assert_eq!(choose_coins(&many, 200).map(|coins| coins.len()), Some(20));
        assert_eq!(choose_coins(&many, 201), None);
    }
}
