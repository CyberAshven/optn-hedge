//! Settling options after their end (`contracts/option.cash`). The bot delivers
//! the strike to the writer, gives the holder a share of the collateral and
//! keeps the rest. The covenant only says how small that share may be: it falls
//! from everything to nothing within twelve hours. The bot does not wait for
//! the least. It settles as soon as it can afford the share, and the holder gets
//! all that the swap gains beyond the bot's margin.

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
use std::collections::HashSet;

/// What a settlement costs the bot besides the strike at most, in satoshis: the
/// miner fee, and what the writer gets under tokens.
const COSTS: i64 = 2_000;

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

/// What the holder gets when the bot settles at `time`: the collateral less the
/// strike, the bot's margin on it and its costs. `price` is what one BCH costs in
/// the smallest unit of the dollar token. `None` while the holder can ask for more.
pub fn affordable_payout(
    terms: &OptionTerms,
    collateral: &Assets,
    price: i64,
    margin_bps: u32,
    time: i64,
) -> Option<i64> {
    let least = terms.holder_share(collateral, time).ok()?.amount();
    let (price, bitcoin) = (i128::from(price.max(1)), SATS_PER_BCH);
    let with_margin = |amount: i128| amount * (10_000 + i128::from(margin_bps));
    let round_up = |amount: i128, unit: i128| (amount + unit - 1) / unit;
    let cost = match &terms.strike.token {
        Some(dollars) => {
            let strike = with_margin(i128::from(dollars.amount) * bitcoin);
            round_up(strike, price * 10_000) + i128::from(COSTS)
        }
        None => {
            let strike = with_margin(i128::from(terms.strike.satoshis)) * price;
            let costs = i128::from(COSTS) * price * 10_000;
            round_up(strike + costs, bitcoin * 10_000)
        }
    };
    let payout = i128::from(collateral.amount()) - cost;
    i64::try_from(payout).ok().filter(|&payout| payout >= least)
}

impl Bot {
    /// Settles options that have ended, as far as that pays. `oracle` signs the
    /// price the bot goes by.
    pub fn settle_options(&self, oracle: &Oracle, now_seconds: i64) -> Result<Vec<String>, String> {
        let mut log = Vec::new();
        let Some(margin_bps) = self.config.settle_margin_bps else {
            return Ok(log);
        };
        let value = self.call("GET", "/api/v1/options?status=bought&ended=true", None)?;
        let ended: Vec<EndedOption> = read(&value["options"], "ended options")?;
        if ended.is_empty() {
            return Ok(log);
        }
        let tip = self.call("GET", "/api/v1/chain/tip", None)?;
        // A locktime is final once the network's clock is past it.
        let time = read::<i64>(&tip["medianTimePast"], "the network's clock")? - 1;
        let price = self.current_price(oracle, now_seconds)?;
        let reserved = self.reserved_coins(&self.my_open_orders()?)?;
        for option in ended {
            let (terms, held) = (&option.held.terms, &option.held.coin.assets);
            let Some(dollar) = dollar_of(self.config.network, &option.held) else {
                continue;
            };
            // From the oracle's units to the token's.
            let price = price * 10i64.pow(dollar.decimals.into()) / oracle.attestation_scaling;
            let Some(payout) = affordable_payout(terms, held, price, margin_bps, time) else {
                continue;
            };
            let whole = held.amount();
            log.push(match self.settle(&option, payout, time, &reserved) {
                Ok(()) => format!(
                    "settled {}, the holder got {payout} of {whole} {}",
                    option.id,
                    held.token.as_ref().map_or("sats", |_| dollar.symbol)
                ),
                Err(e) => format!("settle {} failed: {e}", option.id),
            });
        }
        Ok(log)
    }

    fn settle(
        &self,
        option: &EndedOption,
        payout: i64,
        time: i64,
        reserved: &HashSet<String>,
    ) -> Result<(), String> {
        let OptionCoin { terms, coin } = &option.held;
        let mut wallet = self.wallet(reserved)?;
        if let Some(strike) = &terms.strike.token {
            let tokens = wallet
                .iter()
                .filter_map(|coin| coin.coin.assets.token.as_ref());
            let dollars = tokens.filter(|token| token.category == strike.category);
            let held: i128 = dollars.map(|token| i128::from(token.amount)).sum();
            if held < i128::from(strike.amount) && self.config.network == Network::Chipnet {
                self.claim_test_dollars(&strike.category, &wallet)?;
                wallet = self.wallet(reserved)?;
            }
        }
        let me = self.key.public_key_hex();
        let holder = &option.holder_pubkey;
        let draft = build_settle(terms, holder, coin, payout, time, &wallet, &me)?;
        let fee = draft.unsigned.miner_fee();
        if fee > COSTS.into() {
            return Err(format!(
                "the bot's coins are too small, the miner fee would be {fee} sats"
            ));
        }
        self.submit("/api/v1/options/submit", draft)
    }

    /// Fetches test dollars to pay the strike of calls with. They are free.
    fn claim_test_dollars(&self, category: &str, wallet: &[WalletCoin]) -> Result<(), String> {
        let faucet = faucet_locking_bytecode();
        let faucet = locking_bytecode_to_address(self.config.network.prefix(), &faucet)?;
        let has_enough = |coin: &&Holding| {
            let token = coin.assets.token.as_ref();
            token.is_some_and(|t| t.category == category && t.amount > TEST_DOLLARS_PER_CLAIM)
        };
        let coins = self.holdings(&faucet)?;
        let coin = coins.iter().find(has_enough);
        let coin = coin.ok_or("the faucet has no test dollars left")?;
        self.submit("/api/v1/test-dollars", build_claim(coin, wallet)?)
    }

    /// Signs the bot's own inputs of a draft and sends it through the server.
    fn submit(&self, path: &str, draft: Draft) -> Result<(), String> {
        let (mut transaction, sources) = (draft.unsigned.transaction, &draft.unsigned.sources);
        for (index, _) in &draft.signers {
            transaction.sign_p2pkh_input(*index, &self.key, sources)?;
        }
        let signed = json!({ "signedTransactionHex": transaction.encode_hex() });
        self.call("POST", path, Some(signed)).map(|_| ())
    }

    /// Everything on the bot's address that no quote of it needs, tokens too.
    fn wallet(&self, reserved: &HashSet<String>) -> Result<Vec<WalletCoin>, String> {
        let public_key = self.key.public_key_hex();
        let coins = self.holdings(&self.address)?.into_iter();
        let free = coins.filter(|coin| !reserved.contains(&coin.outpoint()));
        Ok(free
            .map(|coin| WalletCoin {
                public_key: public_key.clone(),
                coin,
            })
            .collect())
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
