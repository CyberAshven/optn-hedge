//! The book of options without an oracle (`contracts/option.cash`). It lists
//! offers from their transactions, follows each one on the chain until it is
//! over, and sends home what nobody bought or used in time. Pages and bots
//! build and sign every transaction themselves; the covenant decides what is
//! allowed, so anybody can run the same thing next to it.

use crate::app::App;
use crate::offers::{SubmitOfferRequest, LOOK_FOR_DROPPED_SECONDS};
use crate::records::{OptionRecord, OptionStatus, StoredOption};
use crate::store::Changes;
use optn_core::draft::Holding;
use optn_core::option::{
    build_reclaim, decode_announcement, decode_spend, OptionSpend, OptionTerms, MAX_LOTS,
};
use optn_core::tokens::{dollar_tokens, faucet_locking_bytecode};
use optn_core::tx::{TokenAmount, Transaction, TxInput};
use optn_core::{bail, Error, Result};
use serde::Deserialize;
use serde_json::json;
use std::cmp::Reverse;

pub const MAX_LISTED_OPTIONS: usize = 2_000;
/// The longest an option may run. The writer's coins are locked for that long.
const MAX_OPTION_SECONDS: i64 = 366 * 86_400;

/// Which options to list: by default the ones on offer.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OptionsQuery {
    pub status: Option<OptionStatus>,
    /// Written or held by one of these keys, separated by commas. Lists every status by default.
    pub public_keys: Option<String>,
    pub limit: Option<usize>,
}

/// What became of a coin.
enum Fate {
    Unspent {
        is_confirmed: bool,
    },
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
        let is_spend = |input: &&TxInput| input.outpoint() == coin;
        let input = transaction.inputs.iter().find(is_spend);
        let Some(input) = input.filter(|_| !self.status.is_over()) else {
            bail!(
                "The transaction does not spend this option; somebody may have done so meanwhile."
            );
        };
        let txid = transaction.txid();
        let mut next = self.clone();
        next.status = match decode_spend(&input.unlocking_bytecode)? {
            OptionSpend::Take { buyer_pubkey } => {
                // The covenant puts the option into the first output.
                (next.coin.txid, next.coin.vout) = (txid.clone(), 0);
                next.holder_pubkey = Some(buyer_pubkey);
                next.bought_txid = Some(txid);
                next.status = OptionStatus::Bought;
                return Ok(next);
            }
            OptionSpend::Cancel => OptionStatus::Cancelled,
            OptionSpend::Exercise => OptionStatus::Exercised,
            OptionSpend::Reclaim if self.holder_pubkey.is_some() => OptionStatus::Expired,
            OptionSpend::Reclaim => OptionStatus::Refunded,
        };
        next.closed_txid = Some(txid);
        Ok(next)
    }

    /// The transactions that moved the collateral on, oldest first.
    fn trail(&self) -> Vec<&String> {
        let moves = [&self.bought_txid, &self.closed_txid];
        moves.into_iter().flatten().collect()
    }

    /// From when on anyone may send the collateral home.
    fn end(&self) -> Option<i64> {
        match self.status {
            OptionStatus::Open => Some(self.terms.offer_end),
            OptionStatus::Bought => Some(self.terms.expiry),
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
        }
    }

    /// The record as of the last of its transactions that cannot vanish any
    /// more, or as it was first offered.
    fn as_confirmed(&self) -> Result<StoredOption> {
        let mut option = self.option.clone();
        option.closed_txid = None;
        if option.bought_txid.is_some() && option.bought_txid == self.confirmed_txid {
            option.status = OptionStatus::Bought;
        } else {
            let first_coin = option.id.split_once(':');
            let Some((txid, Ok(vout))) = first_coin.map(|(txid, vout)| (txid, vout.parse())) else {
                bail!("Option {} has no valid id.", option.id);
            };
            (option.coin.txid, option.coin.vout) = (txid.into(), vout);
            option.status = OptionStatus::Open;
            option.holder_pubkey = None;
            option.bought_txid = None;
        }
        Ok(StoredOption {
            option,
            confirmed_txid: self.confirmed_txid.clone(),
            absent: None,
        })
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
}

