// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! Signing digests and canonical hashes.
//!
//! ## Signing digests
//!
//! A signing message is an ASCII domain tag followed by a list of fields.
//! Each field is encoded as its byte length as a 4-byte big-endian unsigned
//! integer, followed by the field bytes. Strings are taken as their UTF-8
//! bytes, exactly as given (no case folding or trimming). Integers are
//! written as ASCII decimal with no leading zeros, no `+` sign, and a
//! leading `-` for negative values. The digest is SHA-256 of the message.
//!
//! Order message (tag `OPTN-HEDGE-ORDER-V1`), fields in order:
//! `id`, `seriesId`, `side` (`short` or `long`), `lots`,
//! `limitPremiumBps`, `traderPubkey`, the number of funding outpoints, then
//! each funding outpoint in the given order. `receivedAtMs`, `seq` and
//! `signature` are not covered.
//!
//! Cancel message (tag `OPTN-HEDGE-CANCEL-V1`), one field: `orderId`.
//!
//! ## Canonical hashes
//!
//! `inputHash` and `resultHash` are SHA-256 of compact JSON (no whitespace)
//! with object keys in the declaration order of the types in
//! [`crate::types`], `null` for absent optional values, integers in
//! decimal, and strings escaped as `serde_json` does (which matches
//! `JSON.stringify` for valid UTF-8 input).

use crate::types::{BatchInput, BatchResult, Cancel, Order};
use sha2::{Digest, Sha256};

/// Domain tag of the order signing message.
pub const ORDER_TAG: &str = "OPTN-HEDGE-ORDER-V1";
/// Domain tag of the cancel signing message.
pub const CANCEL_TAG: &str = "OPTN-HEDGE-CANCEL-V1";

fn push_field(msg: &mut Vec<u8>, bytes: &[u8]) {
    // Fields of valid orders are far below 4 GiB; a longer field (only
    // possible for an order that fails validation) saturates the prefix.
    let len = u32::try_from(bytes.len()).unwrap_or(u32::MAX);
    msg.extend_from_slice(&len.to_be_bytes());
    msg.extend_from_slice(bytes);
}

/// The exact bytes hashed by [`order_signing_digest`].
pub fn order_signing_message(order: &Order) -> Vec<u8> {
    order_terms_message(
        &order.id,
        &order.series_id,
        order.side.as_str(),
        order.lots,
        order.limit_premium_bps,
        &order.trader_pubkey,
        &order.funding_outpoints,
    )
}

pub(crate) fn order_terms_message(
    id: &str,
    series_id: &str,
    side: &str,
    lots: u64,
    limit_premium_bps: i32,
    trader_pubkey: &str,
    funding_outpoints: &[String],
) -> Vec<u8> {
    let mut msg = Vec::with_capacity(256);
    msg.extend_from_slice(ORDER_TAG.as_bytes());
    push_field(&mut msg, id.as_bytes());
    push_field(&mut msg, series_id.as_bytes());
    push_field(&mut msg, side.as_bytes());
    push_field(&mut msg, lots.to_string().as_bytes());
    push_field(&mut msg, limit_premium_bps.to_string().as_bytes());
    push_field(&mut msg, trader_pubkey.as_bytes());
    push_field(&mut msg, funding_outpoints.len().to_string().as_bytes());
    for outpoint in funding_outpoints {
        push_field(&mut msg, outpoint.as_bytes());
    }
    msg
}

/// SHA-256 of the order signing message. Covers every order field except
/// `receivedAtMs`, `seq` and `signature`.
pub fn order_signing_digest(order: &Order) -> [u8; 32] {
    Sha256::digest(order_signing_message(order)).into()
}

/// The exact bytes hashed by [`cancel_signing_digest`].
pub fn cancel_signing_message(order_id: &str) -> Vec<u8> {
    let mut msg = Vec::with_capacity(64);
    msg.extend_from_slice(CANCEL_TAG.as_bytes());
    push_field(&mut msg, order_id.as_bytes());
    msg
}

/// SHA-256 of the cancel signing message for `order_id`.
pub fn cancel_signing_digest(order_id: &str) -> [u8; 32] {
    Sha256::digest(cancel_signing_message(order_id)).into()
}

fn canonical_json<T: serde::Serialize>(value: &T) -> Vec<u8> {
    // Serialising these plain structs cannot fail: no maps with non-string
    // keys and no custom serialisers that return errors.
    serde_json::to_vec(value).unwrap_or_default()
}

/// Canonical input encoding: the input as compact JSON with `orders`
/// sorted by `seq` ascending, ties broken by the order's own compact JSON
/// bytes, and `cancels` sorted by `(orderId, receivedAtMs)` ascending
/// (byte-wise string comparison).
pub fn canonical_input_bytes(input: &BatchInput) -> Vec<u8> {
    let mut keyed: Vec<(u64, Vec<u8>, &Order)> = input
        .orders
        .iter()
        .map(|o| (o.seq, canonical_json(o), o))
        .collect();
    keyed.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let mut cancels: Vec<Cancel> = input.cancels.clone();
    cancels.sort();
    let normalized = BatchInput {
        series_id: input.series_id.clone(),
        open_oracle_sequence: input.open_oracle_sequence,
        clearing_oracle_sequence: input.clearing_oracle_sequence,
        clearing_oracle_timestamp: input.clearing_oracle_timestamp,
        clearing_oracle_message_hex: input.clearing_oracle_message_hex.clone(),
        previous_clearing_premium_bps: input.previous_clearing_premium_bps,
        orders: keyed.into_iter().map(|(_, _, o)| o.clone()).collect(),
        cancels,
    };
    canonical_json(&normalized)
}

/// Lowercase hex SHA-256 of [`canonical_input_bytes`].
pub fn input_hash(input: &BatchInput) -> String {
    hex::encode(Sha256::digest(canonical_input_bytes(input)))
}

/// Canonical result encoding: the result as compact JSON with
/// `resultHash` set to the empty string.
pub fn canonical_result_bytes(result: &BatchResult) -> Vec<u8> {
    let mut copy = result.clone();
    copy.result_hash = String::new();
    canonical_json(&copy)
}

/// Lowercase hex SHA-256 of [`canonical_result_bytes`].
pub fn result_hash(result: &BatchResult) -> String {
    hex::encode(Sha256::digest(canonical_result_bytes(result)))
}
