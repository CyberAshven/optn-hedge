// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! The on-chain offer book. It reads offers from the chain, matches crossing
//! ones and builds the transactions to post, take and cancel them. It holds no
//! keys and no coins: the covenant decides what is allowed, so anybody can run
//! the same thing next to it.

use crate::app::App;
use crate::chain::Chain;
use crate::funding::MAX_FUNDING_OUTPOINTS;
use crate::orderbook::signed_price;
use crate::records::{Absence, PendingSpend, PreviousCoin, StoredOffer};
use crate::store::Changes;
use crate::watcher::{moved_to_coin, other_coin};
use optn_core::address::{locking_bytecode_to_address, p2pkh_address};
use optn_core::anyhedge::{fee_records, NewContract};
use optn_core::checks::OFFER_HAS_CHANGED;
use optn_core::fees::{split_fee, total_fee, FeeBasis, FeeOutput};
use optn_core::funding::check_funding;
use optn_core::offer::{
    build_fill, build_offer_cancel, build_offer_funding, build_offer_refund, decode_announcement,
    decode_offer_spend, fixed_cost_satoshis, hedge_amounts, legs_for_take, taker_side, Coin,
    FillLeg, FillPlan, FillRequest, OfferShape, OfferSpend, OfferTerms, Party, CANCEL_CALL,
};
use optn_core::offer_series::{
    build_offer_terms, max_offer_window_seconds, offer_fee_bps, offer_shape_for_series,
    series_of_shape, OfferTermsRequest, OnchainOffer, OnchainOfferFill, OnchainOfferStatus,
    PrepareOfferRequest, PreparedOffer, PreparedOfferSpend, TakeOfferRequest,
};
use optn_core::oracle::{parse_price_message, Oracle, SignedPrice};
use optn_core::script::p2sh32_locking_bytecode;
use optn_core::series::{parse_series_id, shape_of};
use optn_core::tx::{parse_txid, Transaction, TxOutput};
use optn_core::types::{Contract, ContractStatus, PriceTick, Side};
use optn_core::wallet_connect::sign_request;
use optn_core::{bail, Error, Result};
use optn_match::{clear_batch, BatchInput, BatchResult, Fill, Order};
use serde::Deserialize;
use serde_json::json;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

const DEFAULT_PRICE_RANGE_BPS: i64 = 300;
const DAY: i64 = 86_400;
/// A transaction the chain does not show for this long, at this many looks in a row, is gone.
const GONE_AFTER_MS: i64 = 10 * 60_000;
const GONE_AFTER_LOOKS: i64 = 5;
/// A dropped offer may still turn up, for example when a chain server was behind.
pub const LOOK_FOR_DROPPED_SECONDS: i64 = 7 * DAY;
/// An offer is listed while its price range comes within this factor of the current price.
const MAX_PRICE_DISTANCE: i64 = 2;
/// Engine runs per series and price that leave offers in for longer, before all strict ones are left out.
const MAX_CLEARING_RUNS: usize = 30;
/// Times one price is matched again after leaving out an offer that could not be filled.
const MAX_MATCH_ROUNDS: usize = 10;
pub const MAX_LISTED_OFFERS: usize = 2_000;
/// Serializes work on the book, so that two tasks never use one coin twice.
const BOOK: &str = "onchain-offers";

/// A new offer: its signed funding transaction, or the id of one already sent.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubmitOfferRequest {
    pub transaction_hex: Option<String>,
    pub txid: Option<String>,
}

impl SubmitOfferRequest {
    /// The transaction, and whether it still has to be sent.
    pub async fn transaction(self, chain: &Chain) -> Result<(Transaction, bool)> {
        let known_txid = self.txid.map(|txid| txid.trim().to_lowercase());
        let given_hex = self.transaction_hex.filter(|hex| !hex.trim().is_empty());
        let transaction = match (&given_hex, &known_txid) {
            (Some(hex), _) => Transaction::decode_hex(hex.trim())?,
            (None, Some(txid)) if parse_txid(txid).is_ok() => chain.transaction(txid).await?,
            _ => bail!("Send transactionHex or a 64-character txid."),
        };
        if known_txid.is_some_and(|known| known != transaction.txid()) {
            bail!("The transaction has another txid.");
        }
        Ok((transaction, given_hex.is_some()))
    }
}

/// Notes in a contract which offer it came from.
fn set_offer(contract: &mut Contract, offer: &OnchainOffer) {
    let id = Some(offer.id.clone());
    match offer.terms.side {
        Side::Short => contract.short_order_id = id,
        Side::Long => contract.long_order_id = id,
    }
}

/// The most attractive to a taker first, then the oldest.
fn priority(offer: &OnchainOffer) -> (i64, i64) {
    let limit = offer.terms.limit_premium_bps;
    match offer.terms.side {
        Side::Short => (-limit, offer.seq),
        Side::Long => (limit, offer.seq),
    }
}

/// Leaves out offers whose minimum fill is larger than every counterparty they
/// cross with. Leaving one out can strand another, so this repeats until none
/// is left to remove.
fn with_reachable_minimum(mut offers: Vec<Arc<StoredOffer>>) -> Vec<Arc<StoredOffer>> {
    loop {
        let mut kept = HashSet::new();
        for side in [Side::Short, Side::Long] {
            // In this order the counterparties a side crosses with only grow.
            let key = |offer: &StoredOffer| match side {
                Side::Short => offer.offer.terms.limit_premium_bps,
                Side::Long => -offer.offer.terms.limit_premium_bps,
            };
            let mut sorted: Vec<_> = offers.iter().collect();
            sorted.sort_by_key(|offer| key(offer));
            let (own, others): (Vec<_>, Vec<_>) = sorted
                .into_iter()
                .partition(|offer| offer.offer.terms.side == side);
            let mut others = others.into_iter().peekable();
            // The largest counterparty, and the largest of another owner:
            // nobody trades with themselves.
            let (mut largest, mut runner_up) = ((String::new(), 0), 0);
            for offer in own {
                while let Some(other) = others.next_if(|other| key(other) <= key(offer)) {
                    let (owner, lots) = (&other.offer.terms.owner_pubkey, other.offer.terms.lots);
                    if lots > largest.1 {
                        if *owner != largest.0 {
                            runner_up = largest.1;
                        }
                        largest = (owner.clone(), lots);
                    } else if *owner != largest.0 {
                        runner_up = runner_up.max(lots);
                    }
                }
                let terms = &offer.offer.terms;
                let available = if largest.0 == terms.owner_pubkey {
                    runner_up
                } else {
                    largest.1
                };
                if available >= terms.min_fill_lots.min(terms.lots) {
                    kept.insert(offer.offer.id.clone());
                }
            }
        }
        if kept.len() == offers.len() {
            return offers;
        }
        offers.retain(|offer| kept.contains(&offer.offer.id));
    }
}

