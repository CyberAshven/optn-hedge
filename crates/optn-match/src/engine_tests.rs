// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

use super::*;
use crate::digest;
use crate::types::Cancel;

const SERIES: &str = "USD-HEDGE-7D";
const TICK_S: u64 = 1_800_000_060;
const TICK_MS: u64 = TICK_S * 1000;

fn pk(n: u8) -> String {
    format!("02{}", format!("{n:02x}").repeat(32))
}

fn outpoint(n: u64) -> String {
    format!("{n:064x}:0")
}

fn order(id: &str, side: Side, lots: u64, limit: i32, seq: u64, trader: u8) -> Order {
    Order {
        id: id.to_string(),
        series_id: SERIES.to_string(),
        side,
        lots,
        limit_premium_bps: limit,
        trader_pubkey: pk(trader),
        received_at_ms: TICK_MS - 30_000,
        seq,
        funding_outpoints: vec![outpoint(seq + 1)],
        signature: "00".to_string(),
    }
}

fn short(id: &str, lots: u64, limit: i32, seq: u64, trader: u8) -> Order {
    order(id, Side::Short, lots, limit, seq, trader)
}

fn long(id: &str, lots: u64, limit: i32, seq: u64, trader: u8) -> Order {
    order(id, Side::Long, lots, limit, seq, trader)
}

fn cancel(id: &str, at: u64) -> Cancel {
    Cancel {
        order_id: id.to_string(),
        received_at_ms: at,
    }
}

fn batch(orders: Vec<Order>, cancels: Vec<Cancel>, prev: Option<i32>) -> BatchInput {
    BatchInput {
        series_id: SERIES.parse().unwrap(),
        open_oracle_sequence: 100,
        clearing_oracle_sequence: 101,
        clearing_oracle_timestamp: TICK_S,
        clearing_oracle_message_hex: "00aa".to_string(),
        previous_clearing_premium_bps: prev,
        orders,
        cancels,
    }
}

fn run(orders: Vec<Order>) -> BatchResult {
    clear_batch(&batch(orders, vec![], None)).unwrap()
}

fn rejected(r: &BatchResult) -> Vec<(&str, RejectReason)> {
    r.rejected
        .iter()
        .map(|x| (x.order_id.as_str(), x.reason))
        .collect()
}

fn remaining(r: &BatchResult) -> Vec<(&str, u64)> {
    r.remaining
        .iter()
        .map(|x| (x.order_id.as_str(), x.lots))
        .collect()
}

fn fills(r: &BatchResult) -> Vec<(&str, &str, u64)> {
    r.fills
        .iter()
        .map(|f| (f.short_order_id.as_str(), f.long_order_id.as_str(), f.lots))
        .collect()
}

fn assert_invariants(r: &BatchResult) {
    let short_sum: u128 = r.fills.iter().map(|f| u128::from(f.lots)).sum();
    assert_eq!(short_sum, u128::from(r.matched_lots));
    for f in &r.fills {
        assert_eq!(Some(f.premium_bps), r.clearing_premium_bps);
        assert_ne!(f.short_trader_pubkey, f.long_trader_pubkey);
        assert!(f.lots > 0);
    }
    assert_eq!(r.result_hash, digest::result_hash(r));
}

// Rule 1: batch validation.

#[test]
fn batch_sequence_must_be_consecutive() {
    let mut b = batch(vec![], vec![], None);
    b.clearing_oracle_sequence = 102;
    assert_eq!(
        clear_batch(&b),
        Err(EngineError::NonConsecutiveOracleSequence {
            open: 100,
            clearing: 102
        })
    );
    b.clearing_oracle_sequence = 100;
    assert!(clear_batch(&b).is_err());
    b.clearing_oracle_sequence = 101;
    assert!(clear_batch(&b).is_ok());
}

