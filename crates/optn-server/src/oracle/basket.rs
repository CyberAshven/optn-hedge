// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! One price of BCH in dollars out of many. Sources stand in groups by what can
//! make them wrong together, and the price is the median of the medians of the
//! groups.
//!
//! When the sources do not support a price, there is none, and the oracle leaves
//! out a round. No contract minds that, but a wrong price that was signed cannot
//! be taken back.

use super::difficulty::Reference;
use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Group {
    /// Order books in dollars.
    UsdExchange,
    /// Order books in USDT, which are all wrong when USDT is not worth a dollar.
    StablecoinExchange,
    /// Other oracles.
    OracleNetwork,
}

/// Between the bid and the ask, as a part of the price.
const MAX_SPREAD: f64 = 0.005;
pub const MAX_AGE_MS: i64 = 60_000;
/// The clock of a source may be ahead of ours by this much.
const MAX_AHEAD_MS: i64 = 5_000;
/// Between one source and the median of all.
const MAX_DISTANCE: f64 = 0.01;
const MIN_SOURCES: usize = 3;
const MIN_USD_EXCHANGES: usize = 2;
const MAX_USDT_FROM_DOLLAR: f64 = 0.01;
/// Between the highest and the lowest price of USDT.
const MAX_USDT_SPAN: f64 = 0.003;
/// A larger step from the last signed price needs two groups that agree on it.
const MAX_STEP_OF_ONE_GROUP: f64 = 0.1;

#[derive(Debug, Clone, PartialEq)]
pub struct Observation {
    pub source: &'static str,
    pub group: Group,
    /// For one BCH, in the currency of the source: dollars or USDT.
    pub price: f64,
    /// 0 for a source that has no order book.
    pub spread: f64,
    pub observed_at_ms: i64,
    pub max_age_ms: i64,
}

impl Observation {
    pub fn is_fresh(&self, now_ms: i64) -> bool {
        // A source can name any time at all.
        let age_ms = now_ms.saturating_sub(self.observed_at_ms);
        (-MAX_AHEAD_MS..=self.max_age_ms).contains(&age_ms)
    }
}

