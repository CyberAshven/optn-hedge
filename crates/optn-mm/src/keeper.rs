// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! Settling options after their end (`contracts/option.cash`), and hedges in an early
//! auction (`contracts/market_hedge.cash`). The bot delivers
//! the strike to the writer, gives the holder a share of the collateral and
//! keeps the rest. The covenant only says how small that share may be: it falls
//! from everything to nothing within hours. The bot does not wait for
//! the least. It settles as soon as it can afford the share, and the holder gets
//! all that the swap gains beyond the bot's margin.
//!
//! Where the bot itself is the holder it waits for nothing. It pays the strike and takes
//! everything, before somebody else can do it for a share.
//!
//! The strike comes out of the bot's own pocket at the signed price, or out of the
//! orders and pools of others at theirs, in the same transaction (see
//! [`crate::solver`]). The bot takes whichever leaves the holder more.
//!
//! Anybody can write an option, buy it and let the bot settle it. With real
//! dollars that is a trade at the market price. Test dollars are free, so there
//! the bot gives its BCH away: `settle_daily_satoshis` limits how much. The
//! strike of a put that the bot wrote itself comes back to it and does not count,
//! and neither does one that others have paid for.

use crate::hedges::Listed;
use crate::{read, Bot, Failure};
use optn_core::address::Network;
use optn_core::draft::{Draft, WalletCoin};
use optn_core::option::{
    build_settle, Clock, OptionCoin, OptionKind, OptionTerms, AGE_STEP_SECONDS,
};
use optn_core::oracle::{public_oracles, Oracle};
use optn_core::solver::{exercise_through, gain, settle_through, Liquidity};
use optn_core::tokens::{dollar_token, dollar_tokens, DollarToken};
use optn_core::tx::{Assets, TxInput};
use optn_core::SATS_PER_BCH;
use serde::Deserialize;
use std::cmp::Reverse;

/// What a settlement usually costs the bot besides the strike at most, in
/// satoshis: the miner fee, and what the writer gets under tokens.
pub const USUAL_COSTS: i128 = 2_000;
/// Settlements sent in one round at most. Matched contracts wait for the bot meanwhile.
const MAX_PER_ROUND: usize = 5;
/// How often the bot tries anew in one round because something that it wanted to swap with is gone.
/// Each time it asks for the book and every pool again, and the server only answers so many requests.
const MAX_ATTEMPTS: usize = 5;
/// How long the bot leaves an option alone that it could not settle.
const REST_SECONDS: i64 = 600;
/// The same when the network refused a swap with others. The book has changed by then.
const SHORT_REST_SECONDS: i64 = 60;
const DAY_SECONDS: i64 = 86_400;

/// An option that has ended or is in an early auction, as the server lists it.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EndedOption {
    id: String,
    #[serde(flatten)]
    held: OptionCoin,
    holder_pubkey: String,
    /// From when on the age of its coin counts. Nothing while that is in no block.
    aged_from: Option<i64>,
}

impl EndedOption {
    /// What the share of the holder falls with now, by the clock of the network.
    /// `None` when nobody can settle it.
    fn clock(&self, median_time_past: i64) -> Option<Clock> {
        let terms = &self.held.terms;
        // A locktime is final once the network's clock is past it.
        let time = median_time_past - 1;
        if terms.expiry <= time {
            return Some(Clock::Time(time));
        }
        terms.auction()?;
        let since = self.aged_from.unwrap_or(median_time_past);
        let age = (median_time_past - since) / AGE_STEP_SECONDS;
        Some(Clock::Age(age.max(0)))
    }
}

/// The oracle whose dollar price the bot goes by. That is the bot's own risk:
/// nothing in the contract depends on it.
pub fn dollar_oracle() -> Oracle {
    let mut oracles = public_oracles().into_iter();
    let dollar = oracles.find(|oracle| oracle.unit_code == "USD");
    dollar.expect("the catalog has a dollar")
}

