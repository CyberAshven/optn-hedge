// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! The batch auction.

use crate::digest::{input_hash, result_hash};
use crate::types::{
    BatchInput, BatchResult, Fill, Order, RejectReason, Rejection, Remaining, SeriesId, Side,
};
use crate::validate::{is_lower_hex, order_fields_valid};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// Batch-level error. The whole batch is refused; no orders are processed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineError {
    /// `clearingOracleSequence != openOracleSequence + 1` (including the
    /// case where `openOracleSequence + 1` overflows `u64`).
    NonConsecutiveOracleSequence {
        /// `openOracleSequence` from the input.
        open: u64,
        /// `clearingOracleSequence` from the input.
        clearing: u64,
    },
    /// `clearingOracleMessageHex` is empty, of odd length, or contains a
    /// character outside `0-9a-f`.
    InvalidOracleMessageHex,
}

impl fmt::Display for EngineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EngineError::NonConsecutiveOracleSequence { open, clearing } => write!(
                f,
                "clearingOracleSequence {clearing} is not openOracleSequence {open} + 1"
            ),
            EngineError::InvalidOracleMessageHex => write!(
                f,
                "clearingOracleMessageHex is not non-empty even-length lowercase hex"
            ),
        }
    }
}

impl std::error::Error for EngineError {}

