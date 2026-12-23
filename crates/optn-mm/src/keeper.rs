//! Settling options after their end (`contracts/option.cash`). The bot delivers
//! the strike to the writer, gives the holder a share of the collateral and
//! keeps the rest. The covenant only says how small that share may be: it falls
//! from everything to nothing within twelve hours. The bot does not wait for
//! the least. It settles as soon as it can afford the share, and the holder gets
//! all that the swap gains beyond the bot's margin.
//!
//! Anybody can write an option, buy it and let the bot settle it. With real
//! dollars that is a trade at the market price. Test dollars are free, so there
//! the bot gives its BCH away: `settle_daily_satoshis` limits how much.

use crate::{read, Bot};
use optn_core::address::{locking_bytecode_to_address, Network};
use optn_core::draft::{Draft, Holding, WalletCoin};
use optn_core::option::{build_settle, OptionCoin, OptionTerms};
use optn_core::oracle::{public_oracles, Oracle};
use optn_core::tokens::{
    build_claim, dollar_tokens, faucet_locking_bytecode, DollarToken, TEST_DOLLARS_PER_CLAIM,
};
use optn_core::tx::Assets;
use optn_core::SATS_PER_BCH;
use serde::Deserialize;
use serde_json::json;
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

/// What a settlement usually costs the bot besides the strike at most, in
/// satoshis: the miner fee, and what the writer gets under tokens.
pub const USUAL_COSTS: i128 = 2_000;
/// Settlements sent in one round at most. Matched contracts wait for the bot meanwhile.
const MAX_PER_ROUND: usize = 5;
/// How long the bot leaves an option alone that it could not settle.
const RETRY_SECONDS: i64 = 600;
const DAY_SECONDS: i64 = 86_400;

/// What the bot remembers from one round of settlements to the next.
#[derive(Default)]
pub(crate) struct Settlements {
    /// The strikes it paid in BCH: when, and how many satoshis.
    paid: Vec<(i64, i64)>,
    /// The options it could not settle, and when it tries them again.
    waiting: HashMap<String, i64>,
}

/// An option that has ended, as the server lists it.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EndedOption {
    id: String,
    #[serde(flatten)]
    held: OptionCoin,
    holder_pubkey: String,
}

/// The oracle whose dollar price the bot goes by. That is the bot's own risk:
/// nothing in the contract depends on it.
pub fn dollar_oracle() -> Oracle {
    let mut oracles = public_oracles().into_iter();
    let dollar = oracles.find(|oracle| oracle.unit_code == "USD");
    dollar.expect("the catalog has a dollar")
}

/// The dollar one side of an option is in, if it is one the bot knows.
fn dollar_of(network: Network, option: &OptionCoin) -> Option<&'static DollarToken> {
    let sides = [&option.terms.strike, &option.coin.assets];
    let token = sides.into_iter().find_map(|side| side.token.as_ref())?;
    let mut known = dollar_tokens(network).iter();
    known.find(|dollar| dollar.category == token.category)
}

/// What the bot goes by when it settles an option.
#[derive(Debug, Clone, Copy)]
pub struct Rate {
    /// What one BCH costs, in the smallest unit of the dollar token.
    pub price: i64,
    /// What the bot earns, as a part of the strike.
    pub margin_bps: u32,
    /// The time that the settlement carries.
    pub time: i64,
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
    let least = terms.holder_share(collateral, rate.time).ok()?.amount();
    let (price, bitcoin) = (i128::from(rate.price.max(1)), SATS_PER_BCH);
    let with_margin = |amount: i128| amount * (10_000 + i128::from(rate.margin_bps));
    let round_up = |amount: i128, unit: i128| (amount + unit - 1) / unit;
    let cost = match &terms.strike.token {
        Some(dollars) => {
            let strike = with_margin(i128::from(dollars.amount) * bitcoin);
            round_up(strike, price * 10_000) + costs
        }
        None => {
            let strike = with_margin(i128::from(terms.strike.satoshis)) * price;
            round_up(strike + costs * price * 10_000, bitcoin * 10_000)
        }
    };
    let payout = i128::from(collateral.amount()) - cost;
    i64::try_from(payout).ok().filter(|&payout| payout >= least)
}

/// An option that the bot can settle now.
struct Due {
    option: EndedOption,
    rate: Rate,
    dollar: &'static DollarToken,
    /// About what the holder gets, in satoshis.
    worth: i128,
}

