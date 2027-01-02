// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! The book of options without an oracle (`contracts/option.cash`). It lists
//! offers from their transactions, follows each one on the chain until it is
//! over, and sends home what nobody bought, used or settled. An early auction that
//! nobody took part in goes back to rest the same way. Pages and bots
//! build and sign every transaction themselves; the covenant decides what is
//! allowed, so anybody can run the same thing next to it.

use crate::app::App;
use crate::chain::{HistoryItem, Utxo};
use crate::offers::{SubmitOfferRequest, LOOK_FOR_DROPPED_SECONDS};
use crate::records::{EarlierCoin, OptionRecord, OptionStatus, StoredOption};
use crate::store::Changes;
use optn_core::address::Network;
use optn_core::draft::{locking_bytecode_of_key, Draft, Holding};
use optn_core::option::{
    build_reclaim, build_resume, decode_announcement, decode_spend, OptionKind, OptionSpend,
    OptionTerms, AGE_STEP_SECONDS, EARLY_STEPS, MAX_LOTS,
};
use optn_core::spot::taken_back_by;
use optn_core::tokens::{dollar_tokens, faucet_locking_bytecode, DollarToken};
use optn_core::tx::{Assets, Transaction, TxInput};
use optn_core::{bail, Error, Result};
use serde::Deserialize;
use serde_json::json;
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use tokio::sync::OwnedMutexGuard;

pub const MAX_LISTED_OPTIONS: usize = 2_000;
/// The longest an option may run. The writer's coins are locked for that long.
const MAX_OPTION_SECONDS: i64 = 366 * 86_400;
/// How long an offer that nobody bought stays listed for its writer after its end.
const UNSOLD_KEPT_SECONDS: i64 = 7 * 86_400;
/// Transactions read in one look. Anybody can pay to the script of an option,
/// and every payment is one more to read. The next look goes on from there.
pub(crate) const MAX_READS: usize = 200;
/// A transaction that was in a block and that the chain does not show for this long is gone. Another
/// block took its place, and by the clock of that one it may have come too early.
const GONE_FROM_A_BLOCK_AFTER_MS: i64 = 2 * 3_600_000;
/// How many transactions, and coins they spend, are remembered.
const MAX_REMEMBERED: usize = 100_000;

/// Which options to list: by default the ones on offer.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OptionsQuery {
    pub status: Option<OptionStatus>,
    /// Written or held by one of these keys, separated by commas. Lists every status by default.
    pub public_keys: Option<String>,
    /// Only options whose end has passed, or in whose early auction anybody can take
    /// part. The bought ones among them can be settled.
    #[serde(default)]
    pub ended: bool,
    /// Only options whose early auction this key can start.
    pub watched_by: Option<String>,
    pub limit: Option<usize>,
}

/// What became of a coin.
pub enum Fate {
    /// The height of its block is zero while it is in none.
    Unspent { height: i64 },
    Spent {
        transaction: Transaction,
        is_confirmed: bool,
    },
    /// The chain knows neither the coin nor a spend of it.
    Unknown,
}

impl OptionRecord {
    fn locking_bytecode(&self) -> Result<Vec<u8>> {
        self.terms.locking_bytecode(self.holder_pubkey.as_deref())
    }

    /// The record once `transaction` has spent its coin. Whether the covenant
    /// allows that is for the network to say.
    fn after(&self, transaction: &Transaction) -> Result<OptionRecord> {
        let coin = self.coin.outpoint();
        let mut inputs = transaction.inputs.iter().enumerate();
        let spend = inputs.find(|(_, input)| input.outpoint() == coin);
        let Some((index, input)) = spend.filter(|_| !self.status.is_over()) else {
            bail!(
                "The transaction does not spend this option; somebody may have done so meanwhile."
            );
        };
        let txid = transaction.txid();
        let mut next = self.clone();
        next.aged_from = None;
        next.status = match decode_spend(&input.unlocking_bytecode)? {
            OptionSpend::Take { buyer_pubkey } => {
                // The covenant puts what input i owes into outputs 2i and 2i + 1.
                (next.coin.txid, next.coin.vout) = (txid.clone(), 2 * index as u32);
                next.holder_pubkey = Some(buyer_pubkey);
                next.bought_txid = Some(txid);
                next.status = OptionStatus::Bought;
                return Ok(next);
            }
            OptionSpend::Start { tokens } => return next.moved_on(transaction, index, tokens),
            OptionSpend::Resume => return next.moved_on(transaction, index, 0),
            OptionSpend::Cancel => OptionStatus::Cancelled,
            OptionSpend::Exercise => {
                next.early_strike = self.terms.auction();
                OptionStatus::Exercised
            }
            spend @ (OptionSpend::Settle | OptionSpend::SettleEarly) => {
                if spend == OptionSpend::SettleEarly {
                    next.early_strike = self.terms.auction();
                }
                let Some(share) = transaction.outputs.get(2 * index + 1) else {
                    bail!("The settlement pays the holder nothing.");
                };
                next.payout = Some(share.contents()?.0);
                OptionStatus::Settled
            }
            OptionSpend::Reclaim if self.holder_pubkey.is_some() => OptionStatus::Expired,
            OptionSpend::Reclaim => OptionStatus::Refunded,
        };
        next.closed_txid = Some(txid);
        Ok(next)
    }

