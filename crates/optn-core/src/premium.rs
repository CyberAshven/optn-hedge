// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! What a writer of options starts from: usual prices and end dates, and about
//! what a right is worth. No contract knows any of them.

use crate::draft::TOKEN_OUTPUT_SATOSHIS;
use crate::offer::CHANGE_DUST;
use crate::option::{OptionKind, PUT_SATOSHIS, SETTLE_SECONDS};
use crate::SATS_PER_BCH;

/// How far BCH moves in a year, in percent: what the page and the bot expect.
pub const USUAL_VOLATILITY: u32 = 70;
const DAY: i64 = 86_400;
/// The least of a premium that is not a round number of these.
const STEP: f64 = 100.0;

/// The cumulative normal distribution (Abramowitz and Stegun 26.2.17).
fn normal(x: f64) -> f64 {
    let t = 1.0 / (1.0 + 0.2316419 * x.abs());
    let factors = [
        1.330274429,
        -1.821255978,
        1.781477937,
        -0.356563782,
        0.31938153,
    ];
    let series = factors.iter().fold(0.0, |sum, factor| (sum + factor) * t);
    let tail = series * (-x * x / 2.0).exp() / std::f64::consts::TAU.sqrt();
    if x > 0.0 {
        1.0 - tail
    } else {
        tail
    }
}

/// About what a right is worth, as a part of the BCH it is for, when BCH moves by
/// `volatility` percent a year (Black and Scholes, without interest). `level` is
/// the price of the right as a part of the market's.
fn fair_share(kind: OptionKind, level: f64, seconds: i64, volatility: u32) -> f64 {
    let years = seconds as f64 / (365 * DAY) as f64;
    let spread = f64::from(volatility) / 100.0 * years.sqrt();
    let upper = spread / 2.0 - level.ln() / spread;
    let call = normal(upper) - level * normal(upper - spread);
    match kind {
        OptionKind::Call => call,
        OptionKind::Put => call + level - 1.0,
    }
}

/// About what the right to sell or to buy `satoshis` for so many dollars is
/// worth to its holder, in satoshis, while one BCH costs `price`. Dollars and
/// price are in the same unit. Two things of the contract count besides the
/// swap: the holder can still use the right half a day after its end, and the
/// satoshis under the dollars go where the dollars go.
pub fn worth(
    kind: OptionKind,
    satoshis: i64,
    dollars: f64,
    price: f64,
    seconds_left: i64,
    volatility: u32,
) -> f64 {
    let under_dollars = match kind {
        OptionKind::Put => PUT_SATOSHIS,
        OptionKind::Call => TOKEN_OUTPUT_SATOSHIS,
    };
    let bitcoin = (satoshis - under_dollars) as f64;
    let level = dollars / (price * bitcoin / SATS_PER_BCH as f64);
    let seconds = seconds_left + SETTLE_SECONDS;
    bitcoin * fair_share(kind, level, seconds, volatility)
}

/// What to ask for a right that is worth so many satoshis: a round number, and
/// never less than the contract wants.
pub fn premium(worth: f64) -> i64 {
    let round = (worth / STEP).ceil() * STEP;
    (round as i64).max(CHANGE_DUST as i64)
}

/// When an option ends that runs for at least `days` from `start` on: at 12:00
/// UTC, and from a week on always on a Friday. What many people write ends
/// together that way, so it can be compared, and bought together.
pub fn usual_end(start: i64, days: i64) -> i64 {
    let noon = |day: i64| day * DAY + DAY / 2;
    let earliest = start + days * DAY;
    let first = (earliest - DAY / 2 + DAY - 1).div_euclid(DAY);
    // The first of January 1970 was a Thursday.
    let to_friday = if days < 7 {
        0
    } else {
        (1 - first).rem_euclid(7)
    };
    noon(first + to_friday)
}

/// The distance between round prices: 1, 2 or 5 with zeros, and at least 2% of
/// what BCH costs.
fn price_step(price: i64) -> i64 {
    let mut unit = 1;
    loop {
        let steps = [unit, 2 * unit, 5 * unit];
        if let Some(step) = steps.into_iter().find(|step| step * 50 >= price) {
            return step;
        }
        unit *= 10;
    }
}

