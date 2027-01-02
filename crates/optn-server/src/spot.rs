// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! The book of spot orders (`contracts/spot_order.cash`): BCH against a dollar
//! token. It lists orders from their transactions, follows each one on the chain
//! through its fills, and sends home what is filled or over. Pages and bots build
//! and sign every transaction themselves; the covenant decides what is allowed,
//! so anybody can run the same thing next to it.

use crate::app::App;
use crate::chain::all;
use crate::electrum::SEATS;
use crate::offers::{SubmitOfferRequest, LOOK_FOR_DROPPED_SECONDS};
use crate::options::{Fate, Look};
use crate::records::{SpotRecord, SpotStatus, SpotTrade, StoredSpot};
use crate::store::Changes;
use optn_core::draft::Holding;
use optn_core::fee_box::FeeBox;
use optn_core::market::Deal;
use optn_core::spot::{
    build_home, decode_announcement, decode_spend, SpotFee, SpotOrder, SpotSide, SpotSpend,
    SpotTerms, MAX_ORDERS, MIN_SATOSHIS,
};
use optn_core::tokens::DollarToken;
use optn_core::tx::{Transaction, TxInput};
use optn_core::{bail, Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::cmp::Reverse;
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use tokio::sync::OwnedMutexGuard;

/// What whoever fills an order pays, in millionths of the satoshis: a tenth of a percent.
pub const FEE_RATE: i64 = 1_000;
/// The most orders of each side that are listed, those with the best prices.
const MAX_LISTED: usize = 1_000;
/// The most trades that are listed.
const MAX_TRADES: usize = 100;
/// Orders in one transaction. The server looks at each after the network refused it. Ours have
/// no more: one that lets orders fill each other takes up to `MAX_ORDERS` of each side.
const MAX_SPENT: usize = 2 * MAX_ORDERS;
/// The longest an order may stand.
const MAX_ORDER_SECONDS: i64 = 366 * 86_400;
/// How long an order that is over and was never filled stays listed for its maker.
const UNFILLED_KEPT_SECONDS: i64 = 7 * 86_400;

/// Which orders to list: by default the ones that can be filled now.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpotQuery {
    /// Every order of these makers, separated by commas.
    pub public_keys: Option<String>,
}

/// A trade for everybody to see.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicTrade {
    pub order_id: String,
    pub category: String,
    /// What whoever filled the order did with BCH.
    pub deal: Deal,
    #[serde(flatten)]
    pub trade: SpotTrade,
}

impl SpotRecord {
    pub fn order(&self) -> SpotOrder {
        SpotOrder {
            terms: self.terms.clone(),
            coin: self.coin.clone(),
            nft: self.nft.clone(),
        }
    }

    fn is_over(&self) -> bool {
        self.closed_txid.is_some()
    }

    /// The record once `transaction` has spent its coin. Whether the covenant
    /// allows that is for the network to say.
    fn after(&self, transaction: &Transaction, at_ms: i64) -> Result<SpotRecord> {
        let coin = self.coin.outpoint();
        let mut inputs = transaction.inputs.iter().enumerate();
        let spend = inputs.find(|(_, input)| input.outpoint() == coin);
        let Some((index, input)) = spend.filter(|_| !self.is_over()) else {
            bail!("The transaction does not spend this order; somebody may have been faster.");
        };
        let txid = transaction.txid();
        let mut next = self.clone();
        match decode_spend(&input.unlocking_bytecode)? {
            SpotSpend::Fill => {
                // The covenant puts what input i owes into output i.
                let Some(output) = transaction.outputs.get(index) else {
                    bail!("The transaction ends without the order.");
                };
                let (assets, nft) = output.contents_beside_nft()?;
                next.nft = nft.map(|nft| nft.commitment_hex);
                let tokens = |coin: &Holding| coin.assets.token.as_ref().map_or(0, |t| t.amount);
                let before = (next.coin.assets.satoshis, tokens(&next.coin));
                let vout = index as u32;
                let id = txid.clone();
                next.coin = Holding { txid, vout, assets };
                next.trades.push(SpotTrade {
                    txid: id,
                    satoshis: (next.coin.assets.satoshis - before.0).abs(),
                    tokens: (tokens(&next.coin) - before.1).abs(),
                    at_ms,
                });
                next.open_satoshis = next.terms.open_satoshis(&next.coin.assets);
                if next.terms.is_filled(&next.coin.assets) {
                    next.status = SpotStatus::Filled;
                }
                return Ok(next);
            }
            SpotSpend::Cancel => next.status = SpotStatus::Cancelled,
            SpotSpend::Home if self.status != SpotStatus::Filled => next.status = SpotStatus::Ended,
            SpotSpend::Home => {}
        }
        next.closed_txid = Some(txid);
        Ok(next)
    }