/// The dollar one side of an option is in, if it is one the bot knows.
pub(crate) fn dollar_of(network: Network, option: &OptionCoin) -> Option<&'static DollarToken> {
    let token = option.terms.dollars(&option.coin.assets)?;
    let mut known = dollar_tokens(network).iter();
    known.find(|dollar| dollar.category == token.category)
}

impl Bot {
    /// The dollar that the bot writes new options in: the `chosen` one, or else the first of the
    /// server. `None` while the server takes no new options in it.
    pub(crate) fn dollar_on_offer(
        &self,
        chosen: Option<&'static DollarToken>,
    ) -> Result<Option<&'static DollarToken>, String> {
        let answer = self.call("GET", "/api/v1/options?limit=1", None)?;
        let symbols: Vec<String> = read(&answer["dollars"], "the dollars of options")?;
        dollar_among(self.config.network, &symbols, chosen)
    }
}

/// The `chosen` one of the dollars that the server names, or else the first that the bot knows.
pub(crate) fn dollar_among(
    network: Network,
    symbols: &[String],
    chosen: Option<&'static DollarToken>,
) -> Result<Option<&'static DollarToken>, String> {
    let mut known = symbols.iter().filter_map(|s| dollar_token(network, s));
    let found = match chosen {
        Some(chosen) => return Ok(known.find(|dollar| *dollar == chosen)),
        None => known.next(),
    };
    if found.is_none() && !symbols.is_empty() {
        let symbols = symbols.join(" and ");
        return Err(format!(
            "the bot does not know {symbols}, the dollars of the server"
        ));
    }
    Ok(found)
}

/// From the units of the oracle's price to those of a dollar token.
pub(crate) fn in_token_units(price: i64, oracle: &Oracle, dollar: &DollarToken) -> i64 {
    price * 10i64.pow(dollar.decimals.into()) / oracle.attestation_scaling
}

/// What the bot goes by when it settles an option.
#[derive(Debug, Clone, Copy)]
pub struct Rate {
    /// What one BCH costs, in the smallest unit of the dollar token.
    pub price: i64,
    /// What the bot earns, as a part of the strike.
    pub margin_bps: u32,
    /// The time that the settlement carries, or the age of the coin.
    pub clock: Clock,
}

/// What the holder gets when the bot settles: the collateral less the strike,
/// the bot's margin on it and its costs in satoshis. `None` while the holder can
/// ask for more.
pub fn affordable_payout(
    terms: &OptionTerms,
    collateral: &Assets,
    rate: &Rate,
    costs: i128,
) -> Option<i64> {
    let least = terms.holder_share(collateral, rate.clock).ok()?.amount();
    left_over(terms, collateral, rate, costs).filter(|&left| left >= least)
}

/// What the collateral is worth beyond the strike, the margin on it and the costs.
fn left_over(terms: &OptionTerms, collateral: &Assets, rate: &Rate, costs: i128) -> Option<i64> {
    let strike = terms.strike_at(rate.clock).ok()?;
    let (price, bitcoin) = (i128::from(rate.price.max(1)), SATS_PER_BCH);
    let with_margin = |amount: i128| amount * (10_000 + i128::from(rate.margin_bps));
    let round_up = |amount: i128, unit: i128| (amount + unit - 1) / unit;
    let cost = match &strike.token {
        Some(dollars) => {
            let strike = with_margin(i128::from(dollars.amount) * bitcoin);
            round_up(strike, price * 10_000) + costs
        }
        None => {
            let strike = with_margin(i128::from(strike.satoshis)) * price;
            round_up(strike + costs * price * 10_000, bitcoin * 10_000)
        }
    };
    i64::try_from(i128::from(collateral.amount()) - cost).ok()
}

/// An option that the bot can settle now.
struct Due {
    option: EndedOption,
    /// What the bot goes by when it pays the strike itself. `None` without a price.
    rate: Option<Rate>,
    /// The time that the settlement carries, or the age of the coin.
    clock: Clock,
    dollar: &'static DollarToken,
    /// About what the holder gets, in satoshis.
    worth: i128,
}

