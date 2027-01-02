// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! Direct settlement helpers for the web page: recovering a contract from
//! Nostr term copies or a saved file, checking funding and spending
//! transactions, verifying oracle price messages, and building the payout
//! transaction without our server.

use optn_core::address::{
    address_to_locking_bytecode, block_id, checkpoint as network_checkpoint,
    locking_bytecode_to_address, network_of_address, script_hash, Network,
};
use optn_core::anyhedge::{
    build_settlement as build_payout_tx, contract_from_terms, evaluate_settlement,
    read_untrusted_contract, scan_for_settlement, Scan,
};
use optn_core::crypto::{sha256, verify_bip340};
use optn_core::funding::check_funding;
use optn_core::number::round;
use optn_core::oracle::{parse_price_message, public_oracles, SignedPrice};
use optn_core::terms::{copy_key, copy_tag, Terms, TERMS_BYTES};
use optn_core::tx::Transaction;
use optn_core::types::{Contract, SettlementEvaluation};
use optn_core::{bail, Error, Result};
use serde_json::{json, Value};
use std::collections::HashSet;

const MAX_SCAN_MESSAGES: usize = 1_000;

fn is_plain_p2sh32(locking: &[u8]) -> bool {
    matches!(locking, [0xaa, 0x20, hash @ .., 0x87] if hash.len() == 32)
}

fn without_fees(contract: &Contract) -> Contract {
    Contract {
        dev_fee_outputs: Vec::new(),
        ..contract.clone()
    }
}

fn oracle_meta(
    oracle_public_key: &str,
    fallback_unit: &str,
    fallback_scaling: i64,
) -> (String, i64, bool) {
    if let Some(oracle) = public_oracles()
        .into_iter()
        .find(|o| o.public_key.eq_ignore_ascii_case(oracle_public_key))
    {
        return (oracle.unit_code, oracle.attestation_scaling, true);
    }
    let unit = if fallback_unit.trim().is_empty() {
        "USD"
    } else {
        fallback_unit.trim()
    };
    let scaling = if fallback_scaling > 0 {
        fallback_scaling
    } else {
        100
    };
    (unit.to_string(), scaling, false)
}

fn recovered_json(
    terms: &Terms,
    network: Network,
    unit_code: &str,
    scaling: i64,
    known_oracle: bool,
    now_ms: i64,
) -> Result<Value> {
    let contract = contract_from_terms(terms, unit_code, scaling, network, now_ms)?;
    let start_sequence = parse_price_message(&terms.start.message_hex)?.price_sequence;
    let locking = address_to_locking_bytecode(&contract.contract_address)?;
    Ok(json!({
        "contract": contract,
        "network": network,
        "startSequence": start_sequence,
        "outputSatoshis": contract.output_satoshis().to_string(),
        "scriptHash": script_hash(&locking),
        "attestationScaling": scaling,
        "knownOracle": known_oracle,
    }))
}

/// Canonical CashAddress, network, Electrum scripthash, and Nostr copy tag/key.
pub fn address_info(address: &str) -> Result<Value> {
    let trimmed = address.trim();
    let network = network_of_address(trimmed)?;
    let locking = address_to_locking_bytecode(trimmed)?;
    let canonical = locking_bytecode_to_address(network.prefix(), &locking)?;
    Ok(json!({
        "address": canonical,
        "network": network,
        "isContract": is_plain_p2sh32(&locking),
        "scriptHash": script_hash(&locking),
        "copyTag": copy_tag(&canonical),
        "copyKeyHex": hex::encode(copy_key(&canonical)),
    }))
}

/// Block height and expected hash that every Electrum server for `network` must match.
pub fn checkpoint(network: Network) -> Value {
    let (height, hash) = network_checkpoint(network);
    json!({ "height": height, "hash": hash })
}

/// Verifies that an 80-byte raw block header matches the checkpoint for `network`.
pub fn verify_checkpoint(network: Network, header_hex: &str) -> Result<Value> {
    let (height, expected) = network_checkpoint(network);
    let actual = block_id(header_hex)?;
    if actual != expected {
        bail!(
            "Chain server is not on {} (checkpoint {height} hash {actual}, expected {expected}).",
            network.as_str()
        );
    }
    Ok(json!(true))
}