    /// The record once an early auction has begun or ended, with output 2i as its coin.
    fn moved_on(
        mut self,
        transaction: &Transaction,
        index: usize,
        running: i64,
    ) -> Result<OptionRecord> {
        let (Some(early), Some(output)) =
            (&mut self.terms.early, transaction.outputs.get(2 * index))
        else {
            bail!("The transaction does not move the option on.");
        };
        let before = std::mem::replace(&mut early.running, running);
        self.terms.validate()?;
        let next = Holding {
            txid: transaction.txid(),
            vout: 2 * index as u32,
            assets: output.contents()?.0,
        };
        self.earlier_coins.push(EarlierCoin {
            coin: std::mem::replace(&mut self.coin, next),
            running: before,
        });
        Ok(self)
    }

    /// The transactions that moved the collateral on, oldest first.
    fn trail(&self) -> Vec<&String> {
        // The first of the earlier coins is from the purchase.
        let coins = self.earlier_coins.iter().map(|earlier| &earlier.coin.txid);
        let moved = coins.chain([&self.coin.txid]).skip(1);
        let bought = self.bought_txid.iter().chain(moved);
        bought.chain(&self.closed_txid).collect()
    }

    /// The record as it was with the coin of this transaction, after somebody bought it.
    fn when_in(&self, txid: &str) -> Option<OptionRecord> {
        self.bought_txid.as_ref()?;
        let mut then = OptionRecord {
            status: OptionStatus::Bought,
            closed_txid: None,
            payout: None,
            early_strike: None,
            ..self.clone()
        };
        if then.coin.txid == txid {
            return Some(then);
        }
        let mut earlier = self.earlier_coins.iter();
        let place = earlier.position(|earlier| earlier.coin.txid == txid)?;
        let EarlierCoin { coin, running } = self.earlier_coins[place].clone();
        then.earlier_coins.truncate(place);
        then.coin = coin;
        then.terms.early.as_mut()?.running = running;
        then.aged_from = None;
        Some(then)
    }

    /// Whether this record has moved on from where `other` still is.
    fn is_ahead_of(&self, other: &OptionRecord) -> bool {
        let (own, other) = (self.trail(), other.trail());
        other.len() < own.len() && own.starts_with(&other)
    }

    /// From when on anyone may send the collateral home. `None` once nothing is locked.
    fn end(&self) -> Option<i64> {
        match self.status {
            OptionStatus::Open => Some(self.terms.home_time(false)),
            OptionStatus::Bought => Some(self.terms.home_time(true)),
            _ => None,
        }
    }
}

impl StoredOption {
    fn new(option: OptionRecord) -> StoredOption {
        StoredOption {
            option,
            confirmed_txid: None,
            absent: None,
            aged_at_height: None,
            bought_at_ms: None,
        }
    }

    /// The transaction that made the offer. It may have made others too.
    fn offering_txid(&self) -> &str {
        let id = &self.option.id;
        id.split_once(':').map_or(id, |(txid, _)| txid)
    }

    /// The record as it was first offered.
    fn as_offered(&self) -> Result<StoredOption> {
        let mut option = self.option.clone();
        let Some(Ok(vout)) = option.id.split_once(':').map(|(_, vout)| vout.parse()) else {
            bail!("Option {} has no valid id.", option.id);
        };
        // Early auctions took something out of the coin for the miners.
        if let Some(first) = option.earlier_coins.drain(..).next() {
            option.coin = first.coin;
        }
        if let Some(early) = &mut option.terms.early {
            early.running = 0;
        }
        (option.coin.txid, option.coin.vout) = (self.offering_txid().into(), vout);
        option.status = OptionStatus::Open;
        option.holder_pubkey = None;
        option.bought_txid = None;
        option.closed_txid = None;
        option.payout = None;
        option.early_strike = None;
        option.aged_from = None;
        Ok(StoredOption::new(option))
    }

    /// The record as of the last of its transactions that cannot vanish any
    /// more, or as it was first offered.
    fn as_confirmed(&self) -> Result<StoredOption> {
        let mut known = self.as_offered()?;
        let confirmed = self.confirmed_txid.as_deref();
        if let Some(then) = confirmed.and_then(|txid| self.option.when_in(txid)) {
            known.option = then;
            known.aged_at_height = self.aged_at_height;
        }
        known.confirmed_txid = self.confirmed_txid.clone();
        Ok(known)
    }

    /// Whether the chain can still tell something new about it.
    fn is_watched(&self, now_seconds: i64) -> bool {
        match self.option.status {
            OptionStatus::Dropped => {
                self.option.terms.offer_end > now_seconds - LOOK_FOR_DROPPED_SECONDS
            }
            status if status.is_over() => self.confirmed_txid != self.option.closed_txid,
            _ => true,
        }
    }

    /// Whether it has become of no use to anybody: an offer that nobody bought,
    /// long over, about which the chain cannot tell anything new.
    fn is_forgettable(&self, now_seconds: i64) -> bool {
        let is_unsold = self.option.holder_pubkey.is_none();
        let is_old = self.option.terms.offer_end <= now_seconds - UNSOLD_KEPT_SECONDS;
        is_unsold && is_old && !self.is_watched(now_seconds)
    }
}