/// A settlement that is not sent yet.
struct Settlement {
    draft: Draft,
    /// What the holder gets.
    payout: i64,
    /// Whether the strike comes from the orders and pools of others.
    is_through_market: bool,
}

/// Why an option is not settled, and for how long the bot leaves it alone.
struct Unsettled {
    reason: String,
    rest_seconds: i64,
}

impl<T: Into<String>> From<T> for Unsettled {
    fn from(reason: T) -> Unsettled {
        Unsettled {
            reason: reason.into(),
            rest_seconds: REST_SECONDS,
        }
    }
}

/// What the bot settles with besides the prices.
struct Means {
    margin_bps: u32,
    market: Liquidity,
    wallet: Vec<WalletCoin>,
}

/// What one BCH costs by the strike of an option, in the smallest unit of its dollar.
fn strike_price(option: &OptionCoin) -> i128 {
    let dollars = option.terms.dollars(&option.coin.assets);
    let dollars = dollars.map_or(0, |token| i128::from(token.amount));
    dollars * SATS_PER_BCH / i128::from(option.satoshis().max(1))
}

impl Bot {
    /// Settles options that have ended or are in an early auction, as far as that pays: those that are worth
    /// most first, and a few in each round. `oracle` signs the price the bot goes by.
    pub fn settle_options(
        &mut self,
        oracle: &Oracle,
        now_seconds: i64,
    ) -> Result<Vec<String>, String> {
        self.settle_ended(Some(oracle), now_seconds)
    }

    /// The same with nothing but what others have on offer. It takes no price and
    /// no dollars, only one small coin.
    pub fn settle_through_market(&mut self, now_seconds: i64) -> Result<Vec<String>, String> {
        self.settle_ended(None, now_seconds)
    }

    fn settle_ended(
        &mut self,
        oracle: Option<&Oracle>,
        now_seconds: i64,
    ) -> Result<Vec<String>, String> {
        let mut log = Vec::new();
        let is_recent = |(when, _): &(i64, i64)| *when > now_seconds - DAY_SECONDS;
        self.paid_strikes.retain(is_recent);
        let Some(margin_bps) = self.config.settle_margin_bps else {
            return Ok(log);
        };
        let ended = self.ended_options(now_seconds)?;
        if ended.is_empty() {
            return Ok(log);
        }
        let market = self.liquidity().unwrap_or_else(|e| {
            log.push(format!("only with its own coins: {e}"));
            Liquidity::default()
        });
        let mut means = Means {
            margin_bps,
            market,
            wallet: self.wallet()?,
        };
        let due = self.due_options(ended, oracle, &means, now_seconds)?;
        if due.is_empty() {
            return Ok(log);
        }
        let mut rights = self.rights_to_save_for()?;
        let mut sent = 0;
        for due in due {
            let result = self.settle(&due, &rights, &mut means, &mut sent);
            if result.is_ok() {
                rights.retain(|right| right.id != due.option.id);
            }
            log.push(self.note(&due, result, now_seconds));
            if sent >= MAX_PER_ROUND {
                break;
            }
        }
        Ok(log)
    }

