// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! The contract with an oracle: offers on the chain, orders of the auction and
//! offers with free terms, funding a contract and closing one early. The page builds each of
//! these transactions here. Where the server has to build it, because only the
//! server knows a part, the page checks it here before the wallet sees it.

use crate::to_sign;
use optn_core::checks::{
    check_matched_contract, check_prepared_funding, check_prepared_take, take_cost_limit,
    AgreedContract, OwnCoins, OwnOrder, TakeCheck, MAX_FEE_BPS,
};
use optn_core::direct::{check_direct_contract, DirectTerms};
use optn_core::draft::{largest_first, locking_bytecode_of_key, Draft, WalletCoin};
use optn_core::fees::FeeConfig;
use optn_core::mutual_close::plan_mutual_close;
use optn_core::offer::{
    build_offer_cancel, build_offer_funding, Coin, OfferTerms, Unsigned, CANCEL_CALL,
};
use optn_core::offer_series::{
    build_offer_terms, max_offer_window_seconds, offer_fee_bps, offer_shape_for_series,
    OfferTermsRequest, OnchainOffer,
};
use optn_core::oracle::{check_signed_price, public_oracles, Oracle, PriceMessage, SignedPrice};
use optn_core::proof::{build_proof, MAX_PROOF_INPUTS};
use optn_core::series::{funding_inputs_signing_digest, parse_series_id, Side};
use optn_core::tx::TxOutput;
use optn_core::types::{Contract, MutualCloseKind};
use optn_core::{bail, Error, Result};
use optn_match::types::Order;
use optn_match::{cancel_signing_digest, order_signing_digest};
use serde::Deserialize;
use serde_json::{json, Value};

/// What a new offer has to hold beyond the locked coins, for its own miner fee.
const OFFER_FEE_ROOM: i128 = 5_000;

/// The oracle for a currency, from this code and not from a server.
fn oracle_in(unit_code: &str) -> Result<Oracle> {
    let mut oracles = public_oracles().into_iter();
    oracles
        .find(|oracle| oracle.unit_code == unit_code)
        .ok_or_else(|| Error::new(format!("No oracle for {unit_code}.")))
}

/// The oracle that settles a series.
fn oracle_of(series_id: &str) -> Result<Oracle> {
    oracle_in(parse_series_id(series_id)?.oracle())
}

/// The oracle that a contract settles on.
fn oracle_with(public_key: &str) -> Result<Oracle> {
    let mut oracles = public_oracles().into_iter();
    oracles
        .find(|oracle| oracle.public_key == public_key)
        .ok_or_else(|| Error::new("This page does not know the oracle of the contract."))
}

/// The price the page shows, as the server sent it.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tick {
    raw_message_hex: String,
    signature_hex: String,
    price_value: i64,
}

impl Tick {
    /// The price, if `oracle` signed it a short time ago.
    fn check(&self, oracle: &Oracle, now: i64) -> Result<PriceMessage> {
        let signed = SignedPrice {
            message_hex: self.raw_message_hex.clone(),
            signature_hex: self.signature_hex.clone(),
        };
        let signed = check_signed_price(&signed, &oracle.public_key, now)?;
        if signed.price != self.price_value {
            bail!("The server shows a different price than the oracle signed; nothing was signed.");
        }
        Ok(signed)
    }
}

/// Coins that hold `satoshis` together, the largest first. The key of the first
/// one stands for the trader, so with a `public_key` it is a coin of that key.
pub fn choose_coins(
    wallet: &[WalletCoin],
    satoshis: i128,
    public_key: Option<&str>,
) -> Result<Vec<WalletCoin>> {
    let mut coins = largest_first(wallet, None);
    if let Some(key) = public_key {
        let Some(own) = coins.iter().position(|coin| coin.public_key == key) else {
            bail!("The wallet has no coin at the address this contract pays out to, so it cannot sign for it. Send a little BCH there and try again.");
        };
        coins[..=own].rotate_right(1);
    }
    let mut held = 0;
    let mut chosen = Vec::new();
    for coin in coins.into_iter().take(MAX_PROOF_INPUTS) {
        if held < satoshis || chosen.is_empty() {
            held += i128::from(coin.coin.assets.satoshis);
            chosen.push(coin.clone());
        }
    }
    if held < satoshis || chosen.is_empty() {
        bail!("The wallet holds {held} sats in usable coins; {satoshis} sats are needed. Add funds or lower the size.");
    }
    Ok(chosen)
}