/// Verifies a NIP-01 Nostr event's ID and BIP340 Schnorr signature.
pub fn verify_nostr_event(
    id: &str,
    pubkey: &str,
    created_at: i64,
    kind: u32,
    tags: &[Vec<String>],
    content: &str,
    sig: &str,
) -> Result<Value> {
    let digest = sha256(
        json!([0, pubkey, created_at, kind, tags, content])
            .to_string()
            .as_bytes(),
    );
    let author: [u8; 32] = hex::decode(pubkey.trim())
        .ok()
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or_else(|| Error::new("Nostr event pubkey must be 32 bytes of hex."))?;
    let signature: [u8; 64] = hex::decode(sig.trim())
        .ok()
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or_else(|| Error::new("Nostr event signature must be 64 bytes of hex."))?;
    let expected_id = hex::encode(digest);
    if id.trim().to_ascii_lowercase() != expected_id || !verify_bip340(&author, &digest, &signature)
    {
        bail!("Nostr event signature does not match its author.");
    }
    Ok(json!(true))
}

/// Decodes and verifies a 320-byte contract terms blob.
pub fn contract_from_terms_hex(
    terms_hex: &str,
    network: Network,
    expected_address: Option<&str>,
    now_ms: i64,
) -> Result<Value> {
    let bytes: [u8; TERMS_BYTES] = hex::decode(terms_hex.trim())
        .ok()
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or_else(|| Error::new("Contract terms must be 320 bytes of hex."))?;
    let terms = Terms::from_bytes(&bytes, network)?;
    if let Some(expected) = expected_address {
        let expected = expected.trim();
        if network_of_address(expected)? != network {
            bail!("The expected address belongs to another network.");
        }
        let locking = address_to_locking_bytecode(expected)?;
        let canonical = locking_bytecode_to_address(network.prefix(), &locking)?;
        if terms.contract_address != canonical {
            bail!("The terms belong to another contract address.");
        }
    }
    let oracle_key = hex::encode(terms.parameters.oracle_public_key);
    let (unit_code, scaling, known_oracle) = oracle_meta(&oracle_key, "USD", 100);
    recovered_json(&terms, network, &unit_code, scaling, known_oracle, now_ms)
}

/// Parses a saved contract JSON file without trusting its status, funding, or settlement fields.
pub fn contract_from_file(text: &str, now_ms: i64) -> Result<Value> {
    let parsed = read_untrusted_contract(text, now_ms)?;
    let network = network_of_address(&parsed.contract_address)?;
    let terms = Terms::of(&parsed)?;
    let inferred_scaling = if parsed.human_start_price.is_finite() && parsed.human_start_price > 0.0
    {
        let value = round(parsed.start_price as f64 / parsed.human_start_price) as i64;
        if value > 0 {
            value
        } else {
            100
        }
    } else {
        100
    };
    let oracle_key = hex::encode(terms.parameters.oracle_public_key);
    let (unit_code, scaling, known_oracle) =
        oracle_meta(&oracle_key, &parsed.unit_code, inferred_scaling);
    recovered_json(&terms, network, &unit_code, scaling, known_oracle, now_ms)
}

/// Checks that a raw transaction pays the contract output with the exact required satoshis.
pub fn check_funding_tx(contract: &Contract, tx_hex: &str) -> Result<Value> {
    let tx = Transaction::decode_hex(tx_hex.trim())?;
    let clean = without_fees(contract);
    let vout = check_funding(&tx, &clean)?;
    Ok(json!({
        "txid": tx.txid(),
        "vout": vout,
        "satoshis": tx.outputs[vout as usize].value.to_string(),
    }))
}

