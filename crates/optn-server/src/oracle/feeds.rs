// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! Where the prices for the basket come from. The addresses and the answers
//! were checked on 24 December 2026.

use super::basket::{Answer, Group, Inputs, Observation, Rejected, MAX_AGE_MS};
use crate::app::Clock;
use crate::chain::all;
use crate::guard::{read_feed, HEARTBEAT_MS};
use crate::http::Http;
use optn_core::oracle::unix_time;
use optn_core::{bail, Error, Result};
use serde_json::Value;

/// One order book: its address, and where the numbers stand in the answer.
struct Venue {
    name: &'static str,
    group: Group,
    url: &'static str,
    bid: &'static str,
    ask: &'static str,
    /// Without one the answer counts as of now.
    time: Option<&'static str>,
}

const BOOKS: [Venue; 7] = [
    Venue {
        name: "coinbase",
        group: Group::UsdExchange,
        url: "https://api.exchange.coinbase.com/products/BCH-USD/ticker",
        bid: "/bid",
        ask: "/ask",
        time: Some("/time"),
    },
    Venue {
        name: "kraken",
        group: Group::UsdExchange,
        url: "https://api.kraken.com/0/public/Ticker?pair=BCHUSD",
        bid: "/result/BCHUSD/b/0",
        ask: "/result/BCHUSD/a/0",
        time: None,
    },
    Venue {
        name: "bitstamp",
        group: Group::UsdExchange,
        url: "https://www.bitstamp.net/api/v2/ticker/bchusd/",
        bid: "/bid",
        ask: "/ask",
        time: Some("/timestamp"),
    },
    Venue {
        name: "crypto.com",
        group: Group::UsdExchange,
        url: "https://api.crypto.com/exchange/v1/public/get-tickers?instrument_name=BCH_USD",
        bid: "/result/data/0/b",
        ask: "/result/data/0/k",
        time: Some("/result/data/0/t"),
    },
    Venue {
        name: "binance",
        group: Group::StablecoinExchange,
        url: "https://api.binance.com/api/v3/ticker/24hr?symbol=BCHUSDT",
        bid: "/bidPrice",
        ask: "/askPrice",
        time: Some("/closeTime"),
    },
    Venue {
        name: "okx",
        group: Group::StablecoinExchange,
        url: "https://www.okx.com/api/v5/market/ticker?instId=BCH-USDT",
        bid: "/data/0/bidPx",
        ask: "/data/0/askPx",
        time: Some("/data/0/ts"),
    },
    Venue {
        name: "bybit",
        group: Group::StablecoinExchange,
        url: "https://api.bybit.com/v5/market/tickers?category=spot&symbol=BCHUSDT",
        bid: "/result/list/0/bid1Price",
        ask: "/result/list/0/ask1Price",
        time: Some("/time"),
    },
];

/// What one USDT costs in dollars.
const USDT_BOOKS: [Venue; 3] = [
    Venue {
        name: "kraken USDT",
        group: Group::UsdExchange,
        url: "https://api.kraken.com/0/public/Ticker?pair=USDTUSD",
        bid: "/result/USDTZUSD/b/0",
        ask: "/result/USDTZUSD/a/0",
        time: None,
    },
    Venue {
        name: "coinbase USDT",
        group: Group::UsdExchange,
        url: "https://api.exchange.coinbase.com/products/USDT-USD/ticker",
        bid: "/bid",
        ask: "/ask",
        time: Some("/time"),
    },
    Venue {
        name: "bitstamp USDT",
        group: Group::UsdExchange,
        url: "https://www.bitstamp.net/api/v2/ticker/usdtusd/",
        bid: "/bid",
        ask: "/ask",
        time: Some("/timestamp"),
    },
];

/// Exchanges write their numbers as numbers or as texts.
fn number(value: &Value) -> Option<f64> {
    value.as_f64().or_else(|| value.as_str()?.parse().ok())
}

/// Unix milliseconds from a date, from seconds or from milliseconds.
fn time_ms(value: &Value) -> Option<i64> {
    match number(value) {
        // As seconds this would be after the year 5000.
        Some(number) if number >= 1e11 => Some(number as i64),
        Some(number) => Some((number * 1_000.0) as i64),
        None => Some(unix_time(value.as_str()?)? * 1_000),
    }
}

