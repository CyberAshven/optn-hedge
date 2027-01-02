// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! Copies of the terms of open contracts on Nostr relays, for the day when this server and its data
//! are gone. With the terms anybody can pay a contract out. A server with the key also reads its
//! copies back at start and every six hours, and takes over any contract that still holds coins on
//! the chain. Only on chipnet, and only with a key (`TERMS_KEY_FILE`). `docs/terms-copies.md`
//! describes the format.
//!
//! The terms are encrypted, which keeps them from those who only read the relays, and from nobody
//! else. The address of a funded contract is public on the chain, so whoever tries every address of
//! the chain can open the copies, and the payout shows the terms there anyway. Nothing on a public
//! relay can be taken back.

use crate::app::App;
use crate::chain::{all, Chain};
use crate::electrum::TOO_LONG;
use crate::nostr::{author_of, Event, Relay, RelayAddress, Talk, PATIENCE};
use crate::watcher::is_open;
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use optn_core::address::{address_to_locking_bytecode, Network};
use optn_core::anyhedge::contract_from_terms;
use optn_core::crypto::{sha256, Key};
use optn_core::terms::{copy_key, copy_tag, Terms, TERMS_BYTES};
use optn_core::types::{Contract, ContractStatus};
use optn_core::{bail, Error, Result};
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM, NONCE_LEN};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::time::timeout;

/// How often the server sees to the copies.
pub const ROUND: Duration = Duration::from_secs(60);
/// So many relays have to show the copy of a contract before it counts as safe.
pub const ENOUGH: usize = 3;
/// Longest that one relay holds up the others.
const VISIT: Duration = PATIENCE.saturating_mul(4);
/// A relay has to show all copies again after so long.
const LOOK_AGAIN_MS: i64 = 6 * 3_600_000;
/// How long a relay is left alone after a visit that failed. Each further one doubles it.
const REST_MS: i64 = 2 * 60_000;
const LONGEST_REST_MS: i64 = 3_600_000;
/// So many copies are asked for and handed over at once.
const AT_ONCE: usize = 50;
/// Events asked for per recovery page. `ask` hears 1,000 frames at most.
const PAGE_LIMIT: usize = 500;
/// Unknown contract addresses checked against the chain per recovery round.
const MAX_LOOKUPS_PER_ROUND: usize = 50;
/// Most pages read from one relay during one recovery sweep.
const MAX_PAGES_PER_SWEEP: usize = 40;
/// Most addresses remembered as already checked during one recovery sweep.
const MAX_CHECKED: usize = 20_000;
/// After so long a relay can throw a copy away. The longest contract runs for less than half of it.
const KEPT_FOR_SECONDS: i64 = 400 * 86_400;
/// Data of an application. A new event takes the place of the one that its author put under the same
/// tag `d` before (NIP-78).
const KIND: u32 = 30_078;

const VERSION: u8 = 1;
/// What the encryption adds to a text.
const SEAL_BYTES: usize = 16;
/// The key of a content, encrypted.
const LOCKED_KEY_BYTES: usize = 32 + SEAL_BYTES;
/// Which of the two locked keys in a copy is for this server. The first one is for whoever has the
/// address.
const FOR_THIS_SERVER: usize = 1;

/// What the server needs to find all of its copies again and to open them, without knowing any
/// address. It lies apart from the data, because it is for the day when those are gone.
#[derive(Clone)]
pub struct TermsKey {
    /// All copies have this one author.
    author: Key,
    recovery: [u8; 32],
}

impl TermsKey {
    pub fn parse(text: &str) -> Result<TermsKey> {
        let secret = hex::decode(text.trim()).ok();
        let Some(secret) = secret.and_then(|bytes| <[u8; 32]>::try_from(bytes).ok()) else {
            bail!("it has to hold 64 hex characters, such as `openssl rand -hex 32` writes.");
        };
        let key_for = |purpose: &[u8]| sha256(&[purpose, &secret].concat());
        Ok(TermsKey {
            author: Key::from_secret(&key_for(b"optn-hedge/terms/1/author:"))?,
            recovery: key_for(b"optn-hedge/terms/1/recovery:"),
        })
    }

    /// The copy of one contract. The terms get a new key each time, which is in there twice: under
    /// the key that follows from the address, and under the one of this server.
    fn copy_of(&self, sheet: &Sheet, now_seconds: i64) -> Event {
        let (mut nonce, mut key) = ([0; NONCE_LEN], [0; 32]);
        for random in [&mut nonce[..], &mut key[..]] {
            getrandom::fill(random).expect("the system has randomness");
        }
        // Each of the three keys sees this nonce once.
        let content = [
            &[VERSION],
            &nonce[..],
            &seal(&copy_key(&sheet.address), nonce, &key),
            &seal(&self.recovery, nonce, &key),
            &seal(&key, nonce, &sheet.terms),
        ]
        .concat();
        let end = now_seconds + KEPT_FOR_SECONDS;
        let tags = [("d", sheet.tag.clone()), ("expiration", end.to_string())];
        let tags = tags.map(|(name, value)| vec![name.to_string(), value]);
        let content = STANDARD.encode(content);
        Event::sign(&self.author, now_seconds, KIND, tags.to_vec(), content)
    }
}

impl fmt::Debug for TermsKey {
    fn fmt(&self, out: &mut fmt::Formatter) -> fmt::Result {
        out.write_str("TermsKey")
    }
}

fn cipher(key: &[u8]) -> LessSafeKey {
    LessSafeKey::new(UnboundKey::new(&AES_256_GCM, key).expect("a key of 32 bytes"))
}

fn seal(key: &[u8; 32], nonce: [u8; NONCE_LEN], text: &[u8]) -> Vec<u8> {
    let mut sealed = text.to_vec();
    let nonce = Nonce::assume_unique_for_key(nonce);
    cipher(key)
        .seal_in_place_append_tag(nonce, Aad::empty(), &mut sealed)
        .expect("a short text");
    sealed
}

fn unseal(key: &[u8], nonce: [u8; NONCE_LEN], sealed: &[u8]) -> Option<Vec<u8>> {
    let mut text = sealed.to_vec();
    let nonce = Nonce::assume_unique_for_key(nonce);
    let opened = cipher(key).open_in_place(nonce, Aad::empty(), &mut text);
    let length = opened.ok()?.len();
    text.truncate(length);
    Some(text)
}

/// The terms in the content of a copy, for whoever has the key to one of the two places in it.
fn open(content: &str, place: usize, key: &[u8; 32]) -> Option<[u8; TERMS_BYTES]> {
    let content = STANDARD.decode(content).ok()?;
    let (version, rest) = content.split_first()?;
    let (nonce, rest) = rest.split_first_chunk::<NONCE_LEN>()?;
    let (keys, terms) = rest.split_at_checked(2 * LOCKED_KEY_BYTES)?;
    if *version != VERSION {
        return None;
    }
    let key = unseal(key, *nonce, keys.chunks(LOCKED_KEY_BYTES).nth(place)?)?;
    unseal(&key, *nonce, terms)?.try_into().ok()
}

/// The terms of one contract as they go into its copies.
struct Sheet {
    address: String,
    tag: String,
    terms: [u8; TERMS_BYTES],
}

impl Sheet {
    fn of(contract: &Contract) -> Result<Sheet> {
        let address = contract.contract_address.clone();
        Ok(Sheet {
            tag: copy_tag(&address),
            terms: Terms::of(contract)?.to_bytes()?,
            address,
        })
    }
}

/// A relay, and what is known of it.
struct Keeper {
    relay: Relay,
    state: Mutex<State>,
    pull: Mutex<PullState>,
}

#[derive(Default)]
struct PullState {
    until: Option<i64>,
    done: bool,
    pages: usize,
    failures: u32,
    rests_until_ms: i64,
}

#[derive(Default)]
struct Sweep {
    /// From then on all relays are read again from the newest copy. 0 before the first sweep.
    next_at_ms: i64,
    /// Contract addresses already looked up (or skipped) in this or earlier sweeps.
    checked: HashSet<String>,
    /// Insertion order for FIFO eviction once `checked` reaches `MAX_CHECKED`.
    checked_order: VecDeque<String>,
    /// Verified candidate terms waiting to be checked against the chain, newest first.
    pending: VecDeque<Terms>,
    /// Addresses currently inside `pending`.
    queued: HashSet<String>,
}

impl Sweep {
    fn remember(&mut self, address: String) {
        if self.checked.insert(address.clone()) {
            self.checked_order.push_back(address);
            while self.checked_order.len() > MAX_CHECKED {
                if let Some(oldest) = self.checked_order.pop_front() {
                    self.checked.remove(&oldest);
                }
            }
        }
    }
}

#[derive(Default)]
struct State {
    /// The tags of the copies that it showed.
    shown: HashSet<String>,
    /// From then on it has to show all of them again. 0 after a visit that failed.
    look_at_ms: i64,
    /// Visits in a row that failed and got no further.
    failures: u32,
    rests_until_ms: i64,
}