#[test]
fn batch_sequence_overflow_is_an_error() {
    let mut b = batch(vec![], vec![], None);
    b.open_oracle_sequence = u64::MAX;
    b.clearing_oracle_sequence = 0;
    assert!(matches!(
        clear_batch(&b),
        Err(EngineError::NonConsecutiveOracleSequence { .. })
    ));
    b.open_oracle_sequence = u64::MAX - 1;
    b.clearing_oracle_sequence = u64::MAX;
    assert!(clear_batch(&b).is_ok());
}

#[test]
fn batch_message_hex_must_be_valid() {
    for bad in ["", "0", "0g", "00AA", "00 aa"] {
        let mut b = batch(vec![], vec![], None);
        b.clearing_oracle_message_hex = bad.to_string();
        assert_eq!(
            clear_batch(&b),
            Err(EngineError::InvalidOracleMessageHex),
            "{bad:?}"
        );
    }
}

// Rule 2: per-order rejections.

#[test]
fn invalid_fields_are_rejected() {
    let mut cases: Vec<Order> = Vec::new();
    let mut o = short("lots0", 0, 0, 1, 1);
    cases.push(o.clone());
    o = short("badpk", 1, 0, 2, 1);
    o.trader_pubkey = format!("04{}", "11".repeat(32));
    cases.push(o);
    o = short("badop", 1, 0, 3, 1);
    o.funding_outpoints = vec!["xyz:0".to_string()];
    cases.push(o);
    o = short("noop", 1, 0, 4, 1);
    o.funding_outpoints = vec![];
    cases.push(o);
    o = short("dupop", 1, 0, 5, 1);
    o.funding_outpoints = vec![outpoint(99), outpoint(99)];
    cases.push(o);
    o = short("badsig", 1, 0, 6, 1);
    o.signature = "has space".to_string();
    cases.push(o);
    o = short("bad id", 1, 0, 7, 1);
    cases.push(o);
    o = short("lowerseries", 1, 0, 8, 1);
    o.series_id = "usd-hedge-7d".to_string();
    cases.push(o);
    o = short("extraseg", 1, 0, 9, 1);
    o.series_id = "USD-HEDGE-7D-X".to_string();
    cases.push(o);
    let r = run(cases);
    assert_eq!(r.rejected.len(), 9);
    assert!(r
        .rejected
        .iter()
        .all(|x| x.reason == RejectReason::InvalidField));
    assert!(r.remaining.is_empty());
}

#[test]
fn wrong_series_is_rejected() {
    let mut o = short("a", 1, 0, 1, 1);
    o.series_id = "USD-HEDGE-30D".to_string();
    let r = run(vec![o, short("b", 1, 0, 2, 1)]);
    assert_eq!(rejected(&r), vec![("a", RejectReason::WrongSeries)]);
    assert_eq!(remaining(&r), vec![("b", 1)]);
}

#[test]
fn duplicate_id_keeps_lowest_seq() {
    let r = run(vec![
        short("x", 1, 0, 7, 1),
        short("x", 2, 0, 3, 2),
        short("x", 3, 0, 5, 3),
    ]);
    assert_eq!(remaining(&r), vec![("x", 2)]);
    assert_eq!(
        rejected(&r),
        vec![
            ("x", RejectReason::DuplicateId),
            ("x", RejectReason::DuplicateId)
        ]
    );
}

#[test]
fn duplicate_seq_rejects_every_holder() {
    let r = run(vec![
        short("a", 1, 0, 4, 1),
        short("b", 1, 0, 4, 2),
        short("c", 1, 0, 5, 3),
    ]);
    assert_eq!(remaining(&r), vec![("c", 1)]);
    assert_eq!(
        rejected(&r),
        vec![
            ("a", RejectReason::DuplicateSeq),
            ("b", RejectReason::DuplicateSeq)
        ]
    );
}

