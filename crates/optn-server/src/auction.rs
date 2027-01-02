// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! The batch auction: signed orders per series, cleared together at one premium
//! when the oracle signs its next price. Everything needed to check a batch is
//! public, and `optn-match` gives the same result for anybody who runs it.

use crate::app::App;
use crate::funding::MAX_FUNDING_OUTPOINTS;
use crate::prices::OraclePrice;
use crate::proofs::Authorization;
use crate::records::{BatchRecord, FailedFill, OrderStatus, SeriesOrder, SeriesState};
use crate::store::Changes;
use optn_core::address::p2pkh_address;
use optn_core::anyhedge::NewContract;
use optn_core::crypto::{hash160, parse_public_key};
use optn_core::fees::{scheduled_fee, total_fee, FeeBasis};
use optn_core::number::round;
use optn_core::oracle::Oracle;
use optn_core::series::{
    list_series_ids, lots_to_nominal_units, parse_series_id, premium_satoshis, shape_of,
    tenor_seconds, SeriesId, LOT_CURRENCY_UNITS,
};
use optn_core::types::{Contract, ContractStatus, FundingSession, Mode, Side};
use optn_core::{bail, Error, Result, ANYHEDGE_DUST, SATS_PER_BCH};
use optn_match::{
    cancel_signing_digest, clear_batch, order_signing_digest, BatchInput, BatchResult, Fill,
    RejectReason,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, HashSet};

