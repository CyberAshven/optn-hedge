// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! Keys, addresses, digests and signatures against libauth, and real takes of
//! on-chain offers that the 2026 VM accepted when the vectors were made. The
//! TypeScript code that made them is gone (it is in the history up to `c393947`),
//! so the vectors stay as they are.

use optn_core::address::p2pkh_address;
use optn_core::checks::{check_prepared_take, TakeCheck, MAX_FEE_BPS};
use optn_core::crypto::{hash160, verify_schnorr, Key};
use optn_core::offer::{sign_coins, Coin, OfferTerms};
use optn_core::offer_series::{series_of_shape, OnchainOffer};
use optn_core::oracle::{public_oracles, Oracle};
use optn_core::series::funding_inputs_signing_digest;
use optn_core::tx::{Assets, Transaction, TxOutput, SIGHASH_ALL_FORKID, SIGHASH_ALL_UTXOS_FORKID};
use serde::Deserialize;
use serde_json::{json, Value};

fn keys() -> Value {
    serde_json::from_str(include_str!("vectors/keys.json")).unwrap()
}

fn text(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap().to_string()
}

fn bot() -> Key {
    Key::from_secret(&[0x11; 32]).unwrap()
}

#[test]
fn wif_keys_and_addresses_match() {
    let v = keys();
    for wif in [text(&v, "wifChipnet"), text(&v, "wifMainnet")] {
        let key = Key::from_wif(&wif).unwrap();
        assert_eq!(key.public_key_hex(), text(&v, "publicKeyHex"));
        let hash = hash160(&key.public_key);
        assert_eq!(p2pkh_address("bchtest", &hash), text(&v, "addressChipnet"));
        assert_eq!(
            p2pkh_address("bitcoincash", &hash),
            text(&v, "addressMainnet")
        );
    }
}

#[test]
fn a_corrupted_wif_is_refused() {
    let mut wif = text(&keys(), "wifChipnet");
    let last = wif.pop().unwrap();
    wif.push(if last == 'a' { 'b' } else { 'a' });
    for bad in [wif.as_str(), "", "0OIl"] {
        assert!(Key::from_wif(bad).is_err());
    }
}

#[test]
fn transactions_round_trip_and_sighashes_match() {
    let v = keys();
    let raw = hex::decode(text(&v, "unsignedTxHex")).unwrap();
    let transaction = Transaction::decode(&raw).unwrap();
    assert_eq!(transaction.encode(), raw);
    let own = bot().p2pkh_locking_bytecode();
    let sighash = |index, value: i64| {
        let mut sources = vec![TxOutput::new(0, Vec::new()).unwrap(); 3];
        sources[index] = TxOutput::new(value, own.clone()).unwrap();
        hex::encode(
            transaction
                .sighash(index, &own, &sources, SIGHASH_ALL_FORKID)
                .unwrap(),
        )
    };
    assert_eq!(sighash(0, 150_000), text(&v, "sighashInput0Hex"));
    assert_eq!(sighash(2, 7_777), text(&v, "sighashInput2Hex"));
    assert_ne!(sighash(0, 150_001), text(&v, "sighashInput0Hex"));
    assert_ne!(sighash(0, 149_999), text(&v, "sighashInput0Hex"));
    assert!(Transaction::decode(&raw[..raw.len() - 1]).is_err());
    let mut padded = raw;
    padded.push(0);
    assert!(Transaction::decode(&padded).is_err());
}

#[test]
fn own_inputs_are_signed_byte_for_byte_alike_and_no_others() {
    // Both use RFC 6979 nonces and low-S, so the signatures are identical.
    let v = keys();
    let unsigned = Transaction::decode_hex(&text(&v, "unsignedTxHex")).unwrap();
    let coin = |txid: &str, vout, satoshis| Coin {
        txid: txid.repeat(32),
        vout,
        satoshis,
        locking_bytecode: bot().p2pkh_locking_bytecode(),
    };
    let sign = |coins: &[Coin]| {
        let mut transaction = unsigned.clone();
        sign_coins(&mut transaction, coins, &bot()).map(|()| transaction.encode_hex())
    };
    let mine = [coin("ab", 1, 150_000), coin("ef", 7, 7_777)];
    assert_eq!(sign(&mine).unwrap(), text(&v, "signedTxHex"));
    assert!(sign(&[coin("99", 0, 1)]).is_err());
    let mut foreign = coin("ab", 1, 150_000);
    foreign.locking_bytecode[5] ^= 1;
    assert!(sign(&[foreign]).is_err());
}