#[test]
fn received_at_tick_boundary() {
    let mut early = short("early", 1, 0, 1, 1);
    early.received_at_ms = TICK_MS - 1;
    let mut at = short("at", 1, 0, 2, 2);
    at.received_at_ms = TICK_MS;
    let mut after = short("after", 1, 0, 3, 3);
    after.received_at_ms = TICK_MS + 1;
    let r = run(vec![early, at, after]);
    assert_eq!(remaining(&r), vec![("early", 1)]);
    assert_eq!(
        rejected(&r),
        vec![
            ("at", RejectReason::ReceivedAfterClearingTick),
            ("after", RejectReason::ReceivedAfterClearingTick)
        ]
    );
}

#[test]
fn funding_outpoint_reuse_rejects_later_seq() {
    let a = short("a", 1, 0, 2, 1);
    let mut b = short("b", 1, 0, 9, 2);
    b.funding_outpoints = vec![outpoint(500), a.funding_outpoints[0].clone()];
    let mut c = short("c", 1, 0, 10, 3);
    c.funding_outpoints = vec![outpoint(500)];
    let r = run(vec![c, b, a]);
    // b is dropped, so its outpoint 500 is not reserved and c keeps it.
    assert_eq!(
        rejected(&r),
        vec![("b", RejectReason::FundingOutpointReused)]
    );
    assert_eq!(remaining(&r), vec![("a", 1), ("c", 1)]);
}

#[test]
fn cancelled_order_frees_its_outpoint() {
    let a = short("a", 1, 0, 1, 1);
    let mut b = short("b", 1, 0, 2, 2);
    b.funding_outpoints = a.funding_outpoints.clone();
    let r = clear_batch(&batch(vec![a, b], vec![cancel("a", TICK_MS - 1)], None)).unwrap();
    assert_eq!(rejected(&r), vec![("a", RejectReason::Cancelled)]);
    assert_eq!(remaining(&r), vec![("b", 1)]);
}

#[test]
fn lots_overflow_rejects_order_that_overflows_side_total() {
    let half = u64::MAX / 2 + 1;
    let r = run(vec![
        short("a", half, 0, 1, 1),
        short("b", half, 0, 2, 2),
        short("c", u64::MAX / 2, 0, 3, 3),
        long("d", u64::MAX, 0, 4, 4),
    ]);
    assert_eq!(rejected(&r), vec![("b", RejectReason::LotsOverflow)]);
    assert_eq!(r.matched_lots, u64::MAX);
    assert_eq!(r.clearing_premium_bps, Some(0));
    assert_eq!(fills(&r), vec![("a", "d", half), ("c", "d", u64::MAX / 2)]);
    assert_invariants(&r);
}

// Rule 3: cancels.

#[test]
fn cancel_tick_boundary() {
    let orders = vec![short("a", 1, 0, 1, 1), short("b", 1, 0, 2, 2)];
    let cancels = vec![
        cancel("a", TICK_MS - 1),
        cancel("b", TICK_MS),
        cancel("zzz", 0),
    ];
    let r = clear_batch(&batch(orders, cancels, None)).unwrap();
    assert_eq!(rejected(&r), vec![("a", RejectReason::Cancelled)]);
    assert_eq!(remaining(&r), vec![("b", 1)]);
}

#[test]
fn cancel_applies_before_matching() {
    let orders = vec![short("s", 5, 10, 1, 1), long("l", 5, 0, 2, 2)];
    let r = clear_batch(&batch(orders, vec![cancel("s", TICK_MS - 1)], None)).unwrap();
    assert_eq!(r.clearing_premium_bps, None);
    assert!(r.fills.is_empty());
    assert_eq!(remaining(&r), vec![("l", 5)]);
}

// Rule 4: self-trade prevention.

