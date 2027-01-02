// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! Reference market maker for OPTN Hedge.
//!
//! Each round it keeps one short and one long order open in every configured
//! series, priced `mid ± half_spread` basis points, each backed by one of its
//! own coins. When an order is matched it commits that coin to the contract's
//! funding and signs its inputs, so its fills fund without a human. It also
//! takes on-chain offers that are at least as good as its own quotes and puts up
//! some itself (see [`onchain`]), deals on free terms (see [`direct`]), agrees to
//! end a contract early (see [`closing`]), pays out options that have ended (see
//! [`keeper`]), keeps new ones on offer (see [`writer`]) and takes the other side of
//! hedges that the market settles (see [`hedges`]). It keeps spot orders around the
//! price (see [`spot`]) and fills those of others that fit each other (see
//! [`solver`]). On the test network it gives coins to newcomers (see [`coins`]).
//! It holds no one else's funds: it is just another trader with a key.
//!
//! The server only prepares transactions. The bot signs one when the checks of
//! [`optn_core::checks`] say it is what the bot itself ordered.
//!
//! Premium sign convention (same as the engine): a positive premium is paid
//! by the short side to the long side. A short order's limit is the most it
//! will pay; a long order's limit is the least it will accept. Quoting the
//! short at `mid - h` and the long at `mid + h` therefore earns `h` from any
//! taker who crosses either quote.

pub mod closing;
pub mod coins;
pub mod direct;
pub mod hedges;
pub mod http;
pub mod keeper;
pub mod onchain;
pub mod solver;
pub mod spot;
mod wallet;
pub mod watch;
pub mod writer;

use optn_core::address::{p2pkh_address, Network};
use optn_core::checks::{
    check_matched_contract, check_prepared_take, take_cost_limit, AgreedContract, OwnOrder,
    TakeCheck,
};
use optn_core::crypto::{hash160, Key};
use optn_core::direct::DirectTerms;
use optn_core::offer::{sign_coins, Coin};
use optn_core::offer_series::{OnchainOffer, OnchainOfferStatus, PreparedOfferSpend};
use optn_core::oracle::{check_signed_price, public_oracles, Oracle, PriceMessage, SignedPrice};
use optn_core::series::{funding_inputs_signing_digest, parse_series_id, Side};
use optn_core::types::{Contract, ContractStatus, FundingSession, SessionStatus};
use optn_match::types::Order;
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

/// Oldest price the bot lets an offer it takes start from. The oracle's
/// signature proves a price is real; the server could still pick an old one.
const MAX_TAKE_PRICE_AGE_SECONDS: i64 = 300;

/// `(short limit, long limit)` in bps for a quote around `mid`.
pub fn quote_limits(mid_bps: i32, half_spread_bps: i32) -> (i32, i32) {
    (mid_bps - half_spread_bps, mid_bps + half_spread_bps)
}

/// The smallest coin not in `reserved` that holds at least `required` sats.
pub fn choose_coin<'a>(
    coins: &'a [Coin],
    reserved: &HashSet<String>,
    required: i128,
) -> Option<&'a Coin> {
    coins
        .iter()
        .filter(|c| i128::from(c.satoshis) >= required && !reserved.contains(&c.outpoint()))
        .min_by_key(|c| (c.satoshis, c.outpoint()))
}

/// An order as the server publishes it, with the trader's signature.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BookOrder {
    pub id: String,
    pub series_id: String,
    pub side: Side,
    pub lots: u64,
    pub limit_premium_bps: i32,
    pub trader_pubkey: String,
    pub funding_outpoints: Vec<String>,
    pub signature: String,
    #[serde(default)]
    pub filled_lots: u64,
}

impl BookOrder {
    fn signed(&self) -> Order {
        Order {
            id: self.id.clone(),
            series_id: self.series_id.clone(),
            side: self.side,
            lots: self.lots,
            limit_premium_bps: self.limit_premium_bps,
            trader_pubkey: self.trader_pubkey.clone(),
            received_at_ms: 0,
            seq: 0,
            funding_outpoints: self.funding_outpoints.clone(),
            signature: self.signature.clone(),
        }
    }
}

