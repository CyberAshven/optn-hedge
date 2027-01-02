// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! A rough dollar price of BCH from the work in its blocks, after
//! bitcoincashautist, "Block difficulty as a price oracle"
//! (bitcoincashresearch.org/t/1426): the energy that miners spend for one BCH,
//! times a price for that energy.
//!
//! It is good to about a factor of three, because miners move between chains and
//! nobody knows what they pay for energy. That is enough to notice a broken
//! feed, and no contract settles on it.

use crate::http::Http;
use optn_core::{bail, Error, Result};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Value};

/// Hashes that a block of difficulty 1 takes on average.
const HASHES_AT_DIFFICULTY_1: f64 = 4_295_032_833.0;
const JOULES_PER_MWH: f64 = 3.6e9;
/// How the efficiency of mining hardware grows: a curve fitted in January 2026.
const LIMIT_HASHES_PER_JOULE: f64 = 700e9;
const STEEPNESS_PER_SECOND: f64 = 8e-9;
const MIDDLE_SECONDS: f64 = 2_013_379_200.0;
/// A price may be this many times lower or higher than the reference.
const BAND: f64 = 4.0;
/// One block alone says little.
const BLOCKS: i64 = 6;

/// A BCH node with JSON-RPC.
pub struct Node {
    pub url: String,
    /// `user:password`
    pub login: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Reference {
    pub usd_per_bch: f64,
    mwh_per_bch: f64,
    usd_per_mwh: f64,
    height: i64,
}

impl Reference {
    fn new(difficulty: f64, reward: f64, seconds: i64, usd_per_mwh: f64, height: i64) -> Reference {
        let age = seconds as f64 - MIDDLE_SECONDS;
        let hashes_per_joule = LIMIT_HASHES_PER_JOULE / (1.0 + (-STEEPNESS_PER_SECOND * age).exp());
        let hashes_per_bch = difficulty * HASHES_AT_DIFFICULTY_1 / reward;
        let mwh_per_bch = hashes_per_bch / hashes_per_joule / JOULES_PER_MWH;
        Reference {
            usd_per_bch: mwh_per_bch * usd_per_mwh,
            mwh_per_bch,
            usd_per_mwh,
            height,
        }
    }

    #[cfg(test)]
    pub fn of(usd_per_bch: f64) -> Reference {
        Reference {
            usd_per_bch,
            ..Reference::new(1.0, 1.0, 0, 1.0, 1)
        }
    }

    pub fn allows(&self, price: f64) -> bool {
        let ratio = price / self.usd_per_bch;
        (1.0 / BAND..=BAND).contains(&ratio)
    }

    /// Asks the node about its last blocks.
    pub async fn read(http: &Http, node: &Node, usd_per_mwh: f64) -> Result<Reference> {
        let tip: i64 = ask(http, node, "getblockcount", json!([])).await?;
        let (mut difficulty, mut reward, mut seconds) = (0.0, 0.0, 0);
        for height in tip - BLOCKS + 1..=tip {
            let header: Header = ask(http, node, "getblockheader", json!([height, true])).await?;
            let wanted = json!([height, ["subsidy", "totalfee"]]);
            let paid: Paid = ask(http, node, "getblockstats", wanted).await?;
            difficulty += header.difficulty / BLOCKS as f64;
            reward += (paid.subsidy + paid.totalfee) / BLOCKS as f64;
            seconds = seconds.max(header.time);
        }
        if !(difficulty > 0.0 && reward > 0.0) {
            bail!("the node reports blocks without work or without a reward");
        }
        Ok(Reference::new(
            difficulty,
            reward,
            seconds,
            usd_per_mwh,
            tip,
        ))
    }
}

#[derive(Deserialize)]
struct Header {
    difficulty: f64,
    time: i64,
}

/// In BCH.
#[derive(Deserialize)]
struct Paid {
    subsidy: f64,
    totalfee: f64,
}

async fn ask<T: DeserializeOwned>(
    http: &Http,
    node: &Node,
    method: &str,
    params: Value,
) -> Result<T> {
    let request = json!({"jsonrpc": "1.0", "id": method, "method": method, "params": params});
    let answer = http.post_as(node.url.clone(), request.to_string(), node.login.clone());
    let answer: Value = serde_json::from_str(&answer.await?).unwrap_or_default();
    serde_json::from_value(answer["result"].clone())
        .map_err(|_| Error::new(format!("{method}: the node's answer is not understood")))
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::sync::Arc;

    /// 7 December 2026.
    const DECEMBER: i64 = 1_796_601_600;

    /// A node whose last block is 1,000 and three times as hard as the others.
    pub fn answer(body: &str) -> String {
        let request: Value = serde_json::from_str(body).unwrap();
        let height = request["params"][0].as_i64();
        let result = match request["method"].as_str().unwrap() {
            "getblockcount" => json!(1_000),
            "getblockheader" => json!({
                "difficulty": if height == Some(1_000) { 9e11 } else { 3e11 },
                "time": DECEMBER + height.unwrap(),
            }),
            _ => json!({"subsidy": 3.125, "totalfee": 0.001}),
        };
        json!({"result": result, "error": null}).to_string()
    }

    fn dollars(difficulty: f64, reward: f64, usd_per_mwh: f64) -> f64 {
        Reference::new(difficulty, reward, DECEMBER, usd_per_mwh, 1).usd_per_bch
    }

    #[test]
    fn the_work_of_december_2026_is_worth_about_198_dollars() {
        let reference = Reference::new(5.446e11, 3.125, DECEMBER, 100.0, 1);
        assert!((1.93..2.03).contains(&reference.mwh_per_bch));
        assert!((190.0..206.0).contains(&reference.usd_per_bch));
    }

    #[test]
    fn the_reference_follows_work_reward_and_energy_price() {
        let base = dollars(1e11, 3.125, 100.0);
        let is_near = |a: f64, b: f64| (a / b - 1.0).abs() < 1e-9;
        assert!(is_near(dollars(2e11, 3.125, 100.0), base * 2.0));
        assert!(is_near(dollars(1e11, 6.25, 100.0), base / 2.0));
        assert!(is_near(dollars(1e11, 3.125, 50.0), base / 2.0));
    }

    #[test]
    fn a_price_may_be_four_times_off() {
        let reference = Reference::of(100.0);
        assert!(reference.allows(25.0) && reference.allows(400.0));
        assert!(!reference.allows(24.99) && !reference.allows(400.01));
    }

    #[tokio::test]
    async fn the_last_blocks_count_together() {
        let http = Http::Fake(Arc::new(|_, body| Ok(answer(body.unwrap()))));
        let node = Node {
            url: "node".into(),
            login: String::new(),
        };
        let read = Reference::read(&http, &node, 100.0).await.unwrap();
        let expected = Reference::new(4e11, 3.126, DECEMBER + 1_000, 100.0, 1_000);
        assert!((read.usd_per_bch / expected.usd_per_bch - 1.0).abs() < 1e-9);
        assert_eq!(read.height, 1_000);

        let http = Http::Fake(Arc::new(
            |_, _| Ok(r#"{"error":{"message":"busy"}}"#.into()),
        ));
        let refused = Reference::read(&http, &node, 100.0).await.unwrap_err();
        assert!(refused.to_string().contains("not understood"));
    }
}