fn engine_order(offer: &OnchainOffer) -> Order {
    Order {
        id: offer.id.clone(),
        series_id: offer.series_id.clone(),
        side: offer.terms.side,
        lots: offer.terms.lots as u64,
        limit_premium_bps: offer.terms.limit_premium_bps as i32,
        trader_pubkey: offer.terms.owner_pubkey.clone(),
        received_at_ms: offer.created_at_ms as u64,
        seq: offer.seq as u64,
        funding_outpoints: vec![format!("{}:{}", offer.txid, offer.vout)],
        // The engine only needs a word here; the coins themselves prove the offer.
        signature: "onchain".into(),
    }
}

/// Fills smaller than one side accepts, as (strict offer, counterparty).
fn too_small(result: &BatchResult, offers: &HashMap<&str, &OfferTerms>) -> Vec<(String, String)> {
    let mut left: HashMap<&str, i64> = offers.iter().map(|(id, t)| (*id, t.lots)).collect();
    let mut broken = Vec::new();
    for fill in &result.fills {
        let lots = fill.lots as i64;
        let (short, long) = (&fill.short_order_id, &fill.long_order_id);
        for (id, counterparty) in [(short, long), (long, short)] {
            let (Some(remaining), Some(terms)) =
                (left.get_mut(id.as_str()), offers.get(id.as_str()))
            else {
                continue;
            };
            if lots != *remaining && lots < terms.min_fill_lots {
                broken.push((id.clone(), counterparty.clone()));
            }
            *remaining -= lots;
        }
    }
    broken
}

/// Runs the matching engine and leaves offers out until no fill breaks a
/// minimum, so the fills are always a uniform-price clearing of the offers left
/// in. A strict offer first gets the chance to match without the counterparties
/// that are too small for it. If that does not fill it, it is left out itself
/// and the small ones come back, so neither can keep the other from matching.
fn clear_with_minimum_fills(
    series_id: &str,
    offers: &[Arc<StoredOffer>],
    tick: &PriceTick,
) -> Result<BatchResult> {
    let series = parse_series_id(series_id)?;
    let sequence = tick.price_sequence as u64;
    let clear = |candidates: &[Arc<StoredOffer>]| {
        let input = BatchInput {
            series_id: series.clone(),
            open_oracle_sequence: sequence - 1,
            clearing_oracle_sequence: sequence,
            clearing_oracle_timestamp: tick.message_timestamp as u64,
            clearing_oracle_message_hex: tick.raw_message_hex.clone(),
            previous_clearing_premium_bps: None,
            orders: candidates.iter().map(|o| engine_order(&o.offer)).collect(),
            cancels: Vec::new(),
        };
        clear_batch(&input).map_err(|error| Error::new(error.to_string()))
    };
    let terms: HashMap<&str, &OfferTerms> = offers
        .iter()
        .map(|offer| (offer.offer.id.as_str(), &offer.offer.terms))
        .collect();
    let mut strict_left_out: HashSet<String> = HashSet::new();
    // Strict offers that had smaller counterparties left out for them.
    let mut favoured: HashSet<String> = HashSet::new();
    let mut candidates = with_reachable_minimum(offers.to_vec());
    for _ in 0..MAX_CLEARING_RUNS {
        let result = clear(&candidates)?;
        let broken = too_small(&result, &terms);
        let (mut small, mut hopeless) = (HashSet::new(), HashSet::new());
        for (strict, counterparty) in &broken {
            let too_small =
                terms[counterparty.as_str()].lots < terms[strict.as_str()].min_fill_lots;
            if too_small {
                small.insert(counterparty.clone());
                favoured.insert(strict.clone());
            } else {
                hopeless.insert(strict.clone());
            }
        }
        if broken.is_empty() {
            let filled: HashSet<&String> = result
                .fills
                .iter()
                .flat_map(|fill| [&fill.short_order_id, &fill.long_order_id])
                .collect();
            let unfilled = favoured.iter().filter(|id| !filled.contains(id));
            hopeless.extend(unfilled.cloned());
            if hopeless.is_empty() {
                return Ok(result);
            }
        }
        if hopeless.is_empty() {
            candidates.retain(|offer| !small.contains(&offer.offer.id));
            continue;
        }
        strict_left_out.extend(hopeless);
        favoured.clear();
        let mut rest = offers.to_vec();
        rest.retain(|offer| !strict_left_out.contains(&offer.offer.id));
        candidates = with_reachable_minimum(rest);
    }
    // Without minimum fills nothing can break one, so this always ends.
    let mut easy = offers.to_vec();
    easy.retain(|offer| offer.offer.terms.min_fill_lots == 1);
    clear(&easy)
}

fn crossing(offers: &[Arc<StoredOffer>]) -> bool {
    let limits = |side| {
        let terms = offers.iter().map(|offer| &offer.offer.terms);
        terms
            .filter(move |terms| terms.side == side)
            .map(|terms| terms.limit_premium_bps)
    };
    let best = (limits(Side::Short).max(), limits(Side::Long).min());
    matches!(best, (Some(short), Some(long)) if short >= long)
}

impl App {
    // -- reads --------------------------------------------------------------

    /// Whether offers can be posted and taken here.
    pub fn has_onchain_offers(&self) -> bool {
        self.chain.is_some() && self.config.onchain_offers
    }

    /// Stands before everything that brings coins into an offer or takes it.
    /// Its owner always gets the coins back.
    fn check_switched_on(&self) -> Result<()> {
        if !self.config.onchain_offers {
            bail!("On-chain offers are switched off on this server.");
        }
        Ok(())
    }

    pub fn list_offers(
        &self,
        series_id: Option<&str>,
        status: OnchainOfferStatus,
        limit: usize,
    ) -> Vec<OnchainOffer> {
        let mut offers = self.store.offers();
        offers.retain(|stored| {
            stored.offer.status == status && series_id.is_none_or(|id| stored.offer.series_id == id)
        });
        // Offers nobody can take now come last, so they cannot crowd the others
        // out of a full list.
        offers.sort_by_key(|stored| (!self.can_be_taken_now(stored), priority(&stored.offer)));
        offers.truncate(limit.clamp(1, MAX_LISTED_OFFERS));
        offers.iter().map(|stored| stored.offer.clone()).collect()
    }

