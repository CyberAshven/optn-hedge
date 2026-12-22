//! Reference market maker for OPTN Hedge.
//!
//! Each round it keeps one short and one long order open in every configured
//! series, priced `mid ± half_spread` basis points, each backed by one of its
//! own coins. When an order is matched it commits that coin to the contract's
//! funding and signs its inputs, so its fills fund without a human. It also
//! takes on-chain offers that are at least as good as its own quotes. It holds
//! no one else's funds: it is just another trader with a key.
//!
//! Premium sign convention (same as the engine): a positive premium is paid
//! by the short side to the long side. A short order's limit is the most it
//! will pay; a long order's limit is the least it will accept. Quoting the
//! short at `mid - h` and the long at `mid + h` therefore earns `h` from any
//! taker who crosses either quote.

pub mod bch;
pub mod hedge;
pub mod http;

use bch::{hash160, outpoint_string, p2pkh_cash_address, Key, Transaction};
use hedge::{check_take, has_terms_of_series, lots_to_take, most_to_pay, OnchainOffer};
use optn_match::types::{Order, Side};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashSet;

pub const FUNDING_INPUTS_SIGNING_TAG: &str = "OPTN-HEDGE-FUNDING-INPUTS-V1";

fn push_field(msg: &mut Vec<u8>, bytes: &[u8]) {
    msg.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
    msg.extend_from_slice(bytes);
}

/// Same bytes as `fundingInputsSigningDigest` in `packages/shared/src/series.ts`.
pub fn funding_inputs_signing_digest(
    contract_address: &str,
    side: &str,
    outpoints: &[String],
    change_address: &str,
) -> [u8; 32] {
    let mut msg = FUNDING_INPUTS_SIGNING_TAG.as_bytes().to_vec();
    push_field(&mut msg, contract_address.as_bytes());
    push_field(&mut msg, side.as_bytes());
    push_field(&mut msg, change_address.as_bytes());
    push_field(&mut msg, outpoints.len().to_string().as_bytes());
    for outpoint in outpoints {
        push_field(&mut msg, outpoint.as_bytes());
    }
    bch::sha256(&msg)
}

/// `(short limit, long limit)` in bps for a quote around `mid`.
pub fn quote_limits(mid_bps: i32, half_spread_bps: i32) -> (i32, i32) {
    (mid_bps - half_spread_bps, mid_bps + half_spread_bps)
}

#[derive(Debug, Clone, Deserialize)]
pub struct Coin {
    pub txid: String,
    pub vout: u32,
    pub satoshis: String,
}

impl Coin {
    pub fn outpoint(&self) -> String {
        format!("{}:{}", self.txid, self.vout)
    }
    pub fn sats(&self) -> u64 {
        self.satoshis.parse().unwrap_or(0)
    }
}

