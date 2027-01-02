// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! WASM bindings for the experimental chipnet-only Delphi hedge contracts.
//! Every method explicitly refuses `Network::Mainnet`.

use optn_core::address::{address_to_locking_bytecode, Network};
use optn_core::delphi_hedge::{
    build_delphi_funding, build_delphi_mutual_close, build_delphi_settlement_draft,
    create_delphi_contract, evaluate_delphi_settlement, require_chipnet, DelphiCommitment,
    DelphiContract, DelphiParameters, DelphiSettlementItem, FeedConfig, FeedUtxo,
    NewDelphiContract,
};
use optn_core::draft::{Holding, WalletCoin};
use optn_core::wallet_connect::sign_request;
use optn_core::{bail, Result};
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DelphiSettleItemInput {
    pub contract: DelphiContract,
    pub coin: Holding,
}

pub fn feed_info(network: Network, category: &str, publisher_pubkey: &str) -> Result<Value> {
    require_chipnet(network)?;
    let cfg = FeedConfig::new(category, publisher_pubkey)?;
    Ok(json!({
        "category": cfg.category,
        "publisherPubkey": cfg.publisher_pubkey,
        "lockingBytecode": hex::encode(cfg.locking_bytecode()?),
        "address": cfg.address(network)?,
    }))
}

pub fn preview(
    network: Network,
    terms: &NewDelphiContract,
    feed: &FeedConfig,
    snapshot: &DelphiCommitment,
    now_ms: i64,
) -> Result<Value> {
    require_chipnet(network)?;
    let contract = create_delphi_contract(terms, feed, snapshot, network, now_ms)?;
    let params = DelphiParameters::of(&contract)?;
    let curve: Vec<Value> = {
        let low = (params.low_liquidation_price as f64 * 0.9).floor().max(1.0);
        let high = (params.high_liquidation_price as f64 * 1.1)
            .ceil()
            .max(low + 25.0);
        let step = (high - low) / 24.0;
        (0..25)
            .map(|i| {
                let price = (low + f64::from(i) * step).round().max(1.0) as i64;
                let payouts = params.payouts_at(price);
                json!({
                    "priceCents": price,
                    "humanPrice": price as f64 / 100.0,
                    "shortSats": payouts.short.to_string(),
                    "longSats": payouts.long.to_string(),
                })
            })
            .collect()
    };
    Ok(json!({
        "contract": contract,
        "curve": curve,
    }))
}

/// What each side gets when the contract ends at this price.
pub fn payouts(network: Network, contract: &DelphiContract, price_cents: i64) -> Result<Value> {
    require_chipnet(network)?;
    let params = DelphiParameters::of(contract)?;
    params.check_safe(contract.start_price_cents)?;
    let payouts = params.payouts_at(price_cents);
    Ok(json!({
        "shortSats": payouts.short.to_string(),
        "longSats": payouts.long.to_string(),
    }))
}

pub fn build_funding(
    network: Network,
    contract: &DelphiContract,
    wallet: &[WalletCoin],
    change_address: &str,
    prompt: &str,
) -> Result<Value> {
    require_chipnet(network)?;
    let change = address_to_locking_bytecode(change_address)?;
    let draft = build_delphi_funding(contract, wallet, &change, prompt)?;
    Ok(json!({
        "request": draft.request(prompt)?,
        "signers": draft.signers,
        "minerFee": draft.unsigned.miner_fee().to_string(),
    }))
}

pub struct SettlementParams<'a> {
    pub network: Network,
    pub feed_config: &'a FeedConfig,
    pub feed: &'a FeedUtxo,
    pub items: &'a [DelphiSettleItemInput],
    pub median_time_past: i64,
    pub fee_coins: &'a [WalletCoin],
    pub keeper_address: &'a str,
    pub prompt: &'a str,
}

pub fn build_settlement(req: SettlementParams<'_>) -> Result<Value> {
    require_chipnet(req.network)?;
    let keeper = address_to_locking_bytecode(req.keeper_address)?;
    let mut built = Vec::with_capacity(req.items.len());
    for entry in req.items {
        if entry.contract.feed_category != req.feed_config.category
            || entry.contract.feed_publisher_pubkey != req.feed_config.publisher_pubkey
        {
            bail!("Contract does not belong to this Delphi feed.");
        }
        let params = DelphiParameters::of(&entry.contract)?;
        params.check_safe(entry.contract.start_price_cents)?;
        let readiness =
            evaluate_delphi_settlement(&params, &req.feed.commitment, req.median_time_past);
        built.push(DelphiSettlementItem {
            params,
            coin: entry.coin.clone(),
            readiness,
        });
    }
    let draft =
        build_delphi_settlement_draft(req.feed_config, req.feed, &built, req.fee_coins, &keeper)?;
    if draft.signers.is_empty() {
        Ok(json!({
            "needsSignature": false,
            "txHex": draft.unsigned.transaction.encode_hex(),
            "txid": draft.unsigned.transaction.txid(),
            "minerFee": draft.unsigned.miner_fee().to_string(),
        }))
    } else {
        Ok(json!({
            "needsSignature": true,
            "request": draft.request(req.prompt)?,
            "signers": draft.signers,
            "minerFee": draft.unsigned.miner_fee().to_string(),
        }))
    }
}

