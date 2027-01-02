// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! An oracle of our own: it signs BCH/USD prices with a key.
//!
//! A hedge contract accepts any two signed prices with consecutive sequences.
//! Two different prices under one sequence would let either side of a contract
//! choose, so the signer
//!
//! - signs one message at a time and has it on disk before anybody can read it;
//! - never counts from the start again, unless it is told that the key is new;
//! - stops, until somebody has looked at it and starts it again, when a write
//!   fails, when its clock runs back, or when a relay holds a price of its key
//!   that is not in the data here.

use super::archive::Archive;
use crate::prices::OraclePrice;
use optn_core::crypto::Key;
use optn_core::oracle::{metadata_message, parse_price_message, public_oracles, Oracle};
use optn_core::oracle::{PriceMessage, SignedPrice};
use optn_core::{bail, Error, Result};
use std::path::Path;
use std::sync::{Arc, Mutex};

/// A clock that is further behind the last message than this is wrong.
const MAX_CLOCK_STEP_BACK: i64 = 120;
/// Where the service kept its state before it was written in Rust.
const EARLIER_STATE_FILE: &str = "signer-state.json";

/// Who signs, and until when. It is published with the prices.
#[derive(Clone)]
pub struct Operator {
    pub key: Key,
    pub name: String,
    pub website: String,
    pub relay_url: Option<String>,
    /// Until when prices are promised, in unix seconds.
    pub ending_timestamp: i64,
}

impl Operator {
    /// The kinds of the PriceOracle specification with their contents.
    fn about(&self) -> Vec<(i32, String)> {
        let terms = terms();
        let mut about = vec![(-1, self.name.clone()), (-2, self.website.clone())];
        about.extend(self.relay_url.clone().map(|url| (-3, url)));
        about.push((-5, self.ending_timestamp.to_string()));
        about.push((-6, terms.attestation_scaling.to_string()));
        about.push((-7, terms.attestation_period_ms.to_string()));
        about
    }
}

/// An own oracle works like the public one for dollars: servers expect that.
pub fn terms() -> Oracle {
    public_oracles().swap_remove(0)
}

/// How far a key has counted, and what it has published about itself.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Counted {
    pub public_key: String,
    pub message_sequence: i64,
    pub price_sequence: i64,
    pub timestamp: i64,
    pub about: String,
}

struct State {
    counted: Counted,
    halted: Option<String>,
}

pub struct Signer {
    key: Key,
    archive: Arc<Archive>,
    state: Mutex<State>,
}

impl State {
    fn check_running(&self) -> Result<()> {
        match &self.halted {
            Some(reason) => bail!("The signer has stopped: {reason}"),
            None => Ok(()),
        }
    }

    fn halt(&mut self, reason: String) -> Error {
        eprintln!("The signer stops: {reason}");
        self.halted = Some(reason.clone());
        Error::new(reason)
    }

    /// The time for the next message, which never goes back.
    fn next_timestamp(&mut self, now_seconds: i64) -> Result<i64> {
        let behind = self.counted.timestamp - now_seconds;
        if behind > MAX_CLOCK_STEP_BACK {
            let reason = format!("the clock is {behind} s behind the last signed message");
            return Err(self.halt(reason));
        }
        Ok(now_seconds.max(self.counted.timestamp))
    }
}

impl Signer {
    /// Goes on where the key stopped. A key without a past starts only when
    /// `is_new_key` says that it has none.
    pub fn open(
        archive: Arc<Archive>,
        data_dir: &Path,
        operator: &Operator,
        is_new_key: bool,
    ) -> Result<Signer> {
        let public_key = operator.key.public_key_hex();
        let counted = match archive.counted()? {
            Some(counted) if counted.public_key == public_key => {
                if is_new_key {
                    eprintln!(
                        "Take ORACLE_SIGNER_ALLOW_FRESH_START out of the settings: the key has \
                         signed, and without its data it must not start again."
                    );
                }
                counted
            }
            Some(other) => bail!(
                "The oracle data in {data_dir:?} belongs to the key {}, not to {public_key}.",
                other.public_key
            ),
            None if data_dir.join(EARLIER_STATE_FILE).exists() => bail!(
                "{data_dir:?} holds the {EARLIER_STATE_FILE} of an earlier version, which is \
                 not read any more. Use a new key: the old one has signed messages already."
            ),
            None if archive.last_number(&public_key)? > 0 => bail!(
                "{data_dir:?} holds prices that were read from another service with the key \
                 {public_key}. It has signed before: go on with the data of that service."
            ),
            None if is_new_key => Counted {
                public_key,
                ..Counted::default()
            },
            None => bail!(
                "There is nothing about the key {public_key} in {data_dir:?}. If it has signed \
                 before, bring back its data: starting over would sign other prices under \
                 numbers that are taken. Set ORACLE_SIGNER_ALLOW_FRESH_START=true for a new key."
            ),
        };
        let halted = None;
        Ok(Signer {
            key: operator.key.clone(),
            archive,
            state: Mutex::new(State { counted, halted }),
        })
    }