    pub fn can_be_taken_now(&self, stored: &StoredOffer) -> bool {
        let terms = &stored.offer.terms;
        let in_range = |tick: PriceTick| {
            (terms.min_start_price..=terms.max_start_price).contains(&tick.price_value)
        };
        self.config.onchain_offers
            && stored.absent.is_none()
            && terms.valid_until > self.now_seconds()
            && self
                .prices
                .tick(&terms.shape.oracle_public_key)
                .is_none_or(in_range)
    }

    pub fn offer(&self, id: &str) -> Result<OnchainOffer> {
        let stored = self.store.offer(id);
        stored
            .map(|stored| stored.offer.clone())
            .ok_or_else(|| Error::new(format!("Offer not found: {id}")))
    }

    fn open_offer(&self, id: &str) -> Result<OnchainOffer> {
        let offer = self.offer(id)?;
        if offer.status != OnchainOfferStatus::Open {
            bail!("Offer is {}.", offer.status.as_str());
        }
        Ok(offer)
    }

    // -- helpers ------------------------------------------------------------

    fn address_of(&self, locking_bytecode: &[u8]) -> Result<String> {
        locking_bytecode_to_address(self.config.network.prefix(), locking_bytecode)
    }

    fn oracle_of_offer(&self, terms: &OfferTerms) -> Result<&Oracle> {
        let oracle = self.prices.oracle(&terms.shape.oracle_public_key).ok();
        let units = &self.config.series_units;
        oracle
            .filter(|oracle| units.contains(&oracle.unit_code))
            .ok_or_else(|| Error::new("This offer uses an oracle that is not listed here."))
    }

    /// The series of an offer this book lists, or the reason why it does not.
    async fn check_listable(&self, terms: &OfferTerms, satoshis: i64) -> Result<String> {
        let oracle = self.oracle_of_offer(terms)?;
        let Some(series) = series_of_shape(&terms.shape, oracle) else {
            bail!("The offer terms match no listed series.");
        };
        self.check_lots(terms.lots, oracle)?;
        if terms.valid_until <= self.now_seconds() {
            bail!("The offer window has already ended.");
        }
        let longest = max_offer_window_seconds(&terms.shape, terms.side);
        if terms.refund_time - terms.valid_from > longest {
            bail!("An offer on this side of {series} may rest for at most {longest} seconds.");
        }
        let last_maturity = terms.valid_until + terms.shape.duration_in_seconds;
        if last_maturity > oracle.latest_safe_maturity() {
            bail!(
                "{series} could mature after the {} oracle's safe end date.",
                oracle.unit_code
            );
        }
        let required = terms.required_satoshis();
        if i128::from(satoshis) < required {
            bail!("The offer holds {satoshis} sats; {required} are needed to fill it at every accepted price.");
        }
        // An offer nobody can fill would only stand in the way of the others.
        let fixed_costs = fixed_cost_satoshis(terms.side);
        if terms.fixed_cost_satoshis < fixed_costs {
            bail!(
                "fixedCostSatoshis is {}; a fill needs {fixed_costs}.",
                terms.fixed_cost_satoshis
            );
        }
        let price = self.prices.latest_tick(oracle).await?.price_value;
        if terms.min_start_price > price * MAX_PRICE_DISTANCE
            || terms.max_start_price * MAX_PRICE_DISTANCE < price
        {
            bail!("The accepted price range is too far from the current price.");
        }
        Ok(series.to_string())
    }

    async fn funding_coins(&self, outpoints: &[String]) -> Result<Vec<Coin>> {
        if !(1..=MAX_FUNDING_OUTPOINTS).contains(&outpoints.len()) {
            bail!("fundingOutpoints must list 1-{MAX_FUNDING_OUTPOINTS} \"txid:vout\" entries.");
        }
        self.chain()?.coins(outpoints).await
    }

    /// Settlement fee of a fill, never more than the short offer's own terms allow.
    fn fill_fees(
        &self,
        shape: &OfferShape,
        start_price: i64,
        lots: i64,
        seed: &str,
        cap: Option<i128>,
    ) -> Result<Vec<TxOutput>> {
        let amounts = hedge_amounts(shape, start_price, lots);
        let basis = FeeBasis {
            nominal_units: (shape.nominal_units_per_lot * lots) as f64,
            start_price: start_price.into(),
            long_input: amounts.long_input,
            collateral: amounts.payout_sats,
            duration_seconds: shape.duration_in_seconds,
        };
        let fees = &self.config.fees;
        let total = total_fee(fees, &basis, self.prices.bch_usd());
        let total = cap.map_or(total, |cap| total.min(cap));
        split_fee(&fees.recipients, total, seed)
            .into_iter()
            .map(|fee| TxOutput::new(fee.satoshis, fee.locking_bytecode))
            .collect()
    }

    fn publish_offer(&self, stored: &StoredOffer) {
        self.publish(json!({"type": "onchain_offer_updated", "offer": stored.offer}));
    }

    fn save_offers(&self, offers: Vec<StoredOffer>) -> Result<()> {
        self.store.save(Changes {
            offers,
            ..Changes::default()
        })
    }

    // -- posting ------------------------------------------------------------

    /// Unsigned funding transaction of a new offer. Nothing is stored; the
    /// wallet decides.
    pub async fn prepare_offer(&self, request: PrepareOfferRequest) -> Result<PreparedOffer> {
        self.check_switched_on()?;
        let series = parse_series_id(&request.series_id)?;
        let oracle = self.series_oracle(series.oracle())?;
        self.check_lots(request.lots, oracle)?;
        let tick = self.fresh_tick(oracle).await?;
        let shape = offer_shape_for_series(&series, oracle);
        let longest = max_offer_window_seconds(&shape, request.side);
        let terms = build_offer_terms(&OfferTermsRequest {
            shape: &shape,
            side: request.side,
            owner_pubkey: &request.owner_pubkey,
            lots: request.lots,
            min_fill_lots: request.min_fill_lots,
            limit_premium_bps: request.limit_premium_bps,
            reference_price: tick.price_value,
            price_range_bps: request.price_range_bps.unwrap_or(DEFAULT_PRICE_RANGE_BPS),
            now_seconds: self.now_seconds(),
            valid_for_seconds: request.valid_for_seconds.unwrap_or(DAY.min(longest)),
            fee_bps: offer_fee_bps(&shape, &self.config.fees),
        })?;
        let change = self.locking_bytecode_of(&request.change_address)?;
        let coins = self.funding_coins(&request.funding_outpoints).await?;
        let plan = build_offer_funding(&terms, &coins, &change, None)?;
        self.check_listable(&terms, plan.satoshis).await?;
        let prompt = format!(
            "OPTN Hedge: post {series} {} offer, {} lots",
            request.side.as_str(),
            request.lots
        );
        Ok(PreparedOffer {
            address: self.address_of(&terms.locking_bytecode()?)?,
            satoshis: plan.satoshis,
            unsigned_transaction_hex: plan.unsigned.transaction.encode_hex(),
            wallet_connect_request: sign_request(&plan.unsigned, None, &prompt)?,
            terms,
        })
    }