impl App {
    /// Whether options can be offered on this server.
    pub fn has_options(&self) -> bool {
        self.chain.is_some() && !dollar_tokens(self.config.network).is_empty()
    }

    fn stored_option(&self, id: &str) -> Result<StoredOption> {
        let stored = self.store.option(id);
        stored
            .map(|stored| (*stored).clone())
            .ok_or_else(|| Error::new("Option not found."))
    }

    /// Newest first.
    pub fn list_options(&self, query: &OptionsQuery) -> Vec<OptionRecord> {
        let keys: Option<Vec<&str>> = query.public_keys.as_deref().map(|k| k.split(',').collect());
        let status = match &keys {
            Some(_) => query.status,
            None => Some(query.status.unwrap_or(OptionStatus::Open)),
        };
        let is_party = |option: &OptionRecord, key: &str| {
            option.terms.writer_pubkey == key || option.holder_pubkey.as_deref() == Some(key)
        };
        let mut options = self.store.options();
        options.retain(|stored| {
            let option = &stored.option;
            status.is_none_or(|status| option.status == status)
                && keys
                    .as_ref()
                    .is_none_or(|keys| keys.iter().any(|key| is_party(option, key)))
        });
        options.sort_by_key(|stored| Reverse(stored.option.created_at_ms));
        options.truncate(
            query
                .limit
                .unwrap_or(MAX_LISTED_OPTIONS)
                .min(MAX_LISTED_OPTIONS),
        );
        options
            .into_iter()
            .map(|stored| stored.option.clone())
            .collect()
    }

    // -- offering, buying, exercising, cancelling ----------------------------

    /// Lists the offers one transaction makes. The terms come from its
    /// announcement, never from the caller.
    pub async fn submit_options(&self, request: SubmitOfferRequest) -> Result<Vec<OptionRecord>> {
        let chain = self.chain()?;
        let (transaction, is_new) = request.transaction(chain).await?;
        let _lock = self.locks.lock(&transaction.txid()).await;
        let offers = self.announced_options(&transaction)?;
        if is_new {
            check_times(&offers[0].terms, self.now_seconds())?;
            chain.broadcast(&transaction).await?;
        }
        let mut listed = Vec::new();
        for offer in offers {
            let known = self.store.option(&offer.id);
            if let Some(known) = known.filter(|k| k.option.status != OptionStatus::Dropped) {
                listed.push(known.option.clone());
                continue;
            }
            let mut stored = StoredOption::new(offer);
            if !is_new {
                // It may have been bought since, and its holder looks for a server that knows it.
                match self.sight(&stored).await? {
                    Some(seen) if !seen.option.status.is_over() => stored = seen,
                    _ => continue,
                }
            }
            self.save_option(stored.clone())?;
            listed.push(stored.option);
        }
        if listed.is_empty() {
            bail!("The chain shows nothing of this transaction that is still open.");
        }
        Ok(listed)
    }

    /// The offers in a transaction: each output that holds what its announcement says.
    fn announced_options(&self, transaction: &Transaction) -> Result<Vec<OptionRecord>> {
        let dollars = dollar_tokens(self.config.network);
        if dollars.is_empty() {
            bail!("There are no options on this network yet.");
        }
        let mut outputs = transaction.outputs.iter();
        let Some(terms) = outputs.find_map(|output| decode_announcement(&output.locking_field))
        else {
            bail!("The transaction announces no valid option.");
        };
        let is_dollar = |token: &TokenAmount| {
            let mut known = dollars.iter();
            known.any(|dollar| dollar.category == token.category)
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
            let mut tokens = terms.strike.token.iter().chain(&assets.token);
            if !tokens.all(is_dollar) {
                let symbols: Vec<_> = dollars.iter().map(|dollar| dollar.symbol).collect();
                bail!("Options here are in {} only.", symbols.join(", "));
            }
            options.push(OptionRecord {
                id: format!("{txid}:{vout}"),
                kind: terms.kind(),
                terms: terms.clone(),
                status: OptionStatus::Open,
                coin: Holding {
                    txid: txid.clone(),
                    vout: vout as u32,
                    assets,
                },
                holder_pubkey: None,
                bought_txid: None,
                closed_txid: None,
                created_at_ms: self.now_ms(),
            });
        }
        options.truncate(MAX_LOTS);
        if options.is_empty() {
            bail!("No output of the transaction holds the option it announces.");
        }
        Ok(options)
    }