/// The coins that transactions spend. That never changes, so nothing has to be
/// read at every look.
#[derive(Default)]
pub struct SpentCoins {
    by_txid: HashMap<String, Vec<String>>,
    size: usize,
}

impl SpentCoins {
    fn remember(&mut self, transaction: &Transaction) {
        let txid = transaction.txid();
        if self.by_txid.contains_key(&txid) {
            return;
        }
        let size = 1 + transaction.inputs.len();
        if self.size + size > MAX_REMEMBERED {
            *self = SpentCoins::default();
        }
        self.size += size;
        let spent = transaction.inputs.iter().map(TxInput::outpoint);
        self.by_txid.insert(txid, spent.collect());
    }

    /// Whether the transaction spends the coin, or is not known yet.
    fn may_spend(&self, txid: &str, coin: &str) -> bool {
        let spent = self.by_txid.get(txid);
        spent.is_none_or(|spent| spent.iter().any(|spent| spent == coin))
    }
}

/// One look at coins that share their script, as the lots of one transaction do.
/// What the chain server says about the script is asked once.
pub struct Look<'a> {
    app: &'a App,
    coins: HashMap<Vec<u8>, Vec<Utxo>>,
    histories: HashMap<Vec<u8>, Vec<HistoryItem>>,
    /// The transactions that moved one of the options on.
    moves: HashMap<String, Transaction>,
    reads: usize,
}

impl<'a> Look<'a> {
    pub fn new(app: &'a App) -> Look<'a> {
        Look {
            app,
            coins: HashMap::new(),
            histories: HashMap::new(),
            moves: HashMap::new(),
            reads: 0,
        }
    }

    async fn transaction(&mut self, txid: &str) -> Result<Transaction> {
        if let Some(known) = self.moves.get(txid) {
            return Ok(known.clone());
        }
        if self.reads == MAX_READS {
            bail!(
                "There are more transactions than one look reads. The next one goes on from here."
            );
        }
        self.reads += 1;
        let transaction = self.app.chain()?.transaction(txid).await?;
        let mut known = self.app.spent_coins.lock().unwrap();
        known.remember(&transaction);
        Ok(transaction)
    }

    /// What became of `coin`, which is locked to `script`. Its spend is probably one of the
    /// `expected` transactions.
    pub async fn fate(
        &mut self,
        script: &[u8],
        coin: &Holding,
        expected: &[&String],
    ) -> Result<Fate> {
        let (chain, outpoint) = (self.app.chain()?, coin.outpoint());
        if !self.coins.contains_key(script) {
            let coins = chain.utxos(script).await?;
            self.coins.insert(script.to_vec(), coins);
        }
        let mut coins = self.coins[script].iter();
        if let Some(coin) = coins.find(|coin| coin.outpoint() == outpoint) {
            let height = coin.height;
            return Ok(Fate::Unspent { height });
        }
        if !self.histories.contains_key(script) {
            let history = chain.history(script).await?;
            self.histories.insert(script.to_vec(), history);
        }
        let history = &self.histories[script];
        let is_known = history.iter().any(|item| item.txid == coin.txid);
        // Find where `coin.txid` stands in history (chain servers return confirmed txs
        // oldest-first, followed by unconfirmed txs). Reading forward after `coin.txid`
        // ensures new payments sent later cannot push an earlier spend past `MAX_READS`.
        let coin_pos = history.iter().position(|item| item.txid == coin.txid);
        let coin_unconfirmed = coin_pos.is_some_and(|pos| history[pos].height <= 0);
        let mut candidates: Vec<(usize, HistoryItem)> = {
            let known = self.app.spent_coins.lock().unwrap();
            history
                .iter()
                .enumerate()
                .filter(|(_, item)| {
                    item.txid != coin.txid && known.may_spend(&item.txid, &outpoint)
                })
                .map(|(idx, item)| (idx, item.clone()))
                .collect()
        };
        candidates.sort_by_key(|(idx, item)| {
            let is_expected = expected.contains(&&item.txid);
            let group = if is_expected {
                0u8
            } else if coin_pos.is_none_or(|pos| *idx > pos) {
                1u8
            } else if coin_unconfirmed && item.height <= 0 {
                2u8
            } else {
                3u8
            };
            let order = if group == 3 { usize::MAX - *idx } else { *idx };
            (group, order)
        });
        for (_, item) in candidates {
            let transaction = self.transaction(&item.txid).await?;
            let mut inputs = transaction.inputs.iter();
            if inputs.any(|input| input.outpoint() == outpoint) {
                self.moves.insert(item.txid, transaction.clone());
                let is_confirmed = item.height > 0;
                return Ok(Fate::Spent {
                    transaction,
                    is_confirmed,
                });
            }
        }
        Ok(match is_known {
            true => Fate::Unspent { height: 0 },
            false => Fate::Unknown,
        })
    }

    /// Follows the collateral from the coin of `seen` to where it is now.
    /// `None` when the chain does not show that coin.
    async fn walk(
        &mut self,
        mut seen: StoredOption,
        expected: &[&String],
    ) -> Result<Option<StoredOption>> {
        let mut is_first = true;
        while !seen.option.status.is_over() {
            let script = seen.option.locking_bytecode()?;
            let fate = match self.fate(&script, &seen.option.coin, expected).await {
                // What was found so far counts, and the next look goes on from there.
                Err(_) if !is_first && self.reads == MAX_READS => break,
                fate => fate?,
            };
            match fate {
                Fate::Unspent { height } => {
                    if height > 0 {
                        seen.confirmed_txid = Some(seen.option.coin.txid.clone());
                        self.tell_age(&mut seen, height).await?;
                    }
                    break;
                }
                Fate::Spent {
                    transaction,
                    is_confirmed,
                } => {
                    seen.option = seen.option.after(&transaction)?;
                    if is_confirmed {
                        seen.confirmed_txid = Some(transaction.txid());
                    }
                }
                Fate::Unknown if is_first => return Ok(None),
                // Its transaction was just read, so the coin is there.
                Fate::Unknown => break,
            }
            is_first = false;
        }
        Ok(Some(seen))
    }

    /// Notes from when on the age of the coin counts, where an early auction goes by it.
    async fn tell_age(&self, seen: &mut StoredOption, height: i64) -> Result<()> {
        let option = &mut seen.option;
        let has_age = option.terms.early.is_some() && option.status == OptionStatus::Bought;
        if has_age && (option.aged_from.is_none() || seen.aged_at_height != Some(height)) {
            let before = self.app.chain()?.median_time_past(height - 1).await?;
            option.aged_from = Some(before);
            seen.aged_at_height = Some(height);
        }
        Ok(())
    }

    /// Where the chain says the collateral is now, and whether it misses a coin there that was
    /// in a block. `None` when it shows nothing of the option.
    async fn sight(&mut self, stored: &StoredOption) -> Result<(Option<StoredOption>, bool)> {
        let expected = stored.option.trail();
        let seen = self.walk(stored.as_confirmed()?, &expected).await?;
        if seen.is_some() || stored.confirmed_txid.is_none() {
            return Ok((seen, false));
        }
        match self.walk(stored.as_offered()?, &expected).await? {
            Some(seen) => Ok((Some(seen), true)),
            None => bail!("the chain server does not show a coin that was in a block"),
        }
    }
}

/// Shortens a list to what may be listed. Each kind has half of the room, and
/// what the other one leaves, because coins and dollars cannot be compared.
fn cut<K: Ord>(
    options: Vec<Arc<StoredOption>>,
    rank: impl Fn(&OptionRecord) -> K,
) -> Vec<Arc<StoredOption>> {
    let is_call = |stored: &Arc<StoredOption>| stored.option.kind == OptionKind::Call;
    let (mut calls, mut puts): (Vec<_>, Vec<_>) = options.into_iter().partition(is_call);
    let room_beside = |other: &[_]| MAX_LISTED_OPTIONS - other.len().min(MAX_LISTED_OPTIONS / 2);
    let rooms = [room_beside(&puts), room_beside(&calls)];
    for (kind, room) in [&mut calls, &mut puts].into_iter().zip(rooms) {
        kind.sort_by_key(|stored| rank(&stored.option));
        kind.truncate(room);
    }
    calls.append(&mut puts);
    calls
}

impl App {
    /// Whether options can be offered on this server.
    pub fn has_options(&self) -> bool {
        self.chain.is_some() && !self.config.option_dollars.is_empty()
    }