    /// Lists an offer from its funding transaction. The terms come from the
    /// transaction, never from the caller.
    pub async fn submit_offer(&self, request: SubmitOfferRequest) -> Result<OnchainOffer> {
        self.check_switched_on()?;
        let _lock = self.locks.lock(BOOK).await;
        let chain = self.chain()?;
        let (transaction, is_new) = request.transaction(chain).await?;
        let txid = transaction.txid();
        let mut outputs = transaction.outputs.iter();
        let Some(terms) = outputs.find_map(|output| decode_announcement(&output.locking_field))
        else {
            bail!("The transaction announces no valid offer.");
        };
        let locking = terms.locking_bytecode()?;
        let mut outputs = transaction.outputs.iter();
        let Some(vout) = outputs.position(|output| output.locking_field == locking) else {
            bail!("No output of the transaction holds the announced offer.");
        };
        let id = format!("{txid}:{vout}");
        let existing = self.store.offer(&id);
        if let Some(known) = &existing {
            if known.offer.status != OnchainOfferStatus::Dropped {
                return Ok(known.offer.clone());
            }
        }
        let satoshis = i64::try_from(transaction.outputs[vout].value)
            .map_err(|_| Error::new("The offer output is too large."))?;
        let series_id = self.check_listable(&terms, satoshis).await?;
        if is_new {
            chain.broadcast(&transaction).await?;
        } else {
            let coins = chain.utxos(&locking).await?;
            if !coins
                .iter()
                .any(|coin| coin.txid == txid && coin.vout == vout as u32)
            {
                bail!("The offer coin is already spent.");
            }
        }
        if existing.is_some() {
            self.follow_coin(&id).await?;
            return self.offer(&id);
        }
        let stored = StoredOffer {
            offer: OnchainOffer {
                id,
                series_id,
                original_lots: terms.lots,
                terms,
                status: OnchainOfferStatus::Open,
                txid,
                vout: vout as u32,
                satoshis,
                address: self.address_of(&locking)?,
                seq: self.store.take_order_seq()?,
                created_at_ms: self.now_ms(),
                fills: Vec::new(),
                closed_txid: None,
            },
            pending_spends: Vec::new(),
            confirmed_txid: None,
            absent: None,
        };
        self.save_offers(vec![stored.clone()])?;
        self.publish_offer(&stored);
        Ok(stored.offer)
    }

    // -- taking and cancelling ----------------------------------------------

    /// Transaction that fills an offer with the caller's own coins at the
    /// offer's limit premium.
    pub async fn prepare_take(
        &self,
        id: &str,
        request: TakeOfferRequest,
    ) -> Result<PreparedOfferSpend> {
        self.check_switched_on()?;
        let offer = self.open_offer(id)?;
        let terms = &offer.terms;
        let oracle = self.oracle_of_offer(terms)?;
        let taker = Party::from_public_key(&request.taker_pubkey)?;
        if hex::encode(taker.public_key) == terms.owner_pubkey {
            bail!("This is your own offer; cancel it instead.");
        }
        self.check_lots(request.lots, oracle)?;
        let tick = self.fresh_tick(oracle).await?;
        self.guard
            .check(&oracle.unit_code, tick.human_price, self.now_ms())
            .map_err(|reason| Error::new(format!("New contracts are paused: {reason}.")))?;
        // The owner can put any `valid_from` in the terms, so this also goes by
        // when the offer showed up here. Otherwise whoever sees the market move
        // first could post an offer and have it taken at the price before the move.
        if tick.message_timestamp < terms.valid_from
            || tick.message_timestamp * 1_000 <= offer.created_at_ms
        {
            bail!("This offer is newer than the latest signed price. Try again in about a minute.");
        }
        let start = signed_price(&tick);
        let message = parse_price_message(&start.message_hex)?;
        if let Some(reason) = terms.fill_rejection(&message, request.lots, offer.satoshis) {
            bail!("The offer cannot be filled now: {reason}.");
        }
        let change = self.locking_bytecode_of(&request.change_address)?;
        let coins = self.funding_coins(&request.funding_outpoints).await?;
        let offer_coin = offer.coin();
        let (short, long) = legs_for_take(
            terms,
            &offer_coin,
            FillLeg::Coins {
                party: taker,
                coins: &coins,
                change_locking_bytecode: change,
            },
        );
        let cap = (terms.side == Side::Short)
            .then(|| terms.fee_allowance(tick.price_value, request.lots));
        let seed = format!("{}:{}", offer.txid, offer.vout);
        let plan = build_fill(FillRequest {
            shape: &terms.shape,
            short,
            long,
            start: &start,
            lots: request.lots,
            premium_bps: terms.limit_premium_bps,
            fee_outputs: self.fill_fees(
                &terms.shape,
                tick.price_value,
                request.lots,
                &seed,
                cap,
            )?,
        })?;
        let contract_address = self.address_of_fill(&plan)?;
        if self.is_contract_paid_for(&contract_address) {
            bail!(
                "You already opened this same contract at this price. Try again in about a minute."
            );
        }
        let side = taker_side(terms);
        let prompt = format!(
            "OPTN Hedge: take {} lots of {} ({} side)",
            request.lots,
            offer.series_id,
            side.as_str()
        );
        Ok(PreparedOfferSpend {
            offer_id: offer.id,
            unsigned_transaction_hex: plan.unsigned.transaction.encode_hex(),
            wallet_connect_request: sign_request(&plan.unsigned, None, &prompt)?,
            taker_pays_satoshis: Some(plan.pays(side) as i64),
            contract_address: Some(contract_address),
            start_price: Some(tick.price_value),
        })
    }

    fn address_of_fill(&self, plan: &FillPlan) -> Result<String> {
        self.address_of(&p2sh32_locking_bytecode(&plan.hedge_script))
    }

    /// Transaction that returns the coins; only the owner's signature completes it.
    pub fn prepare_cancel(&self, id: &str) -> Result<PreparedOfferSpend> {
        let offer = self.open_offer(id)?;
        let unsigned = build_offer_cancel(&offer.terms, &offer.coin())?;
        let prompt = format!(
            "OPTN Hedge: cancel {} offer; {} sats come back",
            offer.series_id, unsigned.transaction.outputs[0].value
        );
        Ok(PreparedOfferSpend {
            offer_id: offer.id,
            unsigned_transaction_hex: unsigned.transaction.encode_hex(),
            wallet_connect_request: sign_request(&unsigned, Some(&CANCEL_CALL), &prompt)?,
            taker_pays_satoshis: None,
            contract_address: None,
            start_price: None,
        })
    }

