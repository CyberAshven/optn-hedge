// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! A second opinion on start prices: the oracle's BCH/USD price is compared
//! with Chainlink's before a contract starts on it. While there is no fresh
//! reference, no USD contract starts. Settlement does not depend on it; the
//! covenant fixes that.
//!
//! Chainlink's price comes here from BNB Chain, and on mainnet also from the
//! Bitcoin Cash chain. It is one source, so the two are not compared with each
//! other: the second stands in for the first.

use crate::chain::{all, Chain};
use crate::delphi;
use crate::electrum::in_short;
use crate::http::{host, Http};
use optn_core::oracle::MAX_SIGNED_PRICE_AGE_SECONDS;
use optn_core::{bail, number, Error, Result};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Mutex;

/// Chainlink BCH/USD on BNB Chain: a new answer at least every 900 s, 8 decimals.
const FEED: &str = "0x43d80f616DAf0b0B42a928EeD32147dC59027D41";
pub const HEARTBEAT_MS: i64 = 900_000;
const LATEST_ROUND_DATA: &str = "0xfeaf968c";
/// How far ahead of the clock here a price may be, as for the prices of the oracle.
const MAX_AHEAD_MS: i64 = MAX_SIGNED_PRICE_AGE_SECONDS * 1_000;

/// Where Chainlink's price is read, the preferred place first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Way {
    BnbChain,
    BitcoinCash,
}

impl Way {
    const fn max_age_ms(self) -> i64 {
        match self {
            Way::BnbChain => HEARTBEAT_MS + 120_000,
            Way::BitcoinCash => delphi::MAX_AGE_MS,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Way::BnbChain => "BNB Chain",
            Way::BitcoinCash => "the Bitcoin Cash chain",
        }
    }
}

/// Dollars for one BCH and when Chainlink said so.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Reference {
    #[serde(serialize_with = "number::serialize")]
    pub price: f64,
    pub at_ms: i64,
    pub way: Way,
}

impl Reference {
    pub fn is_fresh(&self, now_ms: i64) -> bool {
        (-MAX_AHEAD_MS..=self.way.max_age_ms()).contains(&(now_ms - self.at_ms))
    }
}

/// What was read on one way: the newest price, and what went wrong the last time.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Reading {
    pub newest: Option<Reference>,
    pub last_error: Option<String>,
}