#[test]
fn coins_with_tokens_are_signed_alike() {
    let v = keys();
    let own = bot().p2pkh_locking_bytecode();
    let mut p2sh = vec![0xaa, 0x20];
    p2sh.extend(optn_core::crypto::hash256(&[1]));
    p2sh.push(0x87);
    let held = Assets {
        satoshis: 7_777,
        token: serde_json::from_value(v["tokenOnInput2"].clone()).unwrap(),
    };
    let sources = [
        TxOutput::new(150_000, own.clone()).unwrap(),
        TxOutput::new(90_000, p2sh).unwrap(),
        TxOutput::holding(&held, &own).unwrap(),
    ];
    let mut transaction = Transaction::decode_hex(&text(&v, "unsignedTxHex")).unwrap();
    let token = &v["tokenOnInput2"];
    for (kind, expected) in [
        (SIGHASH_ALL_FORKID, "sighashHex"),
        (SIGHASH_ALL_UTXOS_FORKID, "sighashUtxosHex"),
    ] {
        let digest = transaction.sighash(2, &own, &sources, kind).unwrap();
        assert_eq!(hex::encode(digest), text(token, expected));
    }
    for index in [0, 2] {
        let signed = transaction.sign_p2pkh_input(index, &bot(), &sources);
        signed.unwrap();
    }
    assert_eq!(transaction.encode_hex(), text(token, "signedTxHex"));
    assert!(transaction.verify_p2pkh_input(2, &sources).is_ok());

    // The signature covers the tokens, and nobody signs for an NFT.
    let mut poorer = sources.clone();
    poorer[2] = TxOutput::new(7_777, own.clone()).unwrap();
    assert!(transaction.verify_p2pkh_input(2, &poorer).is_err());
    let mut unique = sources;
    unique[2].locking_field[33] = 0x30;
    assert!(transaction.verify_p2pkh_input(2, &unique).is_err());
    let refused = transaction.sign_p2pkh_input(2, &bot(), &unique);
    assert!(refused.is_err());
}

#[test]
fn the_funding_inputs_digest_matches() {
    let funding = &keys()["funding"];
    let outpoints: Vec<String> = serde_json::from_value(funding["outpoints"].clone()).unwrap();
    let digest = funding_inputs_signing_digest(
        &text(funding, "contractAddress"),
        serde_json::from_value(funding["side"].clone()).unwrap(),
        &outpoints,
        &text(funding, "changeAddress"),
    );
    assert_eq!(hex::encode(digest), text(funding, "digestHex"));
}

#[test]
fn schnorr_signatures_are_judged_alike() {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Case {
        public_key_hex: String,
        digest_hex: String,
        signature_hex: String,
        valid: bool,
    }
    let cases: Vec<Case> = serde_json::from_str(include_str!("vectors/schnorr.json")).unwrap();
    let bytes = |text: &str| hex::decode(text).unwrap();
    for case in &cases {
        let key: [u8; 33] = bytes(&case.public_key_hex).try_into().unwrap();
        let digest: [u8; 32] = bytes(&case.digest_hex).try_into().unwrap();
        let signature = bytes(&case.signature_hex);
        assert_eq!(verify_schnorr(&key, &digest, &signature), case.valid);
        for at in [0, 31, 32, 63] {
            let mut changed = signature.clone();
            changed[at] ^= 1;
            assert!(!verify_schnorr(&key, &digest, &changed));
        }
        let mut other = digest;
        other[0] ^= 1;
        assert!(!verify_schnorr(&key, &other, &signature));
        assert!(!verify_schnorr(&key, &digest, &signature[..63]));
    }
    // Both kinds are in the file, so the rule about the nonce point is really tested.
    let valid = cases.iter().filter(|case| case.valid).count();
    assert!(valid >= 6 && cases.len() - valid >= 6);
}

struct Take {
    offer: OnchainOffer,
    lots: i64,
    coins: [Coin; 1],
    unsigned: String,
    signed: String,
    pays: i128,
}

fn takes() -> Vec<Take> {
    let all: Vec<Value> = serde_json::from_str(include_str!("vectors/take.json")).unwrap();
    let read = |v: Value| {
        let terms: OfferTerms = serde_json::from_value(v["offer"]["terms"].clone()).unwrap();
        let mut offer = v["offer"].clone();
        for (name, value) in [
            ("satoshis", json!(terms.required_satoshis().to_string())),
            ("originalLots", json!(terms.lots)),
            ("address", json!("")),
            ("seq", json!(1)),
            ("createdAtMs", json!(0)),
            ("fills", json!([])),
        ] {
            offer[name] = value;
        }
        let coin = &v["coin"];
        Take {
            offer: serde_json::from_value(offer).unwrap(),
            lots: v["lots"].as_i64().unwrap(),
            coins: [Coin {
                txid: text(coin, "txid"),
                vout: coin["vout"].as_u64().unwrap() as u32,
                satoshis: text(coin, "satoshis").parse().unwrap(),
                locking_bytecode: bot().p2pkh_locking_bytecode(),
            }],
            unsigned: text(&v, "unsignedTxHex"),
            signed: text(&v, "signedTxHex"),
            pays: text(&v, "paysSatoshis").parse().unwrap(),
        }
    };
    all.into_iter().map(read).collect()
}