    /// The dollar an option is in, which has to be one that new ones here may be in.
    pub fn dollar_of(
        &self,
        terms: &OptionTerms,
        collateral: &Assets,
    ) -> Result<&'static DollarToken> {
        let dollars = &self.config.option_dollars;
        let token = terms.dollars(collateral);
        let is_it = |dollar: &&&DollarToken| token.is_some_and(|t| t.category == dollar.category);
        let Some(dollar) = dollars.iter().find(is_it) else {
            let symbols: Vec<_> = dollars.iter().map(|dollar| dollar.symbol).collect();
            bail!("Options here are in {} only.", symbols.join(" or "));
        };
        Ok(dollar)
    }

    /// How large an option is among those of its kind: the satoshis of a call, and for a put its
    /// dollars. The smallest units of two dollar tokens cannot be compared.
    fn size(&self, option: &OptionRecord) -> i128 {
        let collateral = &option.coin.assets;
        let Some(token) = &collateral.token else {
            return collateral.satoshis.into();
        };
        let mut known = dollar_tokens(self.config.network).iter();
        let dollar = known.find(|dollar| dollar.category == token.category);
        dollar.map_or(0, |dollar| dollar.millionths(token.amount))
    }

    /// Whether the page shows options: also without new ones, while somebody still has one.
    pub fn shows_options(&self) -> bool {
        let is_live = |stored: &Arc<StoredOption>| {
            matches!(
                stored.option.status,
                OptionStatus::Open | OptionStatus::Bought
            )
        };
        self.has_options() || self.chain.is_some() && self.store.options().iter().any(is_live)
    }

    fn stored_option(&self, id: &str) -> Result<StoredOption> {
        let stored = self.store.option(id);
        stored
            .map(|stored| (*stored).clone())
            .ok_or_else(|| Error::new("Option not found."))
    }