fn locked(coins: &[WalletCoin]) -> Result<Vec<Coin>> {
    coins.iter().map(WalletCoin::locked).collect()
}

fn outpoints(coins: &[WalletCoin]) -> Vec<String> {
    coins.iter().map(|coin| coin.coin.outpoint()).collect()
}

// ---------------------------------------------------------------------------
// Offers on the chain

/// What the page has to know about a series to ask for an offer.
pub fn offer_limits(series_id: &str) -> Result<Value> {
    let shape = offer_shape_for_series(&parse_series_id(series_id)?, &oracle_of(series_id)?);
    Ok(json!({
        "highLiquidationBps": shape.high_liquidation_bps,
        "maxWindowSeconds": {
            "short": max_offer_window_seconds(&shape, Side::Short),
            "long": max_offer_window_seconds(&shape, Side::Long),
        },
    }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OfferForm {
    series_id: String,
    side: Side,
    lots: i64,
    min_fill_lots: i64,
    limit_premium_bps: i64,
    price_range_bps: i64,
    valid_for_seconds: i64,
}

impl OfferForm {
    fn terms(&self, owner_pubkey: &str, price: i64, now: i64) -> Result<OfferTerms> {
        let oracle = oracle_of(&self.series_id)?;
        let shape = offer_shape_for_series(&parse_series_id(&self.series_id)?, &oracle);
        build_offer_terms(&OfferTermsRequest {
            shape: &shape,
            side: self.side,
            owner_pubkey,
            lots: self.lots,
            min_fill_lots: Some(self.min_fill_lots),
            limit_premium_bps: self.limit_premium_bps,
            reference_price: price,
            price_range_bps: self.price_range_bps,
            now_seconds: now,
            valid_for_seconds: self.valid_for_seconds,
            fee_bps: offer_fee_bps(&shape, &FeeConfig::default()),
        })
    }

    /// The satoshis an offer locks at `price`, or why there can be none.
    pub fn funds(&self, price: i64, now: i64) -> Result<i128> {
        // The amount does not depend on the owner, so any key will do.
        let any_key = oracle_of(&self.series_id)?.public_key;
        Ok(self.terms(&any_key, price, now)?.required_satoshis())
    }

    /// Locks coins in a new offer around the price of `tick`.
    pub fn post(&self, tick: &Tick, wallet: &[WalletCoin], now: i64) -> Result<Value> {
        let price = tick.check(&oracle_of(&self.series_id)?, now)?;
        // Not before the price it is based on, even when this device's clock is behind.
        let now = now.max(price.timestamp);
        let funds = self.funds(price.price, now)?;
        let coins = choose_coins(wallet, funds + OFFER_FEE_ROOM, None)?;
        let owner = &coins[0].public_key;
        let terms = self.terms(owner, price.price, now)?;
        let change = locking_bytecode_of_key(owner)?;
        let funding = build_offer_funding(&terms, &locked(&coins)?, &change, None)?;
        let prompt = format!(
            "Lock {} sats in an OPTN Hedge offer: {} {} lots of {}",
            funding.satoshis,
            self.side.as_str(),
            self.lots,
            self.series_id
        );
        to_sign(&Draft::of(funding.unsigned, &coins), &prompt)
    }
}

/// The most a take can cost near `price`, with room for a small move.
pub fn take_funds(terms: &OfferTerms, price: i64, lots: i64) -> i128 {
    let lowest = (price * 98 / 100).max(1);
    take_cost_limit(terms, lowest, lots, MAX_FEE_BPS)
}

/// A take of somebody's offer that the server prepared, because only the server
/// knows where the settlement fee goes.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Take {
    offer: OnchainOffer,
    lots: i64,
    coins: Vec<WalletCoin>,
    change_address: String,
    transaction_hex: String,
    tick: Tick,
    now: i64,
}

impl Take {
    pub fn check(&self) -> Result<Value> {
        let oracle = oracle_of(&self.offer.series_id)?;
        let Some(taker) = self.coins.first() else {
            bail!("A take needs at least one coin.");
        };
        let taken = check_prepared_take(&TakeCheck {
            offer: &self.offer,
            unsigned_transaction_hex: &self.transaction_hex,
            taker_public_key: &taker.public_key,
            lots: self.lots,
            coins: &locked(&self.coins)?,
            change_address: &self.change_address,
            oracle: &oracle,
            current_price: self.tick.check(&oracle, self.now)?.price,
            max_fee_bps: MAX_FEE_BPS,
            now_seconds: self.now,
        })?;
        let prompt = format!(
            "Open an OPTN Hedge contract: {} {} lots of {} for {} sats",
            optn_core::offer::taker_side(&self.offer.terms).as_str(),
            self.lots,
            self.offer.series_id,
            taken.taker_pays
        );
        let mut answer = to_sign(&Draft::of(taken.plan.unsigned, &self.coins), &prompt)?;
        answer["contractAddress"] = json!(taken.contract_address);
        Ok(answer)
    }
}

/// Sends the coins of an offer back to its owner.
pub fn cancel_offer(offer: &OnchainOffer) -> Result<Value> {
    let unsigned = build_offer_cancel(&offer.terms, &offer.coin())?;
    let prompt = format!(
        "Cancel OPTN Hedge offer; {} sats come back",
        unsigned.transaction.outputs[0].value
    );
    let draft = Draft {
        unsigned,
        signers: vec![(0, offer.terms.owner_pubkey.clone())],
        call: Some(CANCEL_CALL),
    };
    to_sign(&draft, &prompt)
}

// ---------------------------------------------------------------------------
// Orders of the auction

/// An order as its trader signs it.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewOrder {
    id: String,
    series_id: String,
    side: Side,
    lots: u64,
    limit_premium_bps: i32,
    trader_pubkey: String,
    funding_outpoints: Vec<String>,
}

/// Signs `digest` with the keys of `coins`, in a transaction nobody can mine:
/// that is all a wallet can sign with.
fn prove(digest: [u8; 32], coins: &[WalletCoin], prompt: &str) -> Result<Value> {
    let Some(identity) = coins.first() else {
        bail!("A proof needs at least one coin.");
    };
    let change = locking_bytecode_of_key(&identity.public_key)?;
    let proof = build_proof(&locked(coins)?, &digest, &change)?;
    to_sign(&Draft::of(proof, coins), prompt)
}

pub fn prove_order(order: NewOrder, coins: &[WalletCoin]) -> Result<Value> {
    let prompt = format!(
        "Sign OPTN Hedge order: {} {} lots of {}. This proof is never broadcast.",
        order.side.as_str(),
        order.lots,
        order.series_id
    );
    let order = Order {
        id: order.id,
        series_id: order.series_id,
        side: order.side,
        lots: order.lots,
        limit_premium_bps: order.limit_premium_bps,
        trader_pubkey: order.trader_pubkey,
        received_at_ms: 0,
        seq: 0,
        funding_outpoints: order.funding_outpoints,
        signature: String::new(),
    };
    prove(order_signing_digest(&order), coins, &prompt)
}

pub fn prove_cancel(order_id: &str, coins: &[WalletCoin]) -> Result<Value> {
    let prompt = format!("Cancel OPTN Hedge order {order_id}. This proof is never broadcast.");
    prove(cancel_signing_digest(order_id), coins, &prompt)
}

// ---------------------------------------------------------------------------
// Contracts that wait for coins

/// The most that `side` can end up paying for a contract with these terms.
pub fn direct_funds(terms: &DirectTerms, side: Side, price: i64) -> Result<i128> {
    Ok(terms.cost_limit(side, &oracle_in(&terms.unit_code)?, price))
}

/// What the trader agreed to.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", rename_all_fields = "camelCase")]
enum Agreement {
    /// An order of the auction.
    Order {
        series_id: String,
        lots: i64,
        limit_premium_bps: i64,
    },
    /// An offer with free terms, their own or that of somebody else.
    Offer(DirectTerms),
}

/// A contract that waits for coins of this wallet.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Matched {
    contract: Contract,
    side: Side,
    agreed: Agreement,
    /// Those for the contract that are still there, one of the trader's key first.
    coins: Vec<WalletCoin>,
    change_address: String,
    tick: Tick,
    now: i64,
}