    /// Settles one option, and returns what its holder gets and whether others paid the
    /// strike. An order or a pool can be gone while its server still lists it. After a
    /// refusal the server has looked, and the bot tries again with what is left. In the end
    /// it pays the strike itself, if it can. Otherwise orders that somebody takes back at
    /// once could keep an option from being settled.
    fn settle(
        &self,
        due: &Due,
        rights: &[Listed],
        means: &mut Means,
        sent: &mut usize,
    ) -> Result<(i64, bool), Unsettled> {
        let soon = |reason| Unsettled {
            reason,
            rest_seconds: SHORT_REST_SECONDS,
        };
        let mut settlement = self.settlement(due, rights, means)?;
        *sent += 1;
        let mut attempts = 0;
        loop {
            let Settlement {
                draft,
                payout,
                is_through_market,
            } = settlement;
            let transaction = draft.sign(&self.key)?;
            attempts += 1;
            let answer = self.send("/api/v1/options/submit", &transaction, &mut means.wallet);
            let Err(failure) = answer else {
                means.market = std::mem::take(&mut means.market).after(&transaction)?;
                return Ok((payout, is_through_market));
            };
            if !is_through_market && attempts == 1 {
                return Err(failure.into());
            }
            if !is_through_market || matches!(failure, Failure::Unclear(_)) {
                return Err(soon(failure.into()));
            }
            let coins: Vec<_> = transaction.inputs.iter().map(TxInput::outpoint).collect();
            let coins = coins.iter().collect();
            let used = means.market.count_of(&coins);
            means.market = self.liquidity().map_err(soon)?;
            let is_gone = means.market.count_of(&coins) < used;
            settlement = if is_gone && attempts < MAX_ATTEMPTS {
                self.settlement(due, rights, means).map_err(soon)?
            } else {
                let own = self.pay_strike(due, rights, &mut means.wallet);
                own.map_err(|_| soon(failure.into()))?
            };
        }
    }

    /// The options that anybody can settle and that the bot has not failed to settle just now.
    fn ended_options(&self, now_seconds: i64) -> Result<Vec<EndedOption>, String> {
        let value = self.call("GET", "/api/v1/options?status=bought&ended=true", None)?;
        let mut ended: Vec<EndedOption> = read(&value["options"], "ended options")?;
        ended.retain(|option| !self.resting.contains(&option.id, now_seconds));
        Ok(ended)
    }

    /// Those that the bot can settle now, the ones worth most first.
    fn due_options(
        &self,
        ended: Vec<EndedOption>,
        oracle: Option<&Oracle>,
        means: &Means,
        now_seconds: i64,
    ) -> Result<Vec<Due>, String> {
        let tip = self.call("GET", "/api/v1/chain/tip", None)?;
        let now: i64 = read(&tip["medianTimePast"], "the network's clock")?;
        let signed_price = match oracle {
            Some(oracle) => Some((oracle, self.current_price(oracle, now_seconds)?)),
            None => None,
        };
        let due = ended.into_iter().filter_map(|option| {
            let dollar = dollar_of(self.config.network, &option.held)?;
            let clock = option.clock(now)?;
            let rate = signed_price.map(|(oracle, price)| Rate {
                price: in_token_units(price, oracle, dollar),
                margin_bps: means.margin_bps,
                clock,
            });
            let held = &option.held.coin.assets;
            let own = rate.and_then(|rate| self.gain_at(&option, &rate, USUAL_COSTS));
            let through = self.through_market(&option, clock, means).ok();
            // Nothing at all is less than any number.
            let payout = own.max(through.map(|settlement| settlement.payout))?;
            let price = rate.map_or_else(|| strike_price(&option.held), |rate| rate.price.into());
            let worth = match held.token {
                Some(_) => i128::from(payout) * SATS_PER_BCH / price.max(1),
                None => payout.into(),
            };
            Some(Due {
                option,
                rate,
                clock,
                dollar,
                worth,
            })
        });
        let mut due: Vec<Due> = due.collect();
        due.sort_by_key(|due| Reverse(due.worth));
        Ok(due)
    }

    /// The BCH that settling an option takes from the bot. The strike of a put
    /// that the bot wrote itself comes back to it.
    fn pays_away(&self, terms: &OptionTerms) -> i64 {
        let is_own = terms.writer_pubkey == self.key.public_key_hex();
        match terms.kind() {
            OptionKind::Put if !is_own => terms.strike.satoshis,
            _ => 0,
        }
    }

    fn is_own_right(&self, option: &EndedOption) -> bool {
        option.holder_pubkey == self.key.public_key_hex()
    }

    /// What the holder has of an option when the bot pays the strike at this rate. `None`
    /// while it does not pay. The bot takes no margin from itself.
    fn gain_at(&self, option: &EndedOption, rate: &Rate, costs: i128) -> Option<i64> {
        let OptionCoin { terms, coin } = &option.held;
        if !self.is_own_right(option) {
            return affordable_payout(terms, &coin.assets, rate, costs);
        }
        let margin_bps = 0;
        let rate = Rate {
            margin_bps,
            ..*rate
        };
        left_over(terms, &coin.assets, &rate, costs).filter(|&left| left > 0)
    }

