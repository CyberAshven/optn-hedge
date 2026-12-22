//! A second opinion on start prices: the oracle's BCH/USD price is compared
//! with Chainlink's before a contract starts on it. Without a fresh reference
//! trading goes on. Settlement does not depend on it; the covenant fixes that.

use crate::http::Http;
use optn_core::{bail, Error, Result};
use serde::Serialize;
use serde_json::{json, Value};
use std::sync::Mutex;

/// Chainlink BCH/USD on BNB Chain: a new answer at least every 900 s, 8 decimals.
const FEED: &str = "0x43d80f616DAf0b0B42a928EeD32147dC59027D41";
const LATEST_ROUND_DATA: &str = "0xfeaf968c";
const MAX_AGE_MS: i64 = 900_000 + 120_000;

#[derive(Debug, Clone, Copy, PartialEq)]
struct Reference {
    price: f64,
    updated_at_ms: i64,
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
    #[serde(serialize_with = "optn_core::number::serialize")]
    max_deviation_bps: f64,
    last_error: Option<String>,
}

#[derive(Default)]
struct State {
    reference: Option<Reference>,
    last_error: Option<String>,
}

pub struct PriceGuard {
    http: Http,
    rpc_urls: Vec<String>,
    max_deviation_bps: f64,
    state: Mutex<State>,
}

impl PriceGuard {
    /// Without URLs the guard is off.
    pub fn new(http: Http, rpc_urls: Vec<String>, max_deviation_bps: f64) -> PriceGuard {
        PriceGuard {
            http,
            rpc_urls,
            max_deviation_bps,
            state: Mutex::default(),
        }
    }

    /// Reads the feed from the first node that answers.
    pub async fn refresh(&self) {
        let request = json!({"jsonrpc": "2.0", "id": 1, "method": "eth_call",
            "params": [{"to": FEED, "data": LATEST_ROUND_DATA}, "latest"]});
        for url in &self.rpc_urls {
            let answer = self
                .http
                .fetch(url.clone(), Some(request.to_string()))
                .await;
            let read = answer.and_then(|body| read_answer(&body));
            let mut state = self.state.lock().unwrap();
            match read {
                Ok(reference) => {
                    state.reference = Some(reference);
                    state.last_error = None;
                    return;
                }
                Err(error) => state.last_error = Some(error.to_string()),
            }
        }
    }

    fn fresh_reference(&self, now_ms: i64) -> Option<Reference> {
        let reference = self.state.lock().unwrap().reference;
        reference.filter(|r| now_ms - r.updated_at_ms <= MAX_AGE_MS)
    }

    fn compare(&self, unit_code: &str, price: f64, now_ms: i64) -> (Verdict, f64, f64) {
        let reference = (unit_code == "USD").then(|| self.fresh_reference(now_ms));
        let Some(reference) = reference.flatten() else {
            return (Verdict::Unverified, 0.0, 0.0);
        };
        let deviation_bps = (price - reference.price).abs() / reference.price * 10_000.0;
        let verdict = if deviation_bps <= self.max_deviation_bps {
            Verdict::Agrees
        } else {
            Verdict::Deviates
        };
        (verdict, deviation_bps, reference.price)
    }

    /// Refuses a price of one BCH that is too far from the reference. Only USD has one.
    pub fn check(&self, unit_code: &str, price: f64, now_ms: i64) -> Result<()> {
        let (verdict, deviation_bps, reference) = self.compare(unit_code, price, now_ms);
        if verdict == Verdict::Deviates {
            bail!(
                "the oracle price {price:.2} USD is {:.1}% away from Chainlink's {reference:.2} USD (limit {}%)",
                deviation_bps / 100.0,
                self.max_deviation_bps / 100.0
            );
        }
        Ok(())
    }

    pub fn status(&self, oracle_usd_price: Option<f64>, now_ms: i64) -> GuardStatus {
        let reference = self.fresh_reference(now_ms);
        GuardStatus {
            enabled: !self.rpc_urls.is_empty(),
            status: match oracle_usd_price {
                Some(price) => self.compare("USD", price, now_ms).0,
                None => Verdict::Unverified,
            },
            reference_price_usd: reference.map(|r| r.price),
            reference_updated_at_ms: reference.map(|r| r.updated_at_ms),
            max_deviation_bps: self.max_deviation_bps,
            last_error: self.state.lock().unwrap().last_error.clone(),
        }
    }
}

fn read_answer(body: &str) -> Result<Reference> {
    let answer: Value = serde_json::from_str(body)
        .map_err(|_| Error::new("Chainlink node: the answer is not JSON"))?;
    match answer["result"].as_str() {
        Some(result) => decode_round(result),
        None => bail!(
            "Chainlink node: {}",
            answer["error"]["message"].as_str().unwrap_or("no result")
        ),
    }
}

/// `latestRoundData()`: round, answer, started, updated, answered in round; 32 bytes each.
fn decode_round(result: &str) -> Result<Reference> {
    let words = hex::decode(result.trim_start_matches("0x")).unwrap_or_default();
    if words.len() != 160 {
        bail!("Chainlink node: unexpected answer length");
    }
    // A real price and a real time fit into the last 8 bytes of their word.
    let word = |index: usize| -> Option<i64> {
        let (high, low) = words[index * 32..(index + 1) * 32].split_at(24);
        let value = i64::from_be_bytes(low.try_into().unwrap());
        (high.iter().all(|&byte| byte == 0) && value > 0).then_some(value)
    };
    let (Some(price), Some(updated)) = (word(1), word(3)) else {
        bail!("Chainlink node: the answer is not a price");
    };
    Ok(Reference {
        price: price as f64 / 1e8,
        updated_at_ms: updated.saturating_mul(1_000),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    const NOW: i64 = 1_800_000_000_000;

    fn round(price: i64, updated: i64) -> String {
        let words = [1, price, updated, updated, 1].map(|v| format!("{v:064x}"));
        format!("0x{}", words.concat())
    }

    async fn guard(answers: &'static [(&'static str, i64, i64)]) -> PriceGuard {
        let http = Http::Fake(Arc::new(move |url, body| {
            assert!(body.unwrap().contains(FEED));
            match answers.iter().find(|(node, _, _)| *node == url) {
                Some((_, price, updated)) => {
                    Ok(json!({"result": round(*price, *updated)}).to_string())
                }
                None => bail!("{url}: no answer"),
            }
        }));
        let guard = PriceGuard::new(http, vec!["a".into(), "b".into()], 200.0);
        guard.refresh().await;
        guard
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
    async fn an_old_reference_is_not_used() {
        let guard = guard(&[("a", 20_000_000_000, NOW / 1_000)]).await;
        assert!(guard.check("USD", 300.0, NOW + MAX_AGE_MS).is_err());
        assert!(guard.check("USD", 300.0, NOW + MAX_AGE_MS + 1).is_ok());
        let status = guard.status(Some(300.0), NOW + MAX_AGE_MS + 1);
        assert_eq!(status.status, Verdict::Unverified);
        assert_eq!(status.reference_price_usd, None);
    }

    #[tokio::test]
    async fn no_answer_leaves_prices_unverified() {
        let guard = guard(&[]).await;
        assert!(guard.check("USD", 300.0, NOW).is_ok());
        let status = guard.status(Some(300.0), NOW);
        assert_eq!(status.last_error.as_deref(), Some("b: no answer"));
        assert!(status.enabled);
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