    /// Sends a signed take or cancel and updates the book. Whether the covenant
    /// allows it is for the network to say.
    pub async fn submit_offer_spend(&self, id: &str, signed_hex: &str) -> Result<OnchainOffer> {
        let _lock = self.locks.lock(BOOK).await;
        let offer = self.open_offer(id)?;
        let transaction = Transaction::decode_hex(signed_hex.trim())?;
        let coin = format!("{}:{}", offer.txid, offer.vout);
        let mut inputs = transaction.inputs.iter();
        let Some(input) = inputs.find(|input| input.outpoint() == coin) else {
            bail!("{OFFER_HAS_CHANGED}");
        };
        if let OfferSpend::Fill { start, .. } = decode_offer_spend(&input.unlocking_bytecode)? {
            self.check_switched_on()?;
            self.check_fill_price(&offer.terms, &start)?;
        }
        self.chain()?.broadcast(&transaction).await?;
        self.record_spends(&transaction, None).await?;
        self.offer(id)
    }

    fn check_fill_price(&self, terms: &OfferTerms, start: &SignedPrice) -> Result<()> {
        let Some(latest) = self.prices.tick(&terms.shape.oracle_public_key) else {
            bail!("No oracle price available to check the fill against.");
        };
        let price = parse_price_message(&start.message_hex)?.price;
        let moved = (i128::from(price) - i128::from(latest.price_value)).abs() * 10_000;
        let limit = i128::from(self.config.funding_max_price_move_bps);
        if moved > limit * i128::from(latest.price_value) {
            bail!("The price moved since this transaction was prepared; prepare it again.");
        }
        Ok(())
    }

    // -- following the chain ------------------------------------------------

    /// Applies a transaction to every open offer it spends: fills (whole or
    /// partial), cancels and refunds, whoever built it. A fill also records its
    /// contract, which is then settled like any other. The caller holds the
    /// lock of the offer book.
    async fn record_spends(
        &self,
        transaction: &Transaction,
        premium_bps: Option<i64>,
    ) -> Result<()> {
        let offers = self.store.offers();
        let open: HashMap<String, &StoredOffer> = offers
            .iter()
            .filter(|stored| stored.offer.status == OnchainOfferStatus::Open)
            .map(|stored| {
                (
                    format!("{}:{}", stored.offer.txid, stored.offer.vout),
                    &**stored,
                )
            })
            .collect();
        let mut spends = Vec::new();
        for input in &transaction.inputs {
            if let Some(stored) = open.get(&input.outpoint()) {
                spends.push((*stored, decode_offer_spend(&input.unlocking_bytecode)?));
            }
        }
        let is_fill = |(_, spend): &(_, OfferSpend)| matches!(spend, OfferSpend::Fill { .. });
        // A fill's first output is its contract.
        let contract_address = match spends.iter().any(is_fill) {
            true => self.address_of(&transaction.outputs[0].locking_field)?,
            false => String::new(),
        };
        let _contract_lock = self.locks.lock(&contract_address).await;
        let _book = self.book.lock().unwrap();
        let (txid, now) = (transaction.txid(), self.now_ms());
        let mut contract: Option<Contract> = None;
        let mut updates = Vec::new();
        for (stored, spend) in spends {
            let mut updated = stored.clone();
            let offer = &mut updated.offer;
            let mut pending = PendingSpend {
                txid: txid.clone(),
                seen_at_ms: now,
                absent: None,
                contract_address: None,
                previous: PreviousCoin {
                    lots: offer.terms.lots,
                    txid: offer.txid.clone(),
                    vout: offer.vout,
                    satoshis: offer.satoshis,
                    address: offer.address.clone(),
                },
            };
            let OfferSpend::Fill { lots, start, .. } = &spend else {
                offer.status = match spend {
                    OfferSpend::Cancel => OnchainOfferStatus::Cancelled,
                    _ => OnchainOfferStatus::Refunded,
                };
                offer.closed_txid = Some(txid.clone());
                updated.pending_spends.push(pending);
                updates.push(updated);
                continue;
            };
            let premium_bps = premium_bps.unwrap_or(offer.terms.limit_premium_bps);
            if contract.is_none() {
                let made = self.contract_of_fill_tx(
                    offer,
                    &spend,
                    transaction,
                    &contract_address,
                    premium_bps,
                );
                contract = made
                    .inspect_err(|error| {
                        eprintln!(
                            "Fill of offer {} created {contract_address}, which could not be recorded: {error}",
                            offer.id
                        );
                    })
                    .ok();
            }
            if let Some(contract) = &mut contract {
                set_offer(contract, offer);
            }
            offer.fills.push(OnchainOfferFill {
                txid: txid.clone(),
                contract_address: contract_address.clone(),
                lots: *lots,
                start_price: parse_price_message(&start.message_hex)?.price,
                premium_bps,
                filled_at_ms: now,
            });
            offer.terms.lots -= lots;
            pending.contract_address = Some(contract_address.clone());
            if offer.terms.lots == 0 {
                offer.status = OnchainOfferStatus::Filled;
                offer.closed_txid = Some(txid.clone());
            } else {
                // The covenant fixes where the rest of the offer goes.
                let vout = match offer.terms.side {
                    Side::Short => 1,
                    Side::Long => 2,
                };
                let Some(rest) = transaction.outputs.get(vout) else {
                    bail!("The fill {txid} leaves no output for the rest of the offer.");
                };
                offer.txid = txid.clone();
                offer.vout = vout as u32;
                offer.satoshis = rest.value as i64;
                offer.address = self.address_of(&rest.locking_field)?;
            }
            updated.pending_spends.push(pending);
            updates.push(updated);
        }
        if updates.is_empty() {
            return Ok(());
        }
        self.store.save(Changes {
            offers: updates.clone(),
            contracts: contract.iter().cloned().collect(),
            ..Changes::default()
        })?;
        for stored in &updates {
            self.publish_offer(stored);
        }
        if let Some(contract) = contract {
            self.publish(json!({"type": "contract_created", "contract": contract}));
        }
        Ok(())
    }