    /// Newest first. Strangers can fill the book, and can write options in the
    /// name of any key. So a list that gets too long keeps the newest of what one
    /// of the keys itself has bought or written, and then the largest.
    pub fn list_options(&self, query: &OptionsQuery) -> Vec<OptionRecord> {
        let keys: Option<Vec<&str>> = query.public_keys.as_deref().map(|k| k.split(',').collect());
        let is_one_of = |key: &str| keys.as_ref().is_some_and(|keys| keys.contains(&key));
        let is_held =
            |option: &OptionRecord| option.holder_pubkey.as_deref().is_some_and(is_one_of);
        let is_written = |option: &OptionRecord| is_one_of(&option.terms.writer_pubkey);
        let now = self.now_seconds();
        let mut options = self.store.options();
        options.retain(|stored| {
            let option = &stored.option;
            if query.ended && option.terms.expiry > now && option.terms.auction().is_none() {
                return false;
            }
            if let Some(key) = &query.watched_by {
                let early = option.terms.early.as_ref();
                if early.and_then(|early| early.watch_pubkey.as_ref()) != Some(key) {
                    return false;
                }
            }
            if keys.is_some() {
                let has_status = query.status.is_none_or(|status| option.status == status);
                return has_status && (is_held(option) || is_written(option));
            }
            let has_ended = option.status == OptionStatus::Open && option.terms.offer_end <= now;
            option.status == query.status.unwrap_or(OptionStatus::Open) && !has_ended
        });
        if options.len() > MAX_LISTED_OPTIONS {
            options = cut(options, |option| {
                let is_sure = is_held(option) || option.signed_by_writer && is_written(option);
                let last = match is_sure {
                    true => option.created_at_ms.into(),
                    false => self.size(option),
                };
                (option.end().is_none(), !is_sure, Reverse(last))
            });
        }
        options.sort_by_key(|stored| Reverse(stored.option.created_at_ms));
        options.truncate(query.limit.unwrap_or(MAX_LISTED_OPTIONS));
        let records = options.iter().map(|stored| stored.option.clone());
        records.collect()
    }

    // -- offering, and whatever is done with an offer or an option -----------

    /// Lists the offers one transaction makes. The terms come from its
    /// announcement, never from the caller. When the writer pays for them with
    /// offers that were listed, those are over.
    pub async fn submit_options(&self, request: SubmitOfferRequest) -> Result<Vec<OptionRecord>> {
        let chain = self.chain()?;
        if !self.has_options() {
            bail!("There are no options on this server, or no new ones any more.");
        }
        let (transaction, is_new) = request.transaction(chain).await?;
        let lock = self.locks.lock(&transaction.txid()).await;
        let mut offers = self.announced_options(&transaction)?;
        let (terms, now) = (&offers[0].terms, self.now_seconds());
        if terms.expiry > now + MAX_OPTION_SECONDS {
            bail!("An option may run for a year at most.");
        }
        if is_new && terms.offer_end <= now {
            bail!("The offer would end before it starts.");
        }
        // The same transaction may come twice, and the fee that is due moves with the price.
        let unknown = offers
            .iter()
            .filter(|offer| is_new && self.store.option(&offer.id).is_none());
        for offer in unknown {
            self.check_option_fee(&offer.terms, &offer.coin.assets)?;
        }
        let writer = terms.writer_pubkey.clone();
        let signed_by_writer = self.is_signed_by(&transaction, &writer).await?;
        for offer in &mut offers {
            offer.signed_by_writer = signed_by_writer;
        }
        if is_new {
            if let Err(error) = chain.broadcast(&transaction).await {
                if chain.tip().await.is_ok() {
                    return Err(error);
                }
                self.look_out_for(offers)?;
                bail!("The network does not answer, so it is not known whether the offer went out. If it did, it is listed as soon as the network answers again. ({error})");
            }
        }
        let mut look = Look::new(self);
        let (mut listed, mut found, mut refused) = (Vec::new(), Vec::new(), None);
        for offer in offers {
            let known = self.store.option(&offer.id);
            if let Some(known) = known.filter(|k| k.option.status != OptionStatus::Dropped) {
                listed.push(known.option.clone());
                continue;
            }
            // It may have been bought since, and its holder looks for a server that knows it.
            let offered = StoredOption::new(offer);
            let stored = match look.sight(&offered).await.map(|(seen, _)| seen) {
                Ok(Some(seen)) if seen.option.status.is_over() => continue,
                Ok(Some(seen)) => seen,
                // It was sent just now. The next looks follow it.
                _ if is_new => offered,
                Ok(None) => continue,
                Err(error) => return Err(error),
            };
            // It went out elsewhere. One that is bought already is listed for its holder.
            let option = &stored.option;
            if !is_new && option.status == OptionStatus::Open {
                if let Err(error) = self.check_option_fee(&option.terms, &option.coin.assets) {
                    refused = Some(error);
                    continue;
                }
            }
            listed.push(stored.option.clone());
            found.push(stored);
        }
        self.save_options(found)?;
        // Whoever waits for this lock may hold one of those that come next.
        drop(lock);
        let (spent, _locks) = self.lock_spent(&transaction).await;
        // Somebody else may have written down meanwhile what became of one.
        let moved = spent
            .iter()
            .filter_map(|id| self.moved(id, &transaction).ok());
        self.save_options(moved.collect())?;
        if listed.is_empty() {
            let nothing = "The chain shows nothing of this transaction that is still open.";
            return Err(refused.unwrap_or_else(|| Error::new(nothing)));
        }
        Ok(listed)
    }