impl Venue {
    fn read(&self, answer: &str, now_ms: i64) -> Result<Observation> {
        let answer: Value = serde_json::from_str(answer).unwrap_or_default();
        let at = |pointer| answer.pointer(pointer).unwrap_or(&Value::Null);
        let (Some(bid), Some(ask)) = (number(at(self.bid)), number(at(self.ask))) else {
            bail!("the answer has no bid and ask");
        };
        if !(bid > 0.0 && ask >= bid && ask.is_finite()) {
            bail!("a bid of {bid} and an ask of {ask}");
        }
        let observed_at_ms = match self.time {
            Some(pointer) => {
                time_ms(at(pointer)).ok_or_else(|| Error::new("the answer has no time"))?
            }
            None => now_ms,
        };
        let price = (bid + ask) / 2.0;
        Ok(Observation {
            source: self.name,
            group: self.group,
            price,
            spread: (ask - bid) / price,
            observed_at_ms,
            max_age_ms: MAX_AGE_MS,
        })
    }

    async fn ask(&self, http: &Http, clock: &Clock) -> Answer {
        let answer = http.fetch(self.url.to_string(), None).await;
        let read = answer.and_then(|answer| self.read(&answer, clock()));
        read.map_err(|error| Rejected {
            source: self.name,
            reason: error.to_string(),
        })
    }
}

async fn chainlink(http: &Http, clock: &Clock, rpc_urls: &[String]) -> Answer {
    let source = "chainlink";
    let read = read_feed(http, rpc_urls, clock()).await;
    match read.newest {
        Some(reference) => Ok(Observation {
            source,
            group: Group::OracleNetwork,
            price: reference.price,
            spread: 0.0,
            observed_at_ms: reference.at_ms,
            max_age_ms: HEARTBEAT_MS + 60_000,
        }),
        None => Err(Rejected {
            source,
            reason: read.last_error.unwrap_or_default(),
        }),
    }
}