    /// Records the contracts of earlier fills that could not be recorded at the
    /// time. Both sides have money in them, so this is tried until it works. The
    /// caller holds the lock of the offer book.
    async fn record_missing_contracts(&self, offer: &OnchainOffer) -> Result<()> {
        for fill in &offer.fills {
            let address = &fill.contract_address;
            let _lock = self.locks.lock(address).await;
            if self.store.contract(address).is_some() {
                continue;
            }
            let transaction = self.chain()?.transaction(&fill.txid).await?;
            // The covenant fixes which input an offer is.
            let input = match offer.terms.side {
                Side::Short => transaction.inputs.first(),
                Side::Long => transaction.inputs.get(1),
            };
            let Some(input) = input else {
                bail!("{} is no fill.", fill.txid);
            };
            let spend = decode_offer_spend(&input.unlocking_bytecode)?;
            let mut contract =
                self.contract_of_fill_tx(offer, &spend, &transaction, address, fill.premium_bps)?;
            set_offer(&mut contract, offer);
            self.store.save_contract(contract.clone())?;
            self.publish(json!({"type": "contract_created", "contract": contract}));
        }
        Ok(())
    }

    /// The contract record of a fill that is on the network. Whoever built the
    /// fill chose the counterparty and the outputs the covenant leaves free, so
    /// nothing about those may keep the contract from being recorded.
    fn contract_of_fill_tx(
        &self,
        offer: &OnchainOffer,
        spend: &OfferSpend,
        transaction: &Transaction,
        contract_address: &str,
        premium_bps: i64,
    ) -> Result<Contract> {
        let OfferSpend::Fill {
            lots,
            start,
            counterparty,
        } = spend
        else {
            bail!("the offer was not filled");
        };
        let txid = transaction.txid();
        if self.is_contract_paid_for(contract_address) {
            let known = self.contract(contract_address)?;
            let mut earlier = known.earlier_settlements.iter().flatten();
            let is_new = known.status == ContractStatus::Settled
                && known.funding_tx_id.as_ref() != Some(&txid)
                && !earlier.any(|settlement| settlement.funding_tx_id == txid);
            return Ok(if is_new {
                moved_to_coin(known, txid, 0)
            } else {
                known
            });
        }
        let terms = &offer.terms;
        // Also when no new offers in this currency are listed any more.
        let oracle = self.prices.oracle(&terms.shape.oracle_public_key)?;
        let shape = shape_of(parse_series_id(&offer.series_id)?.product());
        let message = parse_price_message(&start.message_hex)?;
        let owner = Party::from_public_key(&terms.owner_pubkey)?;
        let (short, long) = match terms.side {
            Side::Short => (&owner, counterparty),
            Side::Long => (counterparty, &owner),
        };
        let address =
            |party: &Party| p2pkh_address(self.config.network.prefix(), &party.public_key_hash);
        let at_start = hedge_amounts(&terms.shape, message.price, *lots).sats_at_start;
        let compiled = self.new_contract(NewContract {
            offer_id: offer.id.clone(),
            unit_code: oracle.unit_code.clone(),
            oracle_public_key: oracle.public_key.clone(),
            attestation_scaling: oracle.attestation_scaling,
            mode: shape.mode,
            maker_side: Side::Long,
            short_payout_address: address(short),
            long_payout_address: address(long),
            short_public_key: hex::encode(short.public_key),
            long_public_key: hex::encode(long.public_key),
            enable_mutual_redemption: true,
            nominal_units: (terms.shape.nominal_units_per_lot * lots) as f64,
            start: start.clone(),
            maturity_timestamp: message.timestamp + terms.shape.duration_in_seconds,
            low_multiplier: shape.low_multiplier,
            high_multiplier: shape.high_multiplier,
            maker_premium_bps: premium_bps,
            premium_satoshis: Some((at_start * i128::from(premium_bps) / 10_000) as i64),
            bch_usd_price: self.prices.bch_usd(),
        })?;
        if compiled.contract_address != contract_address {
            bail!("it compiles to {}", compiled.contract_address);
        }
        // The covenant fixed the contract output. Fee outputs are up to whoever
        // built the fill, so the record lists the ones that are there.
        let paid = |recipient: &optn_core::fees::Recipient| {
            let mut outputs = transaction.outputs.iter();
            let output = outputs.find(|o| o.locking_field == recipient.locking_bytecode)?;
            Some(FeeOutput {
                address: recipient.address.clone(),
                locking_bytecode: recipient.locking_bytecode.clone(),
                satoshis: output.sats(),
            })
        };
        let fees = fee_records(self.config.fees.recipients.iter().filter_map(paid))?;
        let contract = Contract {
            total_dev_fee_satoshis: fees.iter().map(|fee| fee.satoshis).sum(),
            dev_fee_outputs: fees,
            series_id: Some(offer.series_id.clone()),
            premium_bps: Some(premium_bps),
            ..compiled
        };
        let vout = check_funding(transaction, &contract)?;
        Ok(Contract {
            status: ContractStatus::Funded,
            funding_tx_id: Some(txid),
            funding_output_index: Some(vout),
            funding_satoshis: Some(transaction.outputs[vout as usize].value as i64),
            funding_height: Some(0),
            funding_verified_at_ms: Some(self.now_ms()),
            ..contract
        })
    }

    /// Brings every open or recently spent offer in line with the chain. Takes
    /// the lock once per offer, so posting, taking and matching do not wait for
    /// the whole book.
    pub async fn refresh_offers(&self) {
        let look_until = self.now_seconds() - LOOK_FOR_DROPPED_SECONDS;
        for stored in self.store.offers() {
            let offer = &stored.offer;
            let mut fills = offer.fills.iter();
            if fills.any(|fill| self.store.contract(&fill.contract_address).is_none()) {
                let _lock = self.locks.lock(BOOK).await;
                if let Err(error) = self.record_missing_contracts(offer).await {
                    eprintln!("A contract of offer {} is not recorded: {error}", offer.id);
                }
            }
            let dropped = offer.status == OnchainOfferStatus::Dropped;
            let watched = offer.status == OnchainOfferStatus::Open
                || !stored.pending_spends.is_empty()
                || (dropped && offer.terms.refund_time > look_until);
            if !watched {
                continue;
            }
            let _lock = self.locks.lock(BOOK).await;
            let followed = match self.settle_pending_spends(&offer.id).await {
                Ok(()) => self.follow_coin(&offer.id).await,
                failed => failed,
            };
            if let Err(error) = followed {
                eprintln!("Offer {} skipped: {error}", offer.id);
            }
        }
    }

    pub fn absence(&self, previous: Option<&Absence>) -> Absence {
        Absence {
            since_ms: previous.map_or(self.now_ms(), |absence| absence.since_ms),
            looks: previous.map_or(0, |absence| absence.looks) + 1,
        }
    }