/// Round prices to write options at, so that those of many writers can be
/// compared. The first is the nearest one at which the right is worth something
/// now, and the others are farther and farther away. Nothing is near a price of
/// nothing: that is what stands there while nobody knows the price.
pub fn round_prices(kind: OptionKind, price: i64, count: usize) -> Vec<i64> {
    if price <= 0 {
        return Vec::new();
    }
    let step = price_step(price);
    let nth = |n: i64| match kind {
        OptionKind::Put => ((price + step - 1) / step - n) * step,
        OptionKind::Call => (price / step + n) * step,
    };
    let prices = (0..count as i64).map(nth);
    prices.filter(|price| *price > 0).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prices_are_round_and_near_the_one_of_now() {
        let puts = |price, count| round_prices(OptionKind::Put, price, count);
        let calls = |price, count| round_prices(OptionKind::Call, price, count);
        assert_eq!(puts(18_255, 3), [18_500, 18_000, 17_500]);
        assert_eq!(calls(18_255, 3), [18_000, 18_500, 19_000]);
        // On a round price both begin there, and beside it one of them moves on.
        for (price, put, call) in [
            (17_999, 18_000, 17_500),
            (18_000, 18_000, 18_000),
            (18_001, 18_500, 18_000),
        ] {
            assert_eq!((puts(price, 1), calls(price, 1)), (vec![put], vec![call]));
        }
        // The distance is 1, 2 or 5 with zeros, and 2% of the price at least.
        for (price, step) in [
            (10_000, 200),
            (10_001, 500),
            (25_000, 500),
            (25_001, 1_000),
            (50_000, 1_000),
            (50_001, 2_000),
        ] {
            let calls = calls(price, 2);
            assert_eq!(calls[1] - calls[0], step, "{price}");
        }
        // Nobody sells BCH for nothing.
        assert_eq!(puts(2, 5), [2, 1]);
        assert_eq!((puts(0, 3), calls(0, 3)), (vec![], vec![]));
        assert_eq!((puts(1, 2), calls(1, 2)), (vec![1], vec![1, 2]));
    }

    #[test]
    fn a_right_is_worth_more_the_longer_it_runs_and_the_nearer_it_is() {
        let share = |kind, level, days: i64| fair_share(kind, level, days * DAY, 70);
        let near = |found: f64, expected: f64| {
            assert!((found - expected).abs() < 1e-6, "{found} is not {expected}");
        };
        // Worked out with an exact normal distribution.
        near(share(OptionKind::Call, 1.0, 28), 0.077226);
        near(share(OptionKind::Put, 1.0, 28), 0.077226);
        near(share(OptionKind::Put, 0.95, 7), 0.017843);
        near(share(OptionKind::Call, 1.05, 7), 0.019535);
        // Far away it is worth nothing, and deep in it the difference to the market.
        near(share(OptionKind::Put, 0.5, 7), 0.0);
        near(share(OptionKind::Call, 0.5, 7), 0.5);
        near(share(OptionKind::Put, 1.5, 7), 0.5);
        let calm = fair_share(OptionKind::Call, 1.0, 28 * DAY, 35);
        assert!((0.038..0.039).contains(&calm), "{calm}");
    }

    /// The numbers are worked out by hand, or with an exact normal distribution.
    #[test]
    fn a_right_is_worth_what_its_holder_can_make_of_it() {
        let near = |found: f64, expected: f64| {
            assert!((found - expected).abs() < 2.0, "{found} is not {expected}");
        };
        // 0.01 BCH while one costs 400.00, for a week and half a day.
        let week = |kind, dollars| worth(kind, 1_000_000, dollars, 40_000.0, 7 * DAY, 70);
        near(week(OptionKind::Put, 380.0), 19_578.5);
        near(week(OptionKind::Call, 420.0), 20_434.6);
        // With no time left there still is half a day.
        let ended = |kind, dollars| worth(kind, 1_000_000, dollars, 40_000.0, 0, 70);
        near(ended(OptionKind::Put, 400.0), 11_356.0);
        // The holder of this put hands over 1,000,000 sats for 6.00, which buy
        // 1,500,000 sats, and for the 2,000 sats under them.
        near(ended(OptionKind::Put, 600.0), 502_000.0);
        // The holder of this call pays 2.00, which cost 500,000 sats, and the
        // 1,000 sats they sit on.
        near(ended(OptionKind::Call, 200.0), 499_000.0);
    }

    #[test]
    fn a_premium_is_a_round_number_that_the_contract_takes() {
        assert_eq!(premium(17_843.0), 17_900);
        assert_eq!(premium(17_900.0), 17_900);
        assert_eq!(premium(0.0), 546);
        assert_eq!(premium(546.0), 600);
        // The normal distribution above can be a little off below nothing.
        assert_eq!(premium(-10.0), 546);
    }

    #[test]
    fn options_end_together() {
        // Friday, 1 January 2027 at 12:00 UTC.
        let friday = 1_798_804_800i64;
        assert_eq!(friday.rem_euclid(DAY), DAY / 2);
        let week = 7 * DAY;
        assert_eq!(usual_end(friday - week, 7), friday);
        assert_eq!(usual_end(friday - week + 1, 7), friday + week);
        assert_eq!(usual_end(friday - 2 * week + 1, 7), friday);
        assert_eq!(usual_end(friday - 30 * DAY, 30), friday);
        assert_eq!(usual_end(friday - 30 * DAY + 1, 30), friday + week);
        // A short one ends on any day.
        assert_eq!(usual_end(friday - DAY, 1), friday);
        assert_eq!(usual_end(friday - DAY + 1, 1), friday + DAY);
        assert_eq!(usual_end(friday - 6 * DAY, 6), friday);
        assert_eq!(usual_end(friday, 0), friday);
        assert_eq!(usual_end(friday + 1, 0), friday + DAY);
    }
}