/// Whether an open order is what these settings ask for. A partly filled one is
/// not: the coin behind it goes into a contract.
pub fn is_wanted(order: &BookOrder, config: &Config) -> bool {
    let limits = quote_limits(config.mid_bps, config.half_spread_bps);
    let limit = match order.side {
        Side::Short => limits.0,
        Side::Long => limits.1,
    };
    config.series.contains(&order.series_id)
        && order.lots == u64::from(config.lots)
        && order.limit_premium_bps == limit
        && order.filled_lots == 0
}

/// What the bot must do next for one of its contracts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FundingAction<'a> {
    SubmitInputs { side: Side, order_id: &'a str },
    Sign { side: Side, order_id: &'a str },
    Nothing,
}

pub fn funding_action<'a>(contract: &'a Contract, my_pubkey: &str) -> FundingAction<'a> {
    let own = [
        (Side::Short, &contract.short_order_id),
        (Side::Long, &contract.long_order_id),
    ]
    .into_iter()
    .find(|(side, _)| contract.public_key(*side) == my_pubkey);
    let Some((side, Some(order_id))) = own else {
        return FundingAction::Nothing;
    };
    if contract.status != ContractStatus::AwaitingFunding {
        return FundingAction::Nothing;
    }
    let session = contract.funding_session.as_ref();
    let mine = session.and_then(|session| session.side(side));
    match session.map_or(SessionStatus::CollectingInputs, |session| session.status) {
        SessionStatus::CollectingInputs if mine.is_none() => {
            FundingAction::SubmitInputs { side, order_id }
        }
        SessionStatus::CollectingSignatures if mine.is_some_and(|mine| !mine.signed) => {
            FundingAction::Sign { side, order_id }
        }
        _ => FundingAction::Nothing,
    }
}

/// How many lots of `offer` to take, if its premium is at least as good as
/// the bot's own quotes: `limits` is `(short limit, long limit)`.
pub fn lots_to_take(
    offer: &OnchainOffer,
    my_pubkey: &str,
    series: &[String],
    limits: (i32, i32),
    max_lots: u32,
    now_seconds: i64,
) -> Option<i64> {
    let terms = &offer.terms;
    let premium_is_good = match terms.side {
        // The short pays at most its limit; the bot takes the long side and receives it.
        Side::Short => terms.limit_premium_bps >= i64::from(limits.1),
        // The long accepts its limit; the bot takes the short side and pays it.
        Side::Long => terms.limit_premium_bps <= i64::from(limits.0),
    };
    let lots = terms.lots.min(i64::from(max_lots));
    let size_is_allowed = lots > 0 && (lots == terms.lots || lots >= terms.min_fill_lots);
    (offer.status == OnchainOfferStatus::Open
        && terms.owner_pubkey != my_pubkey
        && series.contains(&offer.series_id)
        && (terms.valid_from..terms.valid_until).contains(&now_seconds)
        && premium_is_good
        && size_is_allowed)
        .then_some(lots)
}

pub struct Config {
    pub series: Vec<String>,
    pub lots: u32,
    pub mid_bps: i32,
    pub half_spread_bps: i32,
    /// Most lots to take from one on-chain offer at a time; 0 takes none.
    pub take_lots: u32,
    /// Highest settlement fee accepted when taking as the short side.
    pub max_fee_bps: u32,
    /// What settling an ended option has to earn, as a part of its strike. `None` settles none.
    pub settle_margin_bps: Option<u32>,
    /// Most satoshis to pay the strikes of ended options with in 24 hours.
    pub settle_daily_satoshis: i64,
    /// The options to keep on offer. `None` writes none.
    pub shelf: Option<writer::Shelf>,
    /// The hedges to take the other side of. `None` takes none.
    pub long_side: Option<hedges::LongSide>,
    /// The spot orders to keep on offer. `None` has none.
    pub stand: Option<spot::Stand>,
    /// Where others have something to swap with.
    pub market: solver::Market,
    /// The offers to keep on the chain.
    pub board: Option<onchain::Board>,
    /// The offers with free terms to make and to take.
    pub desk: Option<direct::Desk>,
    /// What the bot gives away at most to end a contract early, as a part of what it is worth. `None` ends none.
    pub early_close_bps: Option<u32>,
    /// Coins of the size of a quote to have besides those in use. 0 leaves all coins as they are.
    pub spare_coins: usize,
    /// Test coins to give away.
    pub gifts: Option<coins::Gifts>,
    pub network: Network,
}