    /// The record as the order was placed.
    fn as_placed(&self) -> Result<SpotRecord> {
        let (txid, vout) = self.id.split_once(':').unwrap_or_default();
        let Ok(vout) = vout.parse() else {
            bail!("Order {} has no valid id.", self.id);
        };
        Ok(SpotRecord {
            status: SpotStatus::Open,
            coin: Holding {
                txid: txid.into(),
                vout,
                assets: self.placed.clone(),
            },
            nft: None,
            open_satoshis: self.terms.open_satoshis(&self.placed),
            trades: Vec::new(),
            closed_txid: None,
            ..self.clone()
        })
    }

    /// The record before the transaction that took everything home.
    fn before_its_end(&self) -> SpotRecord {
        SpotRecord {
            status: match self.terms.is_filled(&self.coin.assets) {
                true => SpotStatus::Filled,
                false => SpotStatus::Open,
            },
            closed_txid: None,
            ..self.clone()
        }
    }

    /// The transactions that moved the order on, oldest first.
    fn trail(&self) -> Vec<&String> {
        let trades = self.trades.iter().map(|trade| &trade.txid);
        trades.chain(&self.closed_txid).collect()
    }

    /// Whether this record has moved on from where `other` still is.
    fn is_ahead_of(&self, other: &SpotRecord) -> bool {
        let (own, other) = (self.trail(), other.trail());
        other.len() < own.len() && own.starts_with(&other)
    }
}

impl StoredSpot {
    fn new(order: SpotRecord) -> StoredSpot {
        StoredSpot {
            order,
            is_settled: false,
            absent: None,
        }
    }

    /// Whether somebody can fill it now.
    pub fn is_on_offer(&self, now_seconds: i64) -> bool {
        let SpotRecord { status, terms, .. } = &self.order;
        let is_open = *status == SpotStatus::Open && self.order.nft.is_none();
        is_open && self.absent.is_none() && terms.end > now_seconds
    }

    /// Whether the chain can still tell something new about it.
    fn is_watched(&self, now_seconds: i64) -> bool {
        match self.order.status {
            SpotStatus::Dropped => self.order.terms.end > now_seconds - LOOK_FOR_DROPPED_SECONDS,
            _ => !self.is_settled,
        }
    }

    /// Whether it has become of no use to anybody.
    fn is_forgettable(&self, now_seconds: i64) -> bool {
        let is_old = self.order.created_at_ms / 1_000 < now_seconds - UNFILLED_KEPT_SECONDS;
        is_old && self.order.trades.is_empty() && !self.is_watched(now_seconds)
    }
}

impl App {
    /// Whether spot orders can be placed on this server.
    pub fn has_spot(&self) -> bool {
        self.chain.is_some() && !self.config.spot_dollars.is_empty()
    }

    /// Whether the pages show spot orders: as long as there can be new ones or old ones are open.
    pub fn shows_spot(&self) -> bool {
        let is_open = |stored: &Arc<StoredSpot>| !stored.order.is_over();
        self.has_spot() || self.chain.is_some() && self.store.spot_orders().iter().any(is_open)
    }

