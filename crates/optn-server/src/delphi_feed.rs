// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! Chipnet-only stand-in Delphi v2 price token publisher (`optn-server delphi-feed`).
//!
//! Usage:
//!   optn-server delphi-feed --init [--price-cents N]
//!   optn-server delphi-feed --once [--price-cents N]
//!   optn-server delphi-feed
//!
//! Refuses mainnet unconditionally and reads the publisher key from `DELPHI_FEED_WIF_FILE`
//! (bare WIF or JSON `{"wif": "..."}`), never printing the key.

use crate::chain::Chain;
use crate::config::{Config, Settings};
use crate::delphi_contracts::read_feed_utxo;
use crate::electrum::Electrum;
use crate::guard::PriceGuard;
use crate::http::Http;
use optn_core::address::{locking_bytecode_to_address, Network};
use optn_core::crypto::Key;
use optn_core::delphi_hedge::{
    build_feed_genesis, build_feed_update, require_chipnet, sign_feed_update, DelphiCommitment,
    FeedConfig, DELPHI_DEFAULT_FEE_WORD, DELPHI_MAX_FEE_WORD,
};
use optn_core::draft::{Holding, WalletCoin};
use optn_core::tx::{Assets, Transaction, TxInput, TxOutput, SEQUENCE_FINAL};
use optn_core::{bail, Error, Result};
use std::process::ExitCode;
use std::time::Duration;

fn read_wif_file(path: &str) -> Result<Key> {
    let raw = std::fs::read_to_string(path)
        .map_err(|e| Error::new(format!("Cannot read DELPHI_FEED_WIF_FILE: {e}")))?;
    let wif = match serde_json::from_str::<serde_json::Value>(&raw) {
        Ok(v) if v.get("wif").and_then(|w| w.as_str()).is_some() => {
            v["wif"].as_str().unwrap().to_string()
        }
        _ => raw.trim().to_string(),
    };
    Key::from_wif(&wif)
}

fn parse_price_cents(args: &[String]) -> Result<Option<u32>> {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == "--price-cents" {
            let value = iter
                .next()
                .ok_or_else(|| Error::new("--price-cents requires a value."))?;
            let cents: u32 = value
                .parse()
                .map_err(|_| Error::new("--price-cents must be a positive integer."))?;
            if cents == 0 {
                bail!("--price-cents must be greater than zero.");
            }
            return Ok(Some(cents));
        }
    }
    Ok(None)
}

async fn wallet_coins(chain: &Chain, key: &Key) -> Result<Vec<WalletCoin>> {
    let locking = key.p2pkh_locking_bytecode();
    let pubkey = key.public_key_hex();
    let coins = chain.utxos(&locking).await?;
    Ok(coins
        .into_iter()
        .filter(|u| u.is_plain())
        .map(|u| WalletCoin {
            public_key: pubkey.clone(),
            coin: Holding {
                txid: u.txid,
                vout: u.vout,
                assets: Assets {
                    satoshis: u.satoshis,
                    token: None,
                },
            },
        })
        .collect())
}

async fn fetch_price_cents(config: &Config, override_cents: Option<u32>) -> Result<u32> {
    if let Some(cents) = override_cents {
        return Ok(cents);
    }
    let guard = PriceGuard::new(Http::new(), config.chainlink_rpc_urls.clone(), 200.0);
    let now_ms = crate::app::now_ms();
    guard.refresh(None, now_ms).await;
    let reference = guard.reference(now_ms).ok_or_else(|| {
        Error::new("No Chainlink BCH/USD price available (use --price-cents on chipnet).")
    })?;
    let cents = (reference.price * 100.0).round() as i64;
    if cents <= 0 || cents > i64::from(u32::MAX) {
        bail!(
            "Invalid Chainlink price for Delphi commitment: {}",
            reference.price
        );
    }
    Ok(cents as u32)
}