    /// One empty answer proves nothing: a chain server may be restarting,
    /// behind, or a different one than before.
    pub fn is_gone(&self, absence: &Absence) -> bool {
        absence.looks >= GONE_AFTER_LOOKS && self.now_ms() - absence.since_ms >= GONE_AFTER_MS
    }

    /// Forgets confirmed spends; undoes a spend that vanished before it
    /// confirmed. The caller holds the lock of the offer book.
    async fn settle_pending_spends(&self, id: &str) -> Result<()> {
        let Some(stored) = self.store.offer(id) else {
            return Ok(());
        };
        let mut updated = (*stored).clone();
        while let Some(pending) = updated.pending_spends.first() {
            let locking = self.locking_bytecode_of(&pending.previous.address)?;
            let history = self.chain()?.history(&locking).await?;
            let entry = history.iter().find(|item| item.txid == pending.txid);
            if entry.is_some_and(|entry| entry.height > 0) {
                updated.confirmed_txid = Some(pending.txid.clone());
                updated.pending_spends.remove(0);
                continue;
            }
            let absent = match entry {
                Some(_) => None,
                None => Some(self.absence(pending.absent.as_ref())),
            };
            if absent.as_ref().is_some_and(|absent| self.is_gone(absent)) {
                return self.undo_spends(updated).await;
            }
            updated.pending_spends[0].absent = absent;
            break;
        }
        if updated != *stored {
            self.save_offers(vec![updated])?;
        }
        Ok(())
    }

    /// Puts an offer back on the coin it had before its first pending spend,
    /// which the network lost, and voids the contracts of the lost fills.
    async fn undo_spends(&self, mut stored: StoredOffer) -> Result<()> {
        let lost = std::mem::take(&mut stored.pending_spends);
        let lost_txids: HashSet<&String> = lost.iter().map(|spend| &spend.txid).collect();
        let Some(PreviousCoin {
            lots,
            txid,
            vout,
            satoshis,
            address,
        }) = lost.first().map(|spend| spend.previous.clone())
        else {
            return Ok(());
        };
        let offer = &mut stored.offer;
        offer.fills.retain(|fill| !lost_txids.contains(&fill.txid));
        offer.terms.lots = lots;
        (offer.txid, offer.vout) = (txid, vout);
        (offer.satoshis, offer.address) = (satoshis, address);
        offer.status = OnchainOfferStatus::Open;
        offer.closed_txid = None;

        let addresses: BTreeSet<&String> = lost
            .iter()
            .filter_map(|spend| spend.contract_address.as_ref())
            .collect();
        let (mut locks, mut contracts) = (Vec::new(), Vec::new());
        for address in addresses {
            locks.push(self.locks.lock(address).await);
            let Ok(contract) = self.contract(address) else {
                continue;
            };
            let funding = contract.funding_tx_id.as_ref();
            if contract.status != ContractStatus::Funded
                || !funding.is_some_and(|txid| lost_txids.contains(txid))
            {
                continue;
            }
            contracts.push(match other_coin(self.chain()?, &contract).await? {
                Some((txid, vout)) => moved_to_coin(contract, txid, vout),
                None => Contract {
                    status: ContractStatus::Voided,
                    funding_issue: Some(
                        "The funding transaction was replaced before it confirmed.".into(),
                    ),
                    ..contract
                },
            });
        }
        self.store.save(Changes {
            offers: vec![stored.clone()],
            contracts: contracts.clone(),
            ..Changes::default()
        })?;
        self.publish_offer(&stored);
        for contract in contracts {
            self.publish(json!({"type": "contract_updated", "contract": contract}));
        }
        Ok(())
    }

    /// Finds out how an open offer's coin was spent, if it was. A dropped offer
    /// that shows up again reopens. The caller holds the lock of the offer book.
    async fn follow_coin(&self, id: &str) -> Result<()> {
        let Some(stored) = self.store.offer(id) else {
            return Ok(());
        };
        let offer = &stored.offer;
        let is_dropped = offer.status == OnchainOfferStatus::Dropped;
        if offer.status != OnchainOfferStatus::Open && !is_dropped {
            return Ok(());
        }
        let save = |updated: StoredOffer| {
            if updated == *stored {
                return Ok(());
            }
            self.save_offers(vec![updated.clone()])?;
            if updated.offer.status != offer.status {
                self.publish_offer(&updated);
            }
            Ok(())
        };
        let mut here = (*stored).clone();
        here.offer.status = OnchainOfferStatus::Open;
        here.absent = None;

        let chain = self.chain()?;
        let locking = self.locking_bytecode_of(&offer.address)?;
        let coins = chain.utxos(&locking).await?;
        let own = |coin: &&crate::chain::Utxo| coin.txid == offer.txid && coin.vout == offer.vout;
        if let Some(coin) = coins.iter().find(own) {
            if coin.height > 0 {
                here.confirmed_txid = Some(offer.txid.clone());
            }
            return save(here);
        }
        let outpoint = format!("{}:{}", offer.txid, offer.vout);
        let history = chain.history(&locking).await?;
        for item in history.iter().filter(|item| item.txid != offer.txid) {
            let transaction = chain.transaction(&item.txid).await?;
            let spends = transaction.inputs.iter().any(|i| i.outpoint() == outpoint);
            if spends && chain.has(&item.txid).await? {
                save(here)?;
                return self.record_spends(&transaction, None).await;
            }
        }
        if history.iter().any(|item| item.txid == offer.txid) {
            return save(here);
        }
        let cannot_vanish = stored.confirmed_txid.as_ref() == Some(&offer.txid);
        if is_dropped || cannot_vanish || !stored.pending_spends.is_empty() {
            return Ok(());
        }
        let mut updated = (*stored).clone();
        let absent = self.absence(stored.absent.as_ref());
        if self.is_gone(&absent) {
            updated.offer.status = OnchainOfferStatus::Dropped;
            updated.absent = None;
        } else {
            updated.absent = Some(absent);
        }
        save(updated)
    }

    /// Sends expired offers home. The covenant lets anyone do it and fixes the
    /// destination. Returns how many were sent.
    pub async fn refund_expired_offers(&self) -> Result<usize> {
        let is_expired = |offer: &OnchainOffer| {
            offer.status == OnchainOfferStatus::Open
                && offer.terms.refund_time <= self.now_seconds()
        };
        let mut expired = self.store.offers();
        expired.retain(|stored| is_expired(&stored.offer));
        if expired.is_empty() {
            return Ok(0);
        }
        let clock = self.chain()?.tip().await?.median_time_past;
        let mut refunded = 0;
        for stored in expired {
            // A locktime is final once the median time past is above it.
            if clock <= stored.offer.terms.refund_time {
                continue;
            }
            let id = &stored.offer.id;
            let _lock = self.locks.lock(BOOK).await;
            let Some(offer) = self.offer(id).ok().filter(is_expired) else {
                continue;
            };
            match self.refund_offer(&offer).await {
                Ok(()) => refunded += 1,
                Err(error) => eprintln!("Refund of offer {id} failed: {error}"),
            }
        }
        Ok(refunded)
    }