    /// The ids of the listed options whose coins a transaction spends, and the
    /// locks of all of them.
    async fn lock_spent(
        &self,
        transaction: &Transaction,
    ) -> (Vec<String>, Vec<OwnedMutexGuard<()>>) {
        let inputs = transaction.inputs.iter();
        let spent: Vec<_> = inputs
            .map(|input| (hex::encode(input.prev_txid), input.prev_vout))
            .collect();
        let coins: HashSet<(&str, u32)> = spent.iter().map(|(txid, n)| (&**txid, *n)).collect();
        let mut options = self.store.options();
        options.retain(|stored| {
            let coin = &stored.option.coin;
            coins.contains(&(&*coin.txid, coin.vout))
        });
        // They are in the order of their ids, and so are the locks: two transactions cannot wait for each other.
        let mut offerings: Vec<_> = options
            .iter()
            .map(|stored| stored.offering_txid())
            .collect();
        offerings.dedup();
        let mut locks = Vec::new();
        for txid in offerings {
            locks.push(self.locks.lock(txid).await);
        }
        let ids = options.iter().map(|stored| stored.option.id.clone());
        (ids.collect(), locks)
    }

    /// A listed option once a transaction has spent its coin.
    fn moved(&self, id: &str, transaction: &Transaction) -> Result<StoredOption> {
        let stored = self.stored_option(id)?;
        Ok(StoredOption {
            option: stored.option.after(transaction)?,
            absent: None,
            ..stored
        })
    }

    /// Whether this key signed the transaction of an offer. The first input that
    /// shows the key, or that takes back an older offer or a spot order of the key,
    /// has to be of a coin that nobody else can spend like that. So one more
    /// transaction is read.
    pub(crate) async fn is_signed_by(
        &self,
        transaction: &Transaction,
        writer: &str,
    ) -> Result<bool> {
        let order_of = |input: &TxInput| {
            let order = taken_back_by(&input.unlocking_bytecode);
            order.filter(|(maker, _)| maker == writer)
        };
        let key = hex::decode(writer).unwrap_or_default();
        let takes_back = |input: &TxInput| {
            let spend = decode_spend(&input.unlocking_bytecode);
            matches!(spend, Ok(OptionSpend::Cancel))
        };
        let mut inputs = transaction.inputs.iter();
        let signed = inputs.find(|i| {
            takes_back(i) || i.unlocking_bytecode.ends_with(&key) || order_of(i).is_some()
        });
        let Some(input) = signed else {
            return Ok(false);
        };
        let from = hex::encode(input.prev_txid);
        let parent = self.chain()?.transaction(&from).await?;
        let own_script = if let Some((_, script)) = order_of(input) {
            Some(script)
        } else if takes_back(input) {
            let mut outputs = parent.outputs.iter();
            let old = outputs.find_map(|output| decode_announcement(&output.locking_field));
            let old = old.filter(|old| old.writer_pubkey == writer);
            old.and_then(|old| old.locking_bytecode(None).ok())
        } else {
            locking_bytecode_of_key(writer).ok()
        };
        let coin = parent.outputs.get(input.prev_vout as usize);
        // Somebody can have put an NFT into an order.
        let coin = coin.and_then(|coin| coin.nft_contents().ok());
        Ok(coin.is_some_and(|(_, _, script)| own_script.as_deref() == Some(script)))
    }

    /// Keeps offers that may or may not have gone out, for the next looks to find.
    fn look_out_for(&self, mut offers: Vec<OptionRecord>) -> Result<()> {
        offers.retain(|offer| self.store.option(&offer.id).is_none());
        let unclear = offers.into_iter().map(|offer| {
            let status = OptionStatus::Dropped;
            StoredOption::new(OptionRecord { status, ..offer })
        });
        self.save_options(unclear.collect())
    }

    /// The offers in a transaction: each output that holds what its announcement says.
    fn announced_options(&self, transaction: &Transaction) -> Result<Vec<OptionRecord>> {
        if self.config.option_dollars.is_empty() {
            bail!("There are no options on this server, or no new ones any more.");
        }
        let mut outputs = transaction.outputs.iter();
        let Some(terms) = outputs.find_map(|output| decode_announcement(&output.locking_field))
        else {
            bail!("The transaction announces no valid option.");
        };
        let (script, txid) = (terms.locking_bytecode(None)?, transaction.txid());
        let mut options = Vec::new();
        for (vout, output) in transaction.outputs.iter().enumerate() {
            let Ok((assets, locking)) = output.contents() else {
                continue;
            };
            if locking != script || terms.check_collateral(&assets).is_err() {
                continue;
            }
            self.dollar_of(&terms, &assets)?;
            options.push(OptionRecord {
                id: format!("{txid}:{vout}"),
                kind: terms.kind(),
                terms: terms.clone(),
                status: OptionStatus::Open,
                signed_by_writer: false,
                coin: Holding {
                    txid: txid.clone(),
                    vout: vout as u32,
                    assets,
                },
                holder_pubkey: None,
                bought_txid: None,
                closed_txid: None,
                payout: None,
                early_strike: None,
                earlier_coins: Vec::new(),
                aged_from: None,
                created_at_ms: self.now_ms(),
            });
        }
        options.truncate(MAX_LOTS);
        if options.is_empty() {
            bail!("No output of the transaction holds the option it announces.");
        }
        Ok(options)
    }