impl Bot {
    /// Settles options that have ended, as far as that pays: those that are worth
    /// most first, and a few in each round. `oracle` signs the price the bot goes by.
    pub fn settle_options(
        &mut self,
        oracle: &Oracle,
        now_seconds: i64,
    ) -> Result<Vec<String>, String> {
        let mut log = Vec::new();
        let Settlements { paid, waiting } = &mut self.settlements;
        paid.retain(|(when, _)| *when > now_seconds - DAY_SECONDS);
        waiting.retain(|_, until| *until > now_seconds);
        let due = self.due_options(oracle, now_seconds)?;
        if due.is_empty() {
            return Ok(log);
        }
        let reserved = self.reserved_coins(&self.my_open_orders()?)?;
        let mut wallet = self.wallet(&reserved)?;
        let mut sent = 0;
        for due in due {
            let settlement = self.settlement(&due, &mut wallet);
            sent += usize::from(settlement.is_ok());
            let result = settlement.and_then(|(draft, payout)| {
                self.submit("/api/v1/options/submit", draft, &mut wallet)?;
                Ok(payout)
            });
            log.push(self.note(&due, result, now_seconds));
            if sent == MAX_PER_ROUND {
                break;
            }
        }
        Ok(log)
    }

    /// The options that the bot can afford to settle now, those worth most first.
    fn due_options(&self, oracle: &Oracle, now_seconds: i64) -> Result<Vec<Due>, String> {
        let Some(margin_bps) = self.config.settle_margin_bps else {
            return Ok(Vec::new());
        };
        let value = self.call("GET", "/api/v1/options?status=bought&ended=true", None)?;
        let mut ended: Vec<EndedOption> = read(&value["options"], "ended options")?;
        ended.retain(|option| !self.settlements.waiting.contains_key(&option.id));
        if ended.is_empty() {
            return Ok(Vec::new());
        }
        let tip = self.call("GET", "/api/v1/chain/tip", None)?;
        // A locktime is final once the network's clock is past it.
        let time = read::<i64>(&tip["medianTimePast"], "the network's clock")? - 1;
        let signed_price = self.current_price(oracle, now_seconds)?;
        let due = ended.into_iter().filter_map(|option| {
            let dollar = dollar_of(self.config.network, &option.held)?;
            // From the oracle's units to the token's.
            let units = 10i64.pow(dollar.decimals.into());
            let rate = Rate {
                price: signed_price * units / oracle.attestation_scaling,
                margin_bps,
                time,
            };
            let held = &option.held.coin.assets;
            let payout = affordable_payout(&option.held.terms, held, &rate, USUAL_COSTS)?;
            let worth = match held.token {
                Some(_) => i128::from(payout) * SATS_PER_BCH / i128::from(rate.price),
                None => payout.into(),
            };
            Some(Due {
                option,
                rate,
                dollar,
                worth,
            })
        });
        let mut due: Vec<Due> = due.collect();
        due.sort_by_key(|due| Reverse(due.worth));
        Ok(due)
    }

    /// The settlement of one option, and what its holder gets.
    fn settlement(&self, due: &Due, wallet: &mut Vec<WalletCoin>) -> Result<(Draft, i64), String> {
        let OptionCoin { terms, coin } = &due.option.held;
        let mut under_dollars = 0;
        if let Some(strike) = &terms.strike.token {
            under_dollars = i128::from(terms.strike.satoshis);
            let tokens = wallet
                .iter()
                .filter_map(|coin| coin.coin.assets.token.as_ref());
            let dollars = tokens.filter(|token| token.category == strike.category);
            let held: i128 = dollars.map(|token| i128::from(token.amount)).sum();
            if held < i128::from(strike.amount) && self.config.network == Network::Chipnet {
                self.claim_test_dollars(&strike.category, wallet)?;
            }
        } else {
            let paid: i64 = self.settlements.paid.iter().map(|(_, paid)| paid).sum();
            let left = self.config.settle_daily_satoshis - paid;
            let strike = terms.strike.satoshis;
            if strike > left {
                return Err(format!(
                    "the strike is {strike} sats, and {left} are left of the bot's daily limit"
                ));
            }
        }
        let me = self.key.public_key_hex();
        let holder = &due.option.holder_pubkey;
        let mut costs = USUAL_COSTS;
        loop {
            let payout = affordable_payout(terms, &coin.assets, &due.rate, costs)
                .ok_or_else(|| format!("it does not pay yet with costs of {costs} sats"))?;
            let draft = build_settle(terms, holder, coin, payout, due.rate.time, wallet, &me)?;
            // Many small coins cost more.
            let real_costs = draft.unsigned.miner_fee() + under_dollars;
            if real_costs <= costs {
                return Ok((draft, payout));
            }
            costs = real_costs;
        }
    }