    async fn refund_offer(&self, offer: &OnchainOffer) -> Result<()> {
        let refund = build_offer_refund(&offer.terms, &offer.coin())?;
        self.chain()?.broadcast(&refund.transaction).await?;
        self.record_spends(&refund.transaction, None).await
    }

    // -- matching -----------------------------------------------------------

    /// Matches crossing offers in every series at the latest price. Returns the
    /// number of contracts created.
    pub async fn match_offers(&self) -> usize {
        if !self.config.onchain_offers {
            return 0;
        }
        let _lock = self.locks.lock(BOOK).await;
        let offers = self.store.offers();
        let series: BTreeSet<&String> = offers
            .iter()
            .filter(|stored| stored.offer.status == OnchainOfferStatus::Open)
            .map(|stored| &stored.offer.series_id)
            .collect();
        let mut created = 0;
        for id in series {
            match self.match_series(id).await {
                Ok(count) => created += count,
                Err(error) => eprintln!("On-chain matching for {id} failed: {error}"),
            }
        }
        created
    }

    async fn match_series(&self, series_id: &str) -> Result<usize> {
        let oracle = self.series_oracle(parse_series_id(series_id)?.oracle())?;
        let Some(tick) = self.prices.tick(&oracle.public_key) else {
            return Ok(0);
        };
        let start = parse_price_message(&tick.raw_message_hex)?;
        // An offer that turns out not to be fillable is left out and the rest is
        // cleared again, so that one bad offer never stops the others.
        let mut left_out: HashSet<String> = HashSet::new();
        let mut created = 0;
        for _ in 0..MAX_MATCH_ROUNDS {
            let mut offers = self.store.offers();
            // Offers wait for the first price signed after they were posted,
            // like every order in a batch.
            offers.retain(|stored| {
                let offer = &stored.offer;
                offer.status == OnchainOfferStatus::Open
                    && stored.absent.is_none()
                    && offer.series_id == series_id
                    && offer.created_at_ms < start.timestamp * 1_000
                    && !left_out.contains(&offer.id)
                    && offer
                        .terms
                        .fill_rejection(&start, offer.terms.lots, offer.satoshis)
                        .is_none()
            });
            if !crossing(&offers) {
                return Ok(created);
            }
            let verdict = self
                .guard
                .check(&oracle.unit_code, tick.human_price, self.now_ms());
            if let Err(reason) = verdict {
                eprintln!("{series_id} not matched: {reason}.");
                return Ok(created);
            }
            let result = clear_with_minimum_fills(series_id, &offers, &tick)?;
            let known = left_out.len();
            for fill in &result.fills {
                let failed = self.fill_pair(fill, &tick).await;
                if failed.is_empty() {
                    created += 1;
                }
                left_out.extend(failed);
            }
            if left_out.len() == known {
                return Ok(created);
            }
        }
        Ok(created)
    }

    /// Fills one short offer against one long offer. Returns the offers to leave
    /// out of this price when it fails.
    async fn fill_pair(&self, fill: &Fill, tick: &PriceTick) -> Vec<String> {
        let ids = [&fill.short_order_id, &fill.long_order_id];
        let (Ok(short), Ok(long)) = (self.open_offer(ids[0]), self.open_offer(ids[1])) else {
            return self.unusable(ids);
        };
        let plan = self.plan_pair(&short, &long, fill, tick);
        let sent = match plan {
            Err(error) => {
                eprintln!(
                    "Fill of {} against {} failed: {}",
                    ids[0], ids[1], error.message
                );
                match error.side {
                    Some(Side::Short) => return vec![short.id],
                    Some(Side::Long) => return vec![long.id],
                    None => Err(error.message),
                }
            }
            // The same pair at the same price and size again: the next price
            // gives it a contract of its own.
            Ok(None) => return vec![long.id],
            Ok(Some(transaction)) => self.send_fill(&transaction, fill.premium_bps).await,
        };
        if let Err(error) = sent {
            eprintln!("Fill of {} against {} failed: {error}", ids[0], ids[1]);
            // Most likely one of the coins is gone. If so, the other offer can
            // still match in this round.
            for id in ids {
                let _ = self.follow_coin(id).await;
            }
            let unusable = self.unusable(ids);
            return if unusable.is_empty() {
                ids.map(String::clone).into()
            } else {
                unusable
            };
        }
        Vec::new()
    }

    /// The transaction of a fill; `None` when its contract exists already.
    fn plan_pair(
        &self,
        short: &OnchainOffer,
        long: &OnchainOffer,
        fill: &Fill,
        tick: &PriceTick,
    ) -> std::result::Result<Option<Transaction>, optn_core::offer::FillError> {
        let (lots, price) = (fill.lots as i64, tick.price_value);
        let (short_coin, long_coin) = (short.coin(), long.coin());
        let plan = build_fill(FillRequest {
            shape: &short.terms.shape,
            short: FillLeg::Offer {
                terms: &short.terms,
                coin: &short_coin,
            },
            long: FillLeg::Offer {
                terms: &long.terms,
                coin: &long_coin,
            },
            start: &signed_price(tick),
            lots,
            premium_bps: fill.premium_bps.into(),
            fee_outputs: self.fill_fees(
                &short.terms.shape,
                price,
                lots,
                &format!("{}:{}", short.txid, short.vout),
                Some(short.terms.fee_allowance(price, lots)),
            )?,
        })?;
        if self.is_contract_paid_for(&self.address_of_fill(&plan)?) {
            return Ok(None);
        }
        Ok(Some(plan.unsigned.transaction))
    }

    async fn send_fill(&self, transaction: &Transaction, premium_bps: i32) -> Result<()> {
        self.chain()?.broadcast(transaction).await?;
        self.record_spends(transaction, Some(premium_bps.into()))
            .await
    }

    /// Those of `ids` that are closed, or whose coin the chain does not show.
    fn unusable(&self, ids: [&String; 2]) -> Vec<String> {
        let usable = |id: &str| {
            self.store.offer(id).is_some_and(|stored| {
                stored.offer.status == OnchainOfferStatus::Open && stored.absent.is_none()
            })
        };
        let unusable = ids.into_iter().filter(|id| !usable(id));
        unusable.cloned().collect()
    }
}

#[cfg(test)]
#[path = "offers_tests.rs"]
mod tests;
