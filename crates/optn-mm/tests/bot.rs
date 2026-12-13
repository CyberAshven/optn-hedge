//! Cross-checks against libauth vectors (`tests/vectors/generate.mts`) and
//! the bot's decision logic.

use optn_mm::bch::{hash160, p2pkh_cash_address, Key, Transaction};
use optn_mm::{
    choose_coin, funding_action, funding_inputs_signing_digest, quote_limits, sign_own_inputs,
    Coin, Contract, FundingAction, SideInput,
};
use serde_json::{json, Value};
use std::collections::HashSet;

fn vectors() -> Value {
    serde_json::from_str(include_str!("vectors/vectors.json")).unwrap()
}

fn s(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap().to_string()
}

#[test]
fn wif_keys_and_addresses_match_libauth() {
    let v = vectors();
    for wif in [s(&v, "wifChipnet"), s(&v, "wifMainnet")] {
        let key = Key::from_wif(&wif).unwrap();
        assert_eq!(key.public_key_hex(), s(&v, "publicKeyHex"));
        let pkh = hash160(&key.public_key);
        assert_eq!(p2pkh_cash_address("bchtest", &pkh), s(&v, "addressChipnet"));
        assert_eq!(
            p2pkh_cash_address("bitcoincash", &pkh),
            s(&v, "addressMainnet")
        );
    }
}

#[test]
fn rejects_corrupted_wif() {
    let mut wif = s(&vectors(), "wifChipnet").into_bytes();
    let last = wif.len() - 1;
    wif[last] = if wif[last] == b'a' { b'b' } else { b'a' };
    assert!(Key::from_wif(std::str::from_utf8(&wif).unwrap()).is_err());
    assert!(Key::from_wif("").is_err());
    assert!(Key::from_wif("0OIl").is_err());
}

#[test]
fn transaction_round_trips_and_sighash_matches_libauth() {
    let v = vectors();
    let raw = hex::decode(s(&v, "unsignedTxHex")).unwrap();
    let tx = Transaction::decode(&raw).unwrap();
    assert_eq!(tx.encode(), raw);
    let key = Key::from_wif(&s(&v, "wifChipnet")).unwrap();
    let lock = key.p2pkh_locking_bytecode();
    assert_eq!(
        hex::encode(tx.sighash_all_forkid(0, &lock, 150_000).unwrap()),
        s(&v, "sighashInput0Hex")
    );
    assert_eq!(
        hex::encode(tx.sighash_all_forkid(2, &lock, 7_777).unwrap()),
        s(&v, "sighashInput2Hex")
    );
    // ±1 satoshi in the spent value changes the digest.
    assert_ne!(
        hex::encode(tx.sighash_all_forkid(0, &lock, 150_001).unwrap()),
        s(&v, "sighashInput0Hex")
    );
    assert_ne!(
        hex::encode(tx.sighash_all_forkid(0, &lock, 149_999).unwrap()),
        s(&v, "sighashInput0Hex")
    );
    // Truncated or padded bytes are rejected.
    assert!(Transaction::decode(&raw[..raw.len() - 1]).is_err());
    let mut padded = raw.clone();
    padded.push(0);
    assert!(Transaction::decode(&padded).is_err());
}

#[test]
fn signing_own_inputs_matches_libauth_byte_for_byte() {
    // Both sides use RFC 6979 nonces and low-S, so the signatures are identical,
    // and libauth's VM accepted this exact transaction when the vectors were made.
    let v = vectors();
    let key = Key::from_wif(&s(&v, "wifChipnet")).unwrap();
    let lock = hex::encode(key.p2pkh_locking_bytecode());
    let mine = vec![
        SideInput {
            txid: "ab".repeat(32),
            vout: 1,
            satoshis: "150000".into(),
            locking_bytecode_hex: lock.clone(),
        },
        SideInput {
            txid: "ef".repeat(32),
            vout: 7,
            satoshis: "7777".into(),
            locking_bytecode_hex: lock.clone(),
        },
    ];
    let signed = sign_own_inputs(&s(&v, "unsignedTxHex"), &mine, &key).unwrap();
    // Input 1 (the other side's) is left exactly as it was.
    assert_eq!(signed, s(&v, "signedTxHex"));
}

#[test]
fn refuses_to_sign_coins_that_are_not_its_own_or_missing() {
    let v = vectors();
    let key = Key::from_wif(&s(&v, "wifChipnet")).unwrap();
    let lock = hex::encode(key.p2pkh_locking_bytecode());
    let foreign = vec![SideInput {
        txid: "ab".repeat(32),
        vout: 1,
        satoshis: "150000".into(),
        locking_bytecode_hex: format!("76a914{}88ac", "00".repeat(20)),
    }];
    assert!(sign_own_inputs(&s(&v, "unsignedTxHex"), &foreign, &key)
        .unwrap_err()
        .contains("not locked"));
    let absent = vec![SideInput {
        txid: "99".repeat(32),
        vout: 0,
        satoshis: "1".into(),
        locking_bytecode_hex: lock,
    }];
    assert!(sign_own_inputs(&s(&v, "unsignedTxHex"), &absent, &key)
        .unwrap_err()
        .contains("signed 0 inputs"));
}