async fn ensure_vout_zero_coin(chain: &Chain, key: &Key) -> Result<WalletCoin> {
    let coins = wallet_coins(chain, key).await?;
    if let Some(c) = coins
        .iter()
        .find(|c| c.coin.vout == 0 && c.coin.assets.satoshis >= 5_000)
    {
        return Ok(c.clone());
    }
    let Some(payer) = coins.iter().max_by_key(|c| c.coin.assets.satoshis) else {
        let addr =
            locking_bytecode_to_address(Network::Chipnet.prefix(), &key.p2pkh_locking_bytecode())?;
        bail!("No plain chipnet coins on feed wallet {addr}.");
    };
    if payer.coin.assets.satoshis < 5_000 {
        bail!("Need at least 5,000 plain sats to create a vout=0 genesis coin.");
    }
    let locking = key.p2pkh_locking_bytecode();
    let send_sats = payer.coin.assets.satoshis - 400;
    let mut tx = Transaction {
        version: 2,
        inputs: vec![TxInput {
            prev_txid: optn_core::tx::parse_txid(&payer.coin.txid)?,
            prev_vout: payer.coin.vout,
            unlocking_bytecode: Vec::new(),
            sequence: SEQUENCE_FINAL,
        }],
        outputs: vec![TxOutput::new(send_sats, locking.clone())?],
        locktime: 0,
    };
    let source = TxOutput::new(payer.coin.assets.satoshis, locking)?;
    tx.sign_p2pkh_input(0, key, &[source])?;
    let txid = tx.txid();
    chain.broadcast(&tx).await?;
    tokio::time::sleep(Duration::from_secs(2)).await;
    Ok(WalletCoin {
        public_key: key.public_key_hex(),
        coin: Holding {
            txid,
            vout: 0,
            assets: Assets {
                satoshis: send_sats,
                token: None,
            },
        },
    })
}

async fn init_feed(
    config: &Config,
    chain: &Chain,
    key: &Key,
    fee_word: u16,
    override_cents: Option<u32>,
) -> Result<()> {
    let tip = chain.tip().await?;
    let now_s = crate::app::now_ms().div_euclid(1_000);
    let price_cents = fetch_price_cents(config, override_cents).await?;
    let genesis_coin = ensure_vout_zero_coin(chain, key).await?;
    let initial = DelphiCommitment::new(now_s, fee_word, 1, price_cents, tip.median_time_past);
    let (mut draft, feed_cfg) = build_feed_genesis(
        &genesis_coin,
        &key.public_key_hex(),
        &initial,
        &key.p2pkh_locking_bytecode(),
    )?;
    let sources = draft.unsigned.sources.clone();
    draft
        .unsigned
        .transaction
        .sign_p2pkh_input(0, key, &sources)?;
    let txid = draft.unsigned.transaction.txid();
    chain.broadcast(&draft.unsigned.transaction).await?;
    let address = feed_cfg.address(Network::Chipnet)?;
    println!(
        "{}",
        serde_json::json!({
            "genesisTxid": txid,
            "category": feed_cfg.category,
            "publisherPubkey": feed_cfg.publisher_pubkey,
            "feedAddress": address,
            "sequence": 1,
            "priceCents": price_cents,
            "feeWord": fee_word,
        })
    );
    Ok(())
}

async fn update_once(
    config: &Config,
    chain: &Chain,
    key: &Key,
    feed_cfg: &FeedConfig,
    fee_word: u16,
    override_cents: Option<u32>,
) -> Result<()> {
    let feed = read_feed_utxo(chain, feed_cfg).await?;
    let tip = chain.tip().await?;
    let now_s = crate::app::now_ms().div_euclid(1_000);
    let price_cents = fetch_price_cents(config, override_cents).await?;
    let next = DelphiCommitment::new(
        now_s,
        fee_word,
        feed.commitment.sequence.saturating_add(1),
        price_cents,
        tip.median_time_past,
    );
    let coins = wallet_coins(chain, key).await?;
    let draft = build_feed_update(
        &feed,
        feed_cfg,
        &next,
        &coins,
        &key.p2pkh_locking_bytecode(),
    )?;
    let tx = sign_feed_update(draft, feed_cfg, &next, key)?;
    let txid = tx.txid();
    chain.broadcast(&tx).await?;
    println!(
        "{}",
        serde_json::json!({
            "updateTxid": txid,
            "category": feed_cfg.category,
            "sequence": next.sequence,
            "priceCents": next.price_cents,
            "timestamp": next.timestamp,
            "feeWord": next.fee_word,
        })
    );
    Ok(())
}

fn load_cli_config<F: Fn(&str) -> Option<String>>(
    setting: F,
    key: &Key,
    needs_category: bool,
) -> Result<(Config, Option<FeedConfig>)> {
    let key_pubkey = key.public_key_hex();
    let explicit_pubkey = setting("DELPHI_TEST_FEED_PUBKEY")
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty());
    if let Some(ref pubkey) = explicit_pubkey {
        if !pubkey.eq_ignore_ascii_case(&key_pubkey) {
            bail!(
                "DELPHI_TEST_FEED_PUBKEY ({pubkey}) does not match DELPHI_FEED_WIF_FILE pubkey ({key_pubkey})."
            );
        }
    }
    let has_category = setting("DELPHI_TEST_FEED_CATEGORY").is_some_and(|v| !v.trim().is_empty());
    let config = Config::from_settings(|name| {
        if name == "DELPHI_TEST_FEED_PUBKEY" && has_category && explicit_pubkey.is_none() {
            return Some(key_pubkey.clone());
        }
        setting(name)
    })?;
    require_chipnet(config.network)?;
    if needs_category && config.delphi_test_feed.is_none() {
        bail!("DELPHI_TEST_FEED_CATEGORY is required for updates.");
    }
    let feed_cfg = config.delphi_test_feed.clone();
    Ok((config, feed_cfg))
}