#[test]
fn self_trade_drops_only_orders_that_cross_the_traders_own_kept_orders() {
    let r = run(vec![
        short("x1", 5, 10, 1, 1),
        long("x2", 5, 0, 2, 1),   // crosses x1 (0 <= 10): dropped
        short("x3", 5, 10, 3, 1), // x2 was dropped, so nothing to cross: kept
        long("y1", 5, 0, 4, 2),
        long("z1", 3, 0, 5, 3),
        short("z2", 3, 10, 6, 3), // crosses z1 (10 >= 0): dropped
    ]);
    assert_eq!(
        rejected(&r),
        vec![
            ("x2", RejectReason::SelfTrade),
            ("z2", RejectReason::SelfTrade)
        ]
    );
    assert_eq!(fills(&r), vec![("x1", "y1", 5), ("x3", "z1", 3)]);
    assert_eq!(remaining(&r), vec![("x3", 2)]);
    assert_invariants(&r);
}

#[test]
fn self_trade_keeps_a_market_makers_non_crossing_quotes() {
    // Market maker 1 quotes short at -25 and long at +25; taker 2 hits the long.
    let r = run(vec![
        short("mm-bid", 1, -25, 1, 1),
        long("mm-ask", 1, 25, 2, 1),
        short("taker", 1, 25, 3, 2),
    ]);
    assert!(r.rejected.is_empty());
    assert_eq!(fills(&r), vec![("taker", "mm-ask", 1)]);
    assert_eq!(r.clearing_premium_bps, Some(25));
    assert_eq!(remaining(&r), vec![("mm-bid", 1)]);
    assert_invariants(&r);
}

#[test]
fn self_trade_boundary_equal_limits_cross() {
    // Long after short: limit 10 (= short) crosses, 11 does not.
    let r = run(vec![
        short("s", 1, 10, 1, 1),
        long("l-eq", 1, 10, 2, 1),
        long("l-up", 1, 11, 3, 1),
    ]);
    assert_eq!(rejected(&r), vec![("l-eq", RejectReason::SelfTrade)]);
    // Short after long: limit 5 (= long) crosses, 4 does not.
    let r = run(vec![
        long("l", 1, 5, 1, 1),
        short("s-eq", 1, 5, 2, 1),
        short("s-down", 1, 4, 3, 1),
    ]);
    assert_eq!(rejected(&r), vec![("s-eq", RejectReason::SelfTrade)]);
    assert!(r.fills.is_empty());
}

#[test]
fn self_trade_checks_against_the_best_kept_quote() {
    // Shorts at 0 and 20 are kept; a long must be above 20 (the highest), not just above 0.
    let r = run(vec![
        short("s0", 1, 0, 1, 1),
        short("s20", 1, 20, 2, 1),
        long("l20", 1, 20, 3, 1),
        long("l21", 1, 21, 4, 1),
    ]);
    assert_eq!(rejected(&r), vec![("l20", RejectReason::SelfTrade)]);
    assert!(r.fills.is_empty());
}

#[test]
fn self_trade_same_side_orders_are_fine() {
    let r = run(vec![short("a", 1, 0, 1, 1), short("b", 1, 5, 2, 1)]);
    assert!(r.rejected.is_empty());
}

#[test]
fn self_trade_ignores_cancelled_and_late_orders() {
    let mut late = long("late", 1, 0, 3, 1);
    late.received_at_ms = TICK_MS;
    let orders = vec![short("s", 1, 0, 1, 1), long("l", 1, 0, 2, 1), late];
    let r = clear_batch(&batch(orders, vec![cancel("s", TICK_MS - 1)], None)).unwrap();
    assert_eq!(
        rejected(&r),
        vec![
            ("s", RejectReason::Cancelled),
            ("late", RejectReason::ReceivedAfterClearingTick)
        ]
    );
    assert_eq!(remaining(&r), vec![("l", 1)]);
}

// Rule 5: clearing premium.

#[test]
fn equal_limits_cross() {
    let r = run(vec![short("s", 2, 15, 1, 1), long("l", 2, 15, 2, 2)]);
    assert_eq!(r.clearing_premium_bps, Some(15));
    assert_eq!(r.matched_lots, 2);
    assert_eq!(fills(&r), vec![("s", "l", 2)]);
    assert!(r.remaining.is_empty());
    assert_invariants(&r);
}