#[test]
fn funding_inputs_digest_matches_shared_typescript() {
    let f = vectors()["funding"].clone();
    let outpoints: Vec<String> = serde_json::from_value(f["outpoints"].clone()).unwrap();
    let digest = funding_inputs_signing_digest(
        f["contractAddress"].as_str().unwrap(),
        f["side"].as_str().unwrap(),
        &outpoints,
        f["changeAddress"].as_str().unwrap(),
    );
    assert_eq!(hex::encode(digest), f["digestHex"].as_str().unwrap());
}

#[test]
fn der_signatures_are_low_s() {
    let key = Key::from_secret(&[0x11; 32]).unwrap();
    for i in 0u8..32 {
        let der = key.sign_digest_der(&[i; 32]);
        // DER: 30 len 02 rlen r 02 slen s
        let rlen = der[3] as usize;
        let s_bytes = &der[6 + rlen..];
        let s_trimmed: Vec<u8> = s_bytes.iter().copied().skip_while(|&b| b == 0).collect();
        // s <= n/2 means its top byte is at most 0x7f in a 32-byte value.
        assert!(
            s_trimmed.len() < 32 || s_trimmed[0] <= 0x7f,
            "high-S signature for digest {i}"
        );
    }
}

#[test]
fn quotes_straddle_mid_by_the_half_spread() {
    assert_eq!(quote_limits(0, 25), (-25, 25));
    assert_eq!(quote_limits(40, 10), (30, 50));
    assert_eq!(quote_limits(-15, 0), (-15, -15));
}

fn coin(id: &str, sats: u64) -> Coin {
    Coin {
        txid: id.repeat(32),
        vout: 0,
        satoshis: sats.to_string(),
    }
}

#[test]
fn picks_the_smallest_free_coin_that_covers_the_order() {
    let coins = vec![
        coin("aa", 1_000),
        coin("bb", 999),
        coin("cc", 5_000),
        coin("dd", 1_001),
    ];
    let none = HashSet::new();
    assert_eq!(
        choose_coin(&coins, &none, 1_000).unwrap().txid,
        "aa".repeat(32)
    );
    assert_eq!(
        choose_coin(&coins, &none, 1_001).unwrap().txid,
        "dd".repeat(32)
    );
    assert_eq!(
        choose_coin(&coins, &none, 999).unwrap().txid,
        "bb".repeat(32)
    );
    assert!(choose_coin(&coins, &none, 5_001).is_none());
    let reserved: HashSet<String> = [format!("{}:0", "aa".repeat(32))].into();
    assert_eq!(
        choose_coin(&coins, &reserved, 1_000).unwrap().txid,
        "dd".repeat(32)
    );
}

fn contract(session: Value) -> Contract {
    let mut c = json!({
        "contractAddress": "bchtest:pcontract",
        "status": "awaiting_funding",
        "shortMutualRedeemPublicKey": "02short",
        "longMutualRedeemPublicKey": "03long",
        "shortOrderId": "o-short",
        "longOrderId": "o-long",
    });
    if !session.is_null() {
        c["fundingSession"] = session;
    }
    serde_json::from_value(c).unwrap()
}

#[test]
fn funding_actions_follow_the_session() {
    let input = json!({ "txid": "ab", "vout": 0, "satoshis": "1", "lockingBytecodeHex": "" });
    // No session yet: inputs are open.
    assert_eq!(
        funding_action(&contract(Value::Null), "03long"),
        FundingAction::SubmitInputs {
            side: "long",
            order_id: "o-long".into()
        }
    );
    // Not our contract.
    assert_eq!(
        funding_action(&contract(Value::Null), "02other"),
        FundingAction::Nothing
    );
    // Our inputs are in; waiting for the other side.
    let waiting = json!({ "status": "collecting_inputs", "short": { "inputs": [input] } });
    assert_eq!(
        funding_action(&contract(waiting.clone()), "02short"),
        FundingAction::Nothing
    );
    assert_eq!(
        funding_action(&contract(waiting), "03long"),
        FundingAction::SubmitInputs {
            side: "long",
            order_id: "o-long".into()
        }
    );
    // Time to sign, once.
    let signing = json!({
        "status": "collecting_signatures",
        "unsignedTransactionHex": "00",
        "short": { "inputs": [input] },
        "long": { "inputs": [input], "signedTransactionHex": "00" },
    });
    assert_eq!(
        funding_action(&contract(signing.clone()), "02short"),
        FundingAction::Sign { side: "short" }
    );
    assert_eq!(
        funding_action(&contract(signing), "03long"),
        FundingAction::Nothing
    );
    // Funded or failed contracts need nothing.
    let mut funded = contract(Value::Null);
    funded.status = "funded".into();
    assert_eq!(funding_action(&funded, "02short"), FundingAction::Nothing);
    let failed = json!({ "status": "failed", "short": { "inputs": [input] } });
    assert_eq!(
        funding_action(&contract(failed), "03long"),
        FundingAction::Nothing
    );
}