/// Whether that moment is still to come. One that lies further ahead than it can have been set comes
/// from a clock that was wrong.
fn is_ahead(moment_ms: i64, now_ms: i64, longest_ms: i64) -> bool {
    (1..=longest_ms).contains(&(moment_ms - now_ms))
}

impl Keeper {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    fn pull(&self) -> MutexGuard<'_, PullState> {
        self.pull.lock().unwrap()
    }

    fn reset_pull(&self) {
        let mut pull = self.pull();
        pull.until = None;
        pull.done = false;
        pull.pages = 0;
    }

    fn note_pull_error(&self, error: &Error, now_ms: i64) {
        let mut pull = self.pull();
        if pull.failures == 0 {
            eprintln!(
                "Nostr relay {} is left out of recovery: {error}",
                self.relay.address
            );
        }
        let rest = REST_MS << pull.failures.min(10);
        pull.failures += 1;
        pull.rests_until_ms = now_ms + rest.min(LONGEST_REST_MS);
    }

    /// Which copies it has to show now. `None` while there is no reason to visit it.
    fn due(&self, sheets: &[Arc<Sheet>], now_ms: i64) -> Option<Vec<Arc<Sheet>>> {
        let state = self.state();
        if is_ahead(state.rests_until_ms, now_ms, LONGEST_REST_MS) {
            return None;
        }
        if !is_ahead(state.look_at_ms, now_ms, LOOK_AGAIN_MS) {
            // Also when there are none: whether it still answers should show before it is needed.
            return Some(sheets.to_vec());
        }
        let is_new = |sheet: &&Arc<Sheet>| !state.shown.contains(&sheet.tag);
        let due: Vec<_> = sheets.iter().filter(is_new).cloned().collect();
        (!due.is_empty()).then_some(due)
    }

    /// What came of a visit: the tags of the copies that it showed, and what went wrong, if anything
    /// did.
    fn note(&self, shown: HashSet<String>, outcome: Result<()>, now_ms: i64) {
        let mut state = self.state();
        match outcome {
            Ok(()) => {
                if state.failures > 0 {
                    println!("Nostr relay {} is back.", self.relay.address);
                }
                state.failures = 0;
                if !is_ahead(state.look_at_ms, now_ms, LOOK_AGAIN_MS) {
                    state.shown.clear();
                    state.look_at_ms = now_ms + LOOK_AGAIN_MS;
                }
                state.shown.extend(shown);
            }
            Err(error) => {
                if state.failures == 0 {
                    eprintln!("Nostr relay {} is left out: {error}", self.relay.address);
                }
                // One that takes only a few copies at a time still gets all of them soon.
                let is_better = shown.len() > state.shown.len();
                let in_vain = if is_better { 0 } else { state.failures };
                let rest = REST_MS << in_vain.min(10);
                *state = State {
                    shown,
                    look_at_ms: 0,
                    failures: in_vain + 1,
                    rests_until_ms: now_ms + rest.min(LONGEST_REST_MS),
                };
            }
        }
    }
}

/// What is known of the copies. It names no relay and no contract.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CopiesSeen {
    pub relays: usize,
    /// Those whose last visit went well.
    pub answering: usize,
    /// Funded contracts that are not paid out yet.
    pub contracts: usize,
    /// Those of them whose copy is on enough relays.
    pub safe: usize,
}

pub struct Copies {
    key: TermsKey,
    author: String,
    keepers: Vec<Keeper>,
    /// By the address of the contract. `None` for a record that no copy can be made of.
    sheets: Mutex<HashMap<String, Option<Arc<Sheet>>>>,
    sweep: Mutex<Sweep>,
    seen: Mutex<CopiesSeen>,
}

impl Copies {
    pub fn new(key: TermsKey, relays: Vec<RelayAddress>) -> Copies {
        let keeper = |address| Keeper {
            relay: Relay::new(address),
            state: Mutex::default(),
            pull: Mutex::default(),
        };
        let keepers: Vec<_> = relays.into_iter().map(keeper).collect();
        let relays = keepers.len();
        Copies {
            author: author_of(&key.author),
            key,
            keepers,
            sheets: Mutex::default(),
            sweep: Mutex::default(),
            seen: Mutex::new(CopiesSeen {
                relays,
                ..CopiesSeen::default()
            }),
        }
    }

    /// What the last round found.
    pub fn seen(&self) -> CopiesSeen {
        *self.seen.lock().unwrap()
    }

    /// The same for `/health`, together with the author of the copies. Anybody can publish events
    /// under the tag of a contract, and so many that the copy is lost among them. So whoever looks
    /// for it should ask for the author as well.
    pub fn report(&self) -> Value {
        let mut report = json!(self.seen());
        report["author"] = json!(self.author);
        report
    }

    /// One round: sees to it that every relay shows a copy of each of these contracts.
    async fn keep(&self, open: &[Arc<Contract>], now_ms: i64) {
        let sheets = self.sheets_of(open);
        let visits = self.keepers.iter();
        all(visits.map(|keeper| self.visit(keeper, &sheets, now_ms))).await;
        let is_safe = |sheet: &&Arc<Sheet>| {
            let shows_it = |keeper: &&Keeper| keeper.state().shown.contains(&sheet.tag);
            self.keepers.iter().filter(shows_it).count() >= ENOUGH
        };
        let is_well = |keeper: &&Keeper| keeper.state().look_at_ms > 0;
        *self.seen.lock().unwrap() = CopiesSeen {
            relays: self.keepers.len(),
            answering: self.keepers.iter().filter(is_well).count(),
            contracts: open.len(),
            safe: sheets.iter().filter(is_safe).count(),
        };
    }

    /// The terms of a contract never change, so they are worked out once.
    fn sheets_of(&self, open: &[Arc<Contract>]) -> Vec<Arc<Sheet>> {
        let mut sheets = self.sheets.lock().unwrap();
        let mut before = std::mem::take(&mut *sheets);
        for contract in open {
            let address = &contract.contract_address;
            let sheet = before.remove(address).unwrap_or_else(|| {
                let sheet = Sheet::of(contract).map(Arc::new);
                sheet
                    .inspect_err(|error| eprintln!("No copy of contract {address}: {error}"))
                    .ok()
            });
            sheets.insert(address.clone(), sheet);
        }
        sheets.values().flatten().cloned().collect()
    }

    async fn visit(&self, keeper: &Keeper, sheets: &[Arc<Sheet>], now_ms: i64) {
        let Some(due) = keeper.due(sheets, now_ms) else {
            return;
        };
        let mut shown = HashSet::new();
        let bring = self.bring(&keeper.relay, &due, now_ms.div_euclid(1_000), &mut shown);
        let late = |_| Err(Error::new("it takes too long"));
        let outcome = timeout(VISIT, bring).await.unwrap_or_else(late);
        keeper.note(shown, outcome, now_ms);
    }

    /// Sees to it that the relay shows a copy of each of these. The tags of those that it does show
    /// go into `shown`, also when something else goes wrong.
    async fn bring(
        &self,
        relay: &Relay,
        sheets: &[Arc<Sheet>],
        now_seconds: i64,
        shown: &mut HashSet<String>,
    ) -> Result<()> {
        let mut talk = relay.meet().await?;
        let mut outcome = Ok(());
        // Each part has a second of its own. Whoever asks for all copies of this server goes back
        // through them by time, because a relay shows only some hundred at once.
        for (seconds, some) in (0..).zip(sheets.chunks(AT_ONCE)) {
            let missing = self.missing(&mut talk, some, shown).await?;
            if missing.is_empty() {
                continue;
            }
            let copy_of = |sheet: &Arc<Sheet>| self.key.copy_of(sheet, now_seconds - seconds);
            let copies: Vec<Event> = missing.iter().map(copy_of).collect();
            let refusal = talk.give(&copies).await?;
            // What it shows counts, and not what it says.
            if !self.missing(&mut talk, &missing, shown).await?.is_empty() {
                let unsaid = || Error::new("it does not show what it took");
                outcome = Err(refusal.unwrap_or_else(unsaid));
            }
        }
        outcome
    }

    /// Those of which the relay does not show a copy that this server could use one day. The tags of
    /// the others go into `shown`.
    async fn missing(
        &self,
        talk: &mut Talk,
        sheets: &[Arc<Sheet>],
        shown: &mut HashSet<String>,
    ) -> Result<Vec<Arc<Sheet>>> {
        let tags: Vec<&str> = sheets.iter().map(|sheet| sheet.tag.as_str()).collect();
        let filter = json!({"kinds": [KIND], "#d": tags});
        let copies = talk.ask(&self.author, filter).await?;
        let is_there = |sheet: &Arc<Sheet>| {
            copies.iter().any(|copy| {
                copy.tag("d") == Some(&sheet.tag)
                    && open(&copy.content, FOR_THIS_SERVER, &self.key.recovery) == Some(sheet.terms)
            })
        };
        let (there, missing): (Vec<_>, _) = sheets.iter().cloned().partition(is_there);
        shown.extend(there.iter().map(|sheet| sheet.tag.clone()));
        Ok(missing)
    }