#[test]
fn short_limit_one_below_long_does_not_cross() {
    let r = run(vec![short("s", 2, 14, 1, 1), long("l", 2, 15, 2, 2)]);
    assert_eq!(r.clearing_premium_bps, None);
    assert_eq!(r.matched_lots, 0);
    assert!(r.fills.is_empty());
    assert_eq!(remaining(&r), vec![("s", 2), ("l", 2)]);
}

#[test]
fn negative_premiums_cross() {
    let r = run(vec![short("s", 1, -20, 1, 1), long("l", 1, -20, 2, 2)]);
    assert_eq!(r.clearing_premium_bps, Some(-20));
    assert_eq!(r.matched_lots, 1);
}

#[test]
fn empty_and_one_sided_books() {
    let r = run(vec![]);
    assert_eq!(r.clearing_premium_bps, None);
    assert!(r.fills.is_empty() && r.remaining.is_empty() && r.rejected.is_empty());
    let r = run(vec![short("s", 1, 0, 1, 1), short("t", 1, 5, 2, 2)]);
    assert_eq!(r.clearing_premium_bps, None);
    assert_eq!(remaining(&r), vec![("s", 1), ("t", 1)]);
}

#[test]
fn max_volume_wins() {
    // p=0: demand 10, supply 1 -> 1. p=5: demand 4, supply 11 -> 4.
    let r = run(vec![
        short("s0", 6, 0, 1, 1),
        short("s5", 4, 5, 2, 2),
        long("l0", 1, 0, 3, 3),
        long("l5", 10, 5, 4, 4),
    ]);
    assert_eq!(r.clearing_premium_bps, Some(5));
    assert_eq!(r.matched_lots, 4);
    assert_invariants(&r);
}

#[test]
fn tie_break_min_imbalance() {
    // p=0: vol 10, imbalance 0. p=50: vol 10, imbalance 4.
    // Previous premium 50 would prefer 50; imbalance decides first.
    let orders = vec![
        short("a", 10, 50, 1, 1),
        long("b", 10, 0, 2, 2),
        long("c", 4, 50, 3, 3),
    ];
    let r = clear_batch(&batch(orders, vec![], Some(50))).unwrap();
    assert_eq!(r.clearing_premium_bps, Some(0));
    assert_eq!(fills(&r), vec![("a", "b", 10)]);
    assert_eq!(remaining(&r), vec![("c", 4)]);
    assert_invariants(&r);
}

#[test]
fn tie_break_closest_to_previous_then_lower() {
    // p=0 and p=50 both give volume 10 and imbalance 0.
    let orders = || vec![short("a", 10, 50, 1, 1), long("b", 10, 0, 2, 2)];
    let premium = |prev| {
        clear_batch(&batch(orders(), vec![], prev))
            .unwrap()
            .clearing_premium_bps
    };
    assert_eq!(premium(None), Some(0));
    assert_eq!(premium(Some(26)), Some(50));
    assert_eq!(premium(Some(24)), Some(0));
    assert_eq!(premium(Some(25)), Some(0)); // equal distance -> lower p
    assert_eq!(premium(Some(1000)), Some(50));
    assert_eq!(premium(Some(-1000)), Some(0));
}

#[test]
fn tie_break_none_previous_means_closest_to_zero() {
    let orders = || vec![short("a", 1, -10, 1, 1), long("b", 1, -30, 2, 2)];
    let r = clear_batch(&batch(orders(), vec![], None)).unwrap();
    assert_eq!(r.clearing_premium_bps, Some(-10));
    let r = clear_batch(&batch(orders(), vec![], Some(-25))).unwrap();
    assert_eq!(r.clearing_premium_bps, Some(-30));
    let r = clear_batch(&batch(orders(), vec![], Some(-20))).unwrap();
    assert_eq!(r.clearing_premium_bps, Some(-30));
}

