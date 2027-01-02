// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! Field validation for orders and batches.
//!
//! All hex fields must be lowercase. Nothing is normalised: an input that
//! is not already canonical is rejected, so that every accepted value has
//! exactly one encoding in hashes and signing digests.

use crate::types::{Order, SeriesId};
use std::collections::BTreeSet;

/// Maximum order id length in bytes.
pub const MAX_ORDER_ID_LEN: usize = 128;

/// Non-empty, even length, characters `0-9a-f` only.
pub fn is_lower_hex(s: &str) -> bool {
    !s.is_empty()
        && s.len().is_multiple_of(2)
        && s.bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

/// 1 to [`MAX_ORDER_ID_LEN`] characters from `[A-Za-z0-9._:-]`.
pub fn is_valid_order_id(s: &str) -> bool {
    (1..=MAX_ORDER_ID_LEN).contains(&s.len())
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b':' | b'-'))
}

/// Compressed secp256k1 public key: 66 lowercase hex characters starting
/// with `02` or `03`. The point itself is not checked to be on the curve;
/// the server does that when it verifies the signature.
pub fn is_valid_pubkey(s: &str) -> bool {
    s.len() == 66 && is_lower_hex(s) && (s.starts_with("02") || s.starts_with("03"))
}

/// `"<txid>:<vout>"`: 64 lowercase hex characters, a colon, and a decimal
/// `u32` with no sign and no leading zeros (`0` itself is allowed).
pub fn is_valid_outpoint(s: &str) -> bool {
    let Some((txid, vout)) = s.split_once(':') else {
        return false;
    };
    txid.len() == 64
        && is_lower_hex(txid)
        && !vout.is_empty()
        && vout.bytes().all(|c| c.is_ascii_digit())
        && (vout == "0" || !vout.starts_with('0'))
        && vout.parse::<u32>().is_ok()
}

/// Longest accepted signature token (a proof transaction can be several KiB).
pub const MAX_SIGNATURE_LEN: usize = 65_536;

/// The engine never verifies signatures (the server does, and they come in
/// several encodings: hex, base64 signed messages, `proof:<tx hex>`), so a
/// signature only has to be a non-empty run of printable ASCII without spaces.
pub fn is_valid_signature_token(signature: &str) -> bool {
    !signature.is_empty()
        && signature.len() <= MAX_SIGNATURE_LEN
        && signature.bytes().all(|c| (0x21..=0x7e).contains(&c))
}

/// Every field-level check behind the `invalidField` rejection:
/// id format, series id parses, `lots > 0`, pubkey format, at least one
/// funding outpoint, every outpoint well formed, no outpoint repeated
/// within the order, and the signature is a valid opaque token.
pub fn order_fields_valid(order: &Order) -> bool {
    if !is_valid_order_id(&order.id)
        || order.series_id.parse::<SeriesId>().is_err()
        || order.lots == 0
        || !is_valid_pubkey(&order.trader_pubkey)
        || order.funding_outpoints.is_empty()
        || !is_valid_signature_token(&order.signature)
    {
        return false;
    }
    let mut seen = BTreeSet::new();
    order
        .funding_outpoints
        .iter()
        .all(|op| is_valid_outpoint(op) && seen.insert(op.as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signature_tokens_accept_all_server_encodings() {
        assert!(is_valid_signature_token("00ff"));
        assert!(is_valid_signature_token("IDy0bW+/f3z8d2Ty0Q=="));
        assert!(is_valid_signature_token("proof:0200000001ab"));
        assert!(is_valid_signature_token("!"));
        assert!(is_valid_signature_token("~"));
        assert!(!is_valid_signature_token(""));
        assert!(!is_valid_signature_token("has space"));
        assert!(!is_valid_signature_token("tab\there"));
        assert!(!is_valid_signature_token("caf\u{e9}"));
        assert!(is_valid_signature_token(&"a".repeat(MAX_SIGNATURE_LEN)));
        assert!(!is_valid_signature_token(
            &"a".repeat(MAX_SIGNATURE_LEN + 1)
        ));
    }

    const TXID: &str = "aa00000000000000000000000000000000000000000000000000000000000001";

    #[test]
    fn hex_rules() {
        assert!(is_lower_hex("00ff"));
        assert!(!is_lower_hex(""));
        assert!(!is_lower_hex("0"));
        assert!(!is_lower_hex("00FF"));
        assert!(!is_lower_hex("0g"));
    }

    #[test]
    fn order_id_rules() {
        assert!(is_valid_order_id("a"));
        assert!(is_valid_order_id("ord-1_x.y:z"));
        assert!(is_valid_order_id(&"a".repeat(MAX_ORDER_ID_LEN)));
        assert!(!is_valid_order_id(&"a".repeat(MAX_ORDER_ID_LEN + 1)));
        assert!(!is_valid_order_id(""));
        assert!(!is_valid_order_id("a b"));
        assert!(!is_valid_order_id("a\n"));
    }

    #[test]
    fn pubkey_rules() {
        let ok = format!("02{}", "11".repeat(32));
        assert!(is_valid_pubkey(&ok));
        assert!(is_valid_pubkey(&format!("03{}", "11".repeat(32))));
        assert!(!is_valid_pubkey(&format!("04{}", "11".repeat(32))));
        assert!(!is_valid_pubkey(&format!("02{}", "11".repeat(31))));
        assert!(!is_valid_pubkey(&format!("02{}1", "11".repeat(32))));
        assert!(!is_valid_pubkey(&format!("02{}", "AA".repeat(32))));
    }

    #[test]
    fn outpoint_rules() {
        assert!(is_valid_outpoint(&format!("{TXID}:0")));
        assert!(is_valid_outpoint(&format!("{TXID}:1")));
        assert!(is_valid_outpoint(&format!("{TXID}:4294967295")));
        assert!(!is_valid_outpoint(&format!("{TXID}:4294967296")));
        assert!(!is_valid_outpoint(&format!("{TXID}:01")));
        assert!(!is_valid_outpoint(&format!("{TXID}:")));
        assert!(!is_valid_outpoint(&format!("{TXID}:-1")));
        assert!(!is_valid_outpoint(&format!("{TXID}:+1")));
        assert!(!is_valid_outpoint(&format!("{TXID}:1:2")));
        assert!(!is_valid_outpoint(TXID));
        assert!(!is_valid_outpoint(&format!("{}:0", &TXID[1..])));
        assert!(!is_valid_outpoint(&format!("{}:0", TXID.to_uppercase())));
    }
}
