// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! Signed oracle prices, read from relays. Relays are only mirrors: a message
//! counts when the oracle signed it, whoever delivered it.

use crate::app::Clock;
use crate::chain::all;
use crate::http::{host, Http};
use optn_core::oracle::{parse_price_message, Oracle, PriceMessage, SignedPrice};
use optn_core::types::PriceTick;
use optn_core::{bail, Error, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::ops::RangeInclusive;
use std::sync::Mutex;

/// Prices kept per oracle, two weeks of one a minute.
pub const MAX_HISTORY: usize = 20_000;
/// A price fetched more recently than this is not fetched again.
const TICK_FRESH_MS: i64 = 20_000;
/// Oracles sign every minute. With nothing newer than this an own relay may
/// stand still, and the next relay is asked as well.
const STANDS_STILL_SECONDS: i64 = 600;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OraclePrice {
    pub signed: SignedPrice,
    pub message: PriceMessage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    Primary,
    Backup,
    Fallback,
    None,
}

impl Source {
    fn as_str(self) -> &'static str {
        match self {
            Source::Primary => "primary",
            Source::Backup => "backup",
            Source::Fallback => "fallback",
            Source::None => "none",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RelayStatus {
    pub primary_url: Option<String>,
    pub fallback_url: Option<String>,
    pub active_source: Source,
    pub primary_healthy: bool,
    pub fallback_healthy: bool,
    pub last_failover_at: Option<i64>,
    pub last_error: Option<String>,
}

struct State {
    ticks: HashMap<String, PriceTick>,
    /// Per oracle, by price sequence.
    history: HashMap<String, BTreeMap<i64, OraclePrice>>,
    status: RelayStatus,
}

pub struct Prices {
    http: Http,
    relays: Vec<(Source, String)>,
    /// In priority order.
    pub catalog: Vec<Oracle>,
    clock: Clock,
    state: Mutex<State>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RelayAnswer {
    #[serde(default)]
    oracle_messages: Vec<RelayMessage>,
}

#[derive(Deserialize)]
struct RelayMessage {
    #[serde(default)]
    message: String,
    #[serde(default)]
    signature: String,
}

/// Up to `count` prices that the oracle signed, the newest ones or those with
/// price sequences from the first to the second of `range`.
pub async fn read_relay(
    http: &Http,
    relay: &str,
    public_key: &str,
    count: usize,
    range: Option<(i64, i64)>,
) -> Result<Vec<OraclePrice>> {
    let mut url = format!("{relay}/api/v1/oracleMessages?publicKey={public_key}&count={count}");
    if let Some((first, last)) = range {
        url += &format!("&minDataSequence={first}&maxDataSequence={last}");
    }
    let body = http.fetch(url, None).await?;
    let answer: RelayAnswer = serde_json::from_str(&body).map_err(|_| {
        Error::new(format!(
            "{}: the answer is not a list of messages",
            host(relay)
        ))
    })?;
    let mut signed_by_oracle = 0;
    let mut prices = Vec::new();
    for item in &answer.oracle_messages {
        let signed = SignedPrice {
            message_hex: item.message.to_lowercase(),
            signature_hex: item.signature.to_lowercase(),
        };
        if !signed.is_signed_by(public_key) {
            continue;
        }
        signed_by_oracle += 1;
        // Other kinds of message are signed too; they are no prices.
        if let Ok(message) = parse_price_message(&signed.message_hex) {
            prices.push(OraclePrice { signed, message });
        }
    }
    if signed_by_oracle == 0 && !answer.oracle_messages.is_empty() {
        bail!(
            "{}: messages with invalid signatures for {public_key}",
            host(relay)
        );
    }
    Ok(prices)
}

/// The price with the highest number.
pub fn newest(prices: &[OraclePrice]) -> Option<&OraclePrice> {
    prices
        .iter()
        .max_by_key(|price| price.message.price_sequence)
}

impl Prices {
    pub fn new(
        http: Http,
        primary: Option<String>,
        backup: Option<String>,
        fallback: Option<String>,
        catalog: Vec<Oracle>,
        clock: Clock,
    ) -> Prices {
        let status = RelayStatus {
            primary_url: primary.clone(),
            fallback_url: fallback.clone(),
            active_source: Source::None,
            primary_healthy: false,
            fallback_healthy: false,
            last_failover_at: None,
            last_error: None,
        };
        let relays = [
            (Source::Primary, primary),
            (Source::Backup, backup),
            (Source::Fallback, fallback),
        ];
        Prices {
            http,
            relays: relays
                .into_iter()
                .filter_map(|(source, url)| Some((source, url?)))
                .collect(),
            catalog,
            clock,
            state: Mutex::new(State {
                ticks: HashMap::new(),
                history: HashMap::new(),
                status,
            }),
        }
    }

    pub fn status(&self) -> RelayStatus {
        self.state.lock().unwrap().status.clone()
    }

    pub fn oracle(&self, public_key: &str) -> Result<&Oracle> {
        let key = public_key.trim();
        self.catalog
            .iter()
            .find(|oracle| oracle.public_key.eq_ignore_ascii_case(key))
            .ok_or_else(|| Error::new(format!("Unsupported oracle public key: {public_key}")))
    }

    /// The oracle new contracts in this currency settle against.
    pub fn oracle_for_unit(&self, unit_code: &str) -> Result<&Oracle> {
        self.catalog
            .iter()
            .find(|oracle| oracle.unit_code == unit_code)
            .ok_or_else(|| Error::new(format!("No oracle for {unit_code}.")))
    }

    /// The newest price known, whatever its age.
    pub fn tick(&self, public_key: &str) -> Option<PriceTick> {
        let key = public_key.to_lowercase();
        self.state.lock().unwrap().ticks.get(&key).cloned()
    }

    pub fn ticks(&self) -> Vec<PriceTick> {
        let state = self.state.lock().unwrap();
        self.catalog
            .iter()
            .filter_map(|oracle| state.ticks.get(&oracle.public_key).cloned())
            .collect()
    }

    /// BCH in USD, from the first USD oracle that has a price.
    pub fn bch_usd(&self) -> Option<f64> {
        let ticks = self.ticks();
        let usd = ticks.iter().find(|tick| tick.unit_code == "USD");
        usd.map(|tick| tick.human_price)
    }

    fn remember(&self, public_key: &str, prices: &[OraclePrice]) {
        let mut state = self.state.lock().unwrap();
        let history = state.history.entry(public_key.to_string()).or_default();
        for price in prices {
            history.insert(price.message.price_sequence, price.clone());
        }
        while history.len() > MAX_HISTORY {
            history.pop_first();
        }
    }

    /// The known prices with these sequences.
    fn known(
        &self,
        public_key: &str,
        sequences: RangeInclusive<i64>,
    ) -> BTreeMap<i64, OraclePrice> {
        let state = self.state.lock().unwrap();
        let history = state.history.get(public_key).into_iter();
        history
            .flat_map(|history| history.range(sequences.clone()))
            .map(|(sequence, price)| (*sequence, price.clone()))
            .collect()
    }

    /// Up to `count` prices in sequence, starting at `first` and ending before
    /// the first one that no relay has.
    pub async fn prices_from(
        &self,
        public_key: &str,
        first: i64,
        count: usize,
    ) -> Vec<OraclePrice> {
        let key = public_key.to_lowercase();
        let last = first + count as i64 - 1;
        let newest = self.tick(&key).map(|tick| tick.price_sequence);
        let end = last.min(newest.unwrap_or(last));
        let mut prices = self.known(&key, first..=last);
        for (_, relay) in &self.relays {
            let Some(missing) = (first..=end).find(|sequence| !prices.contains_key(sequence))
            else {
                break;
            };
            // What a relay lacks, or does not answer, is left to the next one.
            let count = (last - missing + 1) as usize;
            let fetched = read_relay(&self.http, relay, &key, count, Some((missing, last)));
            let fetched = fetched.await.unwrap_or_default();
            self.remember(&key, &fetched);
            // Taken from the answer, because old prices may not fit in the history.
            prices.extend(fetched.into_iter().map(|p| (p.message.price_sequence, p)));
        }
        (first..=last)
            .map_while(|sequence| prices.remove(&sequence))
            .collect()
    }

    /// The newest `count` prices, from the first relay that has recent ones. An
    /// own relay without messages has failed, and so has one whose prices are
    /// old while another relay has newer ones. The public one may have none yet.
    async fn fetch_newest(&self, public_key: &str, count: usize) -> Result<Vec<OraclePrice>> {
        let now_ms = (self.clock)();
        let mut errors: Vec<String> = Vec::new();
        let mut best: Option<(Source, Vec<OraclePrice>)> = None;
        for (source, relay) in &self.relays {
            let is_public = *source == Source::Fallback;
            let answer = read_relay(&self.http, relay, public_key, count, None).await;
            if is_public {
                self.state.lock().unwrap().status.fallback_healthy = answer.is_ok();
            }
            let error = match answer {
                Ok(prices) => {
                    self.remember(public_key, &prices);
                    let last = newest(&prices).map(|price| price.message);
                    let known = best.as_ref().and_then(|(_, prices)| newest(prices));
                    let known = known.map(|price| price.message.price_sequence);
                    let is_newer = last.map(|last| last.price_sequence) > known;
                    if is_newer || (is_public && best.is_none()) {
                        best = Some((*source, prices));
                    }
                    let age = last.map(|last| now_ms.div_euclid(1_000) - last.timestamp);
                    match age {
                        _ if is_public => break,
                        Some(age) if age <= STANDS_STILL_SECONDS => break,
                        Some(age) => Error::new(format!("its newest price is {age} s old")),
                        None => Error::new(format!("no messages for {public_key}")),
                    }
                }
                Err(error) => error,
            };
            errors.push(format!("{} relay: {error}", source.as_str()));
        }
        if self.relays.is_empty() {
            errors.push("No oracle relay URL configured.".into());
        }
        let status = &mut self.state.lock().unwrap().status;
        let source = best.as_ref().map_or(Source::None, |(source, _)| *source);
        status.active_source = source;
        status.primary_healthy = source == Source::Primary;
        // Old prices are no fault of the first relay when no other has newer ones.
        let is_first = self
            .relays
            .first()
            .is_some_and(|(first, _)| *first == source);
        status.last_error = (!is_first).then(|| errors.join("; "));
        match best {
            Some((_, prices)) => {
                if !is_first {
                    status.last_failover_at = Some(now_ms);
                }
                Ok(prices)
            }
            None => Err(Error::new(errors.join("; "))),
        }
    }

    /// Fetches the newest price. `None` when the oracle has not signed one yet.
    async fn refresh(&self, oracle: &Oracle) -> Result<Option<PriceTick>> {
        let prices = self.fetch_newest(&oracle.public_key, 2).await?;
        let Some(latest) = newest(&prices) else {
            return Ok(None);
        };
        self.accept(oracle, latest);
        Ok(self.tick(&oracle.public_key))
    }

    /// Makes `price` the newest one, unless a newer one is known.
    fn accept(&self, oracle: &Oracle, price: &OraclePrice) {
        let message = price.message;
        // Settlement needs the message whose sequence is exactly one lower.
        let previous = message.price_sequence - 1;
        let (previous_message_hex, previous_signature_hex) = self
            .known(&oracle.public_key, previous..=previous)
            .remove(&previous)
            .map(|p| (p.signed.message_hex, p.signed.signature_hex))
            .unzip();
        let tick = PriceTick {
            public_key: oracle.public_key.clone(),
            unit_code: oracle.unit_code.clone(),
            unit_name: oracle.unit_name.clone(),
            pair_label: oracle.pair_label.clone(),
            attestation_scaling: oracle.attestation_scaling,
            message_timestamp: message.timestamp,
            message_sequence: message.message_sequence,
            price_sequence: message.price_sequence,
            price_value: message.price,
            human_price: message.price as f64 / oracle.attestation_scaling as f64,
            raw_message_hex: price.signed.message_hex.clone(),
            signature_hex: price.signed.signature_hex.clone(),
            previous_message_hex,
            previous_signature_hex,
            fetched_at_ms: (self.clock)(),
        };
        let mut state = self.state.lock().unwrap();
        match state.ticks.get_mut(&oracle.public_key) {
            // A relay that lags behind does not take the price back.
            Some(known) if known.price_sequence > tick.price_sequence => {
                known.fetched_at_ms = tick.fetched_at_ms;
            }
            _ => {
                state.ticks.insert(oracle.public_key.clone(), tick);
            }
        }
    }

    pub async fn latest_tick(&self, oracle: &Oracle) -> Result<PriceTick> {
        let known = self.tick(&oracle.public_key);
        if let Some(tick) = &known {
            if (self.clock)() - tick.fetched_at_ms < TICK_FRESH_MS {
                return Ok(tick.clone());
            }
        }
        let fetched = self.refresh(oracle).await;
        match (fetched, known) {
            (Ok(Some(tick)), _) | (_, Some(tick)) => Ok(tick),
            (Err(error), None) => Err(error),
            (Ok(None), None) => bail!("No oracle messages available for {}", oracle.unit_code),
        }
    }

    pub async fn refresh_all(&self) {
        all(self.catalog.iter().map(|oracle| self.refresh(oracle))).await;
    }

    #[cfg(test)]
    pub fn seed(&self, public_key: &str, prices: &[OraclePrice]) {
        self.remember(public_key, prices);
        let oracle = self.oracle(public_key).unwrap();
        for price in prices {
            self.accept(oracle, price);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{sign_price, START};
    use optn_core::crypto::Key;
    use optn_core::oracle::catalog_with;
    use serde_json::{json, Value};
    use std::sync::atomic::{AtomicI64, Ordering};
    use std::sync::Arc;

    /// One oracle and what each of three relays says. A missing one does not answer.
    struct Relays {
        prices: Prices,
        oracle: Key,
        clock: Arc<AtomicI64>,
        messages: Arc<Mutex<HashMap<&'static str, Vec<Value>>>>,
        asked: Arc<Mutex<Vec<String>>>,
    }

    impl Relays {
        fn new() -> Relays {
            let oracle = Key::from_secret(&[7; 32]).unwrap();
            let mut catalog = catalog_with(&[oracle.public_key_hex()], START * 2).unwrap();
            catalog.truncate(1);
            let clock = Arc::new(AtomicI64::new(0));
            let messages: Arc<Mutex<HashMap<&str, Vec<Value>>>> = Arc::default();
            let asked: Arc<Mutex<Vec<String>>> = Arc::default();
            let (said, log, time) = (messages.clone(), asked.clone(), clock.clone());
            let http = Http::Fake(Arc::new(move |url, _| {
                log.lock().unwrap().push(url.to_string());
                match said.lock().unwrap().get(url.split('/').next().unwrap()) {
                    Some(messages) => Ok(json!({"oracleMessages": messages}).to_string()),
                    None => bail!("no answer"),
                }
            }));
            let relay = |name: &str| Some(name.to_string());
            Relays {
                prices: Prices::new(
                    http,
                    relay("primary"),
                    relay("backup"),
                    relay("fallback"),
                    catalog,
                    Arc::new(move || time.load(Ordering::Relaxed)),
                ),
                oracle,
                clock,
                messages,
                asked,
            }
        }

        fn price(&self, sequence: i64) -> SignedPrice {
            sign_price(&self.oracle, START, sequence, 40_000 + sequence).signed
        }

        fn say(&self, relay: &'static str, prices: &[SignedPrice]) {
            let message = |price: &SignedPrice| json!({"message": price.message_hex, "signature": price.signature_hex});
            let messages = prices.iter().map(message).collect();
            self.messages.lock().unwrap().insert(relay, messages);
        }

        async fn latest(&self) -> Result<PriceTick> {
            self.prices.latest_tick(&self.prices.catalog[0]).await
        }

        async fn sequences_from(&self, first: i64, count: usize) -> Vec<i64> {
            let key = self.oracle.public_key_hex();
            let prices = self.prices.prices_from(&key, first, count).await;
            prices.iter().map(|p| p.message.price_sequence).collect()
        }

        fn questions(&self) -> Vec<String> {
            std::mem::take(&mut self.asked.lock().unwrap())
        }
    }

    #[tokio::test]
    async fn the_next_relay_stands_in_until_the_first_is_back() {
        let relays = Relays::new();
        relays.prices.refresh_all().await;
        let status = relays.prices.status();
        assert_eq!(status.active_source, Source::None);
        let error = "primary relay: no answer; backup relay: no answer; fallback relay: no answer";
        assert_eq!(status.last_error.as_deref(), Some(error));
        assert_eq!(relays.latest().await.unwrap_err().to_string(), error);

        relays.clock.store(5_000, Ordering::Relaxed);
        relays.say("fallback", &[relays.price(1)]);
        relays.prices.refresh_all().await;
        let status = relays.prices.status();
        assert_eq!(status.active_source, Source::Fallback);
        assert_eq!(status.last_failover_at, Some(5_000));
        assert!(status.fallback_healthy && !status.primary_healthy);

        // An own relay without a message is no better than none.
        relays.say("primary", &[]);
        relays.say("backup", &[relays.price(2)]);
        relays.prices.refresh_all().await;
        let status = relays.prices.status();
        assert_eq!(status.active_source, Source::Backup);
        assert!(status
            .last_error
            .unwrap()
            .contains("primary relay: no messages"));

        relays.say("primary", &[relays.price(3)]);
        relays.questions();
        relays.prices.refresh_all().await;
        let status = relays.prices.status();
        assert_eq!(status.active_source, Source::Primary);
        assert!(status.primary_healthy && status.last_error.is_none());
        assert_eq!(relays.questions().len(), 1);
        assert_eq!(relays.prices.ticks()[0].price_sequence, 3);
        assert_eq!(relays.prices.bch_usd(), Some(400.03));
    }

    /// A relay that no longer reads anything answers all the same.
    #[tokio::test]
    async fn an_own_relay_that_stands_still_is_passed_over() {
        let relays = Relays::new();
        relays.say("primary", &[relays.price(3)]);
        relays.say("fallback", &[relays.price(9), relays.price(8)]);
        relays.clock.store((START + 600) * 1_000, Ordering::Relaxed);
        relays.prices.refresh_all().await;
        assert_eq!(relays.prices.status().active_source, Source::Primary);
        assert_eq!(relays.prices.ticks()[0].price_sequence, 3);

        relays.clock.store((START + 601) * 1_000, Ordering::Relaxed);
        relays.prices.refresh_all().await;
        let status = relays.prices.status();
        assert_eq!(status.active_source, Source::Fallback);
        assert!(status.fallback_healthy && !status.primary_healthy);
        assert_eq!(status.last_failover_at, Some((START + 601) * 1_000));
        assert_eq!(
            status.last_error.unwrap(),
            "primary relay: its newest price is 601 s old; backup relay: no answer"
        );
        assert_eq!(relays.prices.ticks()[0].price_sequence, 9);
        // The settlement of contracts gets what the own relay lacks.
        assert_eq!(relays.sequences_from(8, 5).await, [8, 9]);
    }

    /// Nobody has a newer price when the oracle itself signs nothing.
    #[tokio::test]
    async fn old_prices_are_no_fault_of_a_relay_when_no_other_has_newer_ones() {
        let relays = Relays::new();
        relays.clock.store(START * 2_000, Ordering::Relaxed);
        relays.say("primary", &[relays.price(3)]);
        for fallback in [&[relays.price(3)][..], &[]] {
            relays.say("fallback", fallback);
            relays.prices.refresh_all().await;
            let status = relays.prices.status();
            assert_eq!(status.active_source, Source::Primary);
            assert!(status.primary_healthy && status.fallback_healthy);
            assert_eq!((status.last_error, status.last_failover_at), (None, None));
        }
        relays.messages.lock().unwrap().remove("fallback");
        relays.say("backup", &[relays.price(4)]);
        relays.prices.refresh_all().await;
        let status = relays.prices.status();
        assert_eq!(status.active_source, Source::Backup);
        assert!(!status.primary_healthy && !status.fallback_healthy);
        assert_eq!(relays.prices.ticks()[0].price_sequence, 4);
    }

    #[tokio::test]
    async fn the_public_relay_may_have_no_message_yet() {
        let relays = Relays::new();
        relays.say("fallback", &[]);
        let nothing = relays.latest().await.unwrap_err().to_string();
        assert!(
            nothing.contains("No oracle messages available"),
            "{nothing}"
        );
        assert!(relays.prices.status().fallback_healthy);
    }

    #[tokio::test]
    async fn only_prices_the_oracle_signed_count() {
        let relays = Relays::new();
        let somebody = Key::from_secret(&[8; 32]).unwrap();
        relays.say("primary", &[sign_price(&somebody, START, 9, 1).signed]);
        relays.say("backup", &[relays.price(4)]);
        assert_eq!(relays.latest().await.unwrap().price_value, 40_004);
        let error = relays.prices.status().last_error.unwrap();
        assert!(error.contains("invalid signatures"), "{error}");

        // The oracle signs messages about itself as well. Those are no prices.
        let about = [START, 5, -1, 40_000].map(|n| (n as i32).to_le_bytes());
        let about = about.concat();
        let signature = relays
            .oracle
            .sign_schnorr(&optn_core::crypto::sha256(&about));
        let about = SignedPrice {
            message_hex: hex::encode(&about),
            signature_hex: hex::encode(signature),
        };
        relays.say("primary", &[about, relays.price(5)]);
        relays.prices.refresh_all().await;
        assert_eq!(relays.prices.status().active_source, Source::Primary);
        assert_eq!(relays.prices.ticks()[0].price_sequence, 5);
    }

    #[tokio::test]
    async fn a_price_is_asked_for_again_after_20_seconds() {
        let relays = Relays::new();
        relays.say("primary", &[relays.price(1)]);
        relays.latest().await.unwrap();
        relays.say("primary", &[relays.price(2)]);
        relays.clock.store(19_999, Ordering::Relaxed);
        assert_eq!(relays.latest().await.unwrap().price_sequence, 1);
        relays.clock.store(20_000, Ordering::Relaxed);
        assert_eq!(relays.latest().await.unwrap().price_sequence, 2);
        // With no answer the last price stays; its own time shows its age.
        relays.messages.lock().unwrap().clear();
        relays.clock.store(90_000, Ordering::Relaxed);
        assert_eq!(relays.latest().await.unwrap().price_sequence, 2);
    }

    #[tokio::test]
    async fn the_newest_price_comes_with_the_one_right_before_it() {
        let relays = Relays::new();
        relays.say("primary", &[relays.price(5), relays.price(4)]);
        relays.prices.refresh_all().await;
        let tick = relays.latest().await.unwrap();
        assert_eq!(tick.price_sequence, 5);
        let previous = relays.price(4);
        assert_eq!(tick.previous_message_hex, Some(previous.message_hex));
        assert_eq!(tick.previous_signature_hex, Some(previous.signature_hex));

        relays.say("primary", &[relays.price(7)]);
        relays.prices.refresh_all().await;
        assert_eq!(relays.latest().await.unwrap().previous_message_hex, None);

        // A relay that lags behind takes nothing back.
        relays.clock.store(30_000, Ordering::Relaxed);
        relays.say("primary", &[relays.price(5)]);
        let tick = relays.latest().await.unwrap();
        assert_eq!((tick.price_sequence, tick.fetched_at_ms), (7, 30_000));
    }

    #[tokio::test]
    async fn prices_are_read_in_sequence_up_to_the_first_gap() {
        let relays = Relays::new();
        let mut forged = relays.price(12);
        forged.signature_hex = relays.price(11).signature_hex;
        let good = [13, 11, 10].map(|sequence| relays.price(sequence));
        relays.say("primary", &[&[forged], &good[..]].concat());
        assert_eq!(relays.sequences_from(10, 5).await, [10, 11]);
        let questions = relays.questions();
        let ranges = questions.iter().map(|q| q.split("&count=").last().unwrap());
        assert_eq!(
            ranges.collect::<Vec<_>>(),
            [
                "5&minDataSequence=10&maxDataSequence=14",
                "3&minDataSequence=12&maxDataSequence=14",
                "3&minDataSequence=12&maxDataSequence=14",
            ]
        );

        // Known prices need no relay.
        assert_eq!(relays.sequences_from(10, 2).await, [10, 11]);
        assert!(relays.questions().is_empty());
        relays.messages.lock().unwrap().clear();
        assert_eq!(relays.sequences_from(10, 5).await, [10, 11]);
        assert!(relays.sequences_from(20, 5).await.is_empty());

        relays.say("primary", &[relays.price(12)]);
        assert_eq!(relays.sequences_from(10, 5).await, [10, 11, 12, 13]);
        // Nothing can follow the newest price.
        relays.questions();
        relays.say("primary", &[relays.price(13)]);
        relays.prices.refresh_all().await;
        relays.questions();
        assert_eq!(relays.sequences_from(12, 5).await, [12, 13]);
        assert!(relays.sequences_from(14, 5).await.is_empty());
        assert!(relays.questions().is_empty());
    }

    #[tokio::test]
    async fn what_one_relay_lacks_comes_from_the_next() {
        let relays = Relays::new();
        relays.say("primary", &[10, 12, 15].map(|n| relays.price(n)));
        relays.say("backup", &[11].map(|n| relays.price(n)));
        relays.say("fallback", &[13, 14].map(|n| relays.price(n)));
        assert_eq!(relays.sequences_from(10, 6).await, [10, 11, 12, 13, 14, 15]);
        // Asking for old prices says nothing about how the relays are doing.
        assert_eq!(relays.prices.status().active_source, Source::None);
    }

    /// A contract that rested for long starts with prices older than the ones kept.
    #[tokio::test]
    async fn prices_older_than_the_history_are_read_as_well() {
        let relays = Relays::new();
        let newer = OraclePrice {
            signed: relays.price(100),
            message: parse_price_message(&relays.price(100).message_hex).unwrap(),
        };
        let kept: Vec<OraclePrice> = (0..MAX_HISTORY as i64)
            .map(|n| {
                let mut price = newer.clone();
                price.message.price_sequence += n;
                price
            })
            .collect();
        relays
            .prices
            .remember(&relays.oracle.public_key_hex(), &kept);
        relays.say("primary", &[10, 11].map(|n| relays.price(n)));
        assert_eq!(relays.sequences_from(10, 5).await, [10, 11]);
    }
}