/// What the sources say, and what those said that did not answer.
#[derive(Debug, Default)]
pub struct Inputs {
    pub observations: Vec<Observation>,
    /// Dollars for one USDT.
    pub usdt: Vec<Observation>,
    pub silent: Vec<Rejected>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Rejected {
    pub source: &'static str,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Basket {
    pub price_usd: f64,
    group_medians: BTreeMap<Group, f64>,
    accepted_sources: Vec<&'static str>,
    rejected: Vec<Rejected>,
    usdt_usd: Option<f64>,
    computed_at_ms: i64,
}

/// Why there is no price.
#[derive(Debug)]
pub struct NoPrice {
    pub reason: String,
    pub rejected: Vec<Rejected>,
}

pub type Answer = Result<Observation, Rejected>;
pub type Priced = Result<Basket, NoPrice>;

fn median(values: impl Iterator<Item = f64>) -> Option<f64> {
    let mut sorted: Vec<f64> = values.collect();
    sorted.sort_by(f64::total_cmp);
    let middle = sorted.len() / 2;
    match sorted.len() {
        0 => None,
        count if count % 2 == 1 => Some(sorted[middle]),
        _ => Some((sorted[middle - 1] + sorted[middle]) / 2.0),
    }
}

/// How far `value` is from `base`, as a part of it.
fn distance(value: f64, base: f64) -> f64 {
    (value - base).abs() / base
}

/// Dollars for one USDT, while enough venues agree that it is worth one.
fn usdt_in_dollars(rates: &[Observation], now_ms: i64) -> Result<f64, String> {
    let fresh = rates.iter().filter(|rate| rate.is_fresh(now_ms));
    let prices: Vec<f64> = fresh.map(|rate| rate.price).collect();
    if prices.len() < 2 {
        return Err("fewer than 2 prices of USDT".into());
    }
    let rate = median(prices.iter().copied()).expect("there are two");
    let highest = prices.iter().copied().fold(f64::MIN, f64::max);
    let lowest = prices.iter().copied().fold(f64::MAX, f64::min);
    if (rate - 1.0).abs() > MAX_USDT_FROM_DOLLAR {
        return Err(format!("USDT is worth {rate:.4} dollars"));
    }
    if (highest - lowest) / rate > MAX_USDT_SPAN {
        return Err("the prices of USDT differ too much".into());
    }
    Ok(rate)
}

/// The price that the sources support, given the last signed price and the
/// reference from the work in the blocks, where they are known.
pub fn price(
    inputs: Inputs,
    now_ms: i64,
    last_signed: Option<f64>,
    reference: Option<&Reference>,
) -> Priced {
    let usdt = usdt_in_dollars(&inputs.usdt, now_ms);
    let mut rejected = inputs.silent;
    let mut reject = |source, reason: &str| {
        let reason = reason.to_string();
        rejected.push(Rejected { source, reason });
    };
    let mut candidates = Vec::new();
    for mut observation in inputs.observations {
        let source = observation.source;
        if observation.group == Group::StablecoinExchange {
            match &usdt {
                Ok(rate) => observation.price *= rate,
                Err(reason) => {
                    reject(source, reason);
                    continue;
                }
            }
        }
        if !(observation.price > 0.0 && observation.price.is_finite()) {
            reject(source, "not a price");
        } else if !observation.is_fresh(now_ms) {
            reject(source, "too old");
        } else if observation.spread > MAX_SPREAD {
            reject(source, "the spread is too wide");
        } else {
            candidates.push(observation);
        }
    }

    let middle = median(candidates.iter().map(|o| o.price)).unwrap_or(0.0);
    let (accepted, outliers): (Vec<_>, Vec<_>) = candidates
        .into_iter()
        .partition(|o| distance(o.price, middle) <= MAX_DISTANCE);
    for outlier in outliers {
        reject(outlier.source, "too far from the median of all");
    }

    let of = |group| accepted.iter().filter(move |o| o.group == group);
    let in_dollars = of(Group::UsdExchange).count();
    if accepted.len() < MIN_SOURCES || in_dollars < MIN_USD_EXCHANGES {
        let reason = format!(
            "{} sources, {in_dollars} of them exchanges in dollars; there must be {MIN_SOURCES} \
             and {MIN_USD_EXCHANGES}",
            accepted.len()
        );
        return Err(NoPrice { reason, rejected });
    }
    let groups = [
        Group::UsdExchange,
        Group::StablecoinExchange,
        Group::OracleNetwork,
    ];
    let group_medians: BTreeMap<Group, f64> = groups
        .into_iter()
        .filter_map(|group| Some((group, median(of(group).map(|o| o.price))?)))
        .collect();
    let price_usd = median(group_medians.values().copied()).expect("there is a group");

    let step = last_signed.map_or(0.0, |last| distance(price_usd, last));
    let agree = group_medians
        .values()
        .filter(|&&median| distance(median, price_usd) <= MAX_DISTANCE);
    if step > MAX_STEP_OF_ONE_GROUP && agree.count() < 2 {
        let percent = step * 100.0;
        let reason = format!("a step of {percent:.1}% that only one group of sources confirms");
        return Err(NoPrice { reason, rejected });
    }
    if let Some(reference) = reference.filter(|reference| !reference.allows(price_usd)) {
        let reason = format!(
            "{price_usd:.2} dollars, but the work in the blocks is worth about {:.2}",
            reference.usd_per_bch
        );
        return Err(NoPrice { reason, rejected });
    }
    Ok(Basket {
        price_usd,
        group_medians,
        accepted_sources: accepted.iter().map(|o| o.source).collect(),
        rejected,
        usdt_usd: usdt.ok(),
        computed_at_ms: now_ms,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_796_682_300_000;

    fn from(group: Group, source: &'static str, price: f64) -> Observation {
        Observation {
            source,
            group,
            price,
            spread: 0.001,
            observed_at_ms: NOW - 1_000,
            max_age_ms: MAX_AGE_MS,
        }
    }

    fn usd(source: &'static str, price: f64) -> Observation {
        from(Group::UsdExchange, source, price)
    }

    fn usdt(source: &'static str, price: f64) -> Observation {
        from(Group::StablecoinExchange, source, price)
    }

    fn oracle(source: &'static str, price: f64) -> Observation {
        from(Group::OracleNetwork, source, price)
    }

    fn three_at(price: f64) -> Vec<Observation> {
        ["a", "b", "c"].map(|source| usd(source, price)).into()
    }

    fn inputs(observations: Vec<Observation>, usdt_rates: &[f64]) -> Inputs {
        Inputs {
            observations,
            usdt: usdt_rates.iter().map(|&rate| usd("usdt", rate)).collect(),
            silent: Vec::new(),
        }
    }

    fn basket(observations: Vec<Observation>, usdt_rates: &[f64]) -> Basket {
        price(inputs(observations, usdt_rates), NOW, None, None).unwrap()
    }

    fn after(observations: Vec<Observation>, last_signed: f64) -> Result<f64, String> {
        let basket = price(inputs(observations, &[]), NOW, Some(last_signed), None);
        basket.map(|b| b.price_usd).map_err(|none| none.reason)
    }

    fn refused(basket: &Basket) -> Vec<(&str, &str)> {
        let refused = basket.rejected.iter();
        refused.map(|r| (r.source, r.reason.as_str())).collect()
    }

    #[test]
    fn the_price_is_the_median_of_the_medians_of_the_groups() {
        let observations = vec![
            usd("a", 187.7),
            usd("b", 187.8),
            usd("c", 188.0),
            oracle("d", 187.9),
            oracle("e", 188.1),
            usdt("f", 188.0),
            usdt("g", 188.1),
        ];
        let basket = basket(observations, &[0.9994, 0.9993, 0.9994]);
        let medians: Vec<f64> = basket.group_medians.values().copied().collect();
        assert_eq!(medians.len(), 3);
        assert_eq!((medians[0], medians[2]), (187.8, 188.0));
        assert!((medians[1] - 188.05 * 0.9994).abs() < 1e-9);
        assert_eq!(basket.price_usd, medians[1]);
        assert_eq!(basket.usdt_usd, Some(0.9994));
        assert_eq!(basket.accepted_sources, ["a", "b", "c", "d", "e", "f", "g"]);
    }

    #[test]
    fn a_source_far_from_the_others_does_not_count() {
        let mut observations = three_at(100.0);
        observations.push(usd("edge", 101.0));
        observations.push(usd("over", 101.0001));
        let basket = basket(observations, &[]);
        assert_eq!(basket.accepted_sources, ["a", "b", "c", "edge"]);
        assert_eq!(
            refused(&basket),
            [("over", "too far from the median of all")]
        );
    }

    #[test]
    fn old_and_wide_quotes_do_not_count() {
        let aged = |source, age| Observation {
            observed_at_ms: NOW - age,
            ..usd(source, 100.0)
        };
        let spread = |source, spread| Observation {
            spread,
            ..usd(source, 100.0)
        };
        let basket = basket(
            vec![
                aged("oldest", MAX_AGE_MS),
                aged("too old", MAX_AGE_MS + 1),
                aged("ahead", -MAX_AHEAD_MS),
                aged("too far ahead", -MAX_AHEAD_MS - 1),
                spread("widest", MAX_SPREAD),
                spread("too wide", MAX_SPREAD + 1e-9),
                // Chainlink answers less often than an exchange.
                Observation {
                    max_age_ms: 960_000,
                    ..aged("chainlink", 960_000)
                },
                usd("broken", f64::NAN),
                usd("free", 0.0),
            ],
            &[],
        );
        let expected = ["oldest", "ahead", "widest", "chainlink"];
        assert_eq!(basket.accepted_sources, expected);
        let expected = [
            ("too old", "too old"),
            ("too far ahead", "too old"),
            ("too wide", "the spread is too wide"),
            ("broken", "not a price"),
            ("free", "not a price"),
        ];
        assert_eq!(refused(&basket), expected);
    }

    #[test]
    fn three_sources_and_two_exchanges_in_dollars_are_needed() {
        let of = |observations| price(inputs(observations, &[]), NOW, None, None);
        let (a, b) = (usd("a", 100.0), usd("b", 100.0));
        let (x, y) = (oracle("x", 100.0), oracle("y", 100.0));
        assert_eq!(
            of(vec![a.clone(), x.clone(), y]).unwrap_err().reason,
            "3 sources, 1 of them exchanges in dollars; there must be 3 and 2"
        );
        assert!(of(vec![a.clone(), b.clone()]).is_err());
        assert!(of(Vec::new()).is_err());
        assert_eq!(of(vec![a, b, x]).unwrap().price_usd, 100.0);
    }

    #[test]
    fn books_in_usdt_count_while_usdt_is_worth_a_dollar() {
        let usdt_usd = |rates: &[f64]| {
            let mut observations = three_at(100.0);
            observations.push(usdt("f", 100.0));
            let basket = basket(observations, rates);
            let reason = basket.rejected.first().map(|r| r.reason.clone());
            (basket.usdt_usd, reason)
        };
        let off = |reason: &str| (None, Some(reason.to_string()));
        assert_eq!(usdt_usd(&[0.9901, 0.9901]), (Some(0.9901), None));
        assert_eq!(
            usdt_usd(&[0.9899, 0.9899]),
            off("USDT is worth 0.9899 dollars")
        );
        assert_eq!(usdt_usd(&[1.0]), off("fewer than 2 prices of USDT"));
        assert_eq!(usdt_usd(&[0.9986, 1.0, 1.0015]), (Some(1.0), None));
        assert_eq!(
            usdt_usd(&[0.9984, 1.0, 1.0015]),
            off("the prices of USDT differ too much")
        );
        // Old prices of USDT are none.
        let mut old = inputs(three_at(100.0), &[1.0, 1.0]);
        old.observations.push(usdt("f", 100.0));
        old.usdt[0].observed_at_ms = NOW - MAX_AGE_MS - 1;
        assert_eq!(price(old, NOW, None, None).unwrap().usdt_usd, None);
    }

    #[test]
    fn a_large_step_needs_two_groups() {
        assert_eq!(after(three_at(110.0), 100.0), Ok(110.0));
        let refused = after(three_at(110.01), 100.0).unwrap_err();
        assert!(refused.contains("a step of 10.0%"), "{refused}");
        assert_eq!(after(three_at(90.0), 100.0), Ok(90.0));
        assert!(after(three_at(89.99), 100.0).is_err());
        let mut confirmed = three_at(111.0);
        confirmed.push(oracle("x", 111.0));
        assert_eq!(after(confirmed, 100.0), Ok(111.0));
    }

    #[test]
    fn a_price_far_from_the_work_in_the_blocks_is_not_signed() {
        let reference = |usd_per_bch| Reference::of(usd_per_bch);
        let signed = |usd_per_bch| {
            let inputs = inputs(three_at(188.0), &[]);
            price(inputs, NOW, None, Some(&reference(usd_per_bch)))
        };
        assert_eq!(signed(198.0).unwrap().price_usd, 188.0);
        let refused = signed(1_000.0).unwrap_err().reason;
        assert!(refused.contains("is worth about 1000.00"), "{refused}");
    }

    #[test]
    fn sources_that_did_not_answer_are_named() {
        let mut inputs = inputs(three_at(100.0), &[]);
        let silent = Rejected {
            source: "d",
            reason: "no answer".into(),
        };
        inputs.silent.push(silent);
        let basket = price(inputs, NOW, None, None).unwrap();
        assert_eq!(refused(&basket), [("d", "no answer")]);
    }
}