    /// Sends a signed transaction that buys, uses, settles or cancels options,
    /// and records what it did to each. All of them have to be listed here.
    pub async fn submit_option_spends(&self, signed_hex: &str) -> Result<Vec<OptionRecord>> {
        let transaction = Transaction::decode_hex(signed_hex.trim())?;
        let is_option = |input: &&TxInput| decode_spend(&input.unlocking_bytecode).is_ok();
        let coins = transaction.inputs.iter().filter(is_option);
        let coins: HashSet<String> = coins.map(TxInput::outpoint).collect();
        if coins.is_empty() {
            bail!("The transaction does not spend an option.");
        }
        let (spent, _locks) = self.lock_spent(&transaction).await;
        if spent.len() < coins.len() {
            bail!("An option in this transaction is not listed here any more. Somebody may have bought or used it.");
        }
        // Orders can pay the strike in the same transaction.
        let (orders, _spot_locks) = self.lock_spot_spent(&transaction, None).await?;
        let filled = self.spent_on_time(&transaction, &orders)?;
        let mut updated = Vec::new();
        for id in &spent {
            let before = self.stored_option(id)?.option;
            let is_offer = before.status == OptionStatus::Open;
            let moved = self.moved(id, &transaction)?;
            let next = &moved.option;
            let starts = before.terms.auction().is_none() && next.terms.auction().is_some();
            if starts && !next.terms.has_time_for_auction(self.now_seconds()) {
                bail!("This hedge ends before an auction would be over. After its end anybody can settle it for all of its dollars.");
            }
            // The covenant cannot see that a time has passed; the writer still said when the offer ends.
            let is_late = moved.option.terms.offer_end <= self.now_seconds();
            if is_offer && moved.option.status == OptionStatus::Bought && is_late {
                bail!("This offer has ended.");
            }
            updated.push(moved);
        }
        self.send_spending(&transaction, &orders).await?;
        let options = updated.iter().map(|stored| stored.option.clone());
        let options = options.collect();
        self.save_options(updated)?;
        self.save_spot(filled)?;
        Ok(options)
    }

    /// Sends a claim of test dollars and returns its id. Nothing else goes out this way.
    pub async fn claim_test_dollars(&self, signed_hex: &str) -> Result<String> {
        if self.config.network != Network::Chipnet || !self.has_options() {
            bail!("There are no test dollars on this network.");
        }
        let transaction = Transaction::decode_hex(signed_hex.trim())?;
        let first = transaction.outputs.first().map(|output| output.contents());
        let faucet = faucet_locking_bytecode();
        if !matches!(first, Some(Ok((_, locking))) if locking == faucet) {
            bail!("This is not a claim of test dollars.");
        }
        self.chain()?.broadcast(&transaction).await
    }

    // -- following the chain -------------------------------------------------

    /// One lock for everything one transaction offered.
    async fn lock_option(&self, id: &str) -> OwnedMutexGuard<()> {
        let (txid, _) = id.split_once(':').unwrap_or((id, ""));
        self.locks.lock(txid).await
    }

    /// Stores what is new about these records, and tells the connected pages
    /// which of them changed.
    fn save_options(&self, mut options: Vec<StoredOption>) -> Result<()> {
        let mut news = Vec::new();
        for stored in &mut options {
            let bought_txid = &stored.option.bought_txid;
            stored.bought_at_ms = match self.store.option(&stored.option.id) {
                Some(known) if known.option.bought_txid == *bought_txid => known.bought_at_ms,
                Some(_) if bought_txid.is_some() => Some(self.now_ms()),
                // Not bought, or bought before this server knew it, and then it cannot say when.
                _ => None,
            };
        }
        options.retain(|stored| {
            let known = self.store.option(&stored.option.id);
            if known.as_ref().is_none_or(|k| k.option != stored.option) {
                news.push(stored.option.clone());
            }
            known.as_deref() != Some(stored)
        });
        if options.is_empty() {
            return Ok(());
        }
        self.store.save(Changes {
            options,
            ..Changes::default()
        })?;
        for option in news {
            self.publish(json!({"type": "option_updated", "option": option}));
        }
        Ok(())
    }