    /// Reads one page of our author's copies from this relay, newest first, and advances its cursor.
    async fn pull_page(&self, keeper: &Keeper, network: Network, now_ms: i64) -> Vec<(i64, Terms)> {
        let until = {
            let pull = keeper.pull();
            if pull.done || is_ahead(pull.rests_until_ms, now_ms, LONGEST_REST_MS) {
                return Vec::new();
            }
            if pull.pages >= MAX_PAGES_PER_SWEEP {
                drop(pull);
                keeper.pull().done = true;
                return Vec::new();
            }
            pull.until
        };
        let mut filter = json!({"kinds": [KIND], "limit": PAGE_LIMIT});
        if let Some(until) = until {
            filter["until"] = json!(until);
        }
        let ask = async {
            let mut talk = keeper.relay.meet().await?;
            talk.ask(&self.author, filter).await
        };
        let late = |_| Err(Error::new("it takes too long"));
        let events = match timeout(VISIT, ask).await.unwrap_or_else(late) {
            Ok(events) => events,
            Err(error) => {
                keeper.note_pull_error(&error, now_ms);
                return Vec::new();
            }
        };
        let matching: Vec<Event> = events
            .into_iter()
            .filter(|event| {
                event.kind == KIND
                    && event.tag("d").is_some()
                    && until.is_none_or(|limit| event.created_at <= limit)
            })
            .collect();
        let next = next_until(&matching);
        {
            let mut pull = keeper.pull();
            if pull.failures > 0 {
                println!("Nostr relay {} is back for recovery.", keeper.relay.address);
            }
            pull.failures = 0;
            pull.rests_until_ms = 0;
            pull.pages += 1;
            match next {
                Some(next) if pull.pages < MAX_PAGES_PER_SWEEP => pull.until = Some(next),
                _ => pull.done = true,
            }
        }
        let mut seen_ids = HashSet::new();
        let mut opened = Vec::new();
        for event in matching {
            if !seen_ids.insert(event.id.clone()) {
                continue;
            }
            if let Some(terms) = self.open_terms(&event, network) {
                opened.push((event.created_at, terms));
            }
        }
        opened
    }

    fn open_terms(&self, event: &Event, network: Network) -> Option<Terms> {
        let tag = event.tag("d")?;
        let bytes = open(&event.content, FOR_THIS_SERVER, &self.key.recovery)?;
        let terms = Terms::from_bytes(&bytes, network).ok()?;
        (copy_tag(&terms.contract_address) == tag).then_some(terms)
    }

    /// Starts a new recovery sweep when due, fills `pending` from relays if empty, and pops up to
    /// `MAX_LOOKUPS_PER_ROUND` unknown addresses to check against the chain.
    async fn next_candidates(
        &self,
        network: Network,
        now_ms: i64,
        is_known: impl Fn(&str) -> bool,
    ) -> Vec<Terms> {
        let need_pull = {
            let mut sweep = self.sweep.lock().unwrap();
            if !is_ahead(sweep.next_at_ms, now_ms, LOOK_AGAIN_MS) {
                sweep.next_at_ms = now_ms + LOOK_AGAIN_MS;
                sweep.pending.clear();
                sweep.queued.clear();
                for keeper in &self.keepers {
                    keeper.reset_pull();
                }
            }
            sweep.pending.is_empty()
        };
        if need_pull {
            let pulls = self.keepers.iter();
            let pages = all(pulls.map(|keeper| self.pull_page(keeper, network, now_ms))).await;
            let mut found: Vec<(i64, Terms)> = pages.into_iter().flatten().collect();
            found.sort_by_key(|a| std::cmp::Reverse(a.0));
            let mut sweep = self.sweep.lock().unwrap();
            for (_, terms) in found {
                let address = &terms.contract_address;
                if sweep.checked.contains(address) || sweep.queued.contains(address) {
                    continue;
                }
                if is_known(address) {
                    continue;
                }
                sweep.queued.insert(address.clone());
                sweep.pending.push_back(terms);
            }
        }
        let mut sweep = self.sweep.lock().unwrap();
        let mut batch = Vec::new();
        while batch.len() < MAX_LOOKUPS_PER_ROUND {
            let Some(terms) = sweep.pending.pop_front() else {
                break;
            };
            sweep.queued.remove(&terms.contract_address);
            if sweep.checked.contains(&terms.contract_address) || is_known(&terms.contract_address)
            {
                continue;
            }
            batch.push(terms);
        }
        batch
    }

    fn mark_checked(&self, address: String) {
        self.sweep.lock().unwrap().remember(address);
    }

    fn requeue_front(&self, mut terms: Vec<Terms>) {
        let mut sweep = self.sweep.lock().unwrap();
        for item in terms.drain(..).rev() {
            if sweep.queued.insert(item.contract_address.clone()) {
                sweep.pending.push_front(item);
            }
        }
    }

    fn requeue_back(&self, item: Terms) {
        let mut sweep = self.sweep.lock().unwrap();
        if sweep.queued.insert(item.contract_address.clone()) {
            sweep.pending.push_back(item);
        }
    }
}

/// The `until` value for the next page. If the page spans more than one second, stay at the oldest
/// second so no copy sharing it is dropped; otherwise step strictly earlier so paging always ends.
fn next_until(events: &[Event]) -> Option<i64> {
    let oldest = events.iter().map(|event| event.created_at).min()?;
    let has_newer = events.iter().any(|event| event.created_at > oldest);
    if has_newer {
        Some(oldest)
    } else {
        oldest.checked_sub(1)
    }
}

/// Checks cheaply whether a contract address holds a plain coin of the exact funding amount, so
/// dust or token spam on dead contract addresses cannot pollute the store.
async fn has_funding_coin(chain: &Chain, locking: &[u8], expected: i128) -> Result<bool> {
    if !chain.has_coins(locking).await? {
        return Ok(false);
    }
    let coins = chain.utxos(locking).await?;
    Ok(coins
        .iter()
        .any(|coin| coin.is_plain() && i128::from(coin.satoshis) == expected))
}

impl App {
    /// Whether this server already tracks the contract in a state the watcher still handles.
    fn is_covered(&self, address: &str) -> bool {
        let Some(existing) = self.store.contract(address) else {
            return false;
        };
        !matches!(
            existing.status,
            ContractStatus::AwaitingFunding | ContractStatus::Voided
        ) || self.is_watched(&existing)
    }

    /// Reads our own copies from Nostr relays (at start and every six hours, newest first in bounded
    /// pages) and takes over any unknown or unwatched contract that holds a plain coin of its exact
    /// funding amount on the chain.
    pub async fn take_over(&self) {
        let (Some(copies), Some(chain)) = (&self.copies, &self.chain) else {
            return;
        };
        let network = self.config.network;
        let now_ms = self.now_ms();
        let candidates = copies
            .next_candidates(network, now_ms, |address| self.is_covered(address))
            .await;
        let mut remaining = candidates.into_iter();
        while let Some(terms) = remaining.next() {
            let address = terms.contract_address.clone();
            let oracle_hex = hex::encode(terms.parameters.oracle_public_key);
            let contract = self.prices.oracle(&oracle_hex).and_then(|oracle| {
                contract_from_terms(
                    &terms,
                    &oracle.unit_code,
                    oracle.attestation_scaling,
                    network,
                    now_ms,
                )
            });
            let Ok(contract) = contract else {
                copies.mark_checked(address);
                continue;
            };
            let Ok(locking) = address_to_locking_bytecode(&address) else {
                copies.mark_checked(address);
                continue;
            };
            match has_funding_coin(chain, &locking, contract.output_satoshis()).await {
                Ok(false) => copies.mark_checked(address),
                Ok(true) => {
                    let _lock = self.locks.lock(&address).await;
                    let saved = if self.is_covered(&address) {
                        Ok(())
                    } else {
                        let record = match self.store.contract(&address) {
                            Some(existing) => Contract {
                                status: ContractStatus::AwaitingFunding,
                                created_at: now_ms,
                                dev_fee_outputs: Vec::new(),
                                funding_issue: None,
                                ..(*existing).clone()
                            },
                            None => contract,
                        };
                        self.update_contract(record).map(|_| {
                            println!("Took over funded contract {address} from Nostr copies.");
                        })
                    };
                    match saved {
                        Ok(()) => copies.mark_checked(address),
                        Err(error) => {
                            eprintln!("Could not store contract {address}: {error}");
                            copies.requeue_back(terms);
                        }
                    }
                }
                Err(error) if error == Error::new(TOO_LONG) => {
                    eprintln!("Skipped contract {address} during recovery: {error}");
                    copies.mark_checked(address);
                }
                Err(error) => {
                    eprintln!("Stopped contract recovery for this round: {error}");
                    copies.requeue_front(remaining.collect());
                    copies.requeue_back(terms);
                    break;
                }
            }
        }
    }