#[test]
fn extreme_premiums_do_not_overflow() {
    let r = clear_batch(&batch(
        vec![short("a", 1, i32::MAX, 1, 1), long("b", 1, i32::MIN, 2, 2)],
        vec![],
        Some(i32::MIN),
    ))
    .unwrap();
    assert_eq!(r.clearing_premium_bps, Some(i32::MIN));
    let r = clear_batch(&batch(
        vec![short("a", 1, i32::MAX, 1, 1), long("b", 1, i32::MIN, 2, 2)],
        vec![],
        Some(i32::MAX),
    ))
    .unwrap();
    assert_eq!(r.clearing_premium_bps, Some(i32::MAX));
}

// Rule 6: allocation.

#[test]
fn marginal_order_partially_filled_by_seq() {
    let r = run(vec![
        short("s2", 5, 10, 2, 2),
        short("s1", 3, 10, 1, 1),
        short("s3", 4, 10, 3, 3),
        long("l", 6, 10, 4, 4),
    ]);
    assert_eq!(r.clearing_premium_bps, Some(10));
    assert_eq!(r.matched_lots, 6);
    assert_eq!(fills(&r), vec![("s1", "l", 3), ("s2", "l", 3)]);
    assert_eq!(remaining(&r), vec![("s2", 2), ("s3", 4)]);
    assert_invariants(&r);
}

#[test]
fn strictly_better_orders_fill_before_earlier_marginal_ones() {
    // Longs at p=10 are the excess side; the long at 5 is strictly better.
    let r = run(vec![
        long("l10a", 4, 10, 1, 1),
        long("l10b", 4, 10, 2, 2),
        long("l5", 3, 5, 3, 3),
        short("s", 5, 10, 4, 4),
    ]);
    assert_eq!(r.clearing_premium_bps, Some(10));
    assert_eq!(fills(&r), vec![("s", "l5", 3), ("s", "l10a", 2)]);
    assert_eq!(remaining(&r), vec![("l10a", 2), ("l10b", 4)]);
    assert_invariants(&r);
}

#[test]
fn excess_side_without_orders_at_p_rations_by_price_then_time() {
    // p=50 and p=100 tie on volume 5 and imbalance 2; no previous -> 50.
    // Both shorts are strictly better than 50 but only 5 lots match.
    let r = run(vec![
        short("a", 3, 100, 1, 1),
        short("b", 4, 100, 2, 2),
        long("c", 5, 50, 3, 3),
    ]);
    assert_eq!(r.clearing_premium_bps, Some(50));
    assert_eq!(fills(&r), vec![("a", "c", 3), ("b", "c", 2)]);
    assert_eq!(remaining(&r), vec![("b", 2)]);
    assert_invariants(&r);
}

#[test]
fn large_lots_do_not_overflow() {
    let q = u64::MAX / 4;
    let r = run(vec![
        short("s1", q, 20, 1, 1),
        short("s2", q, 20, 2, 2),
        short("s3", q, 20, 3, 3),
        long("l1", q, 0, 4, 4),
        long("l2", q, 20, 5, 5),
        long("l3", q, 20, 6, 6),
        long("l4", q, 20, 7, 7),
    ]);
    assert_eq!(r.clearing_premium_bps, Some(20));
    assert_eq!(r.matched_lots, 3 * q);
    assert_eq!(
        fills(&r),
        vec![("s1", "l1", q), ("s2", "l2", q), ("s3", "l3", q)]
    );
    assert_eq!(remaining(&r), vec![("l4", q)]);
    assert_invariants(&r);
}

// Rule 7: pairing.