    /// Brings a record in line with the chain: at once when the chain shows more
    /// or something else, and only after a while when it shows less. The caller
    /// holds the lock of the option.
    async fn follow_option(&self, look: &mut Look<'_>, stored: StoredOption) -> Result<()> {
        let (seen, misses_a_block) = look.sight(&stored).await?;
        let updated = match seen {
            Some(seen) if !stored.option.is_ahead_of(&seen.option) => seen,
            None if stored.option.status == OptionStatus::Dropped => return Ok(()),
            behind => {
                let absent = self.absence(stored.absent.as_ref());
                // What was in a block gives way to something else in its place at once, and to
                // nothing only when the chain server cannot just be behind any more.
                let is_recent = self.now_ms() - absent.since_ms < GONE_FROM_A_BLOCK_AFTER_MS;
                if !self.is_gone(&absent) || (misses_a_block && is_recent) {
                    let absent = Some(absent);
                    StoredOption { absent, ..stored }
                } else if let Some(seen) = behind {
                    seen
                } else {
                    let mut dropped = stored.as_confirmed()?;
                    dropped.option.status = OptionStatus::Dropped;
                    dropped
                }
            }
        };
        self.save_options(vec![updated])
    }

    /// Looks at every option that is not over for good, one offering transaction at a time.
    pub async fn refresh_options(&self) {
        // In the order of their ids, which begin with that transaction.
        let mut watched = self.store.options();
        watched.retain(|stored| stored.is_watched(self.now_seconds()));
        for lots in watched.chunk_by(|a, b| a.offering_txid() == b.offering_txid()) {
            let _lock = self.locks.lock(lots[0].offering_txid()).await;
            let mut look = Look::new(self);
            for id in lots.iter().map(|lot| &lot.option.id) {
                let followed = match self.stored_option(id) {
                    Ok(stored) => self.follow_option(&mut look, stored).await,
                    Err(error) => Err(error),
                };
                if let Err(error) = followed {
                    eprintln!("Option {id} skipped: {error}");
                }
            }
        }
    }

    /// Sends home what nobody bought, and what nobody used or settled in time.
    /// The covenant lets anyone do it and fixes the destination. Returns how
    /// many were sent.
    pub async fn reclaim_ended_options(&self) -> Result<usize> {
        // A locktime is final once the median time past is above it.
        let has_ended =
            |option: &OptionRecord, clock: i64| option.end().is_some_and(|end| end < clock);
        let send = |option: &OptionRecord| {
            build_reclaim(&option.terms, option.holder_pubkey.as_deref(), &option.coin)
        };
        self.move_options(has_ended, send, "sent home").await
    }

    /// Brings options back to rest whose early auction nobody took part in. Anyone may do
    /// that too. Returns how many it were.
    pub async fn rest_failed_auctions(&self) -> Result<usize> {
        let has_failed = |option: &OptionRecord, clock: i64| {
            let is_on = option.status == OptionStatus::Bought && option.terms.auction().is_some();
            let open = EARLY_STEPS * AGE_STEP_SECONDS;
            // An auction that is still on after the end gives the BCH away for next to nothing,
            // until the option goes home.
            is_on
                && option.aged_from.is_some_and(|from| from + open <= clock)
                && option.terms.home_time(true) >= clock
        };
        let rest = |option: &OptionRecord| {
            let holder = option.holder_pubkey.as_deref().unwrap_or_default();
            build_resume(&option.terms, holder, &option.coin)
        };
        self.move_options(has_failed, rest, "brought back to rest")
            .await
    }

    /// Sends a transaction without a signature for every option that is due by the
    /// clock of the network.
    async fn move_options(
        &self,
        is_due: impl Fn(&OptionRecord, i64) -> bool,
        build: impl Fn(&OptionRecord) -> Result<Draft>,
        what: &str,
    ) -> Result<usize> {
        let mut due = self.store.options();
        due.retain(|stored| is_due(&stored.option, self.now_seconds()));
        if due.is_empty() {
            return Ok(0);
        }
        let clock = self.chain()?.tip().await?.median_time_past;
        let mut moved = 0;
        for stored in due {
            let id = &stored.option.id;
            let _lock = self.lock_option(id).await;
            // It may have been used while the lock was taken.
            let stored = self.stored_option(id)?;
            if !is_due(&stored.option, clock) {
                continue;
            }
            let sent = match build(&stored.option) {
                Ok(draft) => self.send_move(stored, draft).await,
                Err(error) => Err(error),
            };
            match sent {
                Ok(()) => moved += 1,
                Err(error) => eprintln!("Option {id} not {what}: {error}"),
            }
        }
        Ok(moved)
    }

    async fn send_move(&self, stored: StoredOption, draft: Draft) -> Result<()> {
        let transaction = draft.unsigned.transaction;
        self.chain()?.broadcast(&transaction).await?;
        let option = stored.option.after(&transaction)?;
        self.save_options(vec![StoredOption {
            option,
            absent: None,
            ..stored
        }])
    }

    /// Forgets old offers that nobody bought. A writer who follows the price makes many.
    pub fn forget_unsold_options(&self) -> Result<()> {
        let mut unsold = self.store.options();
        unsold.retain(|stored| stored.is_forgettable(self.now_seconds()));
        if unsold.is_empty() {
            return Ok(());
        }
        let ids = unsold.iter().map(|stored| stored.option.id.clone());
        self.store.save(Changes {
            forgotten_options: ids.collect(),
            ..Changes::default()
        })
    }
}

#[cfg(test)]
#[path = "options_tests.rs"]
mod tests;