    /// Remembers what came of a settlement, and says it for the log.
    fn note(&mut self, due: &Due, result: Result<i64, String>, now_seconds: i64) -> String {
        let id = &due.option.id;
        let OptionCoin { terms, coin } = &due.option.held;
        match result {
            Ok(payout) => {
                if terms.strike.token.is_none() {
                    let strike = (now_seconds, terms.strike.satoshis);
                    self.settlements.paid.push(strike);
                }
                let whole = coin.assets.amount();
                let token = coin.assets.token.as_ref();
                let unit = token.map_or("sats", |_| due.dollar.symbol);
                format!("settled {id}, the holder got {payout} of {whole} {unit}")
            }
            Err(e) => {
                let until = now_seconds + RETRY_SECONDS;
                self.settlements.waiting.insert(id.clone(), until);
                format!("settle {id} failed: {e}")
            }
        }
    }

    /// Fetches test dollars to pay the strike of calls with. They are free.
    fn claim_test_dollars(
        &self,
        category: &str,
        wallet: &mut Vec<WalletCoin>,
    ) -> Result<(), String> {
        let faucet = faucet_locking_bytecode();
        let faucet = locking_bytecode_to_address(self.config.network.prefix(), &faucet)?;
        let has_enough = |coin: &&Holding| {
            let token = coin.assets.token.as_ref();
            token.is_some_and(|t| t.category == category && t.amount > TEST_DOLLARS_PER_CLAIM)
        };
        let coins = self.holdings(&faucet)?;
        let coin = coins.iter().find(has_enough);
        let coin = coin.ok_or("the faucet has no test dollars left")?;
        self.submit("/api/v1/test-dollars", build_claim(coin, wallet)?, wallet)
    }

    /// Signs the bot's own inputs of a draft and sends it through the server, which
    /// lists the old coins for a moment longer: `wallet` is what the bot has now.
    fn submit(&self, path: &str, draft: Draft, wallet: &mut Vec<WalletCoin>) -> Result<(), String> {
        let (mut transaction, sources) = (draft.unsigned.transaction, &draft.unsigned.sources);
        for (index, _) in &draft.signers {
            transaction.sign_p2pkh_input(*index, &self.key, sources)?;
        }
        let signed = json!({ "signedTransactionHex": transaction.encode_hex() });
        self.call("POST", path, Some(signed))?;
        let inputs = transaction.inputs.iter();
        let spent: HashSet<String> = inputs.map(|input| input.outpoint()).collect();
        wallet.retain(|coin| !spent.contains(&coin.coin.outpoint()));
        let own = self.key.p2pkh_locking_bytecode();
        let outputs = (0..).zip(&transaction.outputs);
        wallet.extend(outputs.filter_map(|(vout, output)| {
            let (assets, locking) = output.contents().ok()?;
            let txid = transaction.txid();
            (locking == own).then(|| self.wallet_coin(Holding { txid, vout, assets }))
        }));
        Ok(())
    }

    /// Everything on the bot's address that no quote of it needs, tokens too.
    fn wallet(&self, reserved: &HashSet<String>) -> Result<Vec<WalletCoin>, String> {
        let coins = self.holdings(&self.address)?.into_iter();
        let free = coins.filter(|coin| !reserved.contains(&coin.outpoint()));
        Ok(free.map(|coin| self.wallet_coin(coin)).collect())
    }

    fn wallet_coin(&self, coin: Holding) -> WalletCoin {
        WalletCoin {
            public_key: self.key.public_key_hex(),
            coin,
        }
    }

    fn holdings(&self, address: &str) -> Result<Vec<Holding>, String> {
        let request = json!({ "addresses": [address], "tokens": true });
        let value = self.call("POST", "/api/v1/chain/utxos", Some(request))?;
        read(&value["utxos"], "coins")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn the_bot_goes_by_a_dollar_price() {
        assert_eq!(dollar_oracle().unit_code, "USD");
    }
}