impl Matched {
    /// The contract, once it is the one that the trader agreed to.
    fn check(&self) -> Result<AgreedContract> {
        let Some(identity) = self.coins.first() else {
            bail!("The contract needs at least one coin.");
        };
        let (contract, public_key) = (&self.contract, &identity.public_key);
        match &self.agreed {
            Agreement::Order {
                series_id,
                lots,
                limit_premium_bps,
            } => {
                let order = OwnOrder {
                    series_id,
                    side: self.side,
                    public_key,
                    lots: *lots,
                    limit_premium_bps: *limit_premium_bps,
                };
                let oracle = oracle_of(series_id)?;
                let price = self.tick.check(&oracle, self.now)?.price;
                check_matched_contract(contract, &order, &oracle, price, self.now)
            }
            Agreement::Offer(terms) => {
                let oracle = oracle_with(&contract.oracle_public_key)?;
                let price = self.tick.check(&oracle, self.now)?.price;
                let side = self.side;
                check_direct_contract(contract, terms, side, public_key, &oracle, price, self.now)
            }
        }
    }

    /// Names the coins for the contract.
    pub fn commit(&self) -> Result<Value> {
        self.check()?;
        let digest = funding_inputs_signing_digest(
            &self.contract.contract_address,
            self.side,
            &outpoints(&self.coins),
            &self.change_address,
        );
        let prompt = format!(
            "Commit coins to fund OPTN Hedge contract ({}). This proof is never broadcast.",
            self.side.as_str()
        );
        prove(digest, &self.coins, &prompt)
    }