pub struct Bot {
    pub api: http::Endpoint,
    pub key: Key,
    pub config: Config,
    pub address: String,
    /// Whose prices the bot goes by. These come with the program and not from the server.
    pub oracles: Vec<Oracle>,
    order_counter: u64,
    /// The strikes it paid in BCH: when, and how many satoshis.
    paid_strikes: Vec<(i64, i64)>,
    resting: Resting,
    /// The options it has written, as far as they are not over.
    written: Vec<writer::Written>,
    /// The spot orders it has signed, as far as they are not over.
    placed: Vec<spot::Placed>,
    /// The last price that the offers went by.
    last_price: Option<PriceMessage>,
    /// When it first looked for the price of what it has on offer.
    first_look: Option<i64>,
    /// The terms of offers of others that it took, by the id of the offer.
    taken: HashMap<String, DirectTerms>,
    /// The test coins it gave away: when, and how many satoshis.
    given: Vec<(i64, i64)>,
}

/// What the bot could not do, or did not want to, and until when it leaves that alone.
#[derive(Default)]
struct Resting(HashMap<String, i64>);

impl Resting {
    fn add(&mut self, id: String, now_seconds: i64, seconds: i64) {
        self.0.retain(|_, until| *until > now_seconds);
        self.0.insert(id, now_seconds + seconds);
    }

    fn contains(&self, id: &str, now_seconds: i64) -> bool {
        self.0.get(id).is_some_and(|until| *until > now_seconds)
    }
}

/// Why something that the bot wanted did not happen.
#[derive(Debug)]
enum Failure {
    /// The server would say the same again, or the bot did not even ask.
    Refused(String),
    /// Nobody has said whether it did happen.
    Unclear(String),
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (Failure::Refused(reason) | Failure::Unclear(reason)) = self;
        f.write_str(reason)
    }
}

impl From<Failure> for String {
    fn from(failure: Failure) -> String {
        failure.to_string()
    }
}

/// What goes wrong before anything is sent.
impl From<String> for Failure {
    fn from(reason: String) -> Failure {
        Failure::Refused(reason)
    }
}

impl From<optn_core::Error> for Failure {
    fn from(error: optn_core::Error) -> Failure {
        Failure::Refused(error.into())
    }
}

/// The coins that contracts wait for, of either side.
fn coins_named_in(contracts: &[Contract]) -> impl Iterator<Item = String> + '_ {
    let waiting = contracts
        .iter()
        .filter(|contract| contract.status == ContractStatus::AwaitingFunding);
    let sessions = waiting.filter_map(|contract| contract.funding_session.as_ref());
    sessions.flat_map(FundingSession::coins)
}

fn read<T: DeserializeOwned>(value: &Value, what: &str) -> Result<T, String> {
    T::deserialize(value).map_err(|e| format!("{what}: {e}"))
}

impl Bot {
    pub fn new(api: http::Endpoint, key: Key, config: Config) -> Bot {
        let address = p2pkh_address(config.network.prefix(), &hash160(&key.public_key));
        Bot {
            api,
            key,
            config,
            address,
            oracles: public_oracles(),
            order_counter: 0,
            paid_strikes: Vec::new(),
            resting: Resting::default(),
            written: Vec::new(),
            placed: Vec::new(),
            last_price: None,
            first_look: None,
            taken: HashMap::new(),
            given: Vec::new(),
        }
    }