pub fn build_mutual_close(
    network: Network,
    contract: &DelphiContract,
    coin: &Holding,
    short_sats: i64,
    long_sats: i64,
    prompt: &str,
) -> Result<Value> {
    require_chipnet(network)?;
    let params = DelphiParameters::of(contract)?;
    let unsigned = build_delphi_mutual_close(&params, coin, short_sats, long_sats)?;
    let call = optn_core::wallet_connect::ContractCall {
        contract_name: "DelphiHedge",
        function: "mutualRedeem",
        signature_arguments: &["shortMutualRedeemSignature", "longMutualRedeemSignature"],
    };
    Ok(json!({
        "request": sign_request(&unsigned, Some(&call), prompt)?,
        "txHex": unsigned.transaction.encode_hex(),
        "minerFee": unsigned.miner_fee().to_string(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use optn_core::crypto::Key;

    #[test]
    fn wasm_delphi_refuses_mainnet() {
        let k = Key::from_secret(&[7u8; 32]).unwrap();
        let cat = "11".repeat(32);
        let pubkey = k.public_key_hex();
        let err = feed_info(Network::Mainnet, &cat, &pubkey)
            .unwrap_err()
            .to_string();
        assert!(err.contains("chipnet only"), "{err}");

        let ok = feed_info(Network::Chipnet, &cat, &pubkey).unwrap();
        assert!(ok["address"].as_str().unwrap().starts_with("bchtest:"));
    }

    #[test]
    fn wasm_delphi_validates_contract_terms_on_funding_and_settlement() {
        let publisher = Key::from_secret(&[7u8; 32]).unwrap();
        let short = Key::from_secret(&[8u8; 32]).unwrap();
        let long = Key::from_secret(&[9u8; 32]).unwrap();
        let feed = FeedConfig::new(&"11".repeat(32), &publisher.public_key_hex()).unwrap();
        let snapshot = DelphiCommitment::new(1_800_000_000, 100, 1, 20_000, 1_799_999_900);
        let addr = |k: &Key| {
            optn_core::address::locking_bytecode_to_address("bchtest", &k.p2pkh_locking_bytecode())
                .unwrap()
        };
        let terms = NewDelphiContract {
            mode: optn_core::types::Mode::Hedge,
            short_payout_address: addr(&short),
            long_payout_address: addr(&long),
            short_public_key: short.public_key_hex(),
            long_public_key: long.public_key_hex(),
            enable_mutual_redemption: true,
            nominal_units: 10.0,
            duration_seconds: 3_600,
            low_multiplier: 0.75,
            high_multiplier: 1.5,
        };
        let contract =
            create_delphi_contract(&terms, &feed, &snapshot, Network::Chipnet, 0).unwrap();
        let wallet = vec![WalletCoin {
            public_key: short.public_key_hex(),
            coin: Holding {
                txid: "22".repeat(32),
                vout: 0,
                assets: optn_core::tx::Assets {
                    satoshis: 500_000,
                    token: None,
                },
            },
        }];

        // Ten cents at 200 dollars, and everything to the short side at the low limit and below it.
        assert_eq!(
            payouts(Network::Chipnet, &contract, 20_000).unwrap(),
            json!({ "shortSats": "50000", "longSats": "16666" })
        );
        assert_eq!(
            payouts(Network::Chipnet, &contract, 1).unwrap(),
            payouts(Network::Chipnet, &contract, 15_000).unwrap()
        );
        assert!(payouts(Network::Mainnet, &contract, 20_000).is_err());

        let mut bad_sats = contract.clone();
        bad_sats.required_contract_satoshis += 100;
        assert!(build_funding(Network::Chipnet, &bad_sats, &wallet, &addr(&short), "").is_err());

        let mut bad_addr = contract.clone();
        bad_addr.contract_address = "bchtest:pwrong".into();
        assert!(build_funding(Network::Chipnet, &bad_addr, &wallet, &addr(&short), "").is_err());

        let mut zero_bounds = contract;
        zero_bounds.low_liquidation_price = 0;
        zero_bounds.high_liquidation_price = 0;
        let feed_utxo = FeedUtxo {
            txid: "33".repeat(32),
            vout: 0,
            satoshis: 1_000,
            commitment: snapshot,
            token_amount: 0,
        };
        let item = DelphiSettleItemInput {
            contract: zero_bounds,
            coin: Holding {
                txid: "44".repeat(32),
                vout: 0,
                assets: optn_core::tx::Assets {
                    satoshis: 50_000,
                    token: None,
                },
            },
        };
        assert!(build_settlement(SettlementParams {
            network: Network::Chipnet,
            feed_config: &feed,
            feed: &feed_utxo,
            items: &[item],
            median_time_past: snapshot.median_time,
            fee_coins: &[],
            keeper_address: &addr(&short),
            prompt: "",
        })
        .is_err());
    }
}