    /// Checks the transaction that funds the contract. The server built it from
    /// the coins of both sides.
    pub fn fund(&self) -> Result<Value> {
        let session = self.contract.funding_session.as_ref();
        let Some((session, prepared)) =
            session.and_then(|session| Some((session, session.unsigned_transaction_hex.as_ref()?)))
        else {
            bail!("The funding transaction is not ready yet.");
        };
        let agreed = self.check()?;
        let own = locked(&self.coins)?;
        let coins = OwnCoins {
            coins: &own,
            change_address: &self.change_address,
        };
        let checked = check_prepared_funding(&self.contract, prepared, &agreed, &coins)?;
        // What the coins of the other side hold is what the server says. If that
        // is wrong the signature is worth nothing.
        let parties = [&session.short, &session.long].into_iter().flatten();
        let mut known: Vec<Coin> = parties
            .flat_map(|party| &party.inputs)
            .map(|input| Coin {
                txid: input.txid.clone(),
                vout: input.vout,
                satoshis: input.satoshis,
                locking_bytecode: hex::decode(&input.locking_bytecode_hex).unwrap_or_default(),
            })
            .collect();
        known.splice(0..0, own);
        let sources = checked.transaction.inputs.iter().map(|input| {
            let outpoint = input.outpoint();
            let Some(coin) = known.iter().find(|coin| coin.outpoint() == outpoint) else {
                bail!("The server does not say what {outpoint} holds.");
            };
            TxOutput::new(coin.satoshis, coin.locking_bytecode.clone())
        });
        let sources = sources.collect::<Result<_>>()?;
        let scaling = oracle_with(&self.contract.oracle_public_key)?.attestation_scaling;
        let prompt = format!(
            "Fund OPTN Hedge contract: {} {} {} for {} sats",
            self.side.as_str(),
            self.contract.nominal_units / scaling as f64,
            self.contract.unit_code,
            checked.pays
        );
        let unsigned = Unsigned {
            transaction: checked.transaction,
            sources,
        };
        to_sign(&Draft::of(unsigned, &self.coins), &prompt)
    }
}

// ---------------------------------------------------------------------------
// Early close

/// The price of `tick`, for closing a contract that settles on this oracle.
pub fn signed_price(oracle_public_key: &str, tick: &Tick, now: i64) -> Result<i64> {
    Ok(tick.check(&oracle_with(oracle_public_key)?, now)?.price)
}

/// What closing `contract` early pays each side, and the transaction for the
/// wallet of `side`.
pub fn close_contract(
    contract: &Contract,
    kind: MutualCloseKind,
    settlement_price: Option<i64>,
    side: Side,
) -> Result<Value> {
    let plan = plan_mutual_close(contract, kind, settlement_price)?;
    Ok(json!({
        "request": plan.wallet_requests.get(side),
        "signers": [(0, contract.public_key(side))],
        "minerFee": plan.unsigned.miner_fee().to_string(),
        "payouts": {
            "short": plan.payouts.short.to_string(),
            "long": plan.payouts.long.to_string(),
        },
    }))
}