    /// The settlement of one option that leaves its holder the most.
    fn settlement(
        &self,
        due: &Due,
        rights: &[Listed],
        means: &mut Means,
    ) -> Result<Settlement, String> {
        let through = self.through_market(&due.option, due.clock, means);
        let Some(rate) = &due.rate else {
            return through;
        };
        let own = self.gain_at(&due.option, rate, USUAL_COSTS);
        match through {
            Ok(through) if own.is_none_or(|own| through.payout >= own) => Ok(through),
            through => {
                let own = self.pay_strike(due, rights, &mut means.wallet);
                own.or_else(|e| through.map_err(|_| e))
            }
        }
    }

    /// The orders and pools of others pay the strike, and the bot keeps its margin.
    fn through_market(
        &self,
        option: &EndedOption,
        clock: Clock,
        means: &Means,
    ) -> Result<Settlement, String> {
        let dollars = option.held.terms.dollars(&option.held.coin.assets);
        let category = dollars.map_or("", |token| &*token.category);
        let market = means.market.clone().in_token(category);
        let holder = &option.holder_pubkey;
        let (draft, payout) = if self.is_own_right(option) {
            let draft = exercise_through(&option.held, holder, &market, &means.wallet)?;
            let gained = gain(&draft, &self.key.p2pkh_locking_bytecode())?;
            let payout = match option.held.terms.kind() {
                OptionKind::Call => gained.satoshis,
                OptionKind::Put => gained.tokens,
            };
            if payout <= 0 {
                return Err("the right is not worth its strike".into());
            }
            (draft, payout)
        } else {
            settle_through(
                &option.held,
                holder,
                &market,
                means.margin_bps,
                clock,
                &means.wallet,
                &self.key.public_key_hex(),
            )?
        };
        Ok(Settlement {
            draft,
            payout,
            is_through_market: true,
        })
    }

    /// The bot pays the strike itself, at the signed price.
    fn pay_strike(
        &self,
        due: &Due,
        rights: &[Listed],
        wallet: &mut Vec<WalletCoin>,
    ) -> Result<Settlement, String> {
        let rate = due.rate.as_ref().ok_or("the bot goes by no price")?;
        let me = self.key.public_key_hex();
        let holder = &due.option.holder_pubkey;
        let OptionCoin { terms, coin } = &due.option.held;
        let mut under_dollars = 0;
        if let Some(strike) = &terms.strike_at(rate.clock)?.token {
            under_dollars = i128::from(terms.strike.satoshis);
            // For its own right the bot has saved these dollars, and as the writer it gets them back.
            let is_own = [holder, &terms.writer_pubkey].contains(&&me);
            self.have_dollars(strike, if is_own { &[] } else { rights }, wallet)?;
        } else {
            let paid: i64 = self.paid_strikes.iter().map(|(_, paid)| paid).sum();
            let left = self.config.settle_daily_satoshis - paid;
            let strike = self.pays_away(terms);
            if strike > left {
                return Err(format!(
                    "the strike is {strike} sats, and {left} are left of the bot's daily limit"
                ));
            }
        }
        let mut costs = USUAL_COSTS;
        loop {
            let payout = self
                .gain_at(&due.option, rate, costs)
                .ok_or_else(|| format!("it does not pay yet with costs of {costs} sats"))?;
            // From itself the bot takes everything, and its share with it.
            let share = match self.is_own_right(&due.option) {
                true => coin.assets.amount(),
                false => payout,
            };
            let clock = match rate.clock {
                Clock::Age(_) if self.is_own_right(&due.option) => Clock::Age(0),
                clock => clock,
            };
            let draft = build_settle(terms, holder, coin, share, clock, wallet, &me)?;
            // Many small coins cost more.
            let real_costs = draft.unsigned.miner_fee() + under_dollars;
            if real_costs <= costs {
                return Ok(Settlement {
                    draft,
                    payout,
                    is_through_market: false,
                });
            }
            costs = real_costs;
        }
    }