/// The smallest coin not in `reserved` that holds at least `required` sats.
pub fn choose_coin<'a>(
    coins: &'a [Coin],
    reserved: &HashSet<String>,
    required: u64,
) -> Option<&'a Coin> {
    coins
        .iter()
        .filter(|c| c.sats() >= required && !reserved.contains(&c.outpoint()))
        .min_by_key(|c| (c.sats(), c.outpoint()))
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BookOrder {
    pub id: String,
    pub series_id: String,
    pub side: String,
    pub trader_pubkey: String,
    pub funding_outpoints: Vec<String>,
    pub status: String,
    #[serde(default)]
    pub filled_lots: u64,
    #[serde(default)]
    pub remaining_lots: u64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SideInput {
    pub txid: String,
    pub vout: u32,
    pub satoshis: String,
    pub locking_bytecode_hex: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SideState {
    pub inputs: Vec<SideInput>,
    #[serde(default)]
    pub signed_transaction_hex: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FundingSession {
    pub status: String,
    #[serde(default)]
    pub short: Option<SideState>,
    #[serde(default)]
    pub long: Option<SideState>,
    #[serde(default)]
    pub unsigned_transaction_hex: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Contract {
    pub contract_address: String,
    pub status: String,
    pub short_mutual_redeem_public_key: String,
    pub long_mutual_redeem_public_key: String,
    #[serde(default)]
    pub short_order_id: Option<String>,
    #[serde(default)]
    pub long_order_id: Option<String>,
    #[serde(default)]
    pub funding_session: Option<FundingSession>,
}

/// What the bot must do next for one of its contracts.
#[derive(Debug, PartialEq, Eq)]
pub enum FundingAction {
    SubmitInputs {
        side: &'static str,
        order_id: String,
    },
    Sign {
        side: &'static str,
    },
    Nothing,
}

pub fn funding_action(contract: &Contract, my_pubkey: &str) -> FundingAction {
    if contract.status != "awaiting_funding" {
        return FundingAction::Nothing;
    }
    let (side, order_id) = if contract.short_mutual_redeem_public_key == my_pubkey {
        ("short", contract.short_order_id.clone())
    } else if contract.long_mutual_redeem_public_key == my_pubkey {
        ("long", contract.long_order_id.clone())
    } else {
        return FundingAction::Nothing;
    };
    let session = contract.funding_session.as_ref();
    let status = session
        .map(|s| s.status.as_str())
        .unwrap_or("collecting_inputs");
    let mine = session.and_then(|s| {
        if side == "short" {
            s.short.as_ref()
        } else {
            s.long.as_ref()
        }
    });
    match status {
        "collecting_inputs" if mine.is_none() => match order_id {
            Some(order_id) => FundingAction::SubmitInputs { side, order_id },
            None => FundingAction::Nothing,
        },
        "collecting_signatures" if mine.is_some_and(|m| m.signed_transaction_hex.is_none()) => {
            FundingAction::Sign { side }
        }
        _ => FundingAction::Nothing,
    }
}

/// Signs every input of `unsigned_hex` that spends one of `mine`, after
/// checking each is locked to the bot's own P2PKH. Returns the signed hex.
pub fn sign_own_inputs(
    unsigned_hex: &str,
    mine: &[SideInput],
    key: &Key,
) -> Result<String, String> {
    let bytes = hex::decode(unsigned_hex).map_err(|e| format!("unsigned tx hex: {e}"))?;
    let mut tx = Transaction::decode(&bytes).map_err(|e| e.to_string())?;
    let own_lock = hex::encode(key.p2pkh_locking_bytecode());
    let mut signed = 0;
    for index in 0..tx.inputs.len() {
        let outpoint = outpoint_string(&tx.inputs[index]);
        let Some(input) = mine
            .iter()
            .find(|m| format!("{}:{}", m.txid, m.vout) == outpoint)
        else {
            continue;
        };
        if input.locking_bytecode_hex != own_lock {
            return Err(format!("input {outpoint} is not locked to the bot's key"));
        }
        let value: u64 = input
            .satoshis
            .parse()
            .map_err(|_| "bad input satoshis".to_string())?;
        tx.sign_p2pkh_input(index, key, value)
            .map_err(|e| e.to_string())?;
        signed += 1;
    }
    if signed != mine.len() {
        return Err(format!(
            "signed {signed} inputs but committed {}",
            mine.len()
        ));
    }
    Ok(hex::encode(tx.encode()))
}

pub struct Config {
    pub series: Vec<String>,
    pub lots: u64,
    pub mid_bps: i32,
    pub half_spread_bps: i32,
    /// Most lots to take from one on-chain offer at a time; 0 takes none.
    pub take_lots: u64,
    /// Highest settlement fee accepted when taking as the short side.
    pub max_fee_bps: u64,
    pub address_prefix: String,
}

pub struct Bot {
    pub api: http::Endpoint,
    pub key: Key,
    pub config: Config,
    pub address: String,
    order_counter: u64,
}

fn side_from(s: &str) -> Side {
    if s == "long" {
        Side::Long
    } else {
        Side::Short
    }
}

impl Bot {
    pub fn new(api: http::Endpoint, key: Key, config: Config) -> Bot {
        let address = p2pkh_cash_address(&config.address_prefix, &hash160(&key.public_key));
        Bot {
            api,
            key,
            config,
            address,
            order_counter: 0,
        }
    }

    fn call(&self, method: &str, path: &str, body: Option<Value>) -> Result<Value, String> {
        let raw = body.map(|b| b.to_string().into_bytes());
        let response = self
            .api
            .request(method, path, raw.as_deref())
            .map_err(|e| format!("{method} {path}: {e}"))?;
        let value: Value = serde_json::from_slice(&response.body)
            .map_err(|e| format!("{method} {path}: bad JSON ({e})"))?;
        if response.status >= 400 {
            let message = value
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("error");
            return Err(format!("{method} {path} -> {}: {message}", response.status));
        }
        Ok(value)
    }

    fn my_open_orders(&self) -> Result<Vec<BookOrder>, String> {
        let value = self.call("GET", "/api/v1/orders?status=open", None)?;
        let orders: Vec<BookOrder> =
            serde_json::from_value(value["orders"].clone()).map_err(|e| format!("orders: {e}"))?;
        let me = self.key.public_key_hex();
        Ok(orders
            .into_iter()
            .filter(|o| o.trader_pubkey == me)
            .collect())
    }

    fn contracts(&self) -> Result<Vec<Contract>, String> {
        let value = self.call("GET", "/api/v1/contracts", None)?;
        let all = value["contracts"].as_array().cloned().unwrap_or_default();
        // Skip contracts that do not parse (other shapes); only ours matter.
        Ok(all
            .into_iter()
            .filter_map(|c| serde_json::from_value(c).ok())
            .collect())
    }

    /// Commits coins and signs funding for every contract that waits on the bot.
    pub fn handle_funding(&self) -> Result<Vec<String>, String> {
        let me = self.key.public_key_hex();
        let mut log = Vec::new();
        for contract in self.contracts()? {
            match funding_action(&contract, &me) {
                FundingAction::Nothing => {}
                FundingAction::SubmitInputs { side, order_id } => {
                    let order = self.call("GET", &format!("/api/v1/orders/{order_id}"), None)?;
                    let outpoints: Vec<String> =
                        serde_json::from_value(order["order"]["fundingOutpoints"].clone())
                            .map_err(|e| format!("order outpoints: {e}"))?;
                    let digest = funding_inputs_signing_digest(
                        &contract.contract_address,
                        side,
                        &outpoints,
                        &self.address,
                    );
                    let signature = hex::encode(self.key.sign_digest_der(&digest));
                    self.call(
                        "POST",
                        &format!(
                            "/api/v1/contracts/{}/funding/inputs",
                            contract.contract_address
                        ),
                        Some(json!({
                            "side": side,
                            "outpoints": outpoints,
                            "changeAddress": self.address,
                            "signature": signature,
                        })),
                    )?;
                    log.push(format!(
                        "committed {side} inputs to {}",
                        contract.contract_address
                    ));
                }
                FundingAction::Sign { side } => {
                    let session = contract
                        .funding_session
                        .as_ref()
                        .expect("Sign implies a session");
                    let unsigned = session
                        .unsigned_transaction_hex
                        .as_deref()
                        .ok_or("session has no unsigned transaction")?;
                    let mine = if side == "short" {
                        &session.short
                    } else {
                        &session.long
                    };
                    let mine = mine.as_ref().expect("Sign implies own inputs");
                    let signed = sign_own_inputs(unsigned, &mine.inputs, &self.key)?;
                    self.call(
                        "POST",
                        &format!(
                            "/api/v1/contracts/{}/funding/signature",
                            contract.contract_address
                        ),
                        Some(json!({ "side": side, "signedTransactionHex": signed })),
                    )?;
                    log.push(format!(
                        "signed {side} funding for {}",
                        contract.contract_address
                    ));
                }
            }
        }
        Ok(log)
    }

    fn coins(&self) -> Result<Vec<Coin>, String> {
        let utxos = self.call(
            "POST",
            "/api/v1/chain/utxos",
            Some(json!({ "addresses": [self.address] })),
        )?;
        serde_json::from_value(utxos["utxos"].clone()).map_err(|e| format!("utxos: {e}"))
    }

    /// Coins behind the bot's open orders or already committed to a contract.
    fn reserved_coins(&self, open: &[BookOrder]) -> Result<HashSet<String>, String> {
        let mut reserved: HashSet<String> = HashSet::new();
        for order in open {
            reserved.extend(order.funding_outpoints.iter().cloned());
        }
        for contract in self.contracts()? {
            if contract.status != "awaiting_funding" {
                continue;
            }
            if let Some(session) = &contract.funding_session {
                for side in [&session.short, &session.long].into_iter().flatten() {
                    for input in &side.inputs {
                        reserved.insert(format!("{}:{}", input.txid, input.vout));
                    }
                }
            }
        }
        Ok(reserved)
    }

    /// Takes on-chain offers priced at least as well as the bot's own quotes.
    pub fn take_offers(&self, now_ms: u64) -> Result<Vec<String>, String> {
        let mut log = Vec::new();
        if self.config.take_lots == 0 {
            return Ok(log);
        }
        let value = self.call("GET", "/api/v1/onchain-offers?status=open", None)?;
        let offers: Vec<OnchainOffer> = serde_json::from_value(value["offers"].clone())
            .map_err(|e| format!("on-chain offers: {e}"))?;
        let me = self.key.public_key_hex();
        let limits = quote_limits(self.config.mid_bps, self.config.half_spread_bps);
        let wanted: Vec<(OnchainOffer, u64)> = offers
            .into_iter()
            .filter_map(|offer| {
                let lots = lots_to_take(
                    &offer,
                    &me,
                    &self.config.series,
                    limits,
                    self.config.take_lots,
                    now_ms / 1000,
                )?;
                Some((offer, lots))
            })
            .collect();
        if wanted.is_empty() {
            return Ok(log);
        }
        let coins = self.coins()?;
        let mut reserved = self.reserved_coins(&self.my_open_orders()?)?;
        for (offer, lots) in wanted {
            if !has_terms_of_series(&offer.terms, &offer.series_id) {
                log.push(format!(
                    "skipped {}: its terms are not those of {}",
                    offer.id, offer.series_id
                ));
                continue;
            }
            // The lowest accepted price costs the most coins.
            let price = offer.terms.min_start_price;
            let Some(most) = most_to_pay(&offer.terms, price, lots, self.config.max_fee_bps) else {
                continue;
            };
            let Some(coin) = choose_coin(&coins, &reserved, most) else {
                log.push(format!("no free coin of {most} sats to take {}", offer.id));
                continue;
            };
            reserved.insert(coin.outpoint());
            match self.take_offer(&offer, lots, coin, now_ms / 1000) {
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
        lots: u64,
        coin: &Coin,
        now_seconds: u64,
    ) -> Result<u64, String> {
        let path = format!("/api/v1/onchain-offers/{}", offer.id);
        let response = self.call(
            "POST",
            &format!("{path}/take"),
            Some(json!({
                "takerPubkey": self.key.public_key_hex(),
                "lots": lots,
                "fundingOutpoints": [coin.outpoint()],
                "changeAddress": self.address,
            })),
        )?;
        let unsigned = response["prepared"]["unsignedTransactionHex"]
            .as_str()
            .ok_or("the server sent no transaction")?;
        let bytes = hex::decode(unsigned).map_err(|e| format!("unsigned tx hex: {e}"))?;
        let tx = Transaction::decode(&bytes).map_err(|e| e.to_string())?;
        let pays = check_take(
            &tx,
            offer,
            lots,
            &self.key,
            coin,
            self.config.max_fee_bps,
            now_seconds,
        )?;
        let mine = SideInput {
            txid: coin.txid.clone(),
            vout: coin.vout,
            satoshis: coin.satoshis.clone(),
            locking_bytecode_hex: hex::encode(self.key.p2pkh_locking_bytecode()),
        };
        let signed = sign_own_inputs(unsigned, &[mine], &self.key)?;
        self.call(
            "POST",
            &format!("{path}/submit"),
            Some(json!({ "signedTransactionHex": signed })),
        )?;
        Ok(pays)
    }

    /// Cancels partly filled orders (their coin is going into a contract) and
    /// places any missing quotes.
    pub fn refresh_quotes(&mut self, now_ms: u64) -> Result<Vec<String>, String> {
        let mut log = Vec::new();
        let mut open = self.my_open_orders()?;
        for order in open.iter().filter(|o| o.filled_lots > 0) {
            let signature = hex::encode(
                self.key
                    .sign_digest_der(&optn_match::cancel_signing_digest(&order.id)),
            );
            match self.call(
                "DELETE",
                &format!("/api/v1/orders/{}", order.id),
                Some(json!({ "signature": signature })),
            ) {
                Ok(_) => log.push(format!("cancelled partly filled {}", order.id)),
                Err(e) => log.push(format!("cancel {} failed: {e}", order.id)),
            }
        }
        open.retain(|o| o.filled_lots == 0);

        let coins = self.coins()?;
        let mut reserved = self.reserved_coins(&open)?;
        let (short_limit, long_limit) =
            quote_limits(self.config.mid_bps, self.config.half_spread_bps);
        let me = self.key.public_key_hex();
        for series in self.config.series.clone() {
            for (side, limit) in [("short", short_limit), ("long", long_limit)] {
                if open.iter().any(|o| o.series_id == series && o.side == side) {
                    continue;
                }
                let required = self.call(
                    "GET",
                    &format!(
                        "/api/v1/series/{series}/required-funds?side={side}&lots={}&limitPremiumBps={limit}",
                        self.config.lots
                    ),
                    None,
                )?;
                let required: u64 = required["satoshis"]
                    .as_str()
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(u64::MAX);
                let Some(coin) = choose_coin(&coins, &reserved, required) else {
                    log.push(format!(
                        "no free coin of {required} sats for {series} {side}"
                    ));
                    continue;
                };
                let outpoint = coin.outpoint();
                self.order_counter += 1;
                let id = format!("mm.{}.{side}.{now_ms}.{}", &me[2..10], self.order_counter);
                let order = Order {
                    id: id.clone(),
                    series_id: series.clone(),
                    side: side_from(side),
                    lots: self.config.lots,
                    limit_premium_bps: limit,
                    trader_pubkey: me.clone(),
                    received_at_ms: 0,
                    seq: 0,
                    funding_outpoints: vec![outpoint.clone()],
                    signature: String::new(),
                };
                let signature = hex::encode(
                    self.key
                        .sign_digest_der(&optn_match::order_signing_digest(&order)),
                );
                match self.call(
                    "POST",
                    "/api/v1/orders",
                    Some(json!({
                        "id": id,
                        "seriesId": series,
                        "side": side,
                        "lots": self.config.lots,
                        "limitPremiumBps": limit,
                        "traderPubkey": me,
                        "fundingOutpoints": [outpoint],
                        "signature": signature,
                    })),
                ) {
                    Ok(_) => {
                        reserved.insert(outpoint);
                        log.push(format!(
                            "quoted {series} {side} {} lot(s) at {limit} bps",
                            self.config.lots
                        ));
                    }
                    Err(e) => log.push(format!("quote {series} {side} failed: {e}")),
                }
            }
        }
        Ok(log)
    }
}