    /// The fee that a new order here names. `None` when there is none.
    pub fn spot_fee(&self) -> Result<Option<SpotFee>> {
        let fee_box = FeeBox::of(&self.config.fees);
        let hash = fee_box.map(|fee_box| fee_box.script_hash()).transpose()?;
        Ok(hash.map(|script_hash| SpotFee {
            rate: FEE_RATE,
            script_hash,
        }))
    }

    /// The least that a fill of a new order here may be. Smaller ones would get around the fee.
    pub fn least_spot_fill(&self) -> Result<i64> {
        let fee = self.spot_fee()?;
        Ok(fee.map_or(MIN_SATOSHIS, |fee| fee.least_swap().max(MIN_SATOSHIS)))
    }

    /// The dollar an order is in, which has to be one that new ones here may be in.
    fn spot_dollar(&self, terms: &SpotTerms) -> Result<&'static DollarToken> {
        let dollars = &self.config.spot_dollars;
        let Some(dollar) = dollars.iter().find(|d| d.category == terms.category) else {
            let symbols: Vec<_> = dollars.iter().map(|dollar| dollar.symbol).collect();
            bail!("Orders here are in {} only.", symbols.join(" or "));
        };
        Ok(dollar)
    }

    fn check_new_spot(&self, order: &SpotRecord) -> Result<()> {
        let (terms, now) = (&order.terms, self.now_seconds());
        let dollar = self.spot_dollar(terms)?;
        if terms.end > now + MAX_ORDER_SECONDS {
            bail!("An order may stand for a year at most.");
        }
        if terms.fee != self.spot_fee()? {
            bail!("The fee that the order names is not the one of this site.");
        }
        let least = self.least_spot_fill()?;
        if terms.min_satoshis < least {
            bail!("An order here lets one fill be {least} sats or more.");
        }
        let worth = match &order.placed.token {
            Some(token) => token.amount as f64 * 100.0 / 10f64.powi(dollar.decimals.into()),
            None => self.cents(order.open_satoshis.into())?,
        };
        self.check_cents(worth, worth)
    }

    fn stored_spot(&self, id: &str) -> Result<StoredSpot> {
        let stored = self.store.spot_order(id);
        stored
            .map(|stored| (*stored).clone())
            .ok_or_else(|| Error::new("Order not found."))
    }

    /// The orders that can be filled, those of each side with the best price
    /// first. With keys: everything of these makers, newest first, and behind it
    /// what others may have placed in their name.
    pub fn list_spot(&self, query: &SpotQuery) -> Vec<SpotRecord> {
        let mut orders = self.store.spot_orders();
        if let Some(keys) = &query.public_keys {
            let keys: Vec<&str> = keys.split(',').collect();
            orders.retain(|stored| keys.contains(&stored.order.terms.maker_pubkey.as_str()));
            orders.sort_by_key(|stored| {
                Reverse((stored.order.signed_by_maker, stored.order.created_at_ms))
            });
            orders.truncate(2 * MAX_LISTED);
        } else {
            let now = self.now_seconds();
            orders.retain(|stored| stored.is_on_offer(now));
            let is_sell = |stored: &Arc<StoredSpot>| stored.order.terms.side == SpotSide::Sell;
            let (mut sells, mut buys): (Vec<_>, Vec<_>) = orders.into_iter().partition(is_sell);
            sells.sort_by_key(|stored| (stored.order.terms.price, stored.order.created_at_ms));
            buys.sort_by_key(|stored| (-stored.order.terms.price, stored.order.created_at_ms));
            sells.truncate(MAX_LISTED);
            buys.truncate(MAX_LISTED);
            sells.append(&mut buys);
            orders = sells;
        }
        orders.iter().map(|stored| stored.order.clone()).collect()
    }

    /// The newest trades, newest first.
    pub fn spot_trades(&self) -> Vec<PublicTrade> {
        let mut trades = Vec::new();
        for stored in self.store.spot_orders() {
            let SpotRecord { id, terms, .. } = &stored.order;
            trades.extend(stored.order.trades.iter().map(|trade| PublicTrade {
                order_id: id.clone(),
                category: terms.category.clone(),
                deal: match terms.side {
                    SpotSide::Sell => Deal::Buy,
                    SpotSide::Buy => Deal::Sell,
                },
                trade: trade.clone(),
            }));
        }
        trades.sort_by_key(|one| Reverse(one.trade.at_ms));
        trades.truncate(MAX_TRADES);
        trades
    }

    // -- placing, filling and taking back --------------------------------------

    /// Lists the order that a transaction places. The terms come from its
    /// announcement, never from the caller. Orders that it takes back are over.
    pub async fn submit_spot(&self, request: SubmitOfferRequest) -> Result<SpotRecord> {
        let chain = self.chain()?;
        if !self.has_spot() {
            bail!("There are no spot orders on this server, or no new ones any more.");
        }
        let (transaction, is_new) = request.transaction(chain).await?;
        let mut placed = self.announced_spot(&transaction)?;
        let maker = &placed.terms.maker_pubkey;
        placed.signed_by_maker = self.is_signed_by(&transaction, maker).await?;
        let (spent, _locks) = self.lock_spot_spent(&transaction, Some(&placed.id)).await?;
        let known = self.store.spot_order(&placed.id);
        if let Some(known) = known.filter(|k| k.order.status != SpotStatus::Dropped) {
            return Ok(known.order.clone());
        }
        // One that is over already still has to go home.
        if is_new && placed.terms.end <= self.now_seconds() {
            bail!("The order would end before it starts.");
        }
        self.check_new_spot(&placed)?;
        let mut stored = StoredSpot::new(placed);
        if is_new {
            if let Err(error) = self.send_spending(&transaction, &spent).await {
                if chain.tip().await.is_ok() {
                    return Err(error);
                }
                stored.order.status = SpotStatus::Dropped;
                self.save_spot(vec![stored])?;
                bail!("The network does not answer, so it is not known whether the order went out. If it did, it is listed as soon as the network answers again. ({error})");
            }
        } else {
            let mut look = Look::new(self);
            match self.sight_spot(&mut look, &stored).await? {
                Some(seen) if !seen.order.is_over() => stored = seen,
                _ => bail!("The chain shows nothing of this transaction that is still open."),
            }
        }
        let order = stored.order.clone();
        let mut changed = self.moved_spots(&transaction, &spent)?;
        changed.push(stored);
        self.save_spot(changed)?;
        Ok(order)
    }

    /// The order in a transaction: the first output that holds what its announcement
    /// says, and that is not what a fill left of an older order with the same terms.
    fn announced_spot(&self, transaction: &Transaction) -> Result<SpotRecord> {
        let mut outputs = transaction.outputs.iter();
        let Some(terms) = outputs.find_map(|output| decode_announcement(&output.locking_field))
        else {
            bail!("The transaction announces no valid spot order.");
        };
        let (script, txid) = (terms.locking_bytecode()?, transaction.txid());
        for (vout, output) in transaction.outputs.iter().enumerate() {
            let Ok((assets, locking)) = output.contents() else {
                continue;
            };
            let input = transaction.inputs.get(vout);
            let spend = input.map(|input| decode_spend(&input.unlocking_bytecode));
            let is_older = spend == Some(Ok(SpotSpend::Fill));
            if is_older || locking != script || terms.check_coin(&assets).is_err() {
                continue;
            }
            return Ok(SpotRecord {
                id: format!("{txid}:{vout}"),
                status: SpotStatus::Open,
                open_satoshis: terms.open_satoshis(&assets),
                placed: assets.clone(),
                coin: Holding {
                    txid,
                    vout: vout as u32,
                    assets,
                },
                terms,
                signed_by_maker: false,
                nft: None,
                trades: Vec::new(),
                closed_txid: None,
                created_at_ms: self.now_ms(),
            });
        }
        bail!("No output of the transaction holds the order it announces.");
    }

    /// The ids of the listed orders whose coins a transaction spends.
    fn spent_spots(&self, transaction: &Transaction) -> Vec<String> {
        let coins: Vec<_> = transaction.inputs.iter().map(TxInput::outpoint).collect();
        let orders = self.store.spot_orders();
        let spent = orders.iter().filter(|stored| {
            !stored.order.is_over() && coins.contains(&stored.order.coin.outpoint())
        });
        spent.map(|stored| stored.order.id.clone()).collect()
    }

    /// Locks every order that a transaction is about, and says which of them it spends.
    /// The locks come in the order of the ids, so two transactions cannot wait for each other.
    /// Another order can come to a coin of the transaction meanwhile. Then it starts anew with
    /// that one as well, and there is never more than one for each coin.
    pub(crate) async fn lock_spot_spent(
        &self,
        transaction: &Transaction,
        new: Option<&String>,
    ) -> Result<(Vec<String>, Vec<OwnedMutexGuard<()>>)> {
        let mut ids: BTreeSet<String> = new.cloned().into_iter().collect();
        loop {
            let spent = self.spent_spots(transaction);
            if spent.len() > MAX_SPENT {
                bail!("One transaction can have at most {MAX_SPENT} spot orders.");
            }
            ids.extend(spent);
            let mut locks = Vec::new();
            for id in &ids {
                locks.push(self.locks.lock(id).await);
            }
            let spent = self.spent_spots(transaction);
            if spent.iter().all(|id| ids.contains(id)) {
                return Ok((spent, locks));
            }
        }
    }

    /// The orders that a transaction spends, as they are after it.
    fn moved_spots(&self, transaction: &Transaction, spent: &[String]) -> Result<Vec<StoredSpot>> {
        let mut moved = Vec::new();
        for id in spent {
            let order = self.stored_spot(id)?.order;
            moved.push(StoredSpot::new(order.after(transaction, self.now_ms())?));
        }
        Ok(moved)
    }

    /// The same for a transaction that is not sent yet, which fills none that has ended.
    pub(crate) fn spent_on_time(
        &self,
        transaction: &Transaction,
        spent: &[String],
    ) -> Result<Vec<StoredSpot>> {
        let moved = self.moved_spots(transaction, spent)?;
        let now = self.now_seconds();
        // The covenant cannot see that a time has passed; the maker still said when the order ends.
        let is_late = |one: &StoredSpot| !one.order.is_over() && one.order.terms.end <= now;
        if moved.iter().any(is_late) {
            bail!("This order has ended.");
        }
        Ok(moved)
    }

    /// Sends a signed transaction that fills or takes back orders, and records
    /// what it did to each. All of them have to be listed here.
    pub async fn submit_spot_spends(&self, signed_hex: &str) -> Result<Vec<SpotRecord>> {
        let transaction = Transaction::decode_hex(signed_hex.trim())?;
        let is_order = |input: &&TxInput| decode_spend(&input.unlocking_bytecode).is_ok();
        let count = transaction.inputs.iter().filter(is_order).count();
        if count == 0 {
            bail!("The transaction does not spend a spot order.");
        }
        let (spent, _locks) = self.lock_spot_spent(&transaction, None).await?;
        let moved = self.spent_on_time(&transaction, &spent)?;
        if moved.len() < count {
            bail!("An order in this transaction has changed or is not listed any more. Somebody may have been faster.");
        }
        self.send_spending(&transaction, &spent).await?;
        let orders = moved.iter().map(|stored| stored.order.clone()).collect();
        self.save_spot(moved)?;
        Ok(orders)
    }

    /// Sends a transaction that spends these orders, whose locks the caller holds. When
    /// the network refuses it, one of them may be gone already. The server looks at once,
    /// so that whoever asks for the book next finds what is left.
    pub(crate) async fn send_spending(
        &self,
        transaction: &Transaction,
        spent: &[String],
    ) -> Result<()> {
        let Err(refused) = self.chain()?.broadcast(transaction).await else {
            return Ok(());
        };
        // The orders stay locked until all of them are done. A few at a time, so that the
        // questions of others find a seat at the chain server in between.
        for some in spent.chunks(SEATS) {
            let looks = some.iter().map(async |id| {
                if let Err(error) = self.follow_if_gone(id).await {
                    eprintln!("Spot order {id} skipped: {error}");
                }
            });
            all(looks).await;
        }
        Err(refused)
    }

    // -- following the chain -----------------------------------------------------

    /// Stores what is new, and tells the connected pages.
    pub(crate) fn save_spot(&self, mut orders: Vec<StoredSpot>) -> Result<()> {
        let mut news = Vec::new();
        orders.retain(|stored| {
            let known = self.store.spot_order(&stored.order.id);
            if known.as_ref().is_none_or(|k| k.order != stored.order) {
                news.push(stored.order.clone());
            }
            known.as_deref() != Some(stored)
        });
        if orders.is_empty() {
            return Ok(());
        }
        self.store.save(Changes {
            spot_orders: orders,
            ..Changes::default()
        })?;
        for order in news {
            self.publish(json!({"type": "spot_updated", "order": order}));
        }
        Ok(())
    }

    /// Follows an order from the coin of `seen` to where it is now. `None` when
    /// the chain does not show that coin.
    async fn walk_spot(
        &self,
        look: &mut Look<'_>,
        mut seen: StoredSpot,
        known: &SpotRecord,
    ) -> Result<Option<StoredSpot>> {
        let script = seen.order.terms.locking_bytecode()?;
        let times = known.trades.iter().map(|trade| (&trade.txid, trade.at_ms));
        let times: HashMap<_, _> = times.collect();
        let mut is_first = true;
        while !seen.order.is_over() {
            let fate = look.fate(&script, &seen.order.coin, &known.trail()).await?;
            let (transaction, is_confirmed) = match fate {
                Fate::Spent {
                    transaction,
                    is_confirmed,
                } => (transaction, is_confirmed),
                Fate::Unknown if is_first => return Ok(None),
                // Its transaction was just read, so the coin is there.
                Fate::Unspent { .. } | Fate::Unknown => break,
            };
            let at_ms = times.get(&transaction.txid()).copied();
            let at_ms = at_ms.unwrap_or_else(|| self.now_ms());
            seen.order = seen.order.after(&transaction, at_ms)?;
            seen.is_settled = seen.order.is_over() && is_confirmed;
            is_first = false;
        }
        Ok(Some(seen))
    }

    /// Where the chain says the order is now. `None` when it shows nothing of it.
    /// It begins at the last coin: one look does not read all fills of an order that
    /// had many. A fill can give way to another one before it is in a block, so what
    /// does not show any more is looked for again from the start.
    async fn sight_spot(
        &self,
        look: &mut Look<'_>,
        stored: &StoredSpot,
    ) -> Result<Option<StoredSpot>> {
        let known = &stored.order;
        if known.status != SpotStatus::Dropped {
            let now = StoredSpot::new(known.before_its_end());
            if let Some(seen) = self.walk_spot(look, now, known).await? {
                return Ok(Some(seen));
            }
        }
        let start = StoredSpot::new(known.as_placed()?);
        self.walk_spot(look, start, known).await
    }

    /// Brings a record in line with the chain: at once when the chain shows more
    /// or something else, and only after a while when it shows less. The caller
    /// holds the lock of the order.
    async fn follow_spot(&self, stored: StoredSpot) -> Result<()> {
        let mut look = Look::new(self);
        let updated = match self.sight_spot(&mut look, &stored).await? {
            Some(seen) if !stored.order.is_ahead_of(&seen.order) => seen,
            None if stored.order.status == SpotStatus::Dropped => return Ok(()),
            behind => {
                let absent = self.absence(stored.absent.as_ref());
                if !self.is_gone(&absent) {
                    let absent = Some(absent);
                    StoredSpot { absent, ..stored }
                } else if let Some(seen) = behind {
                    seen
                } else {
                    let mut dropped = StoredSpot::new(stored.order.as_placed()?);
                    dropped.order.status = SpotStatus::Dropped;
                    dropped
                }
            }
        };
        self.save_spot(vec![updated])
    }

    /// Brings a record up to date when somebody else has spent its coin. Anybody can send
    /// what the network refuses, so this takes nothing off the book that the chain just
    /// does not show yet. The caller holds the lock of the order.
    async fn follow_if_gone(&self, id: &str) -> Result<()> {
        let stored = self.stored_spot(id)?;
        // A short question. Most orders are still there, and then it is the only one.
        if self
            .chain()?
            .is_unspent(&stored.order.coin.outpoint())
            .await?
        {
            return Ok(());
        }
        let seen = self.sight_spot(&mut Look::new(self), &stored).await?;
        match seen.filter(|seen| !stored.order.is_ahead_of(&seen.order)) {
            Some(seen) => self.save_spot(vec![seen]),
            None => Ok(()),
        }
    }

    /// Looks at every order that is not over for good.
    pub async fn refresh_spot(&self) {
        let mut watched = self.store.spot_orders();
        watched.retain(|stored| stored.is_watched(self.now_seconds()));
        for stored in watched {
            let id = &stored.order.id;
            let _lock = self.locks.lock(id).await;
            let followed = match self.stored_spot(id) {
                Ok(stored) => self.follow_spot(stored).await,
                Err(error) => Err(error),
            };
            if let Err(error) = followed {
                eprintln!("Spot order {id} skipped: {error}");
            }
        }
    }

    /// Sends home what is filled or over. The covenant lets anyone do it and
    /// fixes the destination. Returns how many were sent.
    pub async fn send_spot_home(&self) -> Result<usize> {
        let is_due = |order: &SpotRecord, clock: i64| match order.status {
            SpotStatus::Filled => !order.is_over(),
            SpotStatus::Open => order.terms.end < clock,
            _ => false,
        };
        let mut due = self.store.spot_orders();
        due.retain(|stored| is_due(&stored.order, self.now_seconds()));
        if due.is_empty() {
            return Ok(0);
        }
        // A locktime is final once the median time past is above it.
        let clock = self.chain()?.tip().await?.median_time_past;
        let mut sent = 0;
        for stored in due {
            let id = &stored.order.id;
            let _lock = self.locks.lock(id).await;
            // It may have moved on while the lock was taken.
            let order = self.stored_spot(id)?.order;
            if !is_due(&order, clock) {
                continue;
            }
            match self.send_one_home(&order).await {
                Ok(()) => sent += 1,
                Err(error) => eprintln!("Spot order {id} not sent home: {error}"),
            }
        }
        Ok(sent)
    }

    async fn send_one_home(&self, order: &SpotRecord) -> Result<()> {
        let transaction = build_home(&order.order())?.unsigned.transaction;
        self.chain()?.broadcast(&transaction).await?;
        let order = order.after(&transaction, self.now_ms())?;
        self.save_spot(vec![StoredSpot::new(order)])
    }

    /// Forgets old orders that nobody filled. A maker who follows the price makes many.
    pub fn forget_unfilled_spot(&self) -> Result<()> {
        let mut old = self.store.spot_orders();
        old.retain(|stored| stored.is_forgettable(self.now_seconds()));
        if old.is_empty() {
            return Ok(());
        }
        let ids = old.iter().map(|stored| stored.order.id.clone());
        self.store.save(Changes {
            forgotten_spot_orders: ids.collect(),
            ..Changes::default()
        })
    }
}

#[cfg(test)]
#[path = "spot_tests.rs"]
mod tests;