    /// Recovers unknown funded contracts from Nostr, then copies the terms of every open contract,
    /// if that is switched on.
    pub async fn keep_copies(&self) {
        self.take_over().await;
        if let Some(copies) = &self.copies {
            let mut contracts = self.store.contracts();
            contracts.retain(|contract| is_open(contract));
            copies.keep(&contracts, self.now_ms()).await;
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::nostr::tests::Manners::{self, *};
    use crate::nostr::tests::TestRelay;
    use crate::testing::{TempDir, World, DAY, WEEK};
    use optn_core::address::Network;
    use optn_core::oracle::public_oracles;

    const MINUTE: i64 = 60_000;

    pub async fn relays<const N: usize>(manners: [Manners; N]) -> Vec<TestRelay> {
        let mut relays = Vec::new();
        for manners in manners {
            relays.push(TestRelay::start(manners).await);
        }
        relays
    }

    /// A world whose server copies the terms of contracts to these relays.
    pub fn world_with_copies(relays: &[TestRelay]) -> World {
        let dir = TempDir::new();
        let key = dir.path().join("terms-key");
        std::fs::write(&key, hex::encode([1; 32]) + "\n").unwrap();
        let urls: Vec<&str> = relays.iter().map(|relay| relay.url.as_str()).collect();
        World::new(&[
            ("TERMS_KEY_FILE", key.to_str().unwrap()),
            ("NOSTR_RELAYS", &urls.join(",")),
        ])
    }

    fn key(byte: u8) -> TermsKey {
        TermsKey::parse(&hex::encode([byte; 32])).unwrap()
    }

    fn copies_on(relays: &[TestRelay], key: TermsKey) -> Copies {
        let address = |relay: &TestRelay| RelayAddress::parse(&relay.url).unwrap();
        Copies::new(key, relays.iter().map(address).collect())
    }

    /// Contracts that hold coins, each of them another one.
    async fn funded(world: &World, count: i64) -> Vec<Arc<Contract>> {
        let mut contracts = Vec::new();
        for weeks in 1..=count {
            contracts.push(Arc::new(world.funded_contract(weeks * WEEK).await));
        }
        contracts
    }

    fn sheet(address: &str) -> Sheet {
        Sheet {
            address: address.to_string(),
            tag: copy_tag(address),
            terms: [9; TERMS_BYTES],
        }
    }

    #[test]
    fn a_copy_opens_with_the_address_or_with_the_key_of_the_server() {
        let (sheet, now) = (sheet("address"), 1_760_000_000);
        let copy = key(1).copy_of(&sheet, now);
        let (address, recovery) = (copy_key("address"), key(1).recovery);
        assert_eq!(open(&copy.content, 0, &address), Some(sheet.terms));
        assert_eq!(open(&copy.content, 1, &recovery), Some(sheet.terms));
        for (place, key) in [
            (0, copy_key("another")),
            (0, recovery),
            (1, address),
            (1, key(2).recovery),
            (2, recovery),
        ] {
            assert_eq!(open(&copy.content, place, &key), None);
        }
        // Every copy looks like every other one, and has a nonce and a key of its own.
        let tags = [["d", &sheet.tag], ["expiration", "1794560000"]];
        assert_eq!((copy.kind, copy.created_at), (30_078, now));
        assert_eq!(copy.tags, tags);
        assert_eq!(copy.content.len(), 596);
        let nonce_and_key = |copy: &Event| {
            let bytes = STANDARD.decode(&copy.content).unwrap();
            let nonce = bytes[1..13].try_into().unwrap();
            (nonce, unseal(&recovery, nonce, &bytes[61..109]).unwrap())
        };
        let (nonce, new_key) = nonce_and_key(&copy);
        let (other_nonce, other_key) = nonce_and_key(&key(1).copy_of(&sheet, now));
        assert!(nonce != other_nonce && new_key != other_key);
        // Parts of it, and what another version of this server may write one day.
        for length in 0..596 {
            assert_eq!(open(&copy.content[..length], 1, &recovery), None);
        }
        let mut bytes = STANDARD.decode(&copy.content).unwrap();
        bytes[0] += 1;
        assert_eq!(open(&STANDARD.encode(bytes), 1, &recovery), None);
    }

    /// Made with Node.js after `docs/terms-copies.md`. What lies on the relays has to open as long as a
    /// contract runs, so this copy has to open for good.
    #[test]
    fn a_copy_made_after_the_documentation_opens() {
        let address = "bchtest:pv0ek7p728cchdarysnvenaewhp745q3palmrlw4zz07zfxwv7x6w0xnly6gu";
        let content = "Afv+sGJsO3VTqpA2nI5OWKPWIDVm0HzKisn8ivSOWX5eAxYICnkGdoMf+yhZZK2l7sgNEoY7PBk/rZWzODZM36L6v6NwfwSDu0/ZtgqcBuJrPhUJscMFU+hILscJyg3tZ6FOPGNv3gGSxYA2VNG2TY5BXfMKpiAZ8kkF9c6XhT0gNKlxj35PYFEZvnFZYhZUxqeHJb8wcyjOx1SpWp7W3HuWnqMc0XRpLu/mm+hs7uOQPcZ+vjUDi1VleNB8Ld2wSUuGvHHri5KdUENZKSn89RrdqLqevNz5ZTLDOnhy+EYr9RSbNyNfZ+iw5QwiV/qVjJdk70pDuI8ya7wSzzndhV59kACKhn1pbIXSU484wc7sgSmzQOem6HS/hJoKZgbiQkfZCHOIZBVGutYRNbQ8mo44wfSz1+ElIyhE6u7XZimMeckZ42GIDShqyFAWFEQnsvHPQlt2HxOsEydjuUBZziemzYgY52NTsink6tmJu5MvNXbR1/b1Px5g1PWunX6CUPLWIE4KKOFpN9VW7UIsSDUKq+prZEZf1SONjPdctmxPpKZEC4WQ8HbmIPqrcnD3ISecNFMkgDOy5fk16g==";
        let key = TermsKey::parse(&hex::encode((0..32).collect::<Vec<u8>>())).unwrap();
        let author = "6808192861025b88b1e3b54af825f2e864ecef4bf15967d135de5f0bf392b56b";
        assert_eq!(author_of(&key.author), author);
        let tag = "95d5de995f7a88361e401941cfcfeec5e1c4891c891fdb09936ce38b59445676";
        assert_eq!(copy_tag(address), tag);
        for (place, key) in [(0, copy_key(address)), (1, key.recovery)] {
            let terms = open(content, place, &key).unwrap();
            let terms = Terms::from_bytes(&terms, Network::Chipnet).unwrap();
            assert_eq!(terms.contract_address, address);
        }
    }

    #[tokio::test]
    async fn every_relay_gets_a_copy_of_each_contract_once() {
        let world = World::new(&[]);
        let (contracts, start) = (funded(&world, 3).await, world.now());
        let relays = relays([Honest; 3]).await;
        let copies = copies_on(&relays, key(1));
        let visits_and_copies = || {
            let states = relays.iter().map(TestRelay::state);
            states
                .map(|state| (state.visits, state.given))
                .collect::<Vec<_>>()
        };
        let all_safe = |contracts| CopiesSeen {
            relays: 3,
            answering: 3,
            contracts,
            safe: contracts,
        };
        copies.keep(&contracts[..2], start).await;
        assert_eq!(visits_and_copies(), [(1, 2); 3]);
        assert_eq!(copies.seen(), all_safe(2));
        // Nobody goes there again before there is another contract, or before six hours are over.
        let later = start + LOOK_AGAIN_MS;
        copies.keep(&contracts[..2], later - 1).await;
        assert_eq!(visits_and_copies(), [(1, 2); 3]);
        copies.keep(&contracts, later - 1).await;
        assert_eq!(visits_and_copies(), [(2, 3); 3]);
        relays[0].state().events.clear();
        copies.keep(&contracts, later).await;
        assert_eq!(visits_and_copies(), [(3, 6), (3, 3), (3, 3)]);
        assert_eq!(copies.seen(), all_safe(3));
        assert_eq!(copies.keepers[0].state().shown.len(), 3);
        // A server that starts again finds its copies, and those of another one are not its own.
        copies_on(&relays, key(1)).keep(&contracts, later).await;
        assert_eq!(visits_and_copies(), [(4, 6), (4, 3), (4, 3)]);
        copies_on(&relays, key(2)).keep(&contracts, later).await;
        assert_eq!(visits_and_copies(), [(5, 9), (5, 6), (5, 6)]);
        // Those that were paid out in the meantime are forgotten.
        copies.keep(&contracts[..1], later + LOOK_AGAIN_MS).await;
        assert_eq!(copies.keepers[0].state().shown.len(), 1);
    }

    #[tokio::test]
    async fn a_relay_in_trouble_is_left_alone_for_a_while() {
        let world = World::new(&[]);
        let (contracts, mut now) = (funded(&world, 1).await, world.now());
        let relays = relays([Honest, Honest, Refuses]).await;
        let copies = copies_on(&relays, key(1));
        let seen = |answering| CopiesSeen {
            relays: 3,
            answering,
            contracts: 1,
            safe: usize::from(answering == 3),
        };
        let mut visits = 0;
        for minutes in [2, 4, 8, 16, 32, 60, 60] {
            for wait in [0, 1, minutes * MINUTE - 1] {
                copies.keep(&contracts, now + wait).await;
            }
            now += minutes * MINUTE;
            visits += 1;
            assert_eq!(relays[2].state().visits, visits, "{minutes} minutes");
            assert_eq!(copies.seen(), seen(2));
        }
        relays[2].state().manners = Honest;
        copies.keep(&contracts, now).await;
        assert_eq!(copies.seen(), seen(3));
        assert_eq!(relays[2].state().events.len(), 1);
        // What it showed before the next trouble does not count, and the first rest is short again.
        relays[2].state().manners = HangsUp;
        now += LOOK_AGAIN_MS;
        for minutes in [0, 2] {
            copies.keep(&contracts, now + minutes * MINUTE).await;
            assert_eq!(copies.seen(), seen(2));
        }
        assert_eq!(relays[2].state().visits, visits + 3);
    }

    #[tokio::test]
    async fn a_clock_that_was_far_ahead_keeps_nobody_away() {
        let world = World::new(&[]);
        let (contracts, now) = (funded(&world, 1).await, world.now());
        let relays = relays([Honest, Refuses]).await;
        let copies = copies_on(&relays, key(1));
        let visits = || [&relays[0], &relays[1]].map(|relay| relay.state().visits);
        copies.keep(&contracts, now + 1_000 * LOOK_AGAIN_MS).await;
        assert_eq!(visits(), [1, 1]);
        copies.keep(&contracts, now).await;
        assert_eq!(visits(), [2, 2]);
        copies.keep(&contracts, now + 1).await;
        assert_eq!(visits(), [2, 2]);
    }

    #[tokio::test]
    async fn a_relay_that_takes_a_few_copies_at_a_time_gets_all_of_them_soon() {
        let world = World::new(&[]);
        let (contracts, mut now) = (funded(&world, 5).await, world.now());
        let relays = relays([Stingy; 3]).await;
        let copies = copies_on(&relays, key(1));
        for (answering, safe) in [(0, 2), (0, 4), (3, 5)] {
            copies.keep(&contracts, now).await;
            let seen = copies.seen();
            assert_eq!((seen.answering, seen.safe), (answering, safe));
            now += 2 * MINUTE;
        }
    }

    #[tokio::test]
    async fn only_what_a_relay_shows_counts() {
        let world = World::new(&[]);
        let (contracts, now) = (funded(&world, 1).await, world.now());
        for manners in [
            Stranger, HangsUp, Refuses, Forgets, WantsLogin, Chatty, Pings, Endless,
        ] {
            let relays = relays([manners, Honest, Honest]).await;
            let copies = copies_on(&relays, key(1));
            copies.keep(&contracts, now).await;
            let seen = CopiesSeen {
                relays: 3,
                answering: 2,
                contracts: 1,
                safe: 0,
            };
            assert_eq!(copies.seen(), seen, "{manners:?}");
        }
        // A copy that does not open gives way to one that does. One that somebody else published does
        // not count, because this server would not find it by its author.
        let good = key(1).copy_of(&Sheet::of(&contracts[0]).unwrap(), now / 1_000 - 1);
        let by = |author: u8, content: &str| {
            let (tags, content) = (good.tags.clone(), content.to_string());
            Event::sign(&key(author).author, good.created_at, KIND, tags, content)
        };
        for (there, after) in [(by(1, "AQID"), 1), (by(2, &good.content), 2)] {
            let relays = relays([ShowsAll]).await;
            relays[0].state().events.push(there);
            copies_on(&relays, key(1)).keep(&contracts, now).await;
            let state = relays[0].state();
            assert_eq!((state.given, state.events.len()), (1, after));
        }
        let relays = relays([ShowsAll]).await;
        relays[0].state().events.push(good);
        copies_on(&relays, key(1)).keep(&contracts, now).await;
        assert_eq!(relays[0].state().given, 0);
    }

    #[tokio::test]
    async fn many_copies_go_in_parts() {
        let relays = relays([Honest]).await;
        let copies = copies_on(&relays, key(1));
        let sheets: Vec<_> = (0..=AT_ONCE)
            .map(|number| Arc::new(sheet(&number.to_string())))
            .collect();
        let relay = &copies.keepers[0].relay;
        for count in [AT_ONCE, AT_ONCE + 1] {
            let mut shown = HashSet::new();
            let brought = copies.bring(relay, &sheets[..count], 1_760_000_000, &mut shown);
            assert_eq!(brought.await, Ok(()));
            assert_eq!((relays[0].state().given, shown.len()), (count, count));
        }
        let made = relays[0].state().events.clone();
        let is_first = |copy: &&Event| copy.created_at == 1_760_000_000;
        assert_eq!(made.iter().filter(is_first).count(), AT_ONCE);
        assert_eq!(made[AT_ONCE].created_at, 1_759_999_999);
        // A refusal in one part does not keep the next one back.
        let relays = self::relays([Stingy]).await;
        let copies = copies_on(&relays, key(1));
        let mut shown = HashSet::new();
        let relay = &copies.keepers[0].relay;
        let brought = copies.bring(relay, &sheets, 1_760_000_000, &mut shown);
        let refusal = Error::new("it refuses an event: \"blocked: not here\"");
        assert_eq!(brought.await, Err(refusal));
        assert_eq!((relays[0].state().given, shown.len()), (AT_ONCE + 1, 2));
    }

    #[tokio::test]
    async fn terms_are_copied_as_long_as_a_contract_holds_coins() {
        let relays = relays([Honest; 3]).await;
        let world = world_with_copies(&relays);
        let count = || {
            let states = relays.iter().map(TestRelay::state);
            states.map(|state| state.events.len()).collect::<Vec<_>>()
        };
        world.new_contract(2 * WEEK).await;
        world.app.keep_copies().await;
        assert_eq!(count(), [0; 3]);

        let address = &world.funded_contract(WEEK).await.contract_address;
        world.app.keep_copies().await;
        assert_eq!(count(), [1; 3]);
        let copy = relays[2].state().events[0].clone();
        assert_eq!(copy.tag("d"), Some(copy_tag(address).as_str()));
        let terms = open(&copy.content, 0, &copy_key(address)).unwrap();
        let terms = Terms::from_bytes(&terms, Network::Chipnet).unwrap();
        assert_eq!(&terms.contract_address, address);

        world.next_price(29_000);
        world.app.check_contracts().await;
        assert_eq!(world.contract(address).status, ContractStatus::Settled);
        for relay in &relays {
            relay.state().events.clear();
        }
        world.advance(LOOK_AGAIN_MS);
        world.app.keep_copies().await;
        assert_eq!(count(), [0; 3]);
    }

    #[test]
    fn copies_outlast_the_longest_contract() {
        let oracles = public_oracles().into_iter();
        let longest = oracles.map(|oracle| oracle.maximum_duration_in_seconds);
        assert!(KEPT_FOR_SECONDS > 2 * longest.max().unwrap());
    }

    #[tokio::test]
    async fn an_empty_server_takes_over_a_funded_contract_and_pays_it_out() {
        let relays = relays([Honest; 3]).await;
        let world = world_with_copies(&relays);
        let original = world.funded_contract(WEEK).await;
        let address = &original.contract_address;
        world.app.keep_copies().await;

        let urls: Vec<&str> = relays.iter().map(|relay| relay.url.as_str()).collect();
        let dir = TempDir::new();
        let key_file = dir.path().join("terms-key");
        std::fs::write(&key_file, hex::encode([1; 32]) + "\n").unwrap();
        let settings = [
            ("TERMS_KEY_FILE", key_file.to_str().unwrap()),
            ("NOSTR_RELAYS", &urls.join(",")),
        ];
        let recovered_server = world.another_server(&settings);
        assert!(recovered_server.store.contracts().is_empty());

        recovered_server.take_over().await;
        let taken = recovered_server.contract(address).unwrap();
        assert_eq!(taken.status, ContractStatus::AwaitingFunding);
        assert_eq!(taken.created_at, world.now());
        assert!(taken.dev_fee_outputs.is_empty());
        assert_eq!(taken.output_satoshis(), original.output_satoshis());

        // Watcher verifies funding and pays it out when the oracle settles.
        recovered_server.check_contracts().await;
        let funded = recovered_server.contract(address).unwrap();
        assert_eq!(funded.status, ContractStatus::Funded);
        assert_eq!(funded.funding_tx_id, original.funding_tx_id);

        world.next_price(29_000);
        recovered_server.check_contracts().await;
        let settled = recovered_server.contract(address).unwrap();
        assert_eq!(settled.status, ContractStatus::Settled);
        assert_eq!(
            settled.settlement_type,
            Some(optn_core::types::SettlementType::Liquidation)
        );
        assert_eq!(settled.settlement_error, None);
        assert_eq!(world.chain.balance(address), 0);
        assert_eq!(world.chain.ledger().sent.len(), 1);

        // A server that already has data still recovers a contract missing after a backup restore.
        let second = world.funded_contract(2 * WEEK).await;
        world.app.keep_copies().await;
        recovered_server.take_over().await;
        // Not due again before six hours.
        assert!(recovered_server
            .store
            .contract(&second.contract_address)
            .is_none());
        world.advance(LOOK_AGAIN_MS);
        recovered_server.take_over().await;
        assert_eq!(
            recovered_server
                .contract(&second.contract_address)
                .unwrap()
                .status,
            ContractStatus::AwaitingFunding
        );
        // Existing settled contract was not overwritten.
        assert_eq!(
            recovered_server.contract(address).unwrap().status,
            ContractStatus::Settled
        );
    }

    #[tokio::test]
    async fn a_dead_contract_leaves_no_record_and_lookups_are_bounded_newest_first() {
        let relays = relays([Honest]).await;
        let copies = copies_on(&relays, key(1));
        let world = World::new(&[]);
        let now_s = world.now() / 1_000;
        let mut all_contracts = Vec::new();
        for number in 1..=(MAX_LOOKUPS_PER_ROUND as i64 + 11) {
            let contract = world.new_contract(DAY + number * 60).await;
            all_contracts.push(contract);
        }
        // Only the very newest contract holds coins; all older ones are dead.
        let newest = all_contracts.pop().unwrap();
        let txid = world.chain.add(crate::testing::funding_of(&newest));
        let newest_funded = world
            .app
            .verify_funding(&newest.contract_address, Some(&txid))
            .await
            .unwrap();
        for (index, contract) in all_contracts.iter().enumerate() {
            let sheet = Sheet::of(contract).unwrap();
            let event = key(1).copy_of(&sheet, now_s - 10 - (index as i64));
            relays[0].state().events.push(event);
        }
        let newest_event = key(1).copy_of(&Sheet::of(&newest_funded).unwrap(), now_s);
        relays[0].state().events.push(newest_event);
        drop(copies);

        let dir = TempDir::new();
        let key_file = dir.path().join("terms-key");
        std::fs::write(&key_file, hex::encode([1; 32]) + "\n").unwrap();
        // Need 3 relay entries for config; point all to the test relay via direct Copies construction.
        let r2 = TestRelay::start(Honest).await;
        let r3 = TestRelay::start(Honest).await;
        let urls = [relays[0].url.as_str(), r2.url.as_str(), r3.url.as_str()].join(",");
        let other = world.another_server(&[
            ("TERMS_KEY_FILE", key_file.to_str().unwrap()),
            ("NOSTR_RELAYS", &urls),
        ]);

        let asked_before = world.chain.ledger().asked;
        other.take_over().await;
        assert_eq!(
            world.chain.ledger().asked - asked_before,
            MAX_LOOKUPS_PER_ROUND + 1
        );
        // Only the funded contract was stored; none of the dead ones.
        assert_eq!(other.store.contracts().len(), 1);
        assert!(other
            .store
            .contract(&newest_funded.contract_address)
            .is_some());

        // Round 2 checks the remaining 11 dead contracts.
        let asked_before = world.chain.ledger().asked;
        other.take_over().await;
        assert_eq!(world.chain.ledger().asked - asked_before, 11);
        assert_eq!(other.store.contracts().len(), 1);

        // Round 3 hits the chain 0 times.
        let asked_before = world.chain.ledger().asked;
        other.take_over().await;
        assert_eq!(world.chain.ledger().asked - asked_before, 0);

        // Dead contracts stay remembered across the next six-hour sweep.
        world.advance(LOOK_AGAIN_MS);
        let asked_before = world.chain.ledger().asked;
        other.take_over().await;
        assert_eq!(world.chain.ledger().asked - asked_before, 0);
        assert_eq!(other.store.contracts().len(), 1);
    }

    #[tokio::test]
    async fn dust_and_token_coins_on_dead_contracts_leave_no_record() {
        let world = World::new(&[]);
        let now_s = world.now() / 1_000;
        let dust_contract = world.new_contract(WEEK).await;
        let short_contract = world.new_contract(2 * WEEK).await;
        let token_contract = world.new_contract(3 * WEEK).await;
        let funded = world.funded_contract(4 * WEEK).await;

        let dust_script = crate::testing::script_of(&dust_contract.contract_address);
        world
            .chain
            .add(crate::testing::payment(&[(dust_script, 700)]));

        let short_script = crate::testing::script_of(&short_contract.contract_address);
        world.chain.add(crate::testing::payment(&[(
            short_script,
            short_contract.output_satoshis() - 1,
        )]));

        let token_script = crate::testing::script_of(&token_contract.contract_address);
        let token_locking = [&[0xef], &[1; 32][..], &[0x10, 1], &token_script].concat();
        world.chain.add(crate::testing::payment(&[(
            token_locking,
            token_contract.output_satoshis(),
        )]));

        let relay = TestRelay::start(Honest).await;
        relay.state().events = vec![
            key(1).copy_of(&Sheet::of(&dust_contract).unwrap(), now_s - 30),
            key(1).copy_of(&Sheet::of(&short_contract).unwrap(), now_s - 20),
            key(1).copy_of(&Sheet::of(&token_contract).unwrap(), now_s - 10),
            key(1).copy_of(&Sheet::of(&funded).unwrap(), now_s),
        ];
        let empty1 = TestRelay::start(Honest).await;
        let empty2 = TestRelay::start(Honest).await;
        let urls = [relay.url.as_str(), empty1.url.as_str(), empty2.url.as_str()].join(",");
        let dir = TempDir::new();
        let key_file = dir.path().join("terms-key");
        std::fs::write(&key_file, hex::encode([1; 32]) + "\n").unwrap();
        let other = world.another_server(&[
            ("TERMS_KEY_FILE", key_file.to_str().unwrap()),
            ("NOSTR_RELAYS", &urls),
        ]);

        other.take_over().await;
        assert_eq!(other.store.contracts().len(), 1);
        assert!(other.store.contract(&funded.contract_address).is_some());
    }

    #[tokio::test]
    async fn a_takeover_while_the_first_server_still_runs_ends_in_one_payout() {
        let relays = relays([Honest; 3]).await;
        let world = world_with_copies(&relays);
        let first = world.funded_contract(WEEK).await;
        let second = world.funded_contract(2 * WEEK).await;
        let third = world.funded_contract(3 * WEEK).await;
        world.app.keep_copies().await;

        let urls: Vec<&str> = relays.iter().map(|relay| relay.url.as_str()).collect();
        let dir = TempDir::new();
        let key_file = dir.path().join("terms-key");
        std::fs::write(&key_file, hex::encode([1; 32]) + "\n").unwrap();
        let backup = world.another_server(&[
            ("TERMS_KEY_FILE", key_file.to_str().unwrap()),
            ("NOSTR_RELAYS", &urls.join(",")),
        ]);
        let dry = world.another_server(&[
            ("TERMS_KEY_FILE", key_file.to_str().unwrap()),
            ("NOSTR_RELAYS", &urls.join(",")),
            ("SETTLEMENT_AUTO_BROADCAST", "false"),
        ]);
        backup.take_over().await;
        backup.check_contracts().await;
        dry.take_over().await;
        dry.check_contracts().await;
        assert_eq!(backup.store.contracts().len(), 3);
        // Taking over did not re-upload duplicate copies when the first server's copies exist.
        let given_before: Vec<usize> = relays.iter().map(|r| r.state().given).collect();
        backup.keep_copies().await;
        let given_after: Vec<usize> = relays.iter().map(|r| r.state().given).collect();
        assert_eq!(given_after, given_before);

        // Case 1: first server settles before backup scans, so backup sees the coin spent.
        world.next_price(29_000);
        let a = world
            .app
            .check_contract(&first.contract_address)
            .await
            .unwrap();
        let b = backup
            .check_contract(&first.contract_address)
            .await
            .unwrap();
        assert_eq!(a.status, ContractStatus::Settled);
        assert_eq!(b.status, ContractStatus::Settled);
        assert_eq!(a.settlement_tx_id, b.settlement_tx_id);
        assert_eq!(
            b.settlement_type,
            Some(optn_core::types::SettlementType::External)
        );
        assert_eq!(b.settlement_error, None);
        assert_eq!(world.chain.ledger().sent.len(), 1);

        // Case 2: both race concurrently on the second contract.
        let (ra, rb) = tokio::join!(
            world.app.check_contract(&second.contract_address),
            backup.check_contract(&second.contract_address)
        );
        let (a, b) = (ra.unwrap(), rb.unwrap());
        assert_eq!(a.status, ContractStatus::Settled);
        assert_eq!(b.status, ContractStatus::Settled);
        assert_eq!(a.settlement_tx_id, b.settlement_tx_id);
        assert!(a.settlement_error.is_none() && b.settlement_error.is_none());
        assert_eq!(world.chain.ledger().sent.len(), 2);

        // Case 3: backup scans first, first server broadcasts first, backup classifies Liquidation.
        let fourth = world.funded_contract(4 * WEEK).await;
        let ready = dry.check_contract(&third.contract_address).await.unwrap();
        assert_eq!(ready.status, ContractStatus::SettlementReady);
        world
            .app
            .check_contract(&third.contract_address)
            .await
            .unwrap();
        let b3 = dry.check_contract(&third.contract_address).await.unwrap();
        assert_eq!(b3.status, ContractStatus::Settled);
        assert_eq!(
            b3.settlement_type,
            Some(optn_core::types::SettlementType::Liquidation)
        );
        assert_eq!(b3.settlement_error, None);
        assert_eq!(world.chain.ledger().sent.len(), 3);
        // Repeated checks do not loop or re-broadcast.
        assert_eq!(
            dry.check_contract(&third.contract_address).await.unwrap(),
            b3
        );
        assert_eq!(world.chain.ledger().sent.len(), 3);

        // A contract settled before takeover is never added.
        world.next_price(20_000);
        let settled_fourth = world
            .app
            .check_contract(&fourth.contract_address)
            .await
            .unwrap();
        assert_eq!(settled_fourth.status, ContractStatus::Settled);
        world.app.keep_copies().await;
        world.advance(LOOK_AGAIN_MS);
        backup.take_over().await;
        assert!(backup.store.contract(&fourth.contract_address).is_none());
    }

    #[tokio::test]
    async fn bad_and_hostile_relays_cannot_poison_or_flood_recovery() {
        let world = World::new(&[]);
        let now_s = world.now() / 1_000;
        let good_contract = world.funded_contract(WEEK).await;
        let bad_oracle_contract = {
            let mut c = world.funded_contract(2 * WEEK).await;
            let other_oracle = Key::from_secret(&[9; 32]).unwrap();
            let start = crate::testing::sign_price(&other_oracle, c.start_timestamp, 100, 40_000);
            c.oracle_public_key = other_oracle.public_key_hex();
            c.starting_oracle_message = start.signed.message_hex;
            c.starting_oracle_signature = start.signed.signature_hex;
            c.contract_address = optn_core::address::locking_bytecode_to_address(
                Network::Chipnet.prefix(),
                &optn_core::script::p2sh32_locking_bytecode(
                    &optn_core::anyhedge::Parameters::of(&c)
                        .unwrap()
                        .redeem_script(),
                ),
            )
            .unwrap();
            c
        };

        let good_sheet = Sheet::of(&good_contract).unwrap();
        let good_event = key(1).copy_of(&good_sheet, now_s - 5);
        let wrong_author = key(2).copy_of(&good_sheet, now_s);
        let wrong_d_contract = world.funded_contract(3 * WEEK).await;
        let wrong_d_sheet = Sheet::of(&wrong_d_contract).unwrap();
        let wrong_d_event = key(1).copy_of(&wrong_d_sheet, now_s - 1);
        let wrong_d_tags = vec![
            vec!["d".to_string(), "00".repeat(32)],
            vec!["expiration".to_string(), (now_s + 100).to_string()],
        ];
        let wrong_d = Event::sign(
            &key(1).author,
            now_s - 1,
            KIND,
            wrong_d_tags,
            wrong_d_event.content,
        );
        let wrong_kind_contract = world.funded_contract(4 * WEEK).await;
        let wrong_kind_event = key(1).copy_of(&Sheet::of(&wrong_kind_contract).unwrap(), now_s - 4);
        let bad_content = Event::sign(
            &key(1).author,
            now_s - 2,
            KIND,
            good_event.tags.clone(),
            "AQID".to_string(),
        );
        let bad_oracle_event = key(1).copy_of(&Sheet::of(&bad_oracle_contract).unwrap(), now_s - 3);
        let wrong_kind = Event::sign(
            &key(1).author,
            now_s - 4,
            1,
            wrong_kind_event.tags,
            wrong_kind_event.content,
        );

        // Hostile ShowsAll relay with forged/corrupt/wrong-d/unknown-oracle events plus 1 real one.
        let shows_all = TestRelay::start(ShowsAll).await;
        shows_all.state().events = vec![
            wrong_author,
            wrong_d,
            bad_content,
            bad_oracle_event,
            wrong_kind,
            good_event.clone(),
        ];
        let repeats = TestRelay::start(Repeats).await;
        repeats.state().events = vec![good_event.clone()];
        let hostile_bad = [HangsUp, Chatty, Pings, Endless, WantsLogin];
        for manners in hostile_bad {
            let bad = TestRelay::start(manners).await;
            let urls = [
                bad.url.as_str(),
                shows_all.url.as_str(),
                repeats.url.as_str(),
            ]
            .join(",");
            let dir = TempDir::new();
            let key_file = dir.path().join("terms-key");
            std::fs::write(&key_file, hex::encode([1; 32]) + "\n").unwrap();
            let server = world.another_server(&[
                ("TERMS_KEY_FILE", key_file.to_str().unwrap()),
                ("NOSTR_RELAYS", &urls),
            ]);
            let asked_before = world.chain.ledger().asked;
            server.take_over().await;
            // Even with 995 repeated events + 5 bad ones, the chain is checked once (has_coins + utxos).
            assert_eq!(world.chain.ledger().asked - asked_before, 2, "{manners:?}");
            assert_eq!(server.store.contracts().len(), 1, "{manners:?}");
            assert!(server
                .store
                .contract(&good_contract.contract_address)
                .is_some());
        }

        // Offline chain does not drop the contract; it is retried and taken over once online.
        let honest = TestRelay::start(Honest).await;
        honest.state().events = vec![good_event];
        let empty1 = TestRelay::start(Honest).await;
        let empty2 = TestRelay::start(Honest).await;
        let urls = [
            honest.url.as_str(),
            empty1.url.as_str(),
            empty2.url.as_str(),
        ]
        .join(",");
        let dir = TempDir::new();
        let key_file = dir.path().join("terms-key");
        std::fs::write(&key_file, hex::encode([1; 32]) + "\n").unwrap();
        let server = world.another_server(&[
            ("TERMS_KEY_FILE", key_file.to_str().unwrap()),
            ("NOSTR_RELAYS", &urls),
        ]);
        world.chain.ledger().offline = true;
        server.take_over().await;
        assert!(server.store.contracts().is_empty());
        world.chain.ledger().offline = false;
        server.take_over().await;
        assert!(server
            .store
            .contract(&good_contract.contract_address)
            .is_some());
    }

    #[tokio::test]
    async fn recovery_pages_through_relays_that_cap_pages_and_handles_clock_jumps() {
        let world = World::new(&[]);
        let now_s = world.now() / 1_000;
        let older = world.funded_contract(WEEK).await;
        let middle = world.new_contract(2 * WEEK).await;
        let newest = world.new_contract(3 * WEEK).await;

        let relay = TestRelay::start(Honest).await;
        relay.state().page_limit = Some(1);
        relay.state().events = vec![
            key(1).copy_of(&Sheet::of(&older).unwrap(), now_s - 30),
            key(1).copy_of(&Sheet::of(&middle).unwrap(), now_s - 20),
            key(1).copy_of(&Sheet::of(&newest).unwrap(), now_s - 10),
        ];
        let empty1 = TestRelay::start(Honest).await;
        let empty2 = TestRelay::start(Honest).await;
        let urls = [relay.url.as_str(), empty1.url.as_str(), empty2.url.as_str()].join(",");
        let dir = TempDir::new();
        let key_file = dir.path().join("terms-key");
        std::fs::write(&key_file, hex::encode([1; 32]) + "\n").unwrap();
        let server = world.another_server(&[
            ("TERMS_KEY_FILE", key_file.to_str().unwrap()),
            ("NOSTR_RELAYS", &urls),
        ]);

        // Page 1: newest (dead), page 2: middle (dead), page 3: older (funded).
        for _ in 0..3 {
            server.take_over().await;
        }
        assert_eq!(server.store.contracts().len(), 1);
        assert!(server.store.contract(&older.contract_address).is_some());

        // Same-second boundary across pages: page 1 has [t-10, t-20], page 2 keeps t-20 and gets the second copy there.
        let same_second_a = world.new_contract(5 * WEEK).await;
        let same_second_b = world.funded_contract(6 * WEEK).await;
        let same_relay = TestRelay::start(Honest).await;
        same_relay.state().page_limit = Some(2);
        same_relay.state().events = vec![
            key(1).copy_of(&Sheet::of(&same_second_a).unwrap(), now_s - 20),
            key(1).copy_of(&Sheet::of(&same_second_b).unwrap(), now_s - 20),
            key(1).copy_of(&Sheet::of(&newest).unwrap(), now_s - 10),
        ];
        let urls_same = [
            same_relay.url.as_str(),
            empty1.url.as_str(),
            empty2.url.as_str(),
        ]
        .join(",");
        let same_server = world.another_server(&[
            ("TERMS_KEY_FILE", key_file.to_str().unwrap()),
            ("NOSTR_RELAYS", &urls_same),
        ]);
        same_server.take_over().await;
        same_server.take_over().await;
        assert!(same_server
            .store
            .contract(&same_second_b.contract_address)
            .is_some());

        // A relay ignoring `until` must not pull events newer than the current cursor.
        let newer_ignored = world.funded_contract(7 * WEEK).await;
        let keeper_relay = TestRelay::start(ShowsAll).await;
        keeper_relay.state().events = vec![
            key(1).copy_of(&Sheet::of(&newer_ignored).unwrap(), now_s),
            key(1).copy_of(&Sheet::of(&older).unwrap(), now_s - 10),
        ];
        let copies = copies_on(&[keeper_relay], key(1));
        copies.keepers[0].pull().until = Some(now_s - 5);
        let pulled = copies
            .pull_page(&copies.keepers[0], Network::Chipnet, world.now())
            .await;
        assert_eq!(pulled.len(), 1);
        assert_eq!(pulled[0].1.contract_address, older.contract_address);

        // Clock far ahead and then back does not block the next recovery sweep.
        let later_funded = world.funded_contract(4 * WEEK).await;
        world.set_clock(world.now() + 1_000 * LOOK_AGAIN_MS);
        server.take_over().await;
        relay
            .state()
            .events
            .push(key(1).copy_of(&Sheet::of(&later_funded).unwrap(), now_s - 5));
        world.set_clock(now_s * 1_000);
        server.take_over().await;
        assert!(server
            .store
            .contract(&later_funded.contract_address)
            .is_some());
    }

    #[tokio::test]
    async fn stale_unwatched_records_are_revived_and_save_errors_are_retried() {
        let world = World::new(&[]);
        let now_s = world.now() / 1_000;
        let stale_awaiting = world.new_contract(WEEK).await;
        let stale_voided = world.new_contract(2 * WEEK).await;
        let failed_save = world.funded_contract(3 * WEEK).await;
        let queued_after = world.funded_contract(4 * WEEK).await;
        for contract in [&stale_awaiting, &stale_voided] {
            world.chain.add(crate::testing::funding_of(contract));
        }

        let relay = TestRelay::start(Honest).await;
        relay.state().events = vec![
            key(1).copy_of(&Sheet::of(&stale_awaiting).unwrap(), now_s - 30),
            key(1).copy_of(&Sheet::of(&stale_voided).unwrap(), now_s - 20),
            key(1).copy_of(&Sheet::of(&queued_after).unwrap(), now_s - 10),
            key(1).copy_of(&Sheet::of(&failed_save).unwrap(), now_s),
        ];
        let empty1 = TestRelay::start(Honest).await;
        let empty2 = TestRelay::start(Honest).await;
        let urls = [relay.url.as_str(), empty1.url.as_str(), empty2.url.as_str()].join(",");
        let dir = TempDir::new();
        let key_file = dir.path().join("terms-key");
        std::fs::write(&key_file, hex::encode([1; 32]) + "\n").unwrap();

        // 1. Stale unwatched AwaitingFunding and Voided records are revived, funded, and settled.
        let revived_srv = world.another_server(&[
            ("TERMS_KEY_FILE", key_file.to_str().unwrap()),
            ("NOSTR_RELAYS", &urls),
        ]);
        let old_ms = world.now() - revived_srv.config.funding_watch_ms;
        revived_srv
            .store
            .save_contract(Contract {
                offer_id: "kept-awaiting".into(),
                status: ContractStatus::AwaitingFunding,
                created_at: old_ms,
                funding_issue: Some("old issue".into()),
                ..stale_awaiting.clone()
            })
            .unwrap();
        revived_srv
            .store
            .save_contract(Contract {
                offer_id: "kept-voided".into(),
                status: ContractStatus::Voided,
                created_at: old_ms,
                funding_issue: Some("old void".into()),
                ..stale_voided.clone()
            })
            .unwrap();
        assert!(!revived_srv.is_watched(
            &revived_srv
                .contract(&stale_awaiting.contract_address)
                .unwrap()
        ));
        assert!(!revived_srv.is_watched(
            &revived_srv
                .contract(&stale_voided.contract_address)
                .unwrap()
        ));

        // Use a dedicated SQLite-backed server for the transient write failure check on failed_save.
        let fail_dir = TempDir::new();
        let fail_store = crate::store::Store::open(fail_dir.path()).unwrap();
        let fail_db =
            rusqlite::Connection::open(fail_dir.path().join(crate::store::DATABASE_FILE)).unwrap();
        fail_db
            .execute_batch(&format!(
                "CREATE TRIGGER fail_once BEFORE INSERT ON contracts \
                 WHEN NEW.address = '{}' \
                 BEGIN SELECT RAISE(ABORT, 'disk full'); END;",
                failed_save.contract_address
            ))
            .unwrap();
        let fail_srv = Arc::new(
            App::with(
                revived_srv.config.clone(),
                fail_store,
                Some(Chain::from(world.chain.clone())),
                crate::http::Http::new(),
                Arc::new({
                    let t = world.now();
                    move || t
                }),
            )
            .unwrap(),
        );
        fail_srv.take_over().await;
        assert!(fail_srv
            .store
            .contract(&failed_save.contract_address)
            .is_none());
        assert!(fail_srv
            .store
            .contract(&queued_after.contract_address)
            .is_some());
        fail_db.execute_batch("DROP TRIGGER fail_once").unwrap();
        fail_srv.take_over().await;
        assert!(fail_srv
            .store
            .contract(&failed_save.contract_address)
            .is_some());

        // Now verify stale records are revived on revived_srv and settled.
        revived_srv.take_over().await;
        for (contract, offer_id) in [
            (&stale_awaiting, "kept-awaiting"),
            (&stale_voided, "kept-voided"),
        ] {
            let revived = revived_srv.contract(&contract.contract_address).unwrap();
            assert_eq!(revived.offer_id, offer_id);
            assert_eq!(revived.status, ContractStatus::AwaitingFunding);
            assert_eq!(revived.created_at, world.now());
            assert!(revived.dev_fee_outputs.is_empty());
            assert_eq!(revived.funding_issue, None);
        }
        revived_srv.check_contracts().await;
        assert_eq!(
            revived_srv
                .contract(&stale_awaiting.contract_address)
                .unwrap()
                .status,
            ContractStatus::Funded
        );
        assert_eq!(
            revived_srv
                .contract(&stale_voided.contract_address)
                .unwrap()
                .status,
            ContractStatus::Funded
        );
        world.next_price(29_000);
        revived_srv.check_contracts().await;
        assert_eq!(
            revived_srv
                .contract(&stale_awaiting.contract_address)
                .unwrap()
                .status,
            ContractStatus::Settled
        );
        assert_eq!(
            revived_srv
                .contract(&stale_voided.contract_address)
                .unwrap()
                .status,
            ContractStatus::Settled
        );

        // 3. On a mid-batch chain error, the failing address moves to the back while the rest stay first.
        let c1 = world.new_contract(5 * WEEK).await;
        let c2 = world.new_contract(6 * WEEK).await;
        let order_relay = TestRelay::start(Honest).await;
        order_relay.state().events = vec![
            key(1).copy_of(&Sheet::of(&c2).unwrap(), now_s - 10),
            key(1).copy_of(&Sheet::of(&c1).unwrap(), now_s),
        ];
        let order_copies = copies_on(&[order_relay], key(1));
        let batch = order_copies
            .next_candidates(Network::Chipnet, world.now(), |_| false)
            .await;
        let mut iter = batch.into_iter();
        let first = iter.next().unwrap();
        assert_eq!(first.contract_address, c1.contract_address);
        order_copies.requeue_front(iter.collect());
        order_copies.requeue_back(first);
        let next = order_copies
            .next_candidates(Network::Chipnet, world.now(), |_| false)
            .await;
        let addrs: Vec<&str> = next.iter().map(|t| t.contract_address.as_str()).collect();
        assert_eq!(
            addrs,
            [c2.contract_address.as_str(), c1.contract_address.as_str()]
        );
    }
}