/// Clear one batch of one series.
///
/// # Batch validation
///
/// Returns [`EngineError`] (never panics) when
/// `clearingOracleSequence != openOracleSequence + 1` or
/// `clearingOracleMessageHex` is not non-empty, even-length, lowercase hex.
///
/// # Order filtering
///
/// Let `tickMs = clearingOracleTimestamp * 1000` (computed in `u128`).
/// Stages run in this order; each stage only sees orders that survived the
/// previous ones, and a dropped order gets exactly one reason (the first
/// stage that drops it):
///
/// 1. `invalidField`: see [`crate::validate::order_fields_valid`].
/// 2. `wrongSeries`: the order's series parses but differs from the batch
///    series.
/// 3. `duplicateSeq`: every order whose `seq` is shared with another order
///    is dropped (all of them, since none can be preferred).
/// 4. `duplicateId`: for each id, the order with the lowest `seq` is kept
///    and the others are dropped.
/// 5. `receivedAfterClearingTick`: `receivedAtMs >= tickMs`. An order
///    received at `tickMs - 1` is accepted; at `tickMs` it is dropped.
/// 6. `cancelled`: a cancel with `receivedAtMs < tickMs` and a matching
///    `orderId` drops the order. Cancels at or after `tickMs` are ignored.
///    Cancels for unknown ids are ignored. Cancels win over matching
///    because they are applied before it.
/// 7. `selfTrade`: walk orders in ascending `seq`, keeping per trader
///    (`traderPubkey`) the highest limit of their kept shorts and the
///    lowest limit of their kept longs. A short is dropped when its limit
///    is `>=` that trader's lowest kept long limit; a long is dropped when
///    its limit is `<=` that trader's highest kept short limit. So a
///    trader may quote both sides (as a market maker does) as long as the
///    quotes do not cross; an order that would cross the trader's own
///    earlier order is dropped. Two orders of one trader can both fill
///    only if `short.limit >= p >= long.limit`, which requires them to
///    cross, so no fill pairs a trader with themselves.
/// 8. `fundingOutpointReused`: walk orders in ascending `seq`; an order
///    that uses any outpoint already used by a kept lower-`seq` order is
///    dropped and its outpoints are not reserved.
/// 9. `lotsOverflow`: walk orders in ascending `seq`; an order that would
///    push its side's total lots above `u64::MAX` is dropped. This keeps
///    every per-side sum and `matchedLots` within `u64`.
///
/// # Clearing premium
///
/// Candidates are the distinct `limitPremiumBps` values of the surviving
/// orders. For each candidate `p`:
/// `demand(p)` = lots of shorts with `limit >= p`,
/// `supply(p)` = lots of longs with `limit <= p`,
/// `volume(p) = min(demand, supply)`. The chosen `p`:
///
/// 1. maximises `volume`;
/// 2. ties: minimises `|demand - supply|`;
/// 3. ties: minimises `|p - previousClearingPremiumBps|`, or `|p|` when
///    there is no previous premium;
/// 4. ties: the lower `p`.
///
/// If the maximum volume is 0, `clearingPremiumBps` is `null`, there are
/// no fills, and every surviving order is listed in `remaining`.
/// All sums use `u128` and all premium distances use `i64`.
///
/// # Allocation
///
/// Each side is filled up to `matchedLots = volume(p)` in priority order:
/// shorts by `(limit desc, seq asc)`, longs by `(limit asc, seq asc)`,
/// whole lots, the last order reached possibly partially. So orders
/// strictly better than `p` fill first, and orders exactly at `p` on the
/// side with excess volume are rationed by time priority (`seq`). The plan
/// also mentions pro-rata; v1 uses pure time priority because it is
/// simpler to verify and has no rounding remainder.
///
/// In one edge case the excess side has no orders exactly at `p` (the
/// tie-breaks picked a `p` that is only the other side's limit, for
/// example shorts of 3 and 4 lots at 100 and a long of 5 lots at 50 with
/// no previous premium: `p = 50`). Then the strictly better orders
/// themselves are rationed by the same price-then-time priority.
///
/// # Pairing
///
/// Filled shorts in `(limit desc, seq asc)` order and filled longs in
/// `(limit asc, seq asc)` order are walked together; each overlapping
/// chunk of lots becomes one [`Fill`] at premium `p`. Per side, fill lots
/// sum to `matchedLots`. Self-trade filtering guarantees the two traders
/// of a fill differ.
///
/// # Output ordering
///
/// `remaining`: every surviving order with unfilled lots, ascending `seq`.
/// `rejected`: ascending `(seq, orderId, reason)`.
/// `inputHash` and `resultHash`: see [`crate::digest`].
pub fn clear_batch(input: &BatchInput) -> Result<BatchResult, EngineError> {
    if input.open_oracle_sequence.checked_add(1) != Some(input.clearing_oracle_sequence) {
        return Err(EngineError::NonConsecutiveOracleSequence {
            open: input.open_oracle_sequence,
            clearing: input.clearing_oracle_sequence,
        });
    }
    if !is_lower_hex(&input.clearing_oracle_message_hex) {
        return Err(EngineError::InvalidOracleMessageHex);
    }

    let tick_ms = u128::from(input.clearing_oracle_timestamp) * 1000;
    let orders = &input.orders;
    let mut status: Vec<Option<RejectReason>> = vec![None; orders.len()];

    // 1-2. Field validity and series.
    for (i, o) in orders.iter().enumerate() {
        if !order_fields_valid(o) {
            status[i] = Some(RejectReason::InvalidField);
        } else if o.series_id.parse::<SeriesId>().ok().as_ref() != Some(&input.series_id) {
            status[i] = Some(RejectReason::WrongSeries);
        }
    }

    // 3. Duplicate seq: drop every holder of a shared seq.
    let mut seq_count: BTreeMap<u64, usize> = BTreeMap::new();
    for i in alive(&status) {
        *seq_count.entry(orders[i].seq).or_default() += 1;
    }
    for i in alive(&status).collect::<Vec<_>>() {
        if seq_count[&orders[i].seq] > 1 {
            status[i] = Some(RejectReason::DuplicateSeq);
        }
    }

    // From here seq is unique among survivors, so seq order is total.
    let by_seq = |status: &[Option<RejectReason>]| {
        let mut idx: Vec<usize> = alive(status).collect();
        idx.sort_by_key(|&i| orders[i].seq);
        idx
    };

    // 4. Duplicate id: keep the lowest seq.
    let mut seen_ids: BTreeSet<&str> = BTreeSet::new();
    for i in by_seq(&status) {
        if !seen_ids.insert(orders[i].id.as_str()) {
            status[i] = Some(RejectReason::DuplicateId);
        }
    }

    // 5. Late orders.
    for i in by_seq(&status) {
        if u128::from(orders[i].received_at_ms) >= tick_ms {
            status[i] = Some(RejectReason::ReceivedAfterClearingTick);
        }
    }

    // 6. Cancels received before the tick.
    let cancelled: BTreeSet<&str> = input
        .cancels
        .iter()
        .filter(|c| u128::from(c.received_at_ms) < tick_ms)
        .map(|c| c.order_id.as_str())
        .collect();
    for i in by_seq(&status) {
        if cancelled.contains(orders[i].id.as_str()) {
            status[i] = Some(RejectReason::Cancelled);
        }
    }

    // 7. Self-trade: (highest kept short limit, lowest kept long limit) per trader.
    let mut traders: BTreeMap<&str, (Option<i32>, Option<i32>)> = BTreeMap::new();
    for i in by_seq(&status) {
        let o = &orders[i];
        let (max_short, min_long) = traders
            .entry(o.trader_pubkey.as_str())
            .or_insert((None, None));
        let crosses_own = match o.side {
            Side::Short => min_long.is_some_and(|l| o.limit_premium_bps >= l),
            Side::Long => max_short.is_some_and(|s| o.limit_premium_bps <= s),
        };
        if crosses_own {
            status[i] = Some(RejectReason::SelfTrade);
        } else {
            match o.side {
                Side::Short => {
                    *max_short =
                        Some(max_short.map_or(o.limit_premium_bps, |s| s.max(o.limit_premium_bps)))
                }
                Side::Long => {
                    *min_long =
                        Some(min_long.map_or(o.limit_premium_bps, |l| l.min(o.limit_premium_bps)))
                }
            }
        }
    }

    // 8. Funding outpoint reuse.
    let mut reserved: BTreeSet<&str> = BTreeSet::new();
    for i in by_seq(&status) {
        let ops = &orders[i].funding_outpoints;
        if ops.iter().any(|op| reserved.contains(op.as_str())) {
            status[i] = Some(RejectReason::FundingOutpointReused);
        } else {
            reserved.extend(ops.iter().map(String::as_str));
        }
    }

    // 9. Per-side lot totals must fit in u64.
    let (mut short_total, mut long_total) = (0u64, 0u64);
    for i in by_seq(&status) {
        let total = match orders[i].side {
            Side::Short => &mut short_total,
            Side::Long => &mut long_total,
        };
        match total.checked_add(orders[i].lots) {
            Some(t) => *total = t,
            None => status[i] = Some(RejectReason::LotsOverflow),
        }
    }

    let survivors = by_seq(&status);
    let mut shorts: Vec<&Order> = Vec::new();
    let mut longs: Vec<&Order> = Vec::new();
    for &i in &survivors {
        match orders[i].side {
            Side::Short => shorts.push(&orders[i]),
            Side::Long => longs.push(&orders[i]),
        }
    }

    let clearing = find_clearing_premium(&shorts, &longs, input.previous_clearing_premium_bps);

    // Allocation and pairing.
    let mut filled: BTreeMap<u64, u64> = BTreeMap::new();
    let mut fills: Vec<Fill> = Vec::new();
    let mut matched_lots: u64 = 0;
    let mut clearing_premium_bps = None;
    if let Some((p, volume)) = clearing {
        clearing_premium_bps = Some(p);
        matched_lots = volume;
        shorts.sort_by(|a, b| {
            b.limit_premium_bps
                .cmp(&a.limit_premium_bps)
                .then(a.seq.cmp(&b.seq))
        });
        longs.sort_by(|a, b| {
            a.limit_premium_bps
                .cmp(&b.limit_premium_bps)
                .then(a.seq.cmp(&b.seq))
        });
        let short_alloc = allocate(&shorts, volume, |l| l >= p);
        let long_alloc = allocate(&longs, volume, |l| l <= p);
        for (o, lots) in short_alloc.iter().chain(long_alloc.iter()) {
            filled.insert(o.seq, *lots);
        }
        fills = pair(&short_alloc, &long_alloc, p);
    }

    let remaining: Vec<Remaining> = survivors
        .iter()
        .map(|&i| &orders[i])
        .filter_map(|o| {
            let left = o.lots - filled.get(&o.seq).copied().unwrap_or(0);
            (left > 0).then(|| Remaining {
                order_id: o.id.clone(),
                lots: left,
            })
        })
        .collect();

    let mut rejected_keyed: Vec<(u64, &str, RejectReason)> = status
        .iter()
        .enumerate()
        .filter_map(|(i, s)| s.map(|r| (orders[i].seq, orders[i].id.as_str(), r)))
        .collect();
    rejected_keyed.sort();
    let rejected = rejected_keyed
        .into_iter()
        .map(|(_, id, reason)| Rejection {
            order_id: id.to_string(),
            reason,
        })
        .collect();

    let mut result = BatchResult {
        series_id: input.series_id.clone(),
        clearing_oracle_sequence: input.clearing_oracle_sequence,
        clearing_oracle_message_hex: input.clearing_oracle_message_hex.clone(),
        clearing_premium_bps,
        matched_lots,
        fills,
        remaining,
        rejected,
        input_hash: input_hash(input),
        result_hash: String::new(),
    };
    result.result_hash = result_hash(&result);
    Ok(result)
}