impl From<Result<Reference>> for Reading {
    fn from(read: Result<Reference>) -> Reading {
        let last_error = read.as_ref().err().map(Error::to_string);
        let newest = read.ok();
        Reading { newest, last_error }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Verdict {
    Agrees,
    Deviates,
    /// There is no fresh reference to compare with.
    Unverified,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuardStatus {
    enabled: bool,
    status: Verdict,
    reference_price_usd: Option<f64>,
    reference_updated_at_ms: Option<i64>,
    reference_way: Option<Way>,
    #[serde(serialize_with = "number::serialize")]
    max_deviation_bps: f64,
    pub ways: BTreeMap<Way, Reading>,
}

pub struct PriceGuard {
    http: Http,
    rpc_urls: Vec<String>,
    max_deviation_bps: f64,
    ways: Mutex<BTreeMap<Way, Reading>>,
}

impl PriceGuard {
    /// Without URLs the guard is off.
    pub fn new(http: Http, rpc_urls: Vec<String>, max_deviation_bps: f64) -> PriceGuard {
        PriceGuard {
            http,
            rpc_urls,
            max_deviation_bps,
            ways: Mutex::default(),
        }
    }

    /// Reads the price on BNB Chain and, if there is one to read it from, on the
    /// Bitcoin Cash chain. Neither waits for the other.
    pub async fn refresh(&self, chain: Option<&Chain>, now_ms: i64) {
        if self.rpc_urls.is_empty() {
            return;
        }
        let on_bnb_chain = async {
            let read = read_feed(&self.http, &self.rpc_urls, now_ms).await;
            self.keep(Way::BnbChain, read);
        };
        let on_bitcoin_cash = async {
            if let Some(chain) = chain {
                self.keep(Way::BitcoinCash, delphi::read(chain).await.into());
            }
        };
        tokio::join!(on_bnb_chain, on_bitcoin_cash);
    }

    fn keep(&self, way: Way, read: Reading) {
        let mut ways = self.ways.lock().unwrap();
        let reading = ways.entry(way).or_default();
        reading.newest = read.newest.or(reading.newest);
        reading.last_error = read.last_error;
    }

    /// Chainlink's price from the first place that has a fresh one.
    pub fn reference(&self, now_ms: i64) -> Option<Reference> {
        let ways = self.ways.lock().unwrap();
        let mut newest = ways.values().filter_map(|reading| reading.newest);
        newest.find(|reference| reference.is_fresh(now_ms))
    }

    fn deviation_bps(&self, reference: Reference, price: f64) -> f64 {
        (price - reference.price).abs() / reference.price * 10_000.0
    }

    /// Refuses a price of one BCH that is too far from the reference, or that
    /// nothing fresh can be compared with. Only USD has a reference.
    pub fn check(&self, unit_code: &str, price: f64, now_ms: i64) -> Result<()> {
        if unit_code != "USD" || self.rpc_urls.is_empty() {
            return Ok(());
        }
        let Some(reference) = self.reference(now_ms) else {
            bail!("Chainlink's BCH/USD price, which the oracle is checked against, is out of date");
        };
        let deviation_bps = self.deviation_bps(reference, price);
        if deviation_bps > self.max_deviation_bps {
            bail!(
                "the oracle price {price:.2} USD is {:.1}% away from Chainlink's {:.2} USD (limit {}%)",
                deviation_bps / 100.0,
                reference.price,
                self.max_deviation_bps / 100.0
            );
        }
        Ok(())
    }

    pub fn status(&self, oracle_usd_price: Option<f64>, now_ms: i64) -> GuardStatus {
        let reference = self.reference(now_ms);
        GuardStatus {
            enabled: !self.rpc_urls.is_empty(),
            status: match (oracle_usd_price, reference) {
                (Some(price), Some(reference)) => {
                    if self.deviation_bps(reference, price) > self.max_deviation_bps {
                        Verdict::Deviates
                    } else {
                        Verdict::Agrees
                    }
                }
                _ => Verdict::Unverified,
            },
            reference_price_usd: reference.map(|r| r.price),
            reference_updated_at_ms: reference.map(|r| r.at_ms),
            reference_way: reference.map(|r| r.way),
            max_deviation_bps: self.max_deviation_bps,
            ways: self.ways.lock().unwrap().clone(),
        }
    }
}

/// Asks all nodes at once. The newest price that two of them say counts, also when
/// it is an old one: then the feed stands still, whatever a single node says. When
/// no two agree, the only fresh price counts. The error of a node is told in any case.
pub async fn read_feed(http: &Http, rpc_urls: &[String], now_ms: i64) -> Reading {
    let request = json!({"jsonrpc": "2.0", "id": 1, "method": "eth_call",
        "params": [{"to": FEED, "data": LATEST_ROUND_DATA}, "latest"]});
    let ask = async |url: &String| {
        let answer = http.fetch(url.clone(), Some(request.to_string())).await?;
        read_answer(&answer).map_err(|error| Error::new(format!("{}: {error}", host(url))))
    };
    let mut said = Vec::new();
    let mut last_error = None;
    for answer in all(rpc_urls.iter().map(ask)).await {
        match answer {
            Ok(reference) => said.push(reference),
            Err(error) => last_error = Some(error.to_string()),
        }
    }
    let votes = |one: &Reference| said.iter().filter(|other| *other == one).count();
    let agreed = said.iter().filter(|one| votes(one) > 1);
    let mut fresh = said.iter().filter(|one| one.is_fresh(now_ms));
    let only = fresh.next().filter(|_| fresh.next().is_none());
    let newest = agreed.max_by_key(|one| one.at_ms).or(only);
    let newest = newest.filter(|one| one.is_fresh(now_ms)).copied();
    if newest.is_none() && !said.is_empty() {
        last_error = Some("the nodes agree on no fresh price".into());
    }
    Reading { newest, last_error }
}

fn read_answer(body: &str) -> Result<Reference> {
    let answer: Value =
        serde_json::from_str(body).map_err(|_| Error::new("the answer is not JSON"))?;
    match answer["result"].as_str() {
        Some(result) => decode_round(result),
        None => Err(in_short(
            answer["error"]["message"].as_str().unwrap_or("no result"),
        )),
    }
}

/// `latestRoundData()`: round, answer, started, updated, answered in round; 32 bytes each.
fn decode_round(result: &str) -> Result<Reference> {
    let words = hex::decode(result.trim_start_matches("0x")).unwrap_or_default();
    if words.len() != 160 {
        bail!("the answer has another length than a price of Chainlink");
    }
    // A real price and a real time fit into the last 8 bytes of their word.
    let word = |index: usize| -> Option<i64> {
        let (high, low) = words[index * 32..(index + 1) * 32].split_at(24);
        let value = i64::from_be_bytes(low.try_into().unwrap());
        (high.iter().all(|&byte| byte == 0) && value > 0).then_some(value)
    };
    let (Some(price), Some(updated)) = (word(1), word(3)) else {
        bail!("the answer is not a price");
    };
    Ok(Reference {
        price: price as f64 / 1e8,
        at_ms: updated.saturating_mul(1_000),
        way: Way::BnbChain,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::delphi::tests::coin;
    use crate::testing::{payment_of, FakeChain};
    use std::sync::Arc;

    const NOW: i64 = 1_800_000_000_000;

    /// What a node answers to `latestRoundData()`; the price has 8 decimals.
    pub(crate) fn round(price: i64, updated: i64) -> String {
        let words = [1, price, updated, updated, 1].map(|v| format!("{v:064x}"));
        format!("0x{}", words.concat())
    }

    type Answers = &'static [(&'static str, i64, i64)];

    /// Every node here says something else, or nothing.
    fn nodes_that_say(answers: Answers) -> Http {
        Http::Fake(Arc::new(move |url, body| {
            assert!(body.unwrap().contains(FEED));
            match answers.iter().find(|(node, _, _)| *node == url) {
                Some((_, price, updated)) => {
                    Ok(json!({"result": round(*price, *updated)}).to_string())
                }
                None => bail!("{url}: no answer"),
            }
        }))
    }

    async fn guard_with(nodes: &[&str], answers: Answers) -> PriceGuard {
        let nodes = nodes.iter().map(|node| node.to_string()).collect();
        let guard = PriceGuard::new(nodes_that_say(answers), nodes, 200.0);
        guard.refresh(None, NOW).await;
        guard
    }

    async fn guard(answers: Answers) -> PriceGuard {
        guard_with(&["a", "b"], answers).await
    }

    #[tokio::test]
    async fn prices_up_to_the_limit_are_accepted() {
        let guard = guard(&[("b", 20_000_000_000, NOW / 1_000)]).await;
        assert!(guard.check("USD", 204.0, NOW).is_ok());
        assert!(guard.check("USD", 196.0, NOW).is_ok());
        let refused = guard.check("USD", 204.01, NOW).unwrap_err().to_string();
        assert!(refused.contains("Chainlink's 200.00 USD (limit 2%)"));
        assert!(guard.check("USD", 195.99, NOW).is_err());
        assert!(guard.check("EUR", 1.0, NOW).is_ok());
        assert_eq!(guard.status(Some(204.01), NOW).status, Verdict::Deviates);
        assert_eq!(guard.status(None, NOW).status, Verdict::Unverified);
    }

    #[tokio::test]
    async fn no_usd_contract_starts_on_an_old_reference() {
        let guard = guard(&[("a", 20_000_000_000, NOW / 1_000)]).await;
        let longest = Way::BnbChain.max_age_ms();
        assert_eq!(longest, 17 * 60_000);
        assert!(guard.check("USD", 200.0, NOW + longest).is_ok());
        let late = NOW + longest + 1;
        let refused = guard.check("USD", 200.0, late).unwrap_err().to_string();
        assert!(refused.contains("out of date"), "{refused}");
        assert!(guard.check("EUR", 200.0, late).is_ok());
        let status = guard.status(Some(200.0), late);
        assert_eq!(status.status, Verdict::Unverified);
        assert_eq!(status.reference_price_usd, None);
        // Nor on one from the future. The clocks may differ by ten minutes.
        assert!(guard.check("USD", 200.0, NOW - 600_000).is_ok());
        assert!(guard.check("USD", 200.0, NOW - 600_001).is_err());
    }

    #[tokio::test]
    async fn no_usd_contract_starts_without_an_answer() {
        let guard = guard(&[]).await;
        assert!(guard.check("USD", 200.0, NOW).is_err());
        let status = guard.status(Some(200.0), NOW);
        let read = &status.ways[&Way::BnbChain];
        assert_eq!(read.last_error.as_deref(), Some("b: no answer"));
        assert_eq!(read.newest, None);
        assert!(status.enabled);
    }

    #[tokio::test]
    async fn the_newest_price_that_two_nodes_say_counts() {
        const NEW: i64 = NOW / 1_000;
        const EARLIER: i64 = NEW - 600;
        const LONGEST: i64 = NEW - 17 * 60;
        const OLD: i64 = LONGEST - 1;
        const AHEAD: i64 = NEW + 600;
        const HIGH: i64 = 90_000_000_000;
        const PRICE: i64 = 20_000_000_000;
        let nodes = ["a", "b", "c", "d", "e"];
        let nothing_fresh = Some("the nodes agree on no fresh price");
        for (answers, price, error) in [
            // More nodes may still say what was right before.
            (
                &[
                    ("a", HIGH, EARLIER),
                    ("b", PRICE, NEW),
                    ("c", HIGH, EARLIER),
                    ("d", PRICE, NEW),
                    ("e", HIGH, EARLIER),
                ][..],
                Some(200.0),
                None,
            ),
            // One node alone has something newer. The same price at another time is another answer.
            (
                &[
                    ("a", HIGH, NEW),
                    ("b", PRICE, EARLIER),
                    ("c", HIGH, NEW - 1),
                    ("d", PRICE, EARLIER),
                ],
                Some(200.0),
                Some("e: no answer"),
            ),
            // The only fresh one, beside one that is too old or from the future.
            (&[("a", PRICE, LONGEST)], Some(200.0), Some("e: no answer")),
            (
                &[("a", PRICE, NEW), ("b", HIGH, OLD)],
                Some(200.0),
                Some("e: no answer"),
            ),
            (
                &[("a", HIGH, AHEAD + 1), ("b", PRICE, NEW)],
                Some(200.0),
                Some("e: no answer"),
            ),
            (&[("a", PRICE, OLD)], None, nothing_fresh),
            (&[("a", PRICE, AHEAD + 1)], None, nothing_fresh),
            // One against one.
            (
                &[("a", PRICE, NEW), ("b", HIGH, LONGEST)],
                None,
                nothing_fresh,
            ),
            (
                &[("a", HIGH, AHEAD), ("b", PRICE, NEW)],
                None,
                nothing_fresh,
            ),
            // The feed stands still, and one node says that it does not.
            (
                &[("a", PRICE, OLD), ("b", HIGH, NEW), ("c", PRICE, OLD)],
                None,
                nothing_fresh,
            ),
        ] {
            let guard = guard_with(&nodes, answers).await;
            let reference = guard.reference(NOW).map(|read| read.price);
            assert_eq!(reference, price, "{answers:?}");
            let read = &guard.status(None, NOW).ways[&Way::BnbChain];
            assert_eq!(read.last_error.as_deref(), error, "{answers:?}");
        }
    }

    #[tokio::test]
    async fn the_last_price_stays_while_the_nodes_disagree() {
        const NEW: i64 = NOW / 1_000;
        let mut guard = guard(&[("a", 20_000_000_000, NEW), ("b", 20_000_000_000, NEW)]).await;
        guard.http = nodes_that_say(&[("a", 90_000_000_000, NEW + 60), ("b", 1, NEW + 61)]);
        guard.refresh(None, NOW + 61_000).await;
        assert_eq!(guard.reference(NOW + 61_000).unwrap().price, 200.0);
        let too_late = NOW + Way::BnbChain.max_age_ms() + 1;
        assert!(guard.check("USD", 200.0, too_late).is_err());
        guard.http = nodes_that_say(&[("a", 20_100_000_000, NEW + 90)]);
        guard.refresh(None, too_late).await;
        assert_eq!(guard.reference(too_late).unwrap().price, 201.0);
    }

    #[tokio::test]
    async fn the_bitcoin_cash_chain_stands_in_for_bnb_chain() {
        let chain = Arc::new(FakeChain::default());
        // Said at the same time, but it counts for longer.
        chain.add(payment_of(vec![coin(20_100, NOW / 1_000)]));
        let guard = guard(&[("a", 20_000_000_000, NOW / 1_000)]).await;
        guard.refresh(Some(&chain.into()), NOW).await;
        let read = |now| guard.reference(now).map(|r| (r.price, r.way));
        let on_bnb_chain = Way::BnbChain.max_age_ms();
        assert_eq!(read(NOW), Some((200.0, Way::BnbChain)));
        assert_eq!(read(NOW + on_bnb_chain), Some((200.0, Way::BnbChain)));
        let late = NOW + on_bnb_chain + 1;
        assert_eq!(read(late), Some((201.0, Way::BitcoinCash)));
        assert!(guard.check("USD", 205.0, late).is_ok());
        assert!(guard.check("USD", 205.1, late).is_err());
        assert_eq!(read(NOW + 3_600_000), Some((201.0, Way::BitcoinCash)));
        assert_eq!(read(NOW + 3_600_001), None);
        let status = serde_json::to_value(guard.status(Some(200.0), late)).unwrap();
        assert_eq!(status["referenceWay"], "bitcoin-cash");
        assert_eq!(status["ways"]["bnb-chain"]["newest"]["price"], 200);
        let expected = json!({"newest": {"price": 201, "atMs": NOW, "way": "bitcoin-cash"},
            "lastError": null});
        assert_eq!(status["ways"]["bitcoin-cash"], expected);
    }

    #[tokio::test]
    async fn the_last_price_stays_while_nobody_answers() {
        let chain = Arc::new(FakeChain::default());
        chain.add(payment_of(vec![coin(20_100, NOW / 1_000)]));
        let guard = guard(&[]).await;
        guard.refresh(Some(&chain.clone().into()), NOW).await;
        chain.ledger().offline = true;
        guard.refresh(Some(&chain.into()), NOW).await;
        assert_eq!(guard.reference(NOW).unwrap().price, 201.0);
        let status = guard.status(None, NOW);
        let error = status.ways[&Way::BitcoinCash].last_error.as_deref();
        assert_eq!(error, Some("chain server offline"));
    }

    #[tokio::test]
    async fn a_guard_that_is_off_lets_every_price_pass() {
        let guard = PriceGuard::new(Http::new(), Vec::new(), 200.0);
        let chain = Arc::new(FakeChain::default());
        guard.refresh(Some(&chain.clone().into()), NOW).await;
        assert_eq!(chain.ledger().asked, 0);
        assert!(guard.check("USD", 1.0, NOW).is_ok());
        assert!(!guard.status(Some(1.0), NOW).enabled);
    }

    #[test]
    fn answers_that_are_no_price_are_refused() {
        assert!(decode_round("0x00").is_err());
        assert!(decode_round(&round(0, 1)).is_err());
        assert!(decode_round(&round(1, 0)).is_err());
        let negative = format!("0x{:064x}{}", 1, "f".repeat(64)) + &"0".repeat(192);
        assert!(decode_round(&negative).is_err());
        assert!(read_answer(r#"{"error":{"message":"busy"}}"#)
            .unwrap_err()
            .to_string()
            .contains("busy"));
    }
}