/// Just after the price message of the vectors.
const NOW: i64 = 1_800_000_090;

fn check(take: &Take, hex: &str, now_seconds: i64) -> Result<i128, String> {
    let oracle = Oracle {
        public_key: take.offer.terms.shape.oracle_public_key.clone(),
        ..public_oracles().remove(0)
    };
    let checked = check_prepared_take(&TakeCheck {
        offer: &take.offer,
        unsigned_transaction_hex: hex,
        taker_public_key: &bot().public_key_hex(),
        lots: take.lots,
        coins: &take.coins,
        change_address: &p2pkh_address("bchtest", &hash160(&bot().public_key)),
        oracle: &oracle,
        current_price: 41_234,
        max_fee_bps: MAX_FEE_BPS,
        now_seconds,
    })?;
    Ok(checked.taker_pays)
}

#[test]
fn real_takes_pass_and_are_signed_alike() {
    let takes = takes();
    assert_eq!(takes.len(), 5);
    for take in &takes {
        assert_eq!(check(take, &take.unsigned, NOW), Ok(take.pays));
        let mut transaction = Transaction::decode_hex(&take.unsigned).unwrap();
        sign_coins(&mut transaction, &take.coins, &bot()).unwrap();
        assert_eq!(transaction.encode_hex(), take.signed);
        // The price was signed at 1800000060.
        assert!(check(take, &take.unsigned, 1_800_000_660).is_ok());
        assert!(check(take, &take.unsigned, 1_800_000_661).is_err());
        assert!(check(take, &take.unsigned, 1_799_999_460).is_ok());
        assert!(check(take, &take.unsigned, 1_799_999_459).is_err());
    }
}

#[test]
fn a_take_that_differs_in_anything_is_refused() {
    for take in takes() {
        let good = Transaction::decode_hex(&take.unsigned).unwrap();
        let changes: [fn(&mut Transaction); 6] = [
            |t| t.outputs[0].value -= 1,
            |t| t.outputs[0].value += 1,
            |t| t.outputs[0].locking_field[10] ^= 1,
            |t| t.inputs.push(t.inputs[0].clone()),
            |t| t.inputs.swap(0, 1),
            |t| t.outputs.last_mut().unwrap().value /= 2,
        ];
        for change in changes {
            let mut transaction = good.clone();
            change(&mut transaction);
            assert!(check(&take, &transaction.encode_hex(), NOW).is_err());
        }
        // Nor can the lots, the price, its signature or the covenant; every 13th byte stands for all.
        let input = usize::from(take.offer.terms.side == optn_core::series::Side::Long);
        let script = &good.inputs[input].unlocking_bytecode;
        for position in (0..script.len()).step_by(13) {
            let mut transaction = good.clone();
            transaction.inputs[input].unlocking_bytecode[position] ^= 1;
            assert!(check(&take, &transaction.encode_hex(), NOW).is_err());
        }
        let claims: [fn(&mut Take); 9] = [
            |t| t.lots += 1,
            |t| t.coins[0].vout += 1,
            |t| t.offer.terms.owner_pubkey = t.offer.terms.shape.oracle_public_key.clone(),
            |t| t.offer.terms.shape.duration_in_seconds += 1,
            |t| t.offer.terms.shape.low_liquidation_bps += 1,
            |t| t.offer.terms.shape.nominal_units_per_lot += 1,
            // The vectors start at 412.34 USD.
            |t| t.offer.terms.min_start_price = 41_235,
            |t| t.offer.terms.max_start_price = 41_233,
            |t| t.offer.terms.valid_until = 1_800_000_059,
        ];
        for claim in claims {
            let mut claimed = Take {
                offer: take.offer.clone(),
                coins: take.coins.clone(),
                unsigned: String::new(),
                signed: String::new(),
                ..take
            };
            claim(&mut claimed);
            assert!(check(&claimed, &take.unsigned, NOW).is_err());
        }
    }
}

#[test]
fn the_terms_of_every_series_match() {
    #[derive(Deserialize)]
    struct Series {
        id: String,
        terms: OfferTerms,
    }
    let all: Vec<Series> = serde_json::from_str(include_str!("vectors/series.json")).unwrap();
    assert_eq!(all.len(), 9 * 16);
    let oracles = public_oracles();
    for Series { id, terms } in &all {
        let found: Vec<String> = oracles
            .iter()
            .filter_map(|oracle| series_of_shape(&terms.shape, oracle))
            .map(|series| series.to_string())
            .collect();
        assert_eq!(found, [id.as_str()]);
    }
}