fn alive(status: &[Option<RejectReason>]) -> impl Iterator<Item = usize> + '_ {
    status
        .iter()
        .enumerate()
        .filter(|(_, s)| s.is_none())
        .map(|(i, _)| i)
}

/// Candidate evaluation used for tie-breaking.
#[derive(Debug, Clone, Copy)]
struct Candidate {
    premium: i32,
    volume: u128,
    imbalance: u128,
    distance: u64,
}

impl Candidate {
    /// `Ordering::Greater` means `self` is preferred over `other`.
    fn preference(&self, other: &Candidate) -> Ordering {
        self.volume
            .cmp(&other.volume)
            .then(other.imbalance.cmp(&self.imbalance))
            .then(other.distance.cmp(&self.distance))
            .then(other.premium.cmp(&self.premium))
    }
}

/// Returns `(p, matchedLots)` or `None` when no volume crosses.
pub(crate) fn find_clearing_premium(
    shorts: &[&Order],
    longs: &[&Order],
    previous: Option<i32>,
) -> Option<(i32, u64)> {
    let mut short_limits: Vec<(i32, u64)> = shorts
        .iter()
        .map(|o| (o.limit_premium_bps, o.lots))
        .collect();
    let mut long_limits: Vec<(i32, u64)> = longs
        .iter()
        .map(|o| (o.limit_premium_bps, o.lots))
        .collect();
    short_limits.sort_unstable();
    long_limits.sort_unstable();

    // short_suffix[k] = lots of short_limits[k..]; long_prefix[k] = lots of long_limits[..k].
    let mut short_suffix = vec![0u128; short_limits.len() + 1];
    for k in (0..short_limits.len()).rev() {
        short_suffix[k] = short_suffix[k + 1] + u128::from(short_limits[k].1);
    }
    let mut long_prefix = vec![0u128; long_limits.len() + 1];
    for k in 0..long_limits.len() {
        long_prefix[k + 1] = long_prefix[k] + u128::from(long_limits[k].1);
    }

    let reference = i64::from(previous.unwrap_or(0));
    let candidates: BTreeSet<i32> = short_limits
        .iter()
        .chain(long_limits.iter())
        .map(|&(l, _)| l)
        .collect();

    let mut best: Option<Candidate> = None;
    for p in candidates {
        let demand = short_suffix[short_limits.partition_point(|&(l, _)| l < p)];
        let supply = long_prefix[long_limits.partition_point(|&(l, _)| l <= p)];
        let c = Candidate {
            premium: p,
            volume: demand.min(supply),
            imbalance: demand.abs_diff(supply),
            distance: (i64::from(p) - reference).unsigned_abs(),
        };
        if best.is_none_or(|b| c.preference(&b) == Ordering::Greater) {
            best = Some(c);
        }
    }

    let best = best?;
    if best.volume == 0 {
        return None;
    }
    // Per-side totals are capped at u64::MAX by the lotsOverflow stage.
    let volume = u64::try_from(best.volume).unwrap_or(u64::MAX);
    Some((best.premium, volume))
}