/// Inspects a raw transaction for an optional spent outpoint and all plain P2SH32 outputs.
pub fn inspect_tx(tx_hex: &str, network: Network, outpoint: Option<&str>) -> Result<Value> {
    let tx = Transaction::decode_hex(tx_hex.trim())?;
    let spends_outpoint = outpoint
        .map(|wanted| {
            let wanted = wanted.trim().to_ascii_lowercase();
            tx.inputs.iter().any(|input| input.outpoint() == wanted)
        })
        .unwrap_or(false);
    let mut contract_outputs = Vec::new();
    for (vout, output) in tx.outputs.iter().enumerate() {
        if is_plain_p2sh32(&output.locking_field) {
            let address = locking_bytecode_to_address(network.prefix(), &output.locking_field)?;
            contract_outputs.push(json!({
                "address": address,
                "vout": vout as u32,
                "satoshis": output.value.to_string(),
            }));
        }
    }
    Ok(json!({
        "txid": tx.txid(),
        "spendsOutpoint": spends_outpoint,
        "contractOutputs": contract_outputs,
    }))
}

/// Verifies every message signature against the contract's oracle before scanning.
pub fn scan_settlement(
    contract: &Contract,
    messages: Vec<SignedPrice>,
    cursor: i64,
    now_ms: i64,
) -> Result<Value> {
    if messages.len() > MAX_SCAN_MESSAGES {
        bail!("Too many oracle messages in one scan batch (limit {MAX_SCAN_MESSAGES}).");
    }
    let mut seen = HashSet::new();
    let mut signed_count = 0usize;
    let mut valid_prices = Vec::new();
    for signed in messages {
        let normalized = SignedPrice {
            message_hex: signed.message_hex.trim().to_ascii_lowercase(),
            signature_hex: signed.signature_hex.trim().to_ascii_lowercase(),
        };
        if !seen.insert((
            normalized.message_hex.clone(),
            normalized.signature_hex.clone(),
        )) {
            continue;
        }
        if !normalized.is_signed_by(&contract.oracle_public_key) {
            continue;
        }
        signed_count += 1;
        if parse_price_message(&normalized.message_hex).is_ok() {
            valid_prices.push(normalized);
        }
    }
    let scan = scan_for_settlement(contract, &valid_prices, cursor);
    let evaluation = evaluate_settlement(contract, &scan, now_ms)?;
    let reached_sequence = match &scan {
        Scan::NothingUpTo(sequence) => *sequence,
        Scan::Settles { previous, .. } => {
            parse_price_message(&previous.message_hex)?.price_sequence
        }
    };
    Ok(json!({
        "evaluation": evaluation,
        "reachedSequence": reached_sequence,
        "signedCount": signed_count,
        "validCount": valid_prices.len(),
    }))
}