    /// Sends a signed purchase, exercise or cancel, and records what it did.
    pub async fn submit_option_spend(&self, id: &str, signed_hex: &str) -> Result<OptionRecord> {
        let _lock = self.lock_option(id).await;
        let stored = self.stored_option(id)?;
        let transaction = Transaction::decode_hex(signed_hex.trim())?;
        let option = stored.option.after(&transaction)?;
        // The covenant cannot see that a time has passed; the writer still said when the offer ends.
        if option.status == OptionStatus::Bought && option.terms.offer_end <= self.now_seconds() {
            bail!("This offer has ended.");
        }
        self.chain()?.broadcast(&transaction).await?;
        let updated = StoredOption {
            option,
            absent: None,
            ..stored
        };
        self.save_option(updated.clone())?;
        Ok(updated.option)
    }

    /// Sends a claim of test dollars and returns its id. Nothing else goes out this way.
    pub async fn claim_test_dollars(&self, signed_hex: &str) -> Result<String> {
        if !self.has_options() {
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
    async fn lock_option(&self, id: &str) -> tokio::sync::OwnedMutexGuard<()> {
        let (txid, _) = id.split_once(':').unwrap_or((id, ""));
        self.locks.lock(txid).await
    }

    /// Stores a record and tells the connected pages when it changed for them.
    fn save_option(&self, stored: StoredOption) -> Result<()> {
        let known = self.store.option(&stored.option.id);
        if known.as_deref() == Some(&stored) {
            return Ok(());
        }
        self.store.save(Changes {
            options: vec![stored.clone()],
            ..Changes::default()
        })?;
        if known.is_none_or(|known| known.option != stored.option) {
            self.publish(json!({"type": "option_updated", "option": stored.option}));
        }
        Ok(())
    }

    async fn fate(&self, option: &OptionRecord, expected: &[&String]) -> Result<Fate> {
        let (chain, script) = (self.chain()?, option.locking_bytecode()?);
        let outpoint = option.coin.outpoint();
        let coins = chain.utxos(&script).await?;
        if let Some(coin) = coins.iter().find(|coin| coin.outpoint() == outpoint) {
            let is_confirmed = coin.height > 0;
            return Ok(Fate::Unspent { is_confirmed });
        }
        let mut history = chain.history(&script).await?;
        let known = history.len();
        history.retain(|item| item.txid != option.coin.txid);
        let is_known = history.len() < known;
        // Anybody can send something to this script, so the spend seen last
        // time comes first, and after it the newest.
        history.reverse();
        history.sort_by_key(|item| !expected.contains(&&item.txid));
        for item in history {
            let transaction = chain.transaction(&item.txid).await?;
            let mut inputs = transaction.inputs.iter();
            if inputs.any(|input| input.outpoint() == outpoint) {
                let is_confirmed = item.height > 0;
                return Ok(Fate::Spent {
                    transaction,
                    is_confirmed,
                });
            }
        }
        Ok(match is_known {
            true => Fate::Unspent {
                is_confirmed: false,
            },
            false => Fate::Unknown,
        })
    }

    /// Where the chain says the collateral is now. `None` when it shows nothing of the option.
    async fn sight(&self, stored: &StoredOption) -> Result<Option<StoredOption>> {
        let mut seen = stored.as_confirmed()?;
        let expected = stored.option.trail();
        let mut is_first = true;
        while !seen.option.status.is_over() {
            match self.fate(&seen.option, &expected).await? {
                Fate::Unspent { is_confirmed } => {
                    if is_confirmed {
                        seen.confirmed_txid = Some(seen.option.coin.txid.clone());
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
                Fate::Unknown if seen.confirmed_txid.as_ref() == Some(&seen.option.coin.txid) => {
                    bail!("the chain server does not show a coin that was in a block")
                }
                Fate::Unknown if is_first => return Ok(None),
                // Its transaction was just read, so the coin is there.
                Fate::Unknown => break,
            }
            is_first = false;
        }
        Ok(Some(seen))
    }

    /// Brings a record in line with the chain: at once when the chain shows more
    /// or something else, and only after a while when it shows less. The caller
    /// holds the lock of the option.
    async fn follow_option(&self, stored: StoredOption) -> Result<()> {
        let seen = self.sight(&stored).await?;
        let shows_less = |seen: &StoredOption| {
            let (trail, seen) = (stored.option.trail(), seen.option.trail());
            seen.len() < trail.len() && trail.starts_with(&seen)
        };
        let updated = match seen {
            Some(seen) if !shows_less(&seen) => seen,
            None if stored.option.status == OptionStatus::Dropped => return Ok(()),
            behind => {
                let absent = self.absence(stored.absent.as_ref());
                if !self.is_gone(&absent) {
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
        self.save_option(updated)
    }

    /// Looks at every option that is not over for good.
    pub async fn refresh_options(&self) {
        for stored in self.store.options() {
            if !stored.is_watched(self.now_seconds()) {
                continue;
            }
            let id = &stored.option.id;
            let _lock = self.lock_option(id).await;
            let followed = match self.stored_option(id) {
                Ok(stored) => self.follow_option(stored).await,
                Err(error) => Err(error),
            };
            if let Err(error) = followed {
                eprintln!("Option {id} skipped: {error}");
            }
        }
    }

    /// Sends home what nobody bought or used in time. The covenant lets anyone
    /// do it and fixes the destination. Returns how many were sent.
    pub async fn reclaim_ended_options(&self) -> Result<usize> {
        // A locktime is final once the median time past is above it.
        let has_ended =
            |option: &OptionRecord, clock: i64| option.end().is_some_and(|end| end < clock);
        let mut ended = self.store.options();
        ended.retain(|stored| has_ended(&stored.option, self.now_seconds()));
        if ended.is_empty() {
            return Ok(0);
        }
        let clock = self.chain()?.tip().await?.median_time_past;
        let mut reclaimed = 0;
        for stored in ended {
            let id = &stored.option.id;
            let _lock = self.lock_option(id).await;
            // It may have been used while the lock was taken.
            let stored = self.stored_option(id)?;
            if !has_ended(&stored.option, clock) {
                continue;
            }
            match self.reclaim_option(stored).await {
                Ok(()) => reclaimed += 1,
                Err(error) => eprintln!("Option {id} not sent home: {error}"),
            }
        }
        Ok(reclaimed)
    }

    async fn reclaim_option(&self, stored: StoredOption) -> Result<()> {
        let option = &stored.option;
        let draft = build_reclaim(&option.terms, option.holder_pubkey.as_deref(), &option.coin)?;
        let transaction = draft.unsigned.transaction;
        self.chain()?.broadcast(&transaction).await?;
        let option = option.after(&transaction)?;
        self.save_option(StoredOption {
            option,
            absent: None,
            ..stored
        })
    }
}

/// Refuses what is most likely a slip, before any coin is locked.
fn check_times(terms: &OptionTerms, now_seconds: i64) -> Result<()> {
    if terms.offer_end <= now_seconds {
        bail!("The offer would end before it starts.");
    }
    if terms.expiry > now_seconds + MAX_OPTION_SECONDS {
        bail!("An option may run for a year at most.");
    }
    Ok(())
}

#[cfg(test)]
#[path = "options_tests.rs"]
mod tests;