    pub fn public_key(&self) -> String {
        self.key.public_key_hex()
    }

    /// Why nothing is signed any more.
    pub fn halted(&self) -> Option<String> {
        self.state.lock().unwrap().halted.clone()
    }

    /// The newest signed price of one BCH, in dollars.
    pub fn last_price(&self) -> Result<Option<f64>> {
        let Some(newest) = self.archive.newest(&self.public_key())? else {
            return Ok(None);
        };
        let message = parse_price_message(&newest.message_hex)?;
        Ok(Some(
            message.price as f64 / terms().attestation_scaling as f64,
        ))
    }

    pub fn has_signed_a_price(&self) -> bool {
        self.state.lock().unwrap().counted.price_sequence > 0
    }

    /// Stops when a relay holds a price of this key that was not signed here.
    /// Then the data here is old, or somebody else signs with the key.
    pub fn check_is_ours(&self, published: &OraclePrice) -> Result<()> {
        let mut state = self.state.lock().unwrap();
        let last = state.counted.price_sequence;
        let number = published.message.price_sequence;
        let ours = self
            .archive
            .prices(&self.public_key(), 1, (number, number))?;
        let ours = ours.first().map(|signed| &signed.message_hex);
        if ours == Some(&published.signed.message_hex) {
            return Ok(());
        }
        Err(state.halt(format!(
            "a relay holds price {number} of this key, which is not in the data here (these end \
             at {last}). The data is old, or another program signs with this key"
        )))
    }

    /// Stores what was signed. Only then does it count.
    fn commit(
        &self,
        state: &mut State,
        counted: Counted,
        price: Option<(&PriceMessage, &SignedPrice)>,
        metadata: &[(i64, SignedPrice)],
    ) -> Result<()> {
        let stored = self
            .archive
            .publish(&state.counted, &counted, price, metadata);
        if let Err(error) = stored {
            return Err(state.halt(format!("a signed message could not be stored: {error}")));
        }
        state.counted = counted;
        Ok(())
    }

    /// Says who signs and until when, if that is new.
    pub fn publish_about(&self, operator: &Operator, now_seconds: i64) -> Result<()> {
        let mut state = self.state.lock().unwrap();
        state.check_running()?;
        let about = operator.about();
        let mut counted = state.counted.clone();
        counted.about = serde_json::to_string(&about).expect("these are numbers and texts");
        if counted.about == state.counted.about {
            return Ok(());
        }
        counted.timestamp = state.next_timestamp(now_seconds)?;
        let mut messages = Vec::new();
        for (kind, content) in &about {
            counted.message_sequence += 1;
            let sequence = counted.message_sequence;
            let message = metadata_message(counted.timestamp, sequence, *kind, content)?;
            messages.push((sequence, SignedPrice::sign(&self.key, &message)));
        }
        self.commit(&mut state, counted, None, &messages)
    }