/// Asks everybody at once. Without `usdt` the books in USDT are left out, and
/// without RPC addresses Chainlink is.
pub async fn read(http: &Http, clock: &Clock, usdt: bool, chainlink_rpc_urls: &[String]) -> Inputs {
    let books = BOOKS
        .iter()
        .filter(|venue| usdt || venue.group != Group::StablecoinExchange);
    let usdt_books = USDT_BOOKS.iter().filter(|_| usdt);
    let feed = (!chainlink_rpc_urls.is_empty()).then_some(chainlink_rpc_urls);
    let (books, usdt_books, feed) = tokio::join!(
        all(books.map(|venue| venue.ask(http, clock))),
        all(usdt_books.map(|venue| venue.ask(http, clock))),
        all(feed
            .into_iter()
            .map(|rpc_urls| chainlink(http, clock, rpc_urls))),
    );
    let mut inputs = Inputs::default();
    for answer in books.into_iter().chain(feed) {
        match answer {
            Ok(observation) => inputs.observations.push(observation),
            Err(silent) => inputs.silent.push(silent),
        }
    }
    for answer in usdt_books {
        match answer {
            Ok(rate) => inputs.usdt.push(rate),
            Err(silent) => inputs.silent.push(silent),
        }
    }
    inputs
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::guard::tests::round;
    use serde_json::json;
    use std::sync::Arc;

    /// 23 December 2026, 22:11:19.
    pub const NOW: i64 = 1_798_063_879_000;

    /// What each address answers when one BCH costs `price`, as they did on the
    /// day in `NOW`, shortened to what is read. Any other address is a mistake.
    pub fn answer(url: &str, body: Option<&str>, price: f64, now_ms: i64) -> Result<String> {
        let is_usdt = url.to_lowercase().contains("usdtusd") || url.contains("USDT-USD");
        let (bid, ask) = match is_usdt {
            true => ("0.99879".to_string(), "0.99881".to_string()),
            false => (
                format!("{:.4}", price - 0.05),
                format!("{:.4}", price + 0.05),
            ),
        };
        let seconds = now_ms / 1_000;
        let answer = match url {
            "https://api.exchange.coinbase.com/products/BCH-USD/ticker"
            | "https://api.exchange.coinbase.com/products/USDT-USD/ticker" => {
                json!({"ask": ask, "bid": bid, "time": "2026-12-23T22:11:10.288422740Z"})
            }
            "https://api.kraken.com/0/public/Ticker?pair=BCHUSD" => {
                json!({"result": {"BCHUSD": {"a": [ask, "1"], "b": [bid, "12"]}}, "error": []})
            }
            "https://api.kraken.com/0/public/Ticker?pair=USDTUSD" => {
                json!({"result": {"USDTZUSD": {"a": [ask, "1"], "b": [bid, "12"]}}, "error": []})
            }
            "https://www.bitstamp.net/api/v2/ticker/bchusd/"
            | "https://www.bitstamp.net/api/v2/ticker/usdtusd/" => {
                json!({"timestamp": seconds.to_string(), "bid": bid, "ask": ask})
            }
            "https://api.crypto.com/exchange/v1/public/get-tickers?instrument_name=BCH_USD" => {
                json!({"result": {"data": [{"b": bid, "k": ask, "t": now_ms}]}})
            }
            "https://api.binance.com/api/v3/ticker/24hr?symbol=BCHUSDT" => {
                json!({"bidPrice": bid, "askPrice": ask, "closeTime": now_ms})
            }
            "https://www.okx.com/api/v5/market/ticker?instId=BCH-USDT" => {
                json!({"data": [{"askPx": ask, "bidPx": bid, "ts": now_ms.to_string()}]})
            }
            "https://api.bybit.com/v5/market/tickers?category=spot&symbol=BCHUSDT" => {
                json!({"result": {"list": [{"bid1Price": bid, "ask1Price": ask}]}, "time": now_ms})
            }
            "chainlink" if body.is_some() => {
                json!({"result": round((price * 1e8) as i64, seconds)})
            }
            _ => bail!("no answer"),
        };
        Ok(answer.to_string())
    }

    #[tokio::test]
    async fn every_venue_is_understood() {
        let http = Http::Fake(Arc::new(|url, body| answer(url, body, 182.8, NOW)));
        let clock: Clock = Arc::new(|| NOW);
        let rpc = ["chainlink".to_string()];
        let inputs = read(&http, &clock, true, &rpc).await;
        assert!(inputs.silent.is_empty(), "{:?}", inputs.silent);
        let sources: Vec<_> = inputs.observations.iter().map(|o| o.source).collect();
        let books = BOOKS.iter().map(|venue| venue.name);
        assert_eq!(sources, books.chain(["chainlink"]).collect::<Vec<_>>());
        for observation in &inputs.observations {
            assert!((observation.price - 182.8).abs() < 1e-9, "{observation:?}");
            let age = NOW - observation.observed_at_ms;
            assert!((0..10_000).contains(&age), "{observation:?}");
        }
        // The feed is written every 15 minutes when the price stands still.
        assert_eq!(inputs.observations.last().unwrap().max_age_ms, 960_000);
        assert_eq!(inputs.usdt.len(), 3);
        assert!(inputs
            .usdt
            .iter()
            .all(|rate| (rate.price - 0.9988).abs() < 1e-9));

        let few = read(&http, &clock, false, &[]).await;
        assert_eq!((few.observations.len(), few.usdt.len()), (4, 0));
    }

    #[tokio::test]
    async fn a_venue_that_does_not_answer_is_named() {
        let http = Http::Fake(Arc::new(|url, body| {
            if url.contains("kraken") {
                bail!("busy");
            }
            answer(url, body, 182.8, NOW)
        }));
        let clock: Clock = Arc::new(|| NOW);
        let inputs = read(&http, &clock, true, &["nowhere".into()]).await;
        let silent = inputs.silent.iter().map(|s| (s.source, s.reason.as_str()));
        let expected = [
            ("kraken", "busy"),
            ("chainlink", "no answer"),
            ("kraken USDT", "busy"),
        ];
        assert_eq!(silent.collect::<Vec<_>>(), expected);
        assert_eq!((inputs.observations.len(), inputs.usdt.len()), (6, 2));
    }

    #[test]
    fn an_answer_that_makes_no_sense_is_no_price() {
        let read = |answer: Value| BOOKS[2].read(&answer.to_string(), NOW);
        let time = "1798063879";
        assert!(read(json!({"bid": "182", "ask": "182", "timestamp": time})).is_ok());
        for wrong in [
            json!({"ask": "182", "timestamp": time}),
            json!({"bid": "183", "ask": "182", "timestamp": time}),
            json!({"bid": "0", "ask": "182", "timestamp": time}),
            json!({"bid": "182", "ask": "inf", "timestamp": time}),
            json!({"bid": "182", "ask": "183"}),
            json!("maintenance"),
        ] {
            assert!(read(wrong.clone()).is_err(), "{wrong}");
        }
        assert!(BOOKS[2].read("<html>", NOW).is_err());
    }

    /// Such an answer must not stop the program.
    #[test]
    fn a_time_out_of_range_makes_a_price_too_old() {
        for time in [json!(1e300), json!(-1e300), json!("1e300"), json!("-inf")] {
            let answer = json!({"bid": "182", "ask": "182", "timestamp": time}).to_string();
            let observation = BOOKS[2].read(&answer, NOW).unwrap();
            assert!(!observation.is_fresh(NOW), "{time}");
        }
    }

    #[test]
    fn times_come_in_three_forms() {
        assert_eq!(time_ms(&json!("1798063879")), Some(NOW));
        assert_eq!(time_ms(&json!(NOW)), Some(NOW));
        assert_eq!(time_ms(&json!("2026-12-23T22:11:19.5Z")), Some(NOW));
        assert_eq!(time_ms(&json!("9999-99-99T99:99:99Z")), None);
        assert_eq!(time_ms(&json!("yesterday")), None);
        assert_eq!(time_ms(&Value::Null), None);
    }
}