pub async fn run(args: &[String]) -> Result<ExitCode> {
    let settings = Settings(|name: &str| std::env::var(name).ok());
    let wif_path = settings
        .text("DELPHI_FEED_WIF_FILE")
        .ok_or_else(|| Error::new("DELPHI_FEED_WIF_FILE is required for delphi-feed."))?;
    let key = read_wif_file(&wif_path)?;
    let is_init = args.iter().any(|a| a == "--init");
    let (config, feed_cfg) = load_cli_config(|name| std::env::var(name).ok(), &key, !is_init)?;
    let fee_word_num = settings.number(
        "DELPHI_FEED_FEE_WORD",
        0,
        u32::from(DELPHI_DEFAULT_FEE_WORD),
    )?;
    if fee_word_num > u32::from(DELPHI_MAX_FEE_WORD) {
        bail!("DELPHI_FEED_FEE_WORD must be at most {DELPHI_MAX_FEE_WORD}.");
    }
    let fee_word = fee_word_num as u16;
    let interval_ms = settings.number("DELPHI_FEED_INTERVAL_MS", 5_000, 300_000)?;
    let override_cents = parse_price_cents(args)?;

    let servers = config
        .electrum_servers
        .clone()
        .ok_or_else(|| Error::new("delphi-feed needs Electrum chain access."))?;
    let chain = Chain::from(Electrum::new(servers, Network::Chipnet)).with_nodes(config.nodes());
    chain.look().await;

    if is_init {
        init_feed(&config, &chain, &key, fee_word, override_cents).await?;
        return Ok(ExitCode::SUCCESS);
    }

    let feed_cfg =
        feed_cfg.ok_or_else(|| Error::new("DELPHI_TEST_FEED_CATEGORY is required for updates."))?;

    if args.iter().any(|a| a == "--once") {
        update_once(&config, &chain, &key, &feed_cfg, fee_word, override_cents).await?;
        return Ok(ExitCode::SUCCESS);
    }

    loop {
        if let Err(error) =
            update_once(&config, &chain, &key, &feed_cfg, fee_word, override_cents).await
        {
            eprintln!("Delphi feed update failed: {error}");
        }
        tokio::time::sleep(Duration::from_millis(u64::from(interval_ms))).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_config_derives_pubkey_checks_mismatch_and_refuses_mainnet() {
        let key = Key::from_secret(&[55; 32]).unwrap();
        let other = Key::from_secret(&[56; 32]).unwrap();
        let cat = "aa".repeat(32);

        // Category alone derives pubkey from key.
        let (_, feed) = load_cli_config(
            |name| match name {
                "BCH_NETWORK" => Some("chipnet".into()),
                "ELECTRUM_SERVERS" => Some("none".into()),
                "DELPHI_TEST_FEED_CATEGORY" => Some(cat.clone()),
                _ => None,
            },
            &key,
            true,
        )
        .unwrap();
        assert_eq!(feed.unwrap().publisher_pubkey, key.public_key_hex());

        // Matching explicit pubkey succeeds.
        assert!(load_cli_config(
            |name| match name {
                "BCH_NETWORK" => Some("chipnet".into()),
                "ELECTRUM_SERVERS" => Some("none".into()),
                "DELPHI_TEST_FEED_CATEGORY" => Some(cat.clone()),
                "DELPHI_TEST_FEED_PUBKEY" => Some(key.public_key_hex()),
                _ => None,
            },
            &key,
            true,
        )
        .is_ok());

        // Mismatched explicit pubkey errors.
        let err = load_cli_config(
            |name| match name {
                "BCH_NETWORK" => Some("chipnet".into()),
                "ELECTRUM_SERVERS" => Some("none".into()),
                "DELPHI_TEST_FEED_CATEGORY" => Some(cat.clone()),
                "DELPHI_TEST_FEED_PUBKEY" => Some(other.public_key_hex()),
                _ => None,
            },
            &key,
            true,
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("does not match"), "{err}");

        // Mainnet is refused.
        assert!(load_cli_config(
            |name| match name {
                "BCH_NETWORK" => Some("mainnet".into()),
                "ELECTRUM_SERVERS" => Some("none".into()),
                _ => None,
            },
            &key,
            false,
        )
        .is_err());
    }
}