/// Unfunded contracts after which a key may place no more orders.
const MAX_FUNDING_DEFAULTS: i64 = 3;
pub const MAX_LISTED_ORDERS: usize = 2_000;
pub const MAX_LISTED_BATCHES: usize = 200;
/// A batch may clear on a price this old, so that funding starts near the market.
const MAX_CLEARING_PRICE_AGE_SECONDS: i64 = 300;
/// Oracle prices walked through per run.
const MAX_WINDOWS_PER_RUN: i64 = 50;
/// Coins an order must show beyond its collateral, for price moves until it clears.
const COLLATERAL_HEADROOM_BPS: i128 = 500;
const FUNDING_MINER_MARGIN: i128 = 3_000;
const LONG_SIDE_COSTS: i128 = ANYHEDGE_DUST + 2_000;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubmitOrderRequest {
    pub id: String,
    pub series_id: String,
    pub side: Side,
    pub lots: i64,
    pub limit_premium_bps: i64,
    pub trader_pubkey: String,
    pub funding_outpoints: Vec<String>,
    /// Over `order_signing_digest`, or a proof transaction.
    pub signature: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BookLevel {
    pub premium_bps: i32,
    pub lots: i64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SeriesSummary {
    pub id: String,
    pub unit_code: String,
    pub product: &'static str,
    pub tenor: &'static str,
    pub oracle_public_key: String,
    pub lot_currency_units: i64,
    pub short_levels: Vec<BookLevel>,
    pub long_levels: Vec<BookLevel>,
    pub last_clearing_premium_bps: Option<i32>,
    pub last_cleared_at_ms: Option<i64>,
}

fn is_order_id(id: &str) -> bool {
    let allowed = |byte: u8| byte.is_ascii_alphanumeric() || b"._:-".contains(&byte);
    (1..=128).contains(&id.len()) && id.bytes().all(allowed)
}

fn reason_text(reason: RejectReason) -> Option<String> {
    let text = serde_json::to_value(reason).ok()?;
    text.as_str().map(String::from)
}

/// Lots per premium, the best premium first.
fn levels(orders: &[&SeriesOrder], side: Side) -> Vec<BookLevel> {
    let mut lots = BTreeMap::new();
    for order in orders.iter().filter(|order| order.side == side) {
        *lots.entry(order.limit_premium_bps).or_insert(0) += order.remaining_lots;
    }
    let level = |(premium_bps, lots)| BookLevel { premium_bps, lots };
    match side {
        Side::Short => lots.into_iter().rev().map(level).collect(),
        Side::Long => lots.into_iter().map(level).collect(),
    }
}

/// Collateral of each side for `nominal_units` of a series: `(short, long)`.
fn collateral(series: &SeriesId, nominal_units: i64, start_price: i64) -> (i128, i128) {
    let shape = shape_of(series.product());
    let nominal = i128::from(nominal_units) * SATS_PER_BCH;
    let price_at = |multiplier: f64| (round(multiplier * start_price as f64) as i128).max(1);
    let at_start = nominal / i128::from(start_price);
    let at_high = match shape.mode {
        Mode::Hedge => 0,
        _ => nominal / price_at(shape.high_multiplier),
    };
    let at_low = nominal / price_at(shape.low_multiplier);
    (at_start - at_high, at_low - at_start)
}

/// What the fee of a contract depends on, with its collateral for each side: `(short, long)`.
fn fee_basis(series: &SeriesId, nominal_units: i64, start_price: i64) -> (FeeBasis, (i128, i128)) {
    let (short, long) = collateral(series, nominal_units, start_price);
    let basis = FeeBasis {
        nominal_units: nominal_units as f64,
        start_price: start_price.into(),
        long_input: long,
        collateral: short + long,
        duration_seconds: tenor_seconds(series.tenor()),
    };
    (basis, (short, long))
}

/// Coins an order has to show: collateral with headroom, premium and costs.
pub fn required_funds(
    series: &SeriesId,
    oracle: &Oracle,
    side: Side,
    lots: i64,
    limit_premium_bps: i64,
    start_price: i64,
) -> i128 {
    let nominal_units = lots_to_nominal_units(lots, oracle.attestation_scaling);
    let (basis, (short, long)) = fee_basis(series, nominal_units, start_price);
    let (own, premium_bps, costs) = match side {
        Side::Short => (short, limit_premium_bps, scheduled_fee(&basis, 1.0)),
        Side::Long => (long, -limit_premium_bps, LONG_SIDE_COSTS),
    };
    let nominal = i128::from(nominal_units) * SATS_PER_BCH;
    let premium = premium_satoshis(nominal, start_price.into(), premium_bps.max(0));
    own + own * COLLATERAL_HEADROOM_BPS / 10_000 + premium + costs + FUNDING_MINER_MARGIN
}

impl App {
    /// The fee when `lots` become one contract at this price. The short side pays it. Nothing where nobody gets one.
    pub fn expected_fee(
        &self,
        series: &SeriesId,
        oracle: &Oracle,
        lots: i64,
        start_price: i64,
    ) -> i128 {
        let fees = &self.config.fees;
        if fees.recipients.is_empty() {
            return 0;
        }
        let nominal_units = lots_to_nominal_units(lots, oracle.attestation_scaling);
        let (basis, _) = fee_basis(series, nominal_units, start_price);
        total_fee(fees, &basis, self.prices.bch_usd())
    }

    /// The oracle a series settles on: the first of its currency in the catalog.
    pub fn series_oracle(&self, unit_code: &str) -> Result<&Oracle> {
        if !self
            .config
            .series_units
            .iter()
            .any(|unit| unit == unit_code)
        {
            bail!("Series currency {unit_code} is not listed.");
        }
        self.prices.oracle_for_unit(unit_code)
    }

    pub fn check_lots(&self, lots: i64, oracle: &Oracle) -> Result<()> {
        let most = self.config.max_order_lots;
        if !(1..=most).contains(&lots) {
            bail!("lots must be an integer from 1 to {most}.");
        }
        let units = lots_to_nominal_units(lots, oracle.attestation_scaling);
        let (least, most) = (oracle.minimum_nominal_units, oracle.maximum_nominal_units);
        if !(least..=most).contains(&units) {
            bail!("{lots} lots is {units} oracle units; allowed {least}-{most}.");
        }
        Ok(())
    }

    pub fn series_list(&self) -> Vec<SeriesSummary> {
        let orders = self.store.orders();
        let mut series = Vec::new();
        for id in list_series_ids(&self.config.series_units) {
            let Ok(parsed) = parse_series_id(&id) else {
                continue;
            };
            let Ok(oracle) = self.series_oracle(parsed.oracle()) else {
                continue;
            };
            let open: Vec<&SeriesOrder> = orders
                .iter()
                .map(|order| order.as_ref())
                .filter(|order| order.status == OrderStatus::Open && order.series_id == id)
                .collect();
            let state = self.store.series_state(&id);
            series.push(SeriesSummary {
                unit_code: parsed.oracle().to_string(),
                product: parsed.product().as_str(),
                tenor: parsed.tenor().as_str(),
                oracle_public_key: oracle.public_key.clone(),
                lot_currency_units: LOT_CURRENCY_UNITS,
                short_levels: levels(&open, Side::Short),
                long_levels: levels(&open, Side::Long),
                last_clearing_premium_bps: state
                    .as_ref()
                    .and_then(|state| state.previous_clearing_premium_bps),
                last_cleared_at_ms: state.and_then(|state| state.last_cleared_at_ms),
                id,
            });
        }
        series
    }

    /// The public order book with full signed orders, in order of arrival.
    pub fn list_orders(
        &self,
        series_id: Option<&str>,
        status: OrderStatus,
        limit: usize,
    ) -> Vec<SeriesOrder> {
        let mut orders = self.store.orders();
        orders.retain(|order| {
            order.status == status && series_id.is_none_or(|id| order.series_id == id)
        });
        orders.sort_by_key(|order| order.seq);
        orders.truncate(limit.clamp(1, MAX_LISTED_ORDERS));
        orders.iter().map(|order| (**order).clone()).collect()
    }

    pub fn publish_orders(&self, orders: &[SeriesOrder]) {
        for order in orders {
            self.publish(json!({"type": "order_updated", "order": order}));
        }
    }

    /// Refuses an order whose id or coins are already in use, and one that would
    /// trade with another order of the same key.
    fn check_against_book(&self, order: &SeriesOrder) -> Result<()> {
        if self.store.order(&order.id).is_some() {
            bail!("Order id {} already exists.", order.id);
        }
        for other in self.store.orders() {
            if other.status != OrderStatus::Open {
                continue;
            }
            let mut coins = order.funding_outpoints.iter();
            if let Some(coin) = coins.find(|coin| other.funding_outpoints.contains(coin)) {
                bail!("Funding outpoint {coin} is already reserved by an open order.");
            }
            if other.trader_pubkey == order.trader_pubkey && order.crosses(&other) {
                bail!(
                    "This would trade with your own order {}. Cancel that one first.",
                    other.id
                );
            }
        }
        Ok(())
    }

    /// The coins that an open order or the funding of a contract waits for.
    pub fn coins_in_use(&self) -> HashSet<String> {
        let mut coins = HashSet::new();
        for order in self.store.orders() {
            if order.status == OrderStatus::Open {
                coins.extend(order.funding_outpoints.iter().cloned());
            }
        }
        for contract in self.store.contracts() {
            if contract.status != ContractStatus::AwaitingFunding {
                continue;
            }
            let orders = [&contract.short_order_id, &contract.long_order_id];
            for order in orders.into_iter().flatten() {
                let order = self.store.order(order);
                coins.extend(order.iter().flat_map(|o| o.funding_outpoints.clone()));
            }
            let session = contract.funding_session.iter();
            coins.extend(session.flat_map(FundingSession::coins));
        }
        coins
    }

    pub async fn submit_order(&self, request: SubmitOrderRequest) -> Result<SeriesOrder> {
        if !is_order_id(&request.id) {
            bail!("Order id must be 1-128 characters of [A-Za-z0-9._:-].");
        }
        let series = parse_series_id(&request.series_id)?;
        let oracle = self.series_oracle(series.oracle())?;
        self.check_lots(request.lots, oracle)?;
        let limit_premium_bps = request.limit_premium_bps;
        if !(-10_000..=10_000).contains(&limit_premium_bps) {
            bail!("limitPremiumBps must be an integer between -10000 and 10000.");
        }
        let trader = request.trader_pubkey;
        if !parse_public_key(&trader).is_ok_and(|key| hex::encode(key) == trader) {
            bail!("traderPubkey must be a lowercase 33-byte compressed public key.");
        }
        if !(1..=MAX_FUNDING_OUTPOINTS).contains(&request.funding_outpoints.len()) {
            bail!("fundingOutpoints must list 1-{MAX_FUNDING_OUTPOINTS} \"txid:vout\" entries.");
        }
        let mut order = SeriesOrder {
            id: request.id,
            series_id: series.to_string(),
            side: request.side,
            lots: request.lots,
            limit_premium_bps: limit_premium_bps as i32,
            trader_pubkey: trader,
            funding_outpoints: request.funding_outpoints,
            signature: request.signature,
            received_at_ms: 0,
            seq: 0,
            status: OrderStatus::Open,
            remaining_lots: request.lots,
            filled_lots: 0,
            reject_reason: None,
            contract_addresses: Vec::new(),
        };
        self.check_against_book(&order)?;
        let reputation = self.store.reputation(&order.trader_pubkey);
        if reputation.funding_defaults >= MAX_FUNDING_DEFAULTS
            && reputation.funding_defaults > reputation.fundings_completed
        {
            bail!("This key is suspended after repeated funding defaults.");
        }
        let Some(tick) = self.prices.tick(&oracle.public_key) else {
            bail!("No {} oracle price available yet.", series.oracle());
        };
        let matures = self.now_seconds() + tenor_seconds(series.tenor()) + 3_600;
        if matures > oracle.latest_safe_maturity() {
            bail!(
                "{series} would mature after the {} oracle's safe end date.",
                series.oracle()
            );
        }

        let digest = order_signing_digest(&order.for_engine());
        let coins = match self
            .authorize(&digest, &order.trader_pubkey, &order.signature)
            .await
            .map_err(|reason| {
                Error::new(format!(
                    "Order signature does not verify for traderPubkey: {reason}."
                ))
            })? {
            // The proof signs every coin, so the coins may sit on any key of the wallet.
            Authorization::Proof(coins) => {
                let proven = coins.iter().map(|coin| coin.outpoint());
                if !proven.eq(order.funding_outpoints.iter().cloned()) {
                    bail!("The proof transaction must spend exactly the order fundingOutpoints, in order.");
                }
                coins
            }
            Authorization::Signature => {
                self.coins_of_key(&order.funding_outpoints, &order.trader_pubkey)
                    .await?
            }
        };
        let available: i128 = coins.iter().map(|coin| i128::from(coin.satoshis)).sum();
        let required = required_funds(
            &series,
            oracle,
            order.side,
            order.lots,
            limit_premium_bps,
            tick.price_value,
        );
        if available < required {
            bail!(
                "Funding outpoints hold {available} sats; {required} sats are needed for {} lots.",
                order.lots
            );
        }

        let _book = self.book.lock().unwrap();
        // Another request may have come first meanwhile.
        self.check_against_book(&order)?;
        order.received_at_ms = self.now_ms();
        order.seq = self.store.take_order_seq()?;
        let state = SeriesState {
            series_id: order.series_id.clone(),
            oracle_public_key: oracle.public_key.clone(),
            open_oracle_sequence: tick.price_sequence,
            previous_clearing_premium_bps: None,
            last_cleared_at_ms: None,
        };
        let is_new = self.store.series_state(&order.series_id).is_none();
        self.store.save(Changes {
            orders: vec![order.clone()],
            series_state: is_new.then_some(state),
            ..Changes::default()
        })?;
        self.publish_orders(std::slice::from_ref(&order));
        Ok(order)
    }

    /// Takes an open order off the book before the next batch.
    pub async fn cancel_order(&self, id: &str, signature: &str) -> Result<SeriesOrder> {
        let find = || {
            let order = self.store.order(id);
            order.ok_or_else(|| Error::new(format!("Order not found: {id}")))
        };
        let digest = cancel_signing_digest(id);
        self.authorize(&digest, &find()?.trader_pubkey, signature)
            .await
            .map_err(|reason| {
                Error::new(format!(
                    "Cancel signature does not verify for the order trader: {reason}."
                ))
            })?;
        let _book = self.book.lock().unwrap();
        let mut order = (*find()?).clone();
        if order.status == OrderStatus::Open {
            order.status = OrderStatus::Cancelled;
            self.store.save(Changes {
                orders: vec![order.clone()],
                ..Changes::default()
            })?;
            self.publish_orders(std::slice::from_ref(&order));
        }
        Ok(order)
    }

    /// The orders of a batch contract that was never funded: lots of an honest
    /// side go back on the book in their old place, a side that defaulted is
    /// cancelled. The caller holds the book lock and saves them.
    pub fn orders_after_void(
        &self,
        contract: &Contract,
        defaulted: &[Side],
    ) -> Result<Vec<SeriesOrder>> {
        let (Some(series_id), Some(short), Some(long)) = (
            &contract.series_id,
            &contract.short_order_id,
            &contract.long_order_id,
        ) else {
            return Ok(Vec::new());
        };
        let oracle = self.series_oracle(parse_series_id(series_id)?.oracle())?;
        let one_lot = lots_to_nominal_units(1, oracle.attestation_scaling);
        let lots = round(contract.nominal_units / one_lot as f64) as i64;
        let mut orders = Vec::new();
        for (side, id) in [(Side::Short, short), (Side::Long, long)] {
            // On-chain fills name offers here, which are no orders.
            let Some(order) = self.store.order(id) else {
                continue;
            };
            let mut order = (*order).clone();
            order
                .contract_addresses
                .retain(|address| *address != contract.contract_address);
            let live = matches!(order.status, OrderStatus::Open | OrderStatus::Filled);
            if defaulted.contains(&side) {
                if live {
                    order.status = OrderStatus::Cancelled;
                }
                order.reject_reason = Some("fundingDefault".into());
            } else if live {
                order.status = OrderStatus::Open;
                order.remaining_lots += lots;
                order.filled_lots = (order.filled_lots - lots).max(0);
            } else {
                continue;
            }
            orders.push(order);
        }
        Ok(orders)
    }

    /// Clears every series whose oracle has signed another price.
    pub async fn run_due_batches(&self) {
        for state in self.store.series_states() {
            if let Err(error) = self.run_batch(&state.series_id).await {
                eprintln!("Batch for {} failed: {error}", state.series_id);
            }
        }
    }

    /// Clears the next batch of a series, at the first price after its window
    /// opened at which orders cross. `None` when nothing crossed.
    pub async fn run_batch(&self, series_id: &str) -> Result<Option<BatchRecord>> {
        let Some(state) = self.store.series_state(series_id) else {
            return Ok(None);
        };
        let series = parse_series_id(series_id)?;
        let oracle = self.series_oracle(series.oracle())?;
        if oracle.public_key != state.oracle_public_key {
            bail!("{series_id} oracle changed; existing orders must be cancelled first.");
        }
        let newest = self.prices.tick(&oracle.public_key);
        let newest = newest.map_or(0, |tick| tick.price_sequence);
        let orders = self.store.orders();
        let is_open =
            |order: &SeriesOrder| order.status == OrderStatus::Open && order.series_id == series_id;
        if !orders.iter().any(|order| is_open(order)) {
            let _book = self.book.lock().unwrap();
            self.open_window(series_id, newest)?;
            return Ok(None);
        }
        // Walk on one price at a time. A window in which nothing crosses leaves
        // no record, and its orders carry over in their place.
        let first = state.open_oracle_sequence.max(newest - MAX_WINDOWS_PER_RUN) + 1;
        let prices = self
            .prices
            .prices_from(&oracle.public_key, first, MAX_WINDOWS_PER_RUN as usize)
            .await;
        let _book = self.book.lock().unwrap();
        self.clear(&series, oracle, first - 1, &prices)
    }

    /// Moves a series on to a later window. The caller holds the book lock.
    fn open_window(&self, series_id: &str, sequence: i64) -> Result<()> {
        match self.store.series_state(series_id) {
            Some(state) if state.open_oracle_sequence < sequence => {
                self.store.save_series_state(SeriesState {
                    open_oracle_sequence: sequence,
                    ..state
                })
            }
            _ => Ok(()),
        }
    }

    /// The caller holds the book lock, so orders cannot change meanwhile.
    fn clear(
        &self,
        series: &SeriesId,
        oracle: &Oracle,
        window: i64,
        prices: &[OraclePrice],
    ) -> Result<Option<BatchRecord>> {
        let series_id = series.to_string();
        let Some(state) = self.store.series_state(&series_id) else {
            return Ok(None);
        };
        let mut window = window.max(state.open_oracle_sequence);
        let mut open: Vec<SeriesOrder> =
            self.store.orders().iter().map(|o| (**o).clone()).collect();
        open.retain(|order| order.status == OrderStatus::Open && order.series_id == series_id);
        let oldest = self.now_seconds() - MAX_CLEARING_PRICE_AGE_SECONDS;
        for price in prices {
            let message = &price.message;
            if message.price_sequence <= window {
                continue;
            }
            let in_window: Vec<&SeriesOrder> = open
                .iter()
                .filter(|order| order.received_at_ms < message.timestamp * 1_000)
                .collect();
            let has = |side| in_window.iter().any(|order| order.side == side);
            if message.timestamp >= oldest
                && has(Side::Short)
                && has(Side::Long)
                && self.accepts_price(&series_id, oracle, message.price)
            {
                let input = BatchInput {
                    series_id: series.clone(),
                    open_oracle_sequence: message.price_sequence as u64 - 1,
                    clearing_oracle_sequence: message.price_sequence as u64,
                    clearing_oracle_timestamp: message.timestamp as u64,
                    clearing_oracle_message_hex: price.signed.message_hex.clone(),
                    previous_clearing_premium_bps: state.previous_clearing_premium_bps,
                    orders: in_window.iter().map(|order| order.for_engine()).collect(),
                    cancels: Vec::new(),
                };
                let result = clear_batch(&input).map_err(|error| Error::new(error.to_string()))?;
                if !result.fills.is_empty() || !result.rejected.is_empty() {
                    let orders = in_window.into_iter().cloned().collect();
                    return self
                        .commit_batch(state, oracle, price, orders, input, result)
                        .map(Some);
                }
            }
            window = message.price_sequence;
        }
        self.open_window(&series_id, window)?;
        Ok(None)
    }

    fn accepts_price(&self, series_id: &str, oracle: &Oracle, price: i64) -> bool {
        let human = price as f64 / oracle.attestation_scaling as f64;
        let verdict = self.guard.check(&oracle.unit_code, human, self.now_ms());
        if let Err(reason) = &verdict {
            eprintln!("{series_id} not cleared: {reason}.");
        }
        verdict.is_ok()
    }

    fn contract_of_fill(
        &self,
        series: &SeriesId,
        oracle: &Oracle,
        price: &OraclePrice,
        batch_id: &str,
        (index, fill): (usize, &Fill),
    ) -> Result<Contract> {
        let shape = shape_of(series.product());
        let address = |public_key: &str| -> Result<String> {
            let hash = hash160(&parse_public_key(public_key)?);
            Ok(p2pkh_address(self.config.network.prefix(), &hash))
        };
        let nominal_units = lots_to_nominal_units(fill.lots as i64, oracle.attestation_scaling);
        let premium_bps = i64::from(fill.premium_bps);
        let premium = premium_satoshis(
            i128::from(nominal_units) * SATS_PER_BCH,
            price.message.price.into(),
            premium_bps,
        );
        let contract = self.new_contract(NewContract {
            offer_id: format!("{batch_id}:{index}"),
            unit_code: oracle.unit_code.clone(),
            oracle_public_key: oracle.public_key.clone(),
            attestation_scaling: oracle.attestation_scaling,
            mode: shape.mode,
            maker_side: Side::Long,
            short_payout_address: address(&fill.short_trader_pubkey)?,
            long_payout_address: address(&fill.long_trader_pubkey)?,
            short_public_key: fill.short_trader_pubkey.clone(),
            long_public_key: fill.long_trader_pubkey.clone(),
            enable_mutual_redemption: true,
            nominal_units: nominal_units as f64,
            start: price.signed.clone(),
            maturity_timestamp: price.message.timestamp + tenor_seconds(series.tenor()),
            low_multiplier: shape.low_multiplier,
            high_multiplier: shape.high_multiplier,
            maker_premium_bps: premium_bps,
            premium_satoshis: Some(premium as i64),
            bch_usd_price: self.prices.bch_usd(),
        })?;
        Ok(Contract {
            batch_id: Some(batch_id.to_string()),
            series_id: Some(series.to_string()),
            short_order_id: Some(fill.short_order_id.clone()),
            long_order_id: Some(fill.long_order_id.clone()),
            premium_bps: Some(premium_bps),
            ..contract
        })
    }

    /// Turns the fills into contracts and stores the batch, all or nothing.
    fn commit_batch(
        &self,
        state: SeriesState,
        oracle: &Oracle,
        price: &OraclePrice,
        orders: Vec<SeriesOrder>,
        input: BatchInput,
        result: BatchResult,
    ) -> Result<BatchRecord> {
        let sequence = price.message.price_sequence;
        let batch_id = format!("{}:{sequence}", state.series_id);
        let mut contracts: Vec<Contract> = Vec::new();
        let mut failed_fills = Vec::new();
        let mut addresses = HashSet::new();
        let mut orders: BTreeMap<String, SeriesOrder> = orders
            .into_iter()
            .map(|order| (order.id.clone(), order))
            .collect();
        let remaining: BTreeMap<_, _> = result
            .remaining
            .iter()
            .map(|rest| (&rest.order_id, rest.lots as i64))
            .collect();
        for (id, order) in &mut orders {
            match result.rejected.iter().find(|r| r.order_id == *id) {
                Some(rejection) => {
                    order.status = OrderStatus::Rejected;
                    order.reject_reason = reason_text(rejection.reason);
                }
                None => order.remaining_lots = remaining.get(id).copied().unwrap_or(0),
            }
        }
        for (index, fill) in result.fills.iter().enumerate() {
            let created = self
                .contract_of_fill(&input.series_id, oracle, price, &batch_id, (index, fill))
                .and_then(|contract| {
                    let address = &contract.contract_address;
                    if self.is_contract_in_use(address) || !addresses.insert(address.clone()) {
                        bail!("The same contract exists already at this price.");
                    }
                    Ok(contract)
                });
            for id in [&fill.short_order_id, &fill.long_order_id] {
                let Some(order) = orders.get_mut(id) else {
                    continue;
                };
                match &created {
                    Ok(contract) => {
                        order.filled_lots += fill.lots as i64;
                        order
                            .contract_addresses
                            .push(contract.contract_address.clone());
                    }
                    // The lots go back to both orders; the rest of the batch stands.
                    Err(_) => order.remaining_lots += fill.lots as i64,
                }
            }
            match created {
                Ok(contract) => contracts.push(contract),
                Err(error) => failed_fills.push(FailedFill {
                    index,
                    error: error.to_string(),
                }),
            }
        }
        for order in orders.values_mut() {
            if order.status == OrderStatus::Open && order.remaining_lots == 0 {
                order.status = OrderStatus::Filled;
            }
        }

        let now = self.now_ms();
        let batch = BatchRecord {
            id: batch_id,
            series_id: state.series_id.clone(),
            oracle_public_key: oracle.public_key.clone(),
            clearing_oracle_signature_hex: price.signed.signature_hex.clone(),
            contract_addresses: contracts
                .iter()
                .map(|contract| contract.contract_address.clone())
                .collect(),
            failed_fills,
            cleared_at_ms: now,
            input,
            result,
        };
        let orders: Vec<SeriesOrder> = orders.into_values().collect();
        self.store.save(Changes {
            batch: Some(batch.clone()),
            orders: orders.clone(),
            contracts: contracts.clone(),
            series_state: Some(SeriesState {
                open_oracle_sequence: sequence,
                previous_clearing_premium_bps: batch
                    .result
                    .clearing_premium_bps
                    .or(state.previous_clearing_premium_bps),
                last_cleared_at_ms: Some(now),
                ..state
            }),
            ..Changes::default()
        })?;
        self.publish(json!({"type": "batch_cleared", "batch": batch}));
        for contract in &contracts {
            self.publish(json!({"type": "contract_created", "contract": contract}));
        }
        self.publish_orders(&orders);
        Ok(batch)
    }
}

#[cfg(test)]
#[path = "auction_tests.rs"]
mod tests;