    fn oracle_in(&self, unit_code: &str) -> Result<&Oracle, String> {
        let mut oracles = self.oracles.iter();
        let oracle = oracles.find(|oracle| oracle.unit_code == unit_code);
        oracle.ok_or_else(|| format!("no oracle known for {unit_code}"))
    }

    /// The oracle behind a series. The label comes from the server, the key does not.
    fn oracle_of(&self, series_id: &str) -> Result<&Oracle, String> {
        self.oracle_in(parse_series_id(series_id)?.oracle())
    }

    fn call(&self, method: &str, path: &str, body: Option<Value>) -> Result<Value, Failure> {
        let unclear = |reason: String| Failure::Unclear(format!("{method} {path}: {reason}"));
        let raw = body.map(|b| b.to_string().into_bytes());
        let response = self.api.request(method, path, raw.as_deref());
        let response = response.map_err(|e| unclear(e.to_string()))?;
        let value: Value = serde_json::from_slice(&response.body)
            .map_err(|e| unclear(format!("bad JSON ({e})")))?;
        let status = response.status;
        if status < 400 {
            return Ok(value);
        }
        let message = value["error"].as_str().unwrap_or("error");
        let reason = format!("{method} {path} -> {status}: {message}");
        // Too many requests, or trouble behind the server. Later it can be another answer.
        Err(match status {
            429 | 500.. => Failure::Unclear(reason),
            _ => Failure::Refused(reason),
        })
    }

    fn my_open_orders(&self) -> Result<Vec<BookOrder>, String> {
        let value = self.call("GET", "/api/v1/orders?status=open", None)?;
        let orders: Vec<BookOrder> = read(&value["orders"], "orders")?;
        let me = self.key.public_key_hex();
        Ok(orders
            .into_iter()
            .filter(|o| o.trader_pubkey == me)
            .collect())
    }