/// Verifies the funding transaction and builds the signed-oracle payout transaction.
pub fn build_settlement(
    contract: &Contract,
    funding_tx_hex: &str,
    evaluation: &SettlementEvaluation,
) -> Result<Value> {
    let funding_tx = Transaction::decode_hex(funding_tx_hex.trim())?;
    let mut clean = without_fees(contract);
    let vout = check_funding(&funding_tx, &clean)?;
    let funding_satoshis = i64::try_from(funding_tx.outputs[vout as usize].value)
        .map_err(|_| Error::new("The funding output holds too many satoshis."))?;
    let funding_tx_id = funding_tx.txid();
    clean.funding_tx_id = Some(funding_tx_id.clone());
    clean.funding_output_index = Some(vout);
    clean.funding_satoshis = Some(funding_satoshis);
    let tx = build_payout_tx(&clean, evaluation)?;
    let short_sats = tx.outputs[0].value;
    let long_sats = tx.outputs[1].value;
    let miner_fee = i128::from(funding_satoshis) - i128::from(short_sats) - i128::from(long_sats);
    Ok(json!({
        "txHex": tx.encode_hex(),
        "txid": tx.txid(),
        "fundingTxId": funding_tx_id,
        "fundingVout": vout,
        "fundingSatoshis": funding_satoshis.to_string(),
        "shortPayoutSatoshis": short_sats.to_string(),
        "longPayoutSatoshis": long_sats.to_string(),
        "minerFeeSatoshis": miner_fee.to_string(),
        "shortPayoutAddress": clean.short_payout_address,
        "longPayoutAddress": clean.long_payout_address,
        "reason": evaluation.reason,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use optn_core::anyhedge::{create_contract, NewContract};
    use optn_core::crypto::{hash160, Key};
    use optn_core::fees::FeeConfig;
    use optn_core::oracle::PriceMessage;
    use optn_core::script::p2pkh_locking_bytecode;
    use optn_core::tx::{TxInput, TxOutput, SEQUENCE_FINAL};
    use optn_core::types::{ContractStatus, Mode, Side};

    const START: i64 = 1_800_000_000;
    const CHIPNET_390K: &str = "00000020ee37932c365869a608a1dffbb0f6e4d3f7a01a6a5700aa079a13000000000000dfb14abe76eb9a293a28f9ce60b0bcc5e78a53c381fb1849d2ae2e56579bac61e4242e6bffff001db81b9213";

    fn key(byte: u8) -> Key {
        Key::from_secret(&[byte; 32]).unwrap()
    }

    fn p2pkh_addr(prefix: &str, k: &Key) -> String {
        optn_core::address::p2pkh_address(prefix, &hash160(&k.public_key))
    }

    fn signed(oracle: &Key, timestamp: i64, sequence: i64, price: i64) -> SignedPrice {
        let msg = PriceMessage {
            timestamp,
            message_sequence: sequence,
            price_sequence: sequence,
            price,
        };
        SignedPrice::sign(oracle, &msg.to_bytes().unwrap())
    }

    fn make_contract(mode: Mode) -> (Contract, Key) {
        let oracle = key(1);
        let terms = NewContract {
            offer_id: "self-settle-test".into(),
            unit_code: "USD".into(),
            oracle_public_key: oracle.public_key_hex(),
            attestation_scaling: 100,
            mode,
            maker_side: Side::Short,
            short_payout_address: p2pkh_addr("bchtest", &key(2)),
            long_payout_address: p2pkh_addr("bchtest", &key(3)),
            short_public_key: key(2).public_key_hex(),
            long_public_key: key(3).public_key_hex(),
            enable_mutual_redemption: true,
            nominal_units: 10_000.0,
            start: signed(&oracle, START, 100, 40_000),
            maturity_timestamp: START + 86_400,
            low_multiplier: 0.75,
            high_multiplier: 10.0,
            maker_premium_bps: 0,
            premium_satoshis: Some(500),
            bch_usd_price: None,
        };
        (
            create_contract(&terms, &FeeConfig::default(), Network::Chipnet, 1).unwrap(),
            oracle,
        )
    }

    fn make_funding_tx(contract: &Contract, satoshis: i128) -> Transaction {
        let locking = address_to_locking_bytecode(&contract.contract_address).unwrap();
        Transaction {
            version: 2,
            inputs: vec![TxInput {
                prev_txid: [0x11; 32],
                prev_vout: 0,
                unlocking_bytecode: vec![],
                sequence: SEQUENCE_FINAL,
            }],
            outputs: vec![
                TxOutput::new(satoshis, locking).unwrap(),
                TxOutput::new(10_000, p2pkh_locking_bytecode(&[5; 20])).unwrap(),
            ],
            locktime: 0,
        }
    }

    #[test]
    fn address_info_normalizes_uppercase_and_token_addresses() {
        let (contract, _) = make_contract(Mode::Hedge);
        let locking = address_to_locking_bytecode(&contract.contract_address).unwrap();
        // Token-aware P2SH32 address (type 3, size 3 -> version byte 0x1b).
        let hash = &locking[2..34];
        let mut payload = vec![(3u8 << 3) | 3];
        payload.extend_from_slice(hash);
        let mut data = Vec::new();
        let mut acc: u32 = 0;
        let mut bits = 0;
        for &b in &payload {
            acc = (acc << 8) | u32::from(b);
            bits += 8;
            while bits >= 5 {
                bits -= 5;
                data.push(((acc >> bits) & 31) as u8);
            }
        }
        if bits > 0 {
            data.push(((acc << (5 - bits)) & 31) as u8);
        }
        const CHARSET: &[u8; 32] = b"qpzry9x8gf2tvdw0s3jn54khce6mua7l";
        const GEN: [u64; 5] = [
            0x98_f2bc_8e61,
            0x79_b76d_99e2,
            0xf3_3e5f_b3c4,
            0xae_2eab_e2a8,
            0x1e_4f43_e470,
        ];
        let mut c: u64 = 1;
        for d in "bchtest"
            .bytes()
            .map(|b| b & 0x1f)
            .chain([0])
            .chain(data.iter().copied())
            .chain([0; 8])
        {
            let c0 = (c >> 35) as u8;
            c = ((c & 0x07_ffff_ffff) << 5) ^ u64::from(d);
            for (i, g) in GEN.iter().enumerate() {
                if c0 & (1 << i) != 0 {
                    c ^= g;
                }
            }
        }
        c ^= 1;
        let mut token_addr = String::from("bchtest:");
        for v in data
            .into_iter()
            .chain((0..8).map(|i| ((c >> (5 * (7 - i))) & 31) as u8))
        {
            token_addr.push(CHARSET[usize::from(v)] as char);
        }
        assert!(token_addr.starts_with("bchtest:r"));

        let from_upper = address_info(&contract.contract_address.to_uppercase()).unwrap();
        let from_token = address_info(&token_addr).unwrap();
        assert_eq!(from_upper["address"], contract.contract_address);
        assert_eq!(from_token["address"], contract.contract_address);
        assert_eq!(from_token["network"], "chipnet");
        assert_eq!(from_token["isContract"], true);
        assert_eq!(from_token["copyTag"], copy_tag(&contract.contract_address));
        assert_eq!(
            from_token["copyKeyHex"],
            hex::encode(copy_key(&contract.contract_address))
        );
        assert_eq!(from_token["scriptHash"], script_hash(&locking));

        let p2pkh = address_info(&p2pkh_addr("bchtest", &key(2))).unwrap();
        assert_eq!(p2pkh["isContract"], false);
    }

    #[test]
    fn checkpoint_verification_accepts_exact_header_and_rejects_wrong_network() {
        let cp = checkpoint(Network::Chipnet);
        assert_eq!(cp["height"], 390_000);
        assert_eq!(
            verify_checkpoint(Network::Chipnet, CHIPNET_390K),
            Ok(json!(true))
        );
        assert!(verify_checkpoint(Network::Mainnet, CHIPNET_390K).is_err());
        assert!(verify_checkpoint(Network::Chipnet, "deadbeef").is_err());
    }

    #[test]
    fn contract_from_terms_and_file_reset_untrusted_state_and_verify_oracle() {
        let (contract, _) = make_contract(Mode::Hedge);
        let terms_hex = hex::encode(Terms::of(&contract).unwrap().to_bytes().unwrap());
        let recovered = contract_from_terms_hex(
            &terms_hex,
            Network::Chipnet,
            Some(&contract.contract_address.to_uppercase()),
            999,
        )
        .unwrap();
        assert_eq!(recovered["network"], "chipnet");
        assert_eq!(recovered["startSequence"], 100);
        assert_eq!(
            recovered["outputSatoshis"],
            contract.output_satoshis().to_string()
        );
        assert_eq!(recovered["knownOracle"], false);
        assert_eq!(recovered["contract"]["status"], "awaiting_funding");

        // Wrong expected address, wrong network, or wrong length refused.
        let mainnet_same_hash = locking_bytecode_to_address(
            "bitcoincash",
            &address_to_locking_bytecode(&contract.contract_address).unwrap(),
        )
        .unwrap();
        assert!(contract_from_terms_hex(
            &terms_hex,
            Network::Chipnet,
            Some(&mainnet_same_hash),
            999
        )
        .is_err());
        assert!(contract_from_terms_hex(
            &terms_hex,
            Network::Chipnet,
            Some(&p2pkh_addr("bchtest", &key(2))),
            999
        )
        .is_err());
        assert!(contract_from_terms_hex(&terms_hex[..638], Network::Chipnet, None, 999).is_err());

        // Wrapped JSON file with lying settled state is reset cleanly.
        let mut lie = contract.clone();
        lie.status = ContractStatus::Settled;
        lie.settlement_tx_id = Some("ab".repeat(32));
        lie.funding_tx_id = Some("cd".repeat(32));
        let wrapped = json!({ "contract": lie }).to_string();
        let from_file = contract_from_file(&wrapped, 1_234).unwrap();
        assert_eq!(from_file["contract"]["status"], "awaiting_funding");
        assert!(from_file["contract"].get("settlementTxId").is_none());
        assert!(from_file["contract"].get("fundingTxId").is_none());
        assert_eq!(
            from_file["contract"]["contractAddress"],
            contract.contract_address
        );

        // Tampered payout address in file is refused because redeem script no longer matches.
        let mut tampered = contract.clone();
        tampered.short_payout_address = p2pkh_addr("bchtest", &key(4));
        assert!(contract_from_file(&json!(tampered).to_string(), 1).is_err());

        // Tampered oracle signature in file is refused.
        let mut bad_sig = contract;
        bad_sig.starting_oracle_signature = "00".repeat(64);
        assert!(contract_from_file(&json!(bad_sig).to_string(), 1).is_err());
    }

    #[test]
    fn check_funding_tx_and_inspect_tx_enforce_exact_sats_and_plain_p2sh32() {
        let (contract, _) = make_contract(Mode::Hedge);
        let expected = contract.output_satoshis();
        let good = make_funding_tx(&contract, expected);
        let checked = check_funding_tx(&contract, &good.encode_hex()).unwrap();
        assert_eq!(checked["txid"], good.txid());
        assert_eq!(checked["vout"], 0);
        assert_eq!(checked["satoshis"], expected.to_string());

        // +/- 1 satoshi rejected.
        assert!(check_funding_tx(
            &contract,
            &make_funding_tx(&contract, expected - 1).encode_hex()
        )
        .is_err());
        assert!(check_funding_tx(
            &contract,
            &make_funding_tx(&contract, expected + 1).encode_hex()
        )
        .is_err());

        // Token-prefixed P2SH32 output excluded from inspect_tx.
        let mut with_token = good.clone();
        let mut token_locking = vec![0xef];
        token_locking.extend_from_slice(&[0xaa; 32]);
        token_locking.push(0x10);
        token_locking.push(1);
        token_locking
            .extend_from_slice(&address_to_locking_bytecode(&contract.contract_address).unwrap());
        with_token
            .outputs
            .push(TxOutput::new(1_000, token_locking).unwrap());

        let inspected = inspect_tx(
            &with_token.encode_hex(),
            Network::Chipnet,
            Some(&format!("{}:0", hex::encode([0x11; 32]))),
        )
        .unwrap();
        assert_eq!(inspected["spendsOutpoint"], true);
        let outputs = inspected["contractOutputs"].as_array().unwrap();
        assert_eq!(outputs.len(), 1);
        assert_eq!(outputs[0]["address"], contract.contract_address);
        assert_eq!(outputs[0]["vout"], 0);

        let not_spent = inspect_tx(
            &with_token.encode_hex(),
            Network::Chipnet,
            Some(&format!("{}:1", hex::encode([0x11; 32]))),
        )
        .unwrap();
        assert_eq!(not_spent["spendsOutpoint"], false);
    }

    #[test]
    fn scan_and_build_settlement_reject_forged_messages_and_build_exact_payout() {
        let (contract, oracle) = make_contract(Mode::Long);
        let start = SignedPrice {
            message_hex: contract.starting_oracle_message.clone(),
            signature_hex: contract.starting_oracle_signature.clone(),
        };
        let impostor = key(9);
        let forged_101 = signed(&impostor, START + 60, 101, 20_000);
        let metadata = {
            let msg = optn_core::oracle::metadata_message(START + 30, 100, -1, "ok").unwrap();
            SignedPrice {
                message_hex: hex::encode(&msg),
                signature_hex: hex::encode(oracle.sign_schnorr(&sha256(&msg))),
            }
        };
        // Forged message is ignored, valid metadata increments signedCount without breaking sequence.
        let pending = scan_settlement(
            &contract,
            vec![start.clone(), forged_101.clone(), metadata],
            100,
            START * 1_000,
        )
        .unwrap();
        assert_eq!(pending["evaluation"]["ready"], false);
        assert_eq!(pending["reachedSequence"], 100);
        assert_eq!(pending["signedCount"], 2);
        assert_eq!(pending["validCount"], 1);

        // Low liquidation boundary: 30_001 stays open, 30_000 liquidates.
        let boundary_open = signed(&oracle, START + 60, 101, 30_001);
        let still_open = scan_settlement(
            &contract,
            vec![start.clone(), boundary_open.clone()],
            100,
            START * 1_000,
        )
        .unwrap();
        assert_eq!(still_open["evaluation"]["ready"], false);
        assert_eq!(still_open["reachedSequence"], 101);

        let liq = signed(&oracle, START + 120, 102, 30_000);
        let ready = scan_settlement(
            &contract,
            vec![start, boundary_open, liq],
            100,
            START * 1_000,
        )
        .unwrap();
        assert_eq!(ready["evaluation"]["ready"], true);
        assert_eq!(ready["evaluation"]["reason"], "liquidation");
        assert_eq!(ready["reachedSequence"], 101);

        let evaluation: SettlementEvaluation =
            serde_json::from_value(ready["evaluation"].clone()).unwrap();
        let funding_tx = make_funding_tx(&contract, contract.output_satoshis());
        let built = build_settlement(&contract, &funding_tx.encode_hex(), &evaluation).unwrap();
        assert_eq!(built["fundingTxId"], funding_tx.txid());
        assert_eq!(built["fundingVout"], 0);
        assert_eq!(built["reason"], "liquidation");
        assert_eq!(built["shortPayoutAddress"], contract.short_payout_address);
        assert_eq!(built["longPayoutAddress"], contract.long_payout_address);
        let short_sats: i128 = built["shortPayoutSatoshis"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        let long_sats: i128 = built["longPayoutSatoshis"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        let fee: i128 = built["minerFeeSatoshis"].as_str().unwrap().parse().unwrap();
        assert_eq!(short_sats + long_sats + fee, contract.output_satoshis());
        assert!(fee >= built["txHex"].as_str().unwrap().len() as i128 / 2);

        // Wrong funding amount refused at build time too.
        let bad_funding = make_funding_tx(&contract, contract.output_satoshis() - 1);
        assert!(build_settlement(&contract, &bad_funding.encode_hex(), &evaluation).is_err());

        // Forged evaluation refused at build time too.
        let forged_eval = SettlementEvaluation {
            settlement_signature_hex: Some(forged_101.signature_hex),
            settlement_message_hex: Some(forged_101.message_hex),
            ..evaluation
        };
        assert!(build_settlement(&contract, &funding_tx.encode_hex(), &forged_eval).is_err());
    }

    #[test]
    fn nostr_event_verification_and_scan_bounds() {
        let author = key(7);
        let pubkey = author.public_key_hex()[2..].to_string();
        let tags = vec![vec!["d".into(), "abc".into()]];
        let content = "hello";
        let created_at = 1_800_000_000i64;
        let kind = 30_078u32;
        let digest = sha256(
            json!([0, pubkey, created_at, kind, tags, content])
                .to_string()
                .as_bytes(),
        );
        let id = hex::encode(digest);
        let sig = hex::encode(author.sign_bip340(&digest));
        assert_eq!(
            verify_nostr_event(&id, &pubkey, created_at, kind, &tags, content, &sig),
            Ok(json!(true))
        );
        assert!(verify_nostr_event(
            &"00".repeat(32),
            &pubkey,
            created_at,
            kind,
            &tags,
            content,
            &sig
        )
        .is_err());
        assert!(
            verify_nostr_event(&id, &pubkey, created_at, kind, &tags, "tampered", &sig).is_err()
        );
        assert!(verify_nostr_event(
            &id,
            &key(8).public_key_hex()[2..],
            created_at,
            kind,
            &tags,
            content,
            &sig
        )
        .is_err());
        assert!(verify_nostr_event(
            &id,
            &pubkey,
            created_at,
            kind,
            &tags,
            content,
            &"11".repeat(64)
        )
        .is_err());

        // Scan rejects > 1000 messages and deduplicates identical pairs.
        let (contract, _) = make_contract(Mode::Hedge);
        let start = SignedPrice {
            message_hex: contract.starting_oracle_message.clone(),
            signature_hex: contract.starting_oracle_signature.clone(),
        };
        let too_many = vec![start.clone(); MAX_SCAN_MESSAGES + 1];
        assert!(scan_settlement(&contract, too_many, 100, START * 1_000).is_err());
        let duped =
            scan_settlement(&contract, vec![start.clone(), start], 100, START * 1_000).unwrap();
        assert_eq!(duped["signedCount"], 1);
        assert_eq!(duped["validCount"], 1);
    }
}