    /// Signs the price of one BCH in dollars as the next one.
    pub fn sign(&self, dollars: f64, now_seconds: i64) -> Result<PriceMessage> {
        let mut state = self.state.lock().unwrap();
        state.check_running()?;
        let message = PriceMessage {
            timestamp: state.next_timestamp(now_seconds)?,
            message_sequence: state.counted.message_sequence + 1,
            price_sequence: state.counted.price_sequence + 1,
            // What does not fit becomes a number that the message refuses.
            price: (dollars * terms().attestation_scaling as f64).round() as i64,
        };
        let signed = SignedPrice::sign(&self.key, &message.to_bytes()?);
        let counted = Counted {
            message_sequence: message.message_sequence,
            price_sequence: message.price_sequence,
            timestamp: message.timestamp,
            ..state.counted.clone()
        };
        self.commit(&mut state, counted, Some((&message, &signed)), &[])?;
        Ok(message)
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::testing::{sign_price, TempDir, START};
    use std::collections::BTreeSet;

    pub fn operator(byte: u8) -> Operator {
        Operator {
            key: Key::from_secret(&[byte; 32]).unwrap(),
            name: "Somebody".into(),
            website: "https://example.org".into(),
            relay_url: Some("https://oracle.example.org".into()),
            ending_timestamp: 1_900_000_000,
        }
    }

    fn start(dir: &TempDir, operator: &Operator, is_new_key: bool) -> Result<Signer> {
        let archive = Arc::new(Archive::open(dir.path())?);
        let signer = Signer::open(archive, dir.path(), operator, is_new_key)?;
        signer.publish_about(operator, START)?;
        Ok(signer)
    }

    fn new_signer() -> Signer {
        let archive = Arc::new(Archive::in_memory());
        let signer = Signer::open(archive, Path::new("x"), &operator(42), true).unwrap();
        signer.publish_about(&operator(42), START).unwrap();
        signer
    }

    fn refusal<T>(result: Result<T>) -> String {
        result.err().unwrap().to_string()
    }

    /// Kind and content of what the signer has published about itself.
    fn published(signer: &Signer) -> Vec<(i32, String)> {
        let key = signer.public_key();
        let mut metadata = signer.archive.metadata(50).unwrap();
        metadata.reverse();
        let read = |signed: &SignedPrice| {
            assert!(signed.is_signed_by(&key));
            let bytes = hex::decode(&signed.message_hex).unwrap();
            let kind = i32::from_le_bytes(bytes[8..12].try_into().unwrap());
            (kind, String::from_utf8(bytes[12..].to_vec()).unwrap())
        };
        metadata.iter().map(read).collect()
    }

    #[test]
    fn prices_signed_at_the_same_time_get_numbers_of_their_own() {
        let signer = new_signer();
        let numbers: BTreeSet<_> = std::thread::scope(|scope| {
            let sign = |price: i32| {
                let signer = &signer;
                scope.spawn(move || signer.sign(price.into(), START).unwrap())
            };
            let signing: Vec<_> = (100..108).map(sign).collect();
            let signed = signing.into_iter().map(|thread| thread.join().unwrap());
            signed
                .map(|m| (m.price_sequence, m.message_sequence))
                .collect()
        });
        // Six messages about the signer came first.
        let expected = (1..=8).map(|n| (n, n + 6));
        assert_eq!(numbers, expected.collect());
        let prices = signer
            .archive
            .prices(&signer.public_key(), 9, (1, 9))
            .unwrap();
        assert_eq!(prices.len(), 8);
        assert!(prices.iter().all(|p| p.is_signed_by(&signer.public_key())));
    }

    #[test]
    fn a_signer_goes_on_where_it_stopped() {
        let dir = TempDir::new();
        let first = start(&dir, &operator(42), true).unwrap();
        let before = first.sign(188.124, START).unwrap();
        assert_eq!((before.price, before.price_sequence), (18_812, 1));
        assert_eq!(first.last_price(), Ok(Some(188.12)));
        drop(first);
        let again = start(&dir, &operator(42), false).unwrap();
        let after = again.sign(189.5, START + 60).unwrap();
        assert_eq!(after.price_sequence, 2);
        assert_eq!(after.message_sequence, before.message_sequence + 1);
    }

    #[test]
    fn a_key_does_not_start_over() {
        let dir = TempDir::new();
        let refused = refusal(start(&dir, &operator(42), false));
        assert!(
            refused.contains("ORACLE_SIGNER_ALLOW_FRESH_START"),
            "{refused}"
        );
        // The state of the earlier version is one more sign that it has a past.
        let earlier = dir.path().join(EARLIER_STATE_FILE);
        std::fs::write(&earlier, "{}").unwrap();
        let refused = refusal(start(&dir, &operator(42), true));
        assert!(refused.contains("earlier version"), "{refused}");
        std::fs::remove_file(&earlier).unwrap();

        start(&dir, &operator(42), true).unwrap();
        let refused = refusal(start(&dir, &operator(43), true));
        assert!(refused.contains("belongs to the key"), "{refused}");

        // A relay that has read this key is told to sign with it.
        let (dir, key) = (TempDir::new(), &operator(42).key);
        let archive = Archive::open(dir.path()).unwrap();
        let read = sign_price(key, START, 7, 18_800);
        archive.add(&key.public_key_hex(), &[read], 9).unwrap();
        let refused = refusal(start(&dir, &operator(42), true));
        assert!(refused.contains("has signed before"), "{refused}");
    }

    #[test]
    fn a_price_that_was_not_signed_here_stops_the_signer() {
        let of_this_key = |sequence, price| sign_price(&operator(42).key, START, sequence, price);
        let signer = new_signer();
        signer.sign(188.0, START).unwrap();
        signer.sign(189.0, START).unwrap();
        let first = signer.archive.prices(&signer.public_key(), 1, (1, 1));
        let first = OraclePrice {
            message: parse_price_message(&first.as_ref().unwrap()[0].message_hex).unwrap(),
            signed: first.unwrap().remove(0),
        };
        assert_eq!(signer.check_is_ours(&first), Ok(()));
        assert!(signer.sign(188.0, START).is_ok());
        assert!(signer.check_is_ours(&of_this_key(4, 18_800)).is_err());
        assert!(refusal(signer.sign(189.0, START)).contains("has stopped"));
        assert!(refusal(signer.publish_about(&operator(42), START)).contains("has stopped"));
        let halted = signer.halted().unwrap();
        assert!(halted.contains("holds price 4"), "{halted}");
        assert!(halted.contains("end at 3"), "{halted}");

        // The number is known, but the price under it is another one.
        let signer = new_signer();
        signer.sign(188.0, START).unwrap();
        assert!(signer.check_is_ours(&of_this_key(1, 18_900)).is_err());
        assert!(signer.halted().is_some());
    }

    /// The newest number has to be in the one file that somebody copies.
    #[test]
    fn a_copy_of_the_file_counts_on_from_the_last_price() {
        let (dir, copy) = (TempDir::new(), TempDir::new());
        let signer = start(&dir, &operator(42), true).unwrap();
        for _ in 0..3 {
            signer.sign(188.0, START).unwrap();
        }
        let file = |dir: &TempDir| dir.path().join("oracle.db");
        std::fs::copy(file(&dir), file(&copy)).unwrap();
        let copied = start(&copy, &operator(42), false).unwrap();
        assert_eq!(copied.sign(188.0, START).unwrap().price_sequence, 4);
    }

    #[test]
    fn a_clock_that_runs_back_stops_the_signer() {
        let signer = new_signer();
        signer.sign(188.0, START).unwrap();
        let late = START - MAX_CLOCK_STEP_BACK;
        assert_eq!(signer.sign(188.5, late).unwrap().timestamp, START);
        assert!(refusal(signer.sign(189.0, late - 1)).contains("121 s behind"));
        assert!(refusal(signer.sign(189.0, START)).contains("has stopped"));
    }

    #[test]
    fn nothing_that_is_not_on_disk_can_be_read() {
        let signer = new_signer();
        signer.sign(188.0, START).unwrap();
        let read_only = |on| {
            let db = signer.archive.db();
            db.pragma_update(None, "query_only", on).unwrap();
        };
        read_only(true);
        assert!(refusal(signer.sign(190.0, START)).contains("could not be stored"));
        read_only(false);
        assert_eq!(signer.last_price(), Ok(Some(188.0)));
        assert!(refusal(signer.sign(191.0, START)).contains("has stopped"));
    }

    /// Somebody runs the signer twice with one set of data.
    #[test]
    fn a_number_that_is_taken_is_not_signed_again() {
        let dir = TempDir::new();
        let one = start(&dir, &operator(42), true).unwrap();
        let other = start(&dir, &operator(42), false).unwrap();
        one.sign(188.0, START).unwrap();
        assert!(refusal(other.sign(189.0, START)).contains("could not be stored"));
        assert_eq!(other.last_price(), Ok(Some(188.0)));

        // Nor does it take back how far the first one has counted.
        let other = start(&dir, &operator(42), false).unwrap();
        one.sign(190.0, START).unwrap();
        let mut renamed = operator(42);
        renamed.name = "Somebody else".into();
        let refused = refusal(other.publish_about(&renamed, START));
        assert!(refused.contains("another program signs"), "{refused}");
        assert_eq!(published(&one).len(), 6);
        assert_eq!(one.sign(191.0, START).unwrap().price_sequence, 3);
    }

    #[test]
    fn a_price_has_to_fit_into_the_message() {
        let signer = new_signer();
        for wrong in [0.0, 0.004, -1.0, 21_474_836.47, 1e300, f64::NAN] {
            assert!(signer.sign(wrong, START).is_err(), "{wrong}");
        }
        // That does not stop the signer, and no number is lost.
        assert_eq!(signer.sign(0.005, START).unwrap().price, 1);
        let highest = signer.sign(21_474_836.46, START).unwrap();
        assert_eq!((highest.price, highest.price_sequence), (2_147_483_646, 2));
    }

    #[test]
    fn the_signer_says_who_it_is_and_says_it_again_when_that_changes() {
        let dir = TempDir::new();
        let mut operator = operator(42);
        let about = [
            (-1, "Somebody"),
            (-2, "https://example.org"),
            (-3, "https://oracle.example.org"),
            (-5, "1900000000"),
            (-6, "100"),
            (-7, "60000"),
        ];
        let about = about.map(|(kind, text)| (kind, text.to_string()));
        for _ in 0..2 {
            let signer = start(&dir, &operator, true).unwrap();
            assert_eq!(published(&signer), about);
        }
        operator.ending_timestamp += 1;
        operator.relay_url = None;
        let signer = start(&dir, &operator, false).unwrap();
        let said = published(&signer);
        assert_eq!(said.len(), 11);
        assert_eq!(said[8], (-5, "1900000001".to_string()));
        assert_eq!(signer.sign(1.0, START).unwrap().message_sequence, 12);
    }
}
