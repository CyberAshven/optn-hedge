// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

use optn_match::digest::{cancel_signing_message, order_signing_message};
use optn_match::{cancel_signing_digest, order_signing_digest, Order, Side};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct OrderVector {
    name: String,
    order: Order,
    message_hex: String,
    digest_hex: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CancelVector {
    name: String,
    order_id: String,
    message_hex: String,
    digest_hex: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Vectors {
    orders: Vec<OrderVector>,
    cancels: Vec<CancelVector>,
}

fn vectors() -> Vectors {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/digest-vectors.json");
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

#[test]
fn order_digest_vectors() {
    let v = vectors();
    assert!(!v.orders.is_empty());
    for t in v.orders {
        assert_eq!(
            hex::encode(order_signing_message(&t.order)),
            t.message_hex,
            "{}",
            t.name
        );
        assert_eq!(
            hex::encode(order_signing_digest(&t.order)),
            t.digest_hex,
            "{}",
            t.name
        );
    }
}

#[test]
fn cancel_digest_vectors() {
    let v = vectors();
    assert!(!v.cancels.is_empty());
    for t in v.cancels {
        assert_eq!(
            hex::encode(cancel_signing_message(&t.order_id)),
            t.message_hex,
            "{}",
            t.name
        );
        assert_eq!(
            hex::encode(cancel_signing_digest(&t.order_id)),
            t.digest_hex,
            "{}",
            t.name
        );
    }
}

#[test]
fn order_digest_ignores_unsigned_fields_and_covers_signed_ones() {
    let base = vectors().orders.remove(0).order;
    let d = order_signing_digest(&base);

    let mut o = base.clone();
    o.seq += 1;
    o.received_at_ms += 1;
    o.signature = "ffff".to_string();
    assert_eq!(order_signing_digest(&o), d);

    let mut changed: Vec<Order> = Vec::new();
    let mut o = base.clone();
    o.id.push('x');
    changed.push(o);
    let mut o = base.clone();
    o.series_id = "USD-HEDGE-30D".to_string();
    changed.push(o);
    let mut o = base.clone();
    o.side = Side::Long;
    changed.push(o);
    let mut o = base.clone();
    o.lots += 1;
    changed.push(o);
    let mut o = base.clone();
    o.limit_premium_bps = 12;
    changed.push(o);
    let mut o = base.clone();
    o.trader_pubkey.replace_range(0..2, "03");
    changed.push(o);
    let mut o = base.clone();
    o.funding_outpoints.reverse();
    changed.push(o);
    let mut o = base.clone();
    o.funding_outpoints.pop();
    changed.push(o);
    for c in changed {
        assert_ne!(order_signing_digest(&c), d);
    }
}

#[test]
fn length_prefix_prevents_field_boundary_ambiguity() {
    let base = vectors().orders.remove(0).order;
    let mut a = base.clone();
    a.id = "ab".to_string();
    a.series_id = "c".to_string();
    let mut b = base;
    b.id = "a".to_string();
    b.series_id = "bc".to_string();
    assert_ne!(order_signing_digest(&a), order_signing_digest(&b));
    assert_ne!(cancel_signing_digest("a"), cancel_signing_digest("a\0"));
}
