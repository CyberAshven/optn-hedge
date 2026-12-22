//! Signed oracle prices, read from relays. Relays are only mirrors: a message
//! counts when the oracle signed it, whoever delivered it.

use crate::app::Clock;
use crate::chain::all;
use crate::http::Http;
use optn_core::oracle::{parse_price_message, Oracle, PriceMessage, SignedPrice};
use optn_core::types::PriceTick;
use optn_core::{bail, Error, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;

/// Prices kept per oracle, two weeks of one a minute.
const MAX_HISTORY: usize = 20_000;
/// A price fetched more recently than this is not fetched again.
const TICK_FRESH_MS: i64 = 20_000;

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

    /// Known prices from `first` up to the first gap.
    fn known_from(&self, public_key: &str, first: i64, count: usize) -> Vec<OraclePrice> {
        let state = self.state.lock().unwrap();
        let Some(history) = state.history.get(public_key) else {
            return Vec::new();
        };
        (first..)
            .map_while(|sequence| history.get(&sequence).cloned())
            .take(count)
            .collect()
    }

    /// Up to `count` prices in sequence, starting at `first` and ending before
    /// the first one that is missing.
    pub async fn prices_from(
        &self,
        public_key: &str,
        first: i64,
        count: usize,
    ) -> Vec<OraclePrice> {
        let key = public_key.to_lowercase();
        let known = self.known_from(&key, first, count);
        let latest = self.tick(&key).map(|tick| tick.price_sequence);
        let last = known.last().map(|price| price.message.price_sequence);
        if known.len() == count || (last.is_some() && latest.is_some() && last >= latest) {
            return known;
        }
        let range = Some((first, first + count as i64 - 1));
        // A relay that fails leaves what is known; the caller goes on later.
        if self.fetch(&key, count, range).await.is_err() {
            return known;
        }
        self.known_from(&key, first, count)
    }

    async fn fetch_from(
        &self,
        relay: &str,
        public_key: &str,
        count: usize,
        range: Option<(i64, i64)>,
    ) -> Result<Vec<OraclePrice>> {
        let mut url = format!("{relay}/api/v1/oracleMessages?publicKey={public_key}&count={count}");
        if let Some((first, last)) = range {
            url += &format!("&minDataSequence={first}&maxDataSequence={last}");
        }
        let body = self.http.fetch(url, None).await?;
        let answer: RelayAnswer = serde_json::from_str(&body)
            .map_err(|_| Error::new(format!("{relay}: the answer is not a list of messages")))?;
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
            bail!("{relay} returned messages with invalid signatures for {public_key}");
        }
        Ok(prices)
    }

    /// Asks the relays in order until one answers. An own relay without
    /// messages has failed; the public one may have none yet.
    async fn fetch(
        &self,
        public_key: &str,
        count: usize,
        range: Option<(i64, i64)>,
    ) -> Result<Vec<OraclePrice>> {
        let mut errors: Vec<String> = Vec::new();
        for (source, relay) in &self.relays {
            let mut answer = self.fetch_from(relay, public_key, count, range).await;
            if *source != Source::Fallback && answer.as_ref().is_ok_and(Vec::is_empty) {
                answer = Err(Error::new(format!("no messages for {public_key}")));
            }
            {
                let status = &mut self.state.lock().unwrap().status;
                match source {
                    Source::Primary => status.primary_healthy = answer.is_ok(),
                    Source::Fallback => status.fallback_healthy = answer.is_ok(),
                    _ => {}
                }
                if answer.is_ok() {
                    status.active_source = *source;
                    if !errors.is_empty() {
                        status.last_failover_at = Some((self.clock)());
                    }
                    status.last_error = (!errors.is_empty()).then(|| errors.join("; "));
                }
            }
            match answer {
                Ok(prices) => {
                    self.remember(public_key, &prices);
                    return Ok(prices);
                }
                Err(error) => errors.push(format!("{} relay: {error}", source.as_str())),
            }
        }
        if errors.is_empty() {
            errors.push("No oracle relay URL configured.".into());
        }
        let error = errors.join("; ");
        let status = &mut self.state.lock().unwrap().status;
        status.active_source = Source::None;
        status.last_error = Some(error.clone());
        Err(Error::new(error))
    }

    /// Fetches the newest price. `None` when the oracle has not signed one yet.
    async fn refresh(&self, oracle: &Oracle) -> Result<Option<PriceTick>> {
        let prices = self.fetch(&oracle.public_key, 2, None).await?;
        let latest = prices.iter().max_by_key(|p| p.message.price_sequence);
        let Some(latest) = latest else {
            return Ok(None);
        };
        self.accept(oracle, latest);
        Ok(self.tick(&oracle.public_key))
    }

    /// Makes `price` the newest one, unless a newer one is known.
    fn accept(&self, oracle: &Oracle, price: &OraclePrice) {
        let message = price.message;
        // Settlement needs the message whose sequence is exactly one lower.
        let previous = self
            .known_from(&oracle.public_key, message.price_sequence - 1, 1)
            .pop();
        let (previous_message_hex, previous_signature_hex) = previous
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