    fn contracts(&self) -> Result<Vec<Contract>, String> {
        let value = self.call("GET", "/api/v1/contracts", None)?;
        // Skip contracts that do not parse (other shapes); only ours matter.
        Ok(value["contracts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|c| Contract::deserialize(c).ok())
            .collect())
    }

    /// Commits coins and signs funding for every contract that waits on the bot.
    pub fn handle_funding(&self, now_seconds: i64) -> Result<Vec<String>, String> {
        let me = self.key.public_key_hex();
        let mut log = Vec::new();
        let contracts = self.contracts()?;
        let mut named: HashSet<String> = coins_named_in(&contracts).collect();
        for contract in &contracts {
            let result = match funding_action(contract, &me) {
                FundingAction::Nothing => match self.fund_direct(contract, now_seconds) {
                    Ok(None) => continue,
                    Ok(Some(done)) => Ok(done),
                    Err(e) => Err(e),
                },
                FundingAction::SubmitInputs { side, order_id } => {
                    self.commit_inputs(contract, side, order_id, &mut named, now_seconds)
                }
                FundingAction::Sign { side, order_id } => {
                    let agreed = self.agreed_order(contract, &self.order(order_id)?, now_seconds);
                    agreed.and_then(|agreed| self.sign_funding(contract, side, &agreed))
                }
            };
            let address = &contract.contract_address;
            log.push(match result {
                Ok(done) => format!("{done} {address}"),
                Err(e) => format!("funding {address} failed: {e}"),
            });
        }
        Ok(log)
    }

    fn order(&self, order_id: &str) -> Result<BookOrder, String> {
        let value = self.call("GET", &format!("/api/v1/orders/{order_id}"), None)?;
        read(&value["order"], "order")
    }

    fn commit_inputs(
        &self,
        contract: &Contract,
        side: Side,
        order_id: &str,
        named: &mut HashSet<String>,
        now_seconds: i64,
    ) -> Result<String, String> {
        let order = self.order(order_id)?;
        let agreed = self.agreed_order(contract, &order, now_seconds)?;
        // When several people fill one order, each of them gets a contract. The first one uses
        // the coins of the order up, and the others get coins that are free.
        let held: HashSet<String> = self.coins()?.iter().map(Coin::outpoint).collect();
        let is_left = |coin: &String| held.contains(coin) && !named.contains(coin);
        let coins = if order.funding_outpoints.iter().all(is_left) {
            order.funding_outpoints
        } else {
            self.free_coins_worth(agreed.cost_limit)?
        };
        let done = self.name_coins(contract, side, &coins)?;
        named.extend(coins);
        Ok(done)
    }

    /// The contract, if it is what the bot's own order asked for.
    fn agreed_order(
        &self,
        contract: &Contract,
        order: &BookOrder,
        now_seconds: i64,
    ) -> Result<AgreedContract, String> {
        let me = self.key.public_key_hex();
        let signed = order.signed();
        let own = OwnOrder::from_signed(&signed, &me)?;
        let oracle = self.oracle_of(own.series_id)?;
        let price = self.current_price(oracle, now_seconds)?;
        let agreed = check_matched_contract(contract, &own, oracle, price, now_seconds)?;
        Ok(agreed)
    }

    /// Tells the server which coins the bot puts into a contract.
    fn name_coins(
        &self,
        contract: &Contract,
        side: Side,
        outpoints: &[String],
    ) -> Result<String, String> {
        let address = &contract.contract_address;
        let digest = funding_inputs_signing_digest(address, side, outpoints, &self.address);
        self.call(
            "POST",
            &format!("/api/v1/contracts/{address}/funding/inputs"),
            Some(json!({
                "side": side,
                "outpoints": outpoints,
                "changeAddress": self.address,
                "signature": hex::encode(self.key.sign_digest_der(&digest)),
            })),
        )?;
        Ok(format!("committed {} inputs to", side.as_str()))
    }

    fn coin(&self, txid: &str, vout: u32, satoshis: i64) -> Coin {
        Coin {
            txid: txid.into(),
            vout,
            satoshis,
            locking_bytecode: self.key.p2pkh_locking_bytecode(),
        }
    }

    /// The latest price the server has, if the oracle signed it a short while ago.
    fn signed_price(&self, oracle: &Oracle, now_seconds: i64) -> Result<PriceMessage, String> {
        let oracles = self.call("GET", "/api/v1/oracles", None)?;
        let mut entries = oracles["oracles"].as_array().into_iter().flatten();
        let tick = entries
            .find(|entry| entry["publicKey"] == oracle.public_key.as_str())
            .map(|entry| &entry["latestTick"])
            .filter(|tick| !tick.is_null())
            .ok_or("the server has no price of this oracle")?;
        let signed = SignedPrice {
            message_hex: read(&tick["rawMessageHex"], "price message")?,
            signature_hex: read(&tick["signatureHex"], "price signature")?,
        };
        Ok(check_signed_price(
            &signed,
            &oracle.public_key,
            now_seconds,
        )?)
    }

    fn current_price(&self, oracle: &Oracle, now_seconds: i64) -> Result<i64, String> {
        Ok(self.signed_price(oracle, now_seconds)?.price)
    }

    fn coins(&self) -> Result<Vec<Coin>, String> {
        #[derive(Deserialize)]
        struct Utxo {
            txid: String,
            vout: u32,
            #[serde(with = "optn_core::number::text")]
            satoshis: i64,
        }
        let value = self.call(
            "POST",
            "/api/v1/chain/utxos",
            Some(json!({ "addresses": [self.address] })),
        )?;
        let utxos: Vec<Utxo> = read(&value["utxos"], "utxos")?;
        Ok(utxos
            .iter()
            .map(|utxo| self.coin(&utxo.txid, utxo.vout, utxo.satoshis))
            .collect())
    }

    /// Coins behind the bot's open orders, and those that go into a contract.
    fn reserved_coins(&self, open: &[BookOrder]) -> Result<HashSet<String>, String> {
        let me = self.key.public_key_hex();
        let mut reserved: HashSet<String> = open
            .iter()
            .flat_map(|order| order.funding_outpoints.iter().cloned())
            .collect();
        let contracts = self.contracts()?;
        reserved.extend(coins_named_in(&contracts));
        for contract in &contracts {
            // Matched, and the bot has not committed the coins of its order yet.
            if let FundingAction::SubmitInputs { order_id, .. } = funding_action(contract, &me) {
                reserved.extend(self.order(order_id)?.funding_outpoints);
            }
        }
        Ok(reserved)
    }

    /// Takes on-chain offers priced at least as well as the bot's own quotes.
    pub fn take_offers(&self, now_seconds: i64) -> Result<Vec<String>, String> {
        let mut log = Vec::new();
        if self.config.take_lots == 0 {
            return Ok(log);
        }
        let value = self.call("GET", "/api/v1/onchain-offers?status=open", None)?;
        let offers: Vec<OnchainOffer> = read(&value["offers"], "on-chain offers")?;
        let me = self.key.public_key_hex();
        let limits = quote_limits(self.config.mid_bps, self.config.half_spread_bps);
        let wanted: Vec<(OnchainOffer, i64)> = offers
            .into_iter()
            .filter_map(|offer| {
                let series = &self.config.series;
                let most = self.config.take_lots;
                let lots = lots_to_take(&offer, &me, series, limits, most, now_seconds)?;
                Some((offer, lots))
            })
            .collect();
        if wanted.is_empty() {
            return Ok(log);
        }
        let coins = self.coins()?;
        let mut reserved = self.reserved_coins(&self.my_open_orders()?)?;
        for (offer, lots) in wanted {
            if let Err(e) = offer.terms.validate() {
                log.push(format!("skipped {}: {e}", offer.id));
                continue;
            }
            // The lowest accepted price costs the most coins.
            let price = offer.terms.min_start_price;
            let most = take_cost_limit(&offer.terms, price, lots, self.config.max_fee_bps.into());
            let Some(coin) = choose_coin(&coins, &reserved, most) else {
                log.push(format!("no free coin of {most} sats to take {}", offer.id));
                continue;
            };
            reserved.insert(coin.outpoint());
            match self.take_offer(&offer, lots, coin, now_seconds) {
                Ok(pays) => log.push(format!(
                    "took {lots} lot(s) of {} at {} bps, paid {pays} sats",
                    offer.id, offer.terms.limit_premium_bps
                )),
                Err(e) => log.push(format!("take {} failed: {e}", offer.id)),
            }
        }
        Ok(log)
    }

    fn take_offer(
        &self,
        offer: &OnchainOffer,
        lots: i64,
        coin: &Coin,
        now_seconds: i64,
    ) -> Result<i128, String> {
        let path = format!("/api/v1/onchain-offers/{}", offer.id);
        let me = self.key.public_key_hex();
        let response = self.call(
            "POST",
            &format!("{path}/take"),
            Some(json!({
                "takerPubkey": me,
                "lots": lots,
                "fundingOutpoints": [coin.outpoint()],
                "changeAddress": self.address,
            })),
        )?;
        let prepared: PreparedOfferSpend = read(&response["prepared"], "prepared take")?;
        let oracle = self.oracle_of(&offer.series_id)?;
        let coins = std::slice::from_ref(coin);
        let checked = check_prepared_take(&TakeCheck {
            offer,
            unsigned_transaction_hex: &prepared.unsigned_transaction_hex,
            taker_public_key: &me,
            lots,
            coins,
            change_address: &self.address,
            oracle,
            current_price: self.current_price(oracle, now_seconds)?,
            max_fee_bps: self.config.max_fee_bps.into(),
            now_seconds,
        })?;
        let age = now_seconds - checked.plan.start.timestamp;
        if age > MAX_TAKE_PRICE_AGE_SECONDS {
            return Err(format!("the start price is {age} seconds old"));
        }
        let mut transaction = checked.plan.unsigned.transaction;
        sign_coins(&mut transaction, coins, &self.key)?;
        self.call(
            "POST",
            &format!("{path}/submit"),
            Some(json!({ "signedTransactionHex": transaction.encode_hex() })),
        )?;
        Ok(checked.taker_pays)
    }

    /// Cancels orders that are partly filled or not what the settings ask for,
    /// and places any missing quotes.
    pub fn refresh_quotes(&mut self, now_ms: i64) -> Result<Vec<String>, String> {
        let mut log = Vec::new();
        let mut open = self.my_open_orders()?;
        for order in open.iter().filter(|o| !is_wanted(o, &self.config)) {
            let digest = optn_match::cancel_signing_digest(&order.id);
            match self.call(
                "DELETE",
                &format!("/api/v1/orders/{}", order.id),
                Some(json!({ "signature": hex::encode(self.key.sign_digest_der(&digest)) })),
            ) {
                Ok(_) => log.push(format!("cancelled {}", order.id)),
                Err(e) => log.push(format!("cancel {} failed: {e}", order.id)),
            }
        }
        open.retain(|o| is_wanted(o, &self.config));

        let coins = self.coins()?;
        let mut reserved = self.reserved_coins(&open)?;
        let (short_limit, long_limit) =
            quote_limits(self.config.mid_bps, self.config.half_spread_bps);
        for series in self.config.series.clone() {
            for (side, limit) in [(Side::Short, short_limit), (Side::Long, long_limit)] {
                if open.iter().any(|o| o.series_id == series && o.side == side) {
                    continue;
                }
                let name = side.as_str();
                let lots = self.config.lots;
                let required = self.call(
                    "GET",
                    &format!("/api/v1/series/{series}/required-funds?side={name}&lots={lots}&limitPremiumBps={limit}"),
                    None,
                )?;
                let required: i128 = required["satoshis"]
                    .as_str()
                    .and_then(|s| s.parse().ok())
                    .ok_or("the server did not say what an order needs")?;
                let Some(coin) = choose_coin(&coins, &reserved, required) else {
                    log.push(format!(
                        "no free coin of {required} sats for {series} {name}"
                    ));
                    continue;
                };
                let outpoint = coin.outpoint();
                match self.place_order(&series, side, limit, &outpoint, now_ms) {
                    Ok(()) => {
                        reserved.insert(outpoint);
                        log.push(format!(
                            "quoted {series} {name} {lots} lot(s) at {limit} bps"
                        ));
                    }
                    Err(e) => log.push(format!("quote {series} {name} failed: {e}")),
                }
            }
        }
        Ok(log)
    }

    fn place_order(
        &mut self,
        series: &str,
        side: Side,
        limit_premium_bps: i32,
        outpoint: &str,
        now_ms: i64,
    ) -> Result<(), String> {
        let me = self.key.public_key_hex();
        self.order_counter += 1;
        let id = format!(
            "mm.{}.{}.{now_ms}.{}",
            &me[2..10],
            side.as_str(),
            self.order_counter
        );
        let order = Order {
            id,
            series_id: series.into(),
            side,
            lots: self.config.lots.into(),
            limit_premium_bps,
            trader_pubkey: me,
            received_at_ms: 0,
            seq: 0,
            funding_outpoints: vec![outpoint.into()],
            signature: String::new(),
        };
        let digest = optn_match::order_signing_digest(&order);
        self.call(
            "POST",
            "/api/v1/orders",
            Some(json!({
                "id": order.id,
                "seriesId": order.series_id,
                "side": order.side,
                "lots": order.lots,
                "limitPremiumBps": order.limit_premium_bps,
                "traderPubkey": order.trader_pubkey,
                "fundingOutpoints": order.funding_outpoints,
                "signature": hex::encode(self.key.sign_digest_der(&digest)),
            })),
        )?;
        Ok(())
    }
}