/// Fill `orders` (already in priority order) up to `volume` lots, taking
/// only orders whose limit passes `eligible`.
fn allocate<'a>(
    orders: &[&'a Order],
    volume: u64,
    eligible: impl Fn(i32) -> bool,
) -> Vec<(&'a Order, u64)> {
    let mut left = volume;
    let mut out = Vec::new();
    for o in orders {
        if left == 0 {
            break;
        }
        if !eligible(o.limit_premium_bps) {
            continue;
        }
        let take = o.lots.min(left);
        left -= take;
        out.push((*o, take));
    }
    out
}

fn pair(shorts: &[(&Order, u64)], longs: &[(&Order, u64)], premium: i32) -> Vec<Fill> {
    let mut fills = Vec::new();
    let (mut si, mut li) = (0usize, 0usize);
    let mut s_left = shorts.first().map_or(0, |s| s.1);
    let mut l_left = longs.first().map_or(0, |l| l.1);
    while si < shorts.len() && li < longs.len() {
        let lots = s_left.min(l_left);
        let (s, l) = (shorts[si].0, longs[li].0);
        fills.push(Fill {
            short_order_id: s.id.clone(),
            long_order_id: l.id.clone(),
            short_trader_pubkey: s.trader_pubkey.clone(),
            long_trader_pubkey: l.trader_pubkey.clone(),
            lots,
            premium_bps: premium,
        });
        s_left -= lots;
        l_left -= lots;
        if s_left == 0 {
            si += 1;
            s_left = shorts.get(si).map_or(0, |s| s.1);
        }
        if l_left == 0 {
            li += 1;
            l_left = longs.get(li).map_or(0, |l| l.1);
        }
    }
    fills
}

#[cfg(test)]
#[path = "engine_tests.rs"]
mod tests;
