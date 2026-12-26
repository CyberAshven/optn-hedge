//! Copies of the terms of open contracts on Nostr relays, for the day when this server and its data
//! are gone. With the terms anybody can pay a contract out. Only on chipnet, and only with a key
//! (`TERMS_KEY_FILE`). `docs/terms-copies.md` describes the format.
//!
//! The terms are encrypted, which keeps them from those who only read the relays, and from nobody
//! else. The address of a funded contract is public on the chain, so whoever tries every address of
//! the chain can open the copies, and the payout shows the terms there anyway. Nothing on a public
//! relay can be taken back.

use crate::app::App;
use crate::chain::all;
use crate::nostr::{author_of, Event, Relay, RelayAddress, Talk, PATIENCE};
use crate::watcher::is_open;
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use optn_core::crypto::{sha256, Key};
use optn_core::terms::{copy_key, copy_tag, Terms, TERMS_BYTES};
use optn_core::types::Contract;
use optn_core::{bail, Error, Result};
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM, NONCE_LEN};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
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
    seen: Mutex<CopiesSeen>,
}

impl Copies {
    pub fn new(key: TermsKey, relays: Vec<RelayAddress>) -> Copies {
        let keeper = |address| Keeper {
            relay: Relay::new(address),
            state: Mutex::default(),
        };
        let keepers: Vec<_> = relays.into_iter().map(keeper).collect();
        let relays = keepers.len();
        Copies {
            author: author_of(&key.author),
            key,
            keepers,
            sheets: Mutex::default(),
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
}

impl App {
    /// Copies the terms of every funded contract that is not paid out yet, if that is switched on.
    pub async fn keep_copies(&self) {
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
    use crate::testing::{TempDir, World, WEEK};
    use optn_core::address::Network;
    use optn_core::oracle::public_oracles;
    use optn_core::types::ContractStatus;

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
}