    /// Remembers what came of a settlement, and says it for the log.
    fn note(
        &mut self,
        due: &Due,
        result: Result<(i64, bool), Unsettled>,
        now_seconds: i64,
    ) -> String {
        let id = &due.option.id;
        let OptionCoin { terms, coin } = &due.option.held;
        match result {
            Ok((payout, is_through_market)) => {
                let how = match is_through_market {
                    true => " through the market",
                    false => {
                        self.paid_strikes.push((now_seconds, self.pays_away(terms)));
                        ""
                    }
                };
                let whole = coin.assets.amount();
                let token = coin.assets.token.as_ref();
                let unit = token.map_or("sats", |_| due.dollar.symbol);
                match self.is_own_right(&due.option) {
                    true => format!(
                        "settled {id}{how}, its own right, {payout} {unit} beyond the strike"
                    ),
                    false => {
                        format!("settled {id}{how}, the holder got {payout} of {whole} {unit}")
                    }
                }
            }
            Err(Unsettled {
                reason,
                rest_seconds,
            }) => {
                self.resting.add(id.clone(), now_seconds, rest_seconds);
                format!("settle {id} failed: {reason}")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_dollars_the_bot_knows_count() {
        let dollar = &dollar_tokens(Network::Chipnet)[0];
        let option = |strike: Option<&str>, held: Option<&str>| {
            let side = |category: Option<&str>| {
                let token = category.map(|category| json!({ "category": category, "amount": "5" }));
                json!({ "satoshis": "1000", "token": token })
            };
            let mut coin = side(held);
            (coin["txid"], coin["vout"]) = (json!("ab".repeat(32)), json!(0));
            let terms = json!({
                "writerPubkey": "02", "premiumSatoshis": "1", "offerEnd": 1, "expiry": 2,
                "strike": side(strike),
            });
            serde_json::from_value(json!({ "terms": terms, "coin": coin })).unwrap()
        };
        let known = |strike, held| dollar_of(Network::Chipnet, &option(strike, held));
        assert_eq!(known(Some(dollar.category), None), Some(dollar));
        assert_eq!(known(None, Some(dollar.category)), Some(dollar));
        let other = "cd".repeat(32);
        assert_eq!(known(Some(&other), None), None);
        assert_eq!(known(None, Some(&other)), None);
        assert_eq!(known(None, None), None);
        let real = option(None, Some(dollar.category));
        assert_eq!(dollar_of(Network::Mainnet, &real), None);
    }

    #[test]
    fn the_bot_writes_in_a_dollar_that_the_server_takes() {
        let among = |symbols: &[&str], chosen: Option<&str>| {
            let symbols: Vec<String> = symbols.iter().map(|&s| s.into()).collect();
            let chosen = chosen.map(|symbol| dollar_token(Network::Mainnet, symbol).unwrap());
            let found = dollar_among(Network::Mainnet, &symbols, chosen);
            found.map(|dollar| dollar.map(|dollar| dollar.symbol))
        };
        let both = ["PUSD", "MUSD"];
        assert_eq!(among(&both, None), Ok(Some("PUSD")));
        assert_eq!(among(&both, Some("MUSD")), Ok(Some("MUSD")));
        assert_eq!(among(&["NEW", "MUSD"], None), Ok(Some("MUSD")));
        // None at all, and none that it was told to use.
        assert_eq!(among(&[], None), Ok(None));
        assert_eq!(among(&["PUSD"], Some("MUSD")), Ok(None));
        let unknown = among(&["NEW", "OTHER"], None).unwrap_err();
        assert!(unknown.contains("NEW and OTHER"), "{unknown}");
    }

    #[test]
    fn the_bot_goes_by_a_dollar_price() {
        assert_eq!(dollar_oracle().unit_code, "USD");
    }
}