#[test]
fn pairing_walks_both_sides_in_priority_order() {
    let r = run(vec![
        short("s1", 3, 30, 1, 1),
        short("s2", 4, 20, 2, 2),
        short("s3", 2, 30, 3, 3),
        long("l1", 5, 10, 4, 4),
        long("l2", 2, 0, 5, 5),
        long("l3", 6, 20, 6, 6),
    ]);
    // p=20: demand 9, supply 13 -> 9. p=10: demand 9, supply 7 -> 7.
    assert_eq!(r.clearing_premium_bps, Some(20));
    assert_eq!(r.matched_lots, 9);
    assert_eq!(
        fills(&r),
        vec![
            ("s1", "l2", 2),
            ("s1", "l1", 1),
            ("s3", "l1", 2),
            ("s2", "l1", 2),
            ("s2", "l3", 2),
        ]
    );
    assert_eq!(remaining(&r), vec![("l3", 4)]);
    assert_invariants(&r);
}

// Rule 9: determinism and hashes.

fn permute<T: Clone>(v: &[T], seed: u64) -> Vec<T> {
    let mut out = v.to_vec();
    let mut s = seed;
    for i in (1..out.len()).rev() {
        s = s
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let j = usize::try_from((s >> 33) % (i as u64 + 1)).unwrap();
        out.swap(i, j);
    }
    out
}

#[test]
fn shuffled_input_gives_identical_result() {
    let mut dup_seq = long("dupseq", 1, 0, 50, 9);
    dup_seq.funding_outpoints = vec![outpoint(900)];
    let mut late = short("late", 1, 0, 40, 8);
    late.received_at_ms = TICK_MS;
    let orders = vec![
        short("s1", 3, 30, 1, 1),
        short("s2", 4, 20, 2, 2),
        short("s3", 2, 30, 3, 3),
        long("l1", 5, 10, 4, 4),
        long("l2", 2, 0, 5, 5),
        long("l3", 6, 20, 6, 6),
        long("s1", 1, 0, 7, 7),
        short("x", 1, 0, 50, 10),
        dup_seq,
        late,
        short("c", 9, 99, 60, 11),
    ];
    let cancels = vec![
        cancel("c", TICK_MS - 5),
        cancel("c", TICK_MS + 5),
        cancel("l2", TICK_MS),
        cancel("nope", 1),
    ];
    let base = clear_batch(&batch(orders.clone(), cancels.clone(), Some(3))).unwrap();
    assert_invariants(&base);
    for seed in 0..20 {
        let shuffled = batch(permute(&orders, seed), permute(&cancels, seed + 7), Some(3));
        let r = clear_batch(&shuffled).unwrap();
        assert_eq!(r, base, "seed {seed}");
        assert_eq!(
            serde_json::to_string(&r).unwrap(),
            serde_json::to_string(&base).unwrap()
        );
    }
}

#[test]
fn input_hash_covers_every_field() {
    let base_input = batch(vec![short("a", 1, 0, 1, 1)], vec![cancel("a", 0)], None);
    let base = clear_batch(&base_input).unwrap().input_hash;
    let mut variants: Vec<BatchInput> = Vec::new();
    let mut b = base_input.clone();
    b.previous_clearing_premium_bps = Some(0);
    variants.push(b);
    let mut b = base_input.clone();
    b.orders[0].signature = "01".to_string();
    variants.push(b);
    let mut b = base_input.clone();
    b.orders[0].received_at_ms += 1;
    variants.push(b);
    let mut b = base_input.clone();
    b.cancels[0].received_at_ms = 1;
    variants.push(b);
    let mut b = base_input.clone();
    b.clearing_oracle_message_hex = "00ab".to_string();
    variants.push(b);
    for v in variants {
        assert_ne!(clear_batch(&v).unwrap().input_hash, base);
    }
}

#[test]
fn result_hash_is_hash_of_result_with_empty_hash_field() {
    let r = run(vec![short("s", 1, 0, 1, 1), long("l", 1, 0, 2, 2)]);
    let mut copy = r.clone();
    copy.result_hash = String::new();
    let bytes = serde_json::to_vec(&copy).unwrap();
    use sha2::{Digest, Sha256};
    assert_eq!(r.result_hash, hex::encode(Sha256::digest(bytes)));
    assert_eq!(r.result_hash.len(), 64);
}
