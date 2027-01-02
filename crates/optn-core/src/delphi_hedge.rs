// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.
// Parts are from AnyHedge, under the MIT licence: see vendor/anyhedge-library/LICENSE.

//! Experimental chipnet-only hedge contract settled by reading an on-chain
//! Delphi v2 price token (`contracts/delphi_feed.cash` and
//! `contracts/delphi_hedge.cash`). Neither covenant is audited or enabled on
//! mainnet.

use crate::address::{address_to_locking_bytecode, locking_bytecode_to_address, Network};
use crate::crypto::parse_public_key;
use crate::draft::{largest_first, locking_bytecode_of_key, Draft, Holding, WalletCoin};
use crate::economy::{payouts_at_price, PayoutTerms, Payouts};
use crate::number::round;
use crate::offer::{code, CHANGE_DUST, P2PKH_INPUT_BYTES, SIGNATURE_PLACEHOLDER, UINT31};
use crate::script::{p2sh32_locking_bytecode, push_data, push_number, OP_0, OP_1, OP_RETURN};
use crate::tx::{
    parse_txid, Assets, NftData, Transaction, TxInput, TxOutput, NFT_CAPABILITY_MUTABLE,
    SEQUENCE_FINAL, TOKEN_PREFIX,
};
use crate::types::Mode;
use crate::wallet_connect::ContractCall;
use crate::{bail, Error, Result, ANYHEDGE_DUST, SATS_PER_BCH};
use serde::{Deserialize, Serialize};

pub(crate) const DELPHI_FEED_CODE_HEX: &str = include_str!("delphi_feed_covenant.hex");
pub(crate) const DELPHI_HEDGE_CODE_HEX: &str = include_str!("delphi_hedge_covenant.hex");

pub const DELPHI_COMMITMENT_BYTES: usize = 26;
/// Byte 16..20 seen on live mainnet Delphi v2 updates.
pub const DELPHI_RESERVED_DEFAULT: u32 = 18_596;
/// Usage fee scaling unit: fee_sats = fee_word * 100.
pub const DELPHI_FEE_UNIT_SATS: i64 = 100;
/// Upper bound enforced by `TestDelphiFeed::update()`.
pub const DELPHI_MAX_FEE_WORD: u16 = 500;
/// Default chipnet feed usage fee word (100 * 100 = 10,000 sats).
pub const DELPHI_DEFAULT_FEE_WORD: u16 = 100;
/// Minimum satoshis carried by the feed UTXO after an update.
pub const DELPHI_MIN_FEED_SATOSHIS: i64 = 1_000;
/// Primary maturity window after `maturity_timestamp` (1 hour).
pub const MATURITY_WINDOW_SECONDS: i64 = 3_600;
/// Consensus MTP delay before out-of-window updates can settle (6 hours).
pub const FALLBACK_DELAY_SECONDS: i64 = 21_600;
/// Most contracts batched into one settlement transaction.
pub const MAX_BATCH_CONTRACTS: usize = 20;

const MIN_TIME: i64 = 500_000_000;
const MAX_PRICE: i128 = i32::MAX as i128;
const MAX_CONTRACT_SATS: i128 = 100_000 * SATS_PER_BCH;
const MIN_DIVISION_STEPS: f64 = 500.0;
const PAYOUT_SEQUENCE: u32 = 0xffff_fffe;
const OPTD_TAG: &[u8] = b"OPTD";
const TOKEN_BITS_MUTABLE_26: u8 = 0x61;

/// Refuses mainnet for all experimental Delphi contract operations.
pub fn require_chipnet(network: Network) -> Result<()> {
    if network != Network::Chipnet {
        bail!("Experimental Delphi contracts are on chipnet only.");
    }
    Ok(())
}

/// 26-byte little-endian Delphi v2 NFT commitment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DelphiCommitment {
    /// Unix seconds when the price was reported (uint48 LE, bytes 0..6).
    pub timestamp: i64,
    /// Usage fee in 100-sat units (uint16 LE, bytes 6..8).
    pub fee_word: u16,
    /// Strictly increasing update counter (uint32 LE, bytes 8..12).
    pub sequence: u32,
    /// BCH/USD price in cents (uint32 LE, bytes 12..16). 0 is a disabled sentinel.
    pub price_cents: u32,
    /// Reserved 4-byte field (bytes 16..20, 18596 LE on mainnet).
    pub reserved: u32,
    /// Chain median time past at update (uint48 LE, bytes 20..26).
    pub median_time: i64,
}

impl DelphiCommitment {
    pub fn new(
        timestamp: i64,
        fee_word: u16,
        sequence: u32,
        price_cents: u32,
        median_time: i64,
    ) -> DelphiCommitment {
        DelphiCommitment {
            timestamp,
            fee_word,
            sequence,
            price_cents,
            reserved: DELPHI_RESERVED_DEFAULT,
            median_time,
        }
    }

    pub fn fee_sats(&self) -> i64 {
        i64::from(self.fee_word) * DELPHI_FEE_UNIT_SATS
    }

    pub fn price_usd(&self) -> f64 {
        f64::from(self.price_cents) / 100.0
    }

    pub fn encode(&self) -> [u8; DELPHI_COMMITMENT_BYTES] {
        let mut out = [0u8; DELPHI_COMMITMENT_BYTES];
        out[0..6].copy_from_slice(&self.timestamp.max(0).to_le_bytes()[0..6]);
        out[6..8].copy_from_slice(&self.fee_word.to_le_bytes());
        out[8..12].copy_from_slice(&self.sequence.to_le_bytes());
        out[12..16].copy_from_slice(&self.price_cents.to_le_bytes());
        out[16..20].copy_from_slice(&self.reserved.to_le_bytes());
        out[20..26].copy_from_slice(&self.median_time.max(0).to_le_bytes()[0..6]);
        out
    }

    pub fn decode(bytes: &[u8]) -> Option<DelphiCommitment> {
        let data: &[u8; DELPHI_COMMITMENT_BYTES] = bytes.try_into().ok()?;
        let u48 = |start: usize| {
            let mut buf = [0u8; 8];
            buf[0..6].copy_from_slice(&data[start..start + 6]);
            i64::from_le_bytes(buf)
        };
        let u16_at = |start: usize| u16::from_le_bytes([data[start], data[start + 1]]);
        let u32_at = |start: usize| {
            u32::from_le_bytes([
                data[start],
                data[start + 1],
                data[start + 2],
                data[start + 3],
            ])
        };
        Some(DelphiCommitment {
            timestamp: u48(0),
            fee_word: u16_at(6),
            sequence: u32_at(8),
            price_cents: u32_at(12),
            reserved: u32_at(16),
            median_time: u48(20),
        })
    }

    /// Raw CashTokens prefix + mutable 26-byte NFT commitment + locking bytecode.
    pub fn locking_field(&self, category_hex: &str, locking_bytecode: &[u8]) -> Result<Vec<u8>> {
        let mut category = parse_txid(category_hex)?;
        category.reverse();
        let mut field =
            Vec::with_capacity(1 + 32 + 2 + DELPHI_COMMITMENT_BYTES + locking_bytecode.len());
        field.push(TOKEN_PREFIX);
        field.extend_from_slice(&category);
        field.extend_from_slice(&[TOKEN_BITS_MUTABLE_26, DELPHI_COMMITMENT_BYTES as u8]);
        field.extend_from_slice(&self.encode());
        field.extend_from_slice(locking_bytecode);
        Ok(field)
    }

    pub fn to_nft_data(&self, category_hex: &str) -> NftData {
        NftData {
            category: category_hex.to_string(),
            capability: NFT_CAPABILITY_MUTABLE,
            commitment_hex: hex::encode(self.encode()),
            amount: 0,
        }
    }
}

/// Configuration identifying a chipnet `TestDelphiFeed` token.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedConfig {
    /// 32-byte token category in display order (64 lowercase hex chars).
    pub category: String,
    /// 33-byte compressed publisher public key (66 lowercase hex chars).
    pub publisher_pubkey: String,
}

impl FeedConfig {
    pub fn new(category: &str, publisher_pubkey: &str) -> Result<FeedConfig> {
        let category = category.trim().to_lowercase();
        let publisher_pubkey = publisher_pubkey.trim().to_lowercase();
        parse_txid(&category)?;
        parse_public_key(&publisher_pubkey)?;
        Ok(FeedConfig {
            category,
            publisher_pubkey,
        })
    }

    pub fn redeem_script(&self) -> Result<Vec<u8>> {
        feed_redeem_script(&self.publisher_pubkey)
    }

    pub fn locking_bytecode(&self) -> Result<Vec<u8>> {
        feed_locking_bytecode(&self.publisher_pubkey)
    }

    pub fn address(&self, network: Network) -> Result<String> {
        require_chipnet(network)?;
        locking_bytecode_to_address(network.prefix(), &self.locking_bytecode()?)
    }

    /// 33-byte token category as seen inside CashScript (`tx.inputs[0].tokenCategory`):
    /// 32-byte little-endian category followed by `0x01` (mutable capability).
    pub fn script_token_category(&self) -> Result<[u8; 33]> {
        let mut category = parse_txid(&self.category)?;
        category.reverse();
        let mut out = [0u8; 33];
        out[..32].copy_from_slice(&category);
        out[32] = NFT_CAPABILITY_MUTABLE;
        Ok(out)
    }
}

/// Live unspent Delphi feed token UTXO.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedUtxo {
    pub txid: String,
    pub vout: u32,
    #[serde(with = "crate::number::text")]
    pub satoshis: i64,
    pub commitment: DelphiCommitment,
    /// Optional fungible amount on the NFT output (normally 0).
    #[serde(default, with = "crate::number::text")]
    pub token_amount: i64,
}

impl FeedUtxo {
    pub fn outpoint(&self) -> String {
        format!("{}:{}", self.txid, self.vout)
    }

    pub fn output(&self, config: &FeedConfig) -> Result<TxOutput> {
        let locking = config.locking_bytecode()?;
        let nft = NftData {
            category: config.category.clone(),
            capability: NFT_CAPABILITY_MUTABLE,
            commitment_hex: hex::encode(self.commitment.encode()),
            amount: self.token_amount,
        };
        TxOutput::holding_nft(self.satoshis, &nft, &locking)
    }
}

pub fn feed_redeem_script(publisher_pubkey: &str) -> Result<Vec<u8>> {
    let key = parse_public_key(publisher_pubkey)?;
    let mut script = Vec::with_capacity(34 + 220);
    push_data(&mut script, &key);
    script.extend(code(DELPHI_FEED_CODE_HEX));
    Ok(script)
}

pub fn feed_locking_bytecode(publisher_pubkey: &str) -> Result<Vec<u8>> {
    Ok(p2sh32_locking_bytecode(&feed_redeem_script(
        publisher_pubkey,
    )?))
}

pub fn feed_address(publisher_pubkey: &str, network: Network) -> Result<String> {
    require_chipnet(network)?;
    locking_bytecode_to_address(network.prefix(), &feed_locking_bytecode(publisher_pubkey)?)
}

/// Builds the genesis transaction that creates a single mutable NFT at `TestDelphiFeed`.
/// CashTokens requires the genesis input to spend `vout == 0`.
pub fn build_feed_genesis(
    genesis_coin: &WalletCoin,
    publisher_pubkey: &str,
    initial: &DelphiCommitment,
    change_locking: &[u8],
) -> Result<(Draft, FeedConfig)> {
    if genesis_coin.coin.vout != 0 {
        bail!("CashTokens genesis requires a coin at output index 0.");
    }
    if genesis_coin.coin.assets.token.is_some() {
        bail!("Genesis coin must hold plain BCH only.");
    }
    if initial.timestamp <= 0 || initial.price_cents == 0 || initial.fee_word > DELPHI_MAX_FEE_WORD
    {
        bail!("Initial Delphi commitment fields are invalid.");
    }
    let config = FeedConfig::new(&genesis_coin.coin.txid, publisher_pubkey)?;
    let locking = config.locking_bytecode()?;
    let feed_output = TxOutput::holding_nft(
        DELPHI_MIN_FEED_SATOSHIS,
        &initial.to_nft_data(&config.category),
        &locking,
    )?;

    let mut draft = Draft::new(0);
    let source = TxOutput::holding(
        &genesis_coin.coin.assets,
        &locking_bytecode_of_key(&genesis_coin.public_key)?,
    )?;
    draft.unsigned.transaction.inputs.push(TxInput {
        prev_txid: parse_txid(&genesis_coin.coin.txid)?,
        prev_vout: genesis_coin.coin.vout,
        unlocking_bytecode: Vec::new(),
        sequence: SEQUENCE_FINAL,
    });
    draft.unsigned.sources.push(source);
    draft.signers.push((0, genesis_coin.public_key.clone()));
    draft.unsigned.transaction.outputs.push(feed_output.clone());

    let change_output_bytes = TxOutput::new(0, change_locking.to_vec())?.size();
    let estimated_bytes = 10 + P2PKH_INPUT_BYTES + feed_output.size() + change_output_bytes;
    let surplus = i128::from(genesis_coin.coin.assets.satoshis)
        - i128::from(DELPHI_MIN_FEED_SATOSHIS)
        - estimated_bytes;
    if surplus < 0 {
        bail!(
            "Genesis coin holds {} sats, need at least {} sats.",
            genesis_coin.coin.assets.satoshis,
            i128::from(DELPHI_MIN_FEED_SATOSHIS) + estimated_bytes
        );
    }
    if surplus >= CHANGE_DUST {
        draft
            .unsigned
            .transaction
            .outputs
            .push(TxOutput::new(surplus, change_locking.to_vec())?);
    }
    Ok((draft, config))
}

/// Builds a publisher-signed update transaction spending `feed` via `update()`.
/// Excess sats accumulated from `use()` fees are swept to `change_locking`.
/// Callers must sign the returned draft with [`sign_feed_update`] (not `Draft::sign`).
pub fn build_feed_update(
    feed: &FeedUtxo,
    config: &FeedConfig,
    next: &DelphiCommitment,
    fee_coins: &[WalletCoin],
    change_locking: &[u8],
) -> Result<Draft> {
    if next.sequence <= feed.commitment.sequence {
        bail!(
            "Next feed sequence must be greater than {}.",
            feed.commitment.sequence
        );
    }
    if next.timestamp <= 0 {
        bail!("Next feed timestamp must be positive.");
    }
    if next.price_cents == 0 {
        bail!("Next feed price must be positive.");
    }
    if next.fee_word > DELPHI_MAX_FEE_WORD {
        bail!("Next feed fee word must be at most {DELPHI_MAX_FEE_WORD}.");
    }

    let redeem = config.redeem_script()?;
    let locking = config.locking_bytecode()?;
    let next_bytes = next.encode();
    let mut unlocking = Vec::new();
    push_data(&mut unlocking, &next_bytes);
    push_data(&mut unlocking, &SIGNATURE_PLACEHOLDER);
    unlocking.push(OP_1);
    push_data(&mut unlocking, &redeem);

    let feed_source = feed.output(config)?;
    let next_nft = NftData {
        category: config.category.clone(),
        capability: NFT_CAPABILITY_MUTABLE,
        commitment_hex: hex::encode(next_bytes),
        amount: feed.token_amount,
    };
    let feed_out = TxOutput::holding_nft(DELPHI_MIN_FEED_SATOSHIS, &next_nft, &locking)?;

    let mut draft = Draft::new(0);
    draft.unsigned.transaction.inputs.push(TxInput {
        prev_txid: parse_txid(&feed.txid)?,
        prev_vout: feed.vout,
        unlocking_bytecode: unlocking,
        sequence: SEQUENCE_FINAL,
    });
    draft.unsigned.sources.push(feed_source);
    draft.unsigned.transaction.outputs.push(feed_out.clone());
    draft.signers.push((0, config.publisher_pubkey.clone()));
    draft.call = Some(ContractCall {
        contract_name: "TestDelphiFeed",
        function: "update",
        signature_arguments: &["publisherSig"],
    });

    let mut input_sats = i128::from(feed.satoshis);
    let mut fee_estimate = 10
        + 41
        + i128::from(
            draft.unsigned.transaction.inputs[0]
                .unlocking_bytecode
                .len() as u64,
        )
        + 3
        + feed_out.size();

    let change_output_bytes = TxOutput::new(0, change_locking.to_vec())?.size();
    let mut added = 0usize;
    let available_coins = largest_first(fee_coins, None);
    while input_sats < i128::from(DELPHI_MIN_FEED_SATOSHIS) + fee_estimate + change_output_bytes {
        let Some(coin) = available_coins.get(added) else {
            break;
        };
        added += 1;
        let index = draft.unsigned.transaction.inputs.len();
        let source = TxOutput::holding(
            &coin.coin.assets,
            &locking_bytecode_of_key(&coin.public_key)?,
        )?;
        draft.unsigned.transaction.inputs.push(TxInput {
            prev_txid: parse_txid(&coin.coin.txid)?,
            prev_vout: coin.coin.vout,
            unlocking_bytecode: Vec::new(),
            sequence: SEQUENCE_FINAL,
        });
        draft.unsigned.sources.push(source);
        draft.signers.push((index, coin.public_key.clone()));
        input_sats += i128::from(coin.coin.assets.satoshis);
        fee_estimate += P2PKH_INPUT_BYTES;
    }

    let surplus_without_change = input_sats - i128::from(DELPHI_MIN_FEED_SATOSHIS) - fee_estimate;
    if surplus_without_change < 0 {
        bail!(
            "Not enough satoshis to update Delphi feed (have {input_sats}, need at least {}).",
            i128::from(DELPHI_MIN_FEED_SATOSHIS) + fee_estimate
        );
    }
    let change = surplus_without_change - change_output_bytes;
    if change >= CHANGE_DUST {
        draft
            .unsigned
            .transaction
            .outputs
            .push(TxOutput::new(change, change_locking.to_vec())?);
    }
    Ok(draft)
}

/// Signs a draft produced by [`build_feed_update`] using the feed publisher key.
pub fn sign_feed_update(
    mut draft: Draft,
    config: &FeedConfig,
    next: &DelphiCommitment,
    key: &crate::crypto::Key,
) -> Result<Transaction> {
    if key.public_key_hex() != config.publisher_pubkey {
        bail!("Key does not match Delphi feed publisher pubkey.");
    }
    let redeem = config.redeem_script()?;
    let sources = draft.unsigned.sources.clone();
    let digest =
        draft
            .unsigned
            .transaction
            .sighash(0, &redeem, &sources, crate::tx::SIGHASH_ALL_FORKID)?;
    let mut sig = key.sign_schnorr(&digest).to_vec();
    sig.push(crate::tx::SIGHASH_ALL_FORKID);
    let next_bytes = next.encode();
    let mut unlocking = Vec::new();
    push_data(&mut unlocking, &next_bytes);
    push_data(&mut unlocking, &sig);
    unlocking.push(OP_1);
    push_data(&mut unlocking, &redeem);
    draft.unsigned.transaction.inputs[0].unlocking_bytecode = unlocking;
    for index in 1..draft.unsigned.transaction.inputs.len() {
        draft
            .unsigned
            .transaction
            .sign_p2pkh_input(index, key, &sources)?;
    }
    Ok(draft.unsigned.transaction)
}

/// Constructor arguments for `DelphiHedge`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DelphiParameters {
    pub short_public_key: [u8; 33],
    pub long_public_key: [u8; 33],
    pub enable_mutual_redemption: bool,
    pub short_locking_bytecode: Vec<u8>,
    pub long_locking_bytecode: Vec<u8>,
    /// 33 bytes: little-endian 32-byte category + `0x01` mutable capability.
    pub oracle_token_category: [u8; 33],
    pub oracle_locking_bytecode: Vec<u8>,
    pub nominal_units_x_sats: i64,
    pub sats_at_high: i64,
    pub payout_sats: i64,
    pub low_liquidation_price: i64,
    pub high_liquidation_price: i64,
    pub start_timestamp: i64,
    pub maturity_timestamp: i64,
}

fn to_i64(value: i128) -> Result<i64> {
    i64::try_from(value).map_err(|_| Error::new(format!("{value} is out of range for a contract.")))
}

fn closing_key(text: &str) -> Result<[u8; 33]> {
    parse_public_key(text.trim())
}

impl DelphiParameters {
    pub fn of(contract: &DelphiContract) -> Result<DelphiParameters> {
        let feed = FeedConfig::new(&contract.feed_category, &contract.feed_publisher_pubkey)?;
        Ok(DelphiParameters {
            short_public_key: closing_key(&contract.short_mutual_redeem_public_key)?,
            long_public_key: closing_key(&contract.long_mutual_redeem_public_key)?,
            enable_mutual_redemption: contract.enable_mutual_redemption,
            short_locking_bytecode: address_to_locking_bytecode(&contract.short_payout_address)?,
            long_locking_bytecode: address_to_locking_bytecode(&contract.long_payout_address)?,
            oracle_token_category: feed.script_token_category()?,
            oracle_locking_bytecode: feed.locking_bytecode()?,
            nominal_units_x_sats: contract.nominal_units_x_sats_per_bch,
            sats_at_high: contract.sats_for_nominal_units_at_high_liquidation,
            payout_sats: contract.payout_sats,
            low_liquidation_price: contract.low_liquidation_price,
            high_liquidation_price: contract.high_liquidation_price,
            start_timestamp: contract.start_timestamp,
            maturity_timestamp: contract.maturity_timestamp,
        })
    }

    /// Constructor arguments pushed in reverse order so `shortMutualRedeemPublicKey` sits deepest.
    pub fn arguments(&self) -> Vec<u8> {
        let mut script = Vec::with_capacity(420);
        for value in [
            self.maturity_timestamp,
            self.start_timestamp,
            self.high_liquidation_price,
            self.low_liquidation_price,
            self.payout_sats,
            self.sats_at_high,
            self.nominal_units_x_sats,
        ] {
            push_number(&mut script, value.into());
        }
        push_data(&mut script, &self.oracle_locking_bytecode);
        push_data(&mut script, &self.oracle_token_category);
        push_data(&mut script, &self.long_locking_bytecode);
        push_data(&mut script, &self.short_locking_bytecode);
        push_number(&mut script, self.enable_mutual_redemption.into());
        push_data(&mut script, &self.long_public_key);
        push_data(&mut script, &self.short_public_key);
        script
    }

    pub fn redeem_script(&self) -> Vec<u8> {
        let mut script = self.arguments();
        script.extend(code(DELPHI_HEDGE_CODE_HEX));
        script
    }

    pub fn locking_bytecode(&self) -> Vec<u8> {
        p2sh32_locking_bytecode(&self.redeem_script())
    }

    pub fn address(&self, network: Network) -> Result<String> {
        require_chipnet(network)?;
        locking_bytecode_to_address(network.prefix(), &self.locking_bytecode())
    }

    pub fn payout_terms(&self) -> PayoutTerms {
        PayoutTerms {
            nominal_units_x_sats: self.nominal_units_x_sats.into(),
            sats_at_high: self.sats_at_high.into(),
            payout_sats: self.payout_sats.into(),
            low_liquidation_price: self.low_liquidation_price.into(),
            high_liquidation_price: self.high_liquidation_price.into(),
        }
    }

    pub fn payouts_at(&self, price_cents: i64) -> Payouts {
        payouts_at_price(&self.payout_terms(), i128::from(price_cents))
    }

    /// Exact unlocking script for `payout()`.
    pub fn payout_unlocking_bytecode(&self) -> Vec<u8> {
        let mut script = Vec::with_capacity(self.redeem_script().len() + 8);
        script.push(OP_1);
        push_data(&mut script, &self.redeem_script());
        script
    }

    /// Exact unlocking script for `mutualRedeem(shortSig, longSig)`.
    pub fn mutual_redeem_unlocking_bytecode(&self, short_sig: &[u8], long_sig: &[u8]) -> Vec<u8> {
        let mut script = Vec::with_capacity(self.redeem_script().len() + 160);
        push_data(&mut script, long_sig);
        push_data(&mut script, short_sig);
        script.push(OP_0);
        push_data(&mut script, &self.redeem_script());
        script
    }

    /// Conservative miner fee estimate for a single-contract settlement transaction (1 sat/byte + margin).
    pub fn payout_miner_fee(&self) -> i128 {
        let feed_unlock_bytes = 1 + 3 + DELPHI_FEED_CODE_HEX.len() / 2 + 34;
        let feed_in = 41 + feed_unlock_bytes as i128;
        let contract_in = 41 + 3 + self.payout_unlocking_bytecode().len() as i128;
        let feed_out = 8 + 1 + 1 + 32 + 2 + DELPHI_COMMITMENT_BYTES as i128 + 35;
        let optd_out = 8 + 1 + 1 + 1 + OPTD_TAG.len() as i128;
        let short_out = 8 + 1 + self.short_locking_bytecode.len() as i128;
        let long_out = 8 + 1 + self.long_locking_bytecode.len() as i128;
        let raw = 10 + feed_in + contract_in + feed_out + optd_out + short_out + long_out;
        raw + 250
    }

    /// Total satoshis locked in the contract UTXO at funding time.
    pub fn required_contract_satoshis(&self, fee_sats: i64) -> i128 {
        i128::from(self.payout_sats)
            + ANYHEDGE_DUST
            + i128::from(fee_sats)
            + self.payout_miner_fee()
    }

    pub fn check_safe(&self, start_price_cents: i64) -> Result<()> {
        if self.start_timestamp < MIN_TIME {
            bail!("startTimestamp must be at least {MIN_TIME}.");
        }
        if self.maturity_timestamp <= self.start_timestamp {
            bail!("The contract has to mature after it starts.");
        }
        if self
            .maturity_timestamp
            .saturating_add(FALLBACK_DELAY_SECONDS)
            > UINT31
        {
            bail!("maturityTimestamp plus fallback delay exceeds locktime limit.");
        }
        if self.oracle_token_category[32] != NFT_CAPABILITY_MUTABLE {
            bail!("Delphi oracle token category must specify mutable NFT capability (0x01).");
        }
        let terms = self.payout_terms();
        let (low, high) = (terms.low_liquidation_price, terms.high_liquidation_price);
        let start = i128::from(start_price_cents);
        if start < 1 {
            bail!("Start price must be positive.");
        }
        if high <= start {
            bail!("High liquidation price must be greater than start price ({start}), got {high}.");
        }
        if high > MAX_PRICE {
            bail!("High liquidation price must be at most {MAX_PRICE}, got {high}.");
        }
        if low < 1 {
            bail!("Low liquidation price must be at least 1, got {low}.");
        }
        if low >= start {
            bail!("Low liquidation price must be less than start price ({start}), got {low}.");
        }
        if terms.nominal_units_x_sats < SATS_PER_BCH {
            bail!("The nominal value must be at least 1 unit.");
        }
        if terms.payout_sats < ANYHEDGE_DUST {
            bail!(
                "Payout satoshis must be at least {ANYHEDGE_DUST}, got {}.",
                terms.payout_sats
            );
        }
        if terms.payout_sats > MAX_CONTRACT_SATS {
            bail!(
                "Payout satoshis must be at most {MAX_CONTRACT_SATS}, got {}.",
                terms.payout_sats
            );
        }
        let (at_high, at_low) = (
            terms.nominal_units_x_sats / high,
            terms.nominal_units_x_sats / low,
        );
        if at_high < 1 || at_high < terms.sats_at_high {
            bail!(
                "The nominal value is too small to pay out safely at the high liquidation price."
            );
        }
        if at_low > MAX_CONTRACT_SATS || terms.payout_sats - at_low + terms.sats_at_high < 0 {
            bail!("The nominal value is too large to pay out safely at the low liquidation price.");
        }
        let steps = terms.nominal_units_x_sats as f64 / high as f64;
        if steps < MIN_DIVISION_STEPS {
            bail!("Payouts at the high liquidation price would be off by more than 0.2% ({steps:.1} steps).");
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DelphiStatus {
    AwaitingFunding,
    Funded,
    Settled,
    Voided,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DelphiSettlementKind {
    Liquidation,
    Maturity,
    MaturityFallback,
    MutualRedeem,
    External,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DelphiContract {
    pub contract_address: String,
    pub feed_category: String,
    pub feed_publisher_pubkey: String,
    pub mode: Mode,
    pub short_payout_address: String,
    pub long_payout_address: String,
    pub short_mutual_redeem_public_key: String,
    pub long_mutual_redeem_public_key: String,
    pub enable_mutual_redemption: bool,
    pub is_simple_hedge: bool,
    pub start_timestamp: i64,
    pub maturity_timestamp: i64,
    pub start_price_cents: i64,
    pub low_liquidation_price: i64,
    pub high_liquidation_price: i64,
    /// In US cents, as the price is.
    pub nominal_units: f64,
    #[serde(with = "crate::number::text")]
    pub nominal_units_x_sats_per_bch: i64,
    #[serde(with = "crate::number::text")]
    pub sats_for_nominal_units_at_high_liquidation: i64,
    #[serde(with = "crate::number::text")]
    pub payout_sats: i64,
    #[serde(with = "crate::number::text")]
    pub short_input_satoshis: i64,
    #[serde(with = "crate::number::text")]
    pub long_input_satoshis: i64,
    /// Delphi fee buffer locked at contract creation.
    #[serde(with = "crate::number::text")]
    pub feed_fee_buffer_satoshis: i64,
    #[serde(with = "crate::number::text")]
    pub miner_cost_satoshis: i64,
    /// Total satoshis required in the single contract UTXO (`payout + dust + feed_fee_buffer + miner_cost`).
    #[serde(with = "crate::number::text")]
    pub required_contract_satoshis: i64,
    pub status: DelphiStatus,
    pub created_at_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub funding_tx_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub funding_output_index: Option<u32>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "crate::number::option_text"
    )]
    pub funding_satoshis: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settlement_tx_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settlement_kind: Option<DelphiSettlementKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settlement_price_cents: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settlement_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settled_at_ms: Option<i64>,
}

/// Request parameters to build a chipnet experimental Delphi hedge contract.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewDelphiContract {
    pub mode: Mode,
    pub short_payout_address: String,
    pub long_payout_address: String,
    pub short_public_key: String,
    pub long_public_key: String,
    #[serde(default = "default_true")]
    pub enable_mutual_redemption: bool,
    /// In US cents, as the price is.
    pub nominal_units: f64,
    pub duration_seconds: i64,
    pub low_multiplier: f64,
    pub high_multiplier: f64,
}

fn default_true() -> bool {
    true
}

/// Compiles an experimental chipnet `DelphiHedge` contract from the live feed commitment.
pub fn create_delphi_contract(
    terms: &NewDelphiContract,
    feed: &FeedConfig,
    snapshot: &DelphiCommitment,
    network: Network,
    now_ms: i64,
) -> Result<DelphiContract> {
    require_chipnet(network)?;
    if snapshot.price_cents == 0 {
        bail!("Delphi feed is currently disabled (price is 0).");
    }
    if terms.duration_seconds < 60 {
        bail!("Duration must be at least 60 seconds.");
    }
    if !terms.nominal_units.is_finite() || terms.nominal_units <= 0.0 {
        bail!("Nominal units must be positive.");
    }
    let start_price = i64::from(snapshot.price_cents);
    let price_at = |multiplier: f64| round(multiplier * start_price as f64) as i128;
    let (low, high) = (
        price_at(terms.low_multiplier),
        price_at(terms.high_multiplier),
    );
    if low < 1 || high < 1 {
        bail!("Liquidation prices must be greater than zero.");
    }
    let is_simple_hedge = terms.mode == Mode::Hedge;
    let nominal = round(terms.nominal_units * SATS_PER_BCH as f64) as i128;
    let sats_at_high = if is_simple_hedge { 0 } else { nominal / high };
    let payout_sats = nominal / low - sats_at_high;
    let short_input = nominal / i128::from(start_price) - sats_at_high;
    let long_input = payout_sats - short_input;
    let start_timestamp = snapshot.timestamp;
    let maturity_timestamp = start_timestamp.saturating_add(terms.duration_seconds);

    let short_locking = address_to_locking_bytecode(&terms.short_payout_address)?;
    let long_locking = address_to_locking_bytecode(&terms.long_payout_address)?;
    if !terms
        .short_payout_address
        .to_lowercase()
        .starts_with("bchtest:")
        || !terms
            .long_payout_address
            .to_lowercase()
            .starts_with("bchtest:")
    {
        bail!("Delphi payout addresses must be chipnet (bchtest:) addresses.");
    }

    let params = DelphiParameters {
        short_public_key: closing_key(&terms.short_public_key)?,
        long_public_key: closing_key(&terms.long_public_key)?,
        enable_mutual_redemption: terms.enable_mutual_redemption,
        short_locking_bytecode: short_locking,
        long_locking_bytecode: long_locking,
        oracle_token_category: feed.script_token_category()?,
        oracle_locking_bytecode: feed.locking_bytecode()?,
        nominal_units_x_sats: to_i64(nominal)?,
        sats_at_high: to_i64(sats_at_high)?,
        payout_sats: to_i64(payout_sats)?,
        low_liquidation_price: to_i64(low)?,
        high_liquidation_price: to_i64(high)?,
        start_timestamp,
        maturity_timestamp,
    };
    params.check_safe(start_price)?;

    let feed_fee_buffer = snapshot.fee_sats();
    let miner_cost = params.payout_miner_fee();
    let required = params.required_contract_satoshis(feed_fee_buffer);

    Ok(DelphiContract {
        contract_address: params.address(network)?,
        feed_category: feed.category.clone(),
        feed_publisher_pubkey: feed.publisher_pubkey.clone(),
        mode: terms.mode,
        short_payout_address: terms.short_payout_address.clone(),
        long_payout_address: terms.long_payout_address.clone(),
        short_mutual_redeem_public_key: terms.short_public_key.clone(),
        long_mutual_redeem_public_key: terms.long_public_key.clone(),
        enable_mutual_redemption: terms.enable_mutual_redemption,
        is_simple_hedge,
        start_timestamp,
        maturity_timestamp,
        start_price_cents: start_price,
        low_liquidation_price: params.low_liquidation_price,
        high_liquidation_price: params.high_liquidation_price,
        nominal_units: terms.nominal_units,
        nominal_units_x_sats_per_bch: params.nominal_units_x_sats,
        sats_for_nominal_units_at_high_liquidation: params.sats_at_high,
        payout_sats: params.payout_sats,
        short_input_satoshis: to_i64(short_input)?,
        long_input_satoshis: to_i64(long_input)?,
        feed_fee_buffer_satoshis: feed_fee_buffer,
        miner_cost_satoshis: to_i64(miner_cost)?,
        required_contract_satoshis: to_i64(required)?,
        status: DelphiStatus::AwaitingFunding,
        created_at_ms: now_ms,
        funding_tx_id: None,
        funding_output_index: None,
        funding_satoshis: None,
        settlement_tx_id: None,
        settlement_kind: None,
        settlement_price_cents: None,
        settlement_error: None,
        settled_at_ms: None,
    })
}

/// Evaluation of whether a `DelphiHedge` can settle against a given feed commitment and MTP.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DelphiReadiness {
    pub can_settle: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<DelphiSettlementKind>,
    pub clamped_price_cents: i64,
    #[serde(with = "crate::number::text")]
    pub short_payout_sats: i64,
    #[serde(with = "crate::number::text")]
    pub long_payout_sats: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required_locktime: Option<u32>,
    pub reason: String,
}

pub fn evaluate_delphi_settlement(
    params: &DelphiParameters,
    commitment: &DelphiCommitment,
    median_time_past: i64,
) -> DelphiReadiness {
    let price = i64::from(commitment.price_cents);
    let clamped = price
        .max(params.low_liquidation_price)
        .min(params.high_liquidation_price);
    if params.low_liquidation_price <= 0
        || params.high_liquidation_price <= params.low_liquidation_price
        || clamped <= 0
    {
        return DelphiReadiness {
            can_settle: false,
            kind: None,
            clamped_price_cents: clamped,
            short_payout_sats: 0,
            long_payout_sats: 0,
            required_locktime: None,
            reason: "Invalid contract liquidation bounds.".into(),
        };
    }
    let payouts = params.payouts_at(clamped);
    let not_ready = |reason: String| DelphiReadiness {
        can_settle: false,
        kind: None,
        clamped_price_cents: clamped,
        short_payout_sats: payouts.short as i64,
        long_payout_sats: payouts.long as i64,
        required_locktime: None,
        reason,
    };

    if commitment.price_cents == 0 {
        return not_ready("Delphi feed is disabled (price is 0).".into());
    }
    if commitment.timestamp < params.start_timestamp {
        return not_ready(format!(
            "Feed timestamp {} is before contract start {}.",
            commitment.timestamp, params.start_timestamp
        ));
    }
    let out_of_bounds =
        price <= params.low_liquidation_price || price >= params.high_liquidation_price;
    if out_of_bounds {
        return DelphiReadiness {
            can_settle: true,
            kind: Some(DelphiSettlementKind::Liquidation),
            clamped_price_cents: clamped,
            short_payout_sats: payouts.short as i64,
            long_payout_sats: payouts.long as i64,
            required_locktime: None,
            reason: "Liquidation price reached.".into(),
        };
    }
    if commitment.timestamp < params.maturity_timestamp {
        return not_ready(format!(
            "Waiting for maturity {} (feed timestamp {}).",
            params.maturity_timestamp, commitment.timestamp
        ));
    }
    let Some(window_end) = params
        .maturity_timestamp
        .checked_add(MATURITY_WINDOW_SECONDS)
    else {
        return not_ready("Contract maturity timestamp overflows.".into());
    };
    if commitment.timestamp <= window_end {
        return DelphiReadiness {
            can_settle: true,
            kind: Some(DelphiSettlementKind::Maturity),
            clamped_price_cents: clamped,
            short_payout_sats: payouts.short as i64,
            long_payout_sats: payouts.long as i64,
            required_locktime: None,
            reason: "Inside primary 1-hour maturity window.".into(),
        };
    }
    let Some(fallback_at) = params
        .maturity_timestamp
        .checked_add(FALLBACK_DELAY_SECONDS)
    else {
        return not_ready("Contract fallback timestamp overflows.".into());
    };
    let Ok(locktime) = u32::try_from(fallback_at) else {
        return not_ready("Contract fallback locktime is out of range.".into());
    };
    // BIP113 IsFinalTx requires consensus MTP strictly greater than locktime.
    if median_time_past > fallback_at {
        return DelphiReadiness {
            can_settle: true,
            kind: Some(DelphiSettlementKind::MaturityFallback),
            clamped_price_cents: clamped,
            short_payout_sats: payouts.short as i64,
            long_payout_sats: payouts.long as i64,
            required_locktime: Some(locktime),
            reason: "Outside 1-hour window; 6-hour outage fallback is active.".into(),
        };
    }
    not_ready(format!(
        "Feed timestamp {} passed the 1-hour window ({window_end}); fallback unlocks at MTP > {fallback_at} (now {median_time_past}).",
        commitment.timestamp
    ))
}

/// Builds a funding draft from one wallet (for self-testing or full funding).
pub fn build_delphi_funding(
    contract: &DelphiContract,
    wallet: &[WalletCoin],
    change_locking: &[u8],
    prompt: &str,
) -> Result<Draft> {
    let params = DelphiParameters::of(contract)?;
    params.check_safe(contract.start_price_cents)?;
    if !contract
        .short_payout_address
        .to_lowercase()
        .starts_with("bchtest:")
        || !contract
            .long_payout_address
            .to_lowercase()
            .starts_with("bchtest:")
    {
        bail!("Delphi payout addresses must be chipnet (bchtest:) addresses.");
    }
    let expected_address = params.address(Network::Chipnet)?;
    if contract.contract_address != expected_address {
        bail!(
            "Delphi contract address mismatch: expected {expected_address}, got {}.",
            contract.contract_address
        );
    }
    let max_fee_buffer = i64::from(DELPHI_MAX_FEE_WORD) * DELPHI_FEE_UNIT_SATS;
    if contract.feed_fee_buffer_satoshis < 0 || contract.feed_fee_buffer_satoshis > max_fee_buffer {
        bail!(
            "Delphi feed fee buffer {} is out of range (0..={max_fee_buffer}).",
            contract.feed_fee_buffer_satoshis
        );
    }
    let expected_required =
        to_i64(params.required_contract_satoshis(contract.feed_fee_buffer_satoshis))?;
    if contract.required_contract_satoshis != expected_required {
        bail!(
            "Delphi required contract satoshis mismatch: expected {expected_required}, got {}.",
            contract.required_contract_satoshis
        );
    }
    let mut draft = Draft::new(0);
    draft.pay(
        &Assets {
            satoshis: contract.required_contract_satoshis,
            token: None,
        },
        &params.locking_bytecode(),
    )?;
    let _ = prompt;
    draft.complete(wallet, change_locking)
}

/// One funded `DelphiHedge` coin ready to include in a settlement batch.
#[derive(Debug, Clone)]
pub struct DelphiSettlementItem {
    pub params: DelphiParameters,
    pub coin: Holding,
    pub readiness: DelphiReadiness,
}

/// Builds a single or batched settlement transaction sharing `inputs[0] = feed`.
/// Layout:
/// - `inputs[0]` -> `outputs[0]` (Delphi feed token recreated with `+ fee_sats`)
/// - `outputs[1]` -> 0-sat `OP_RETURN "OPTD"` (or keeper change if `keeper_locking` is set and surplus >= dust)
/// - `inputs[i]` (`i >= 1`) -> `outputs[2*i]` (short), `outputs[2*i+1]` (long)
/// - Optional `fee_coins` appended after the contracts if `fee_sats` rose above funded buffers.
pub fn build_delphi_settlement(
    feed_config: &FeedConfig,
    feed: &FeedUtxo,
    items: &[DelphiSettlementItem],
    fee_coins: &[WalletCoin],
    keeper_locking: Option<&[u8]>,
) -> Result<Transaction> {
    if items.is_empty() {
        bail!("Need at least one contract to settle.");
    }
    if items.len() > MAX_BATCH_CONTRACTS {
        bail!("At most {MAX_BATCH_CONTRACTS} Delphi contracts can settle in one batch.");
    }
    for item in items {
        if !item.readiness.can_settle {
            bail!("Contract is not ready to settle: {}", item.readiness.reason);
        }
    }

    let feed_redeem = feed_config.redeem_script()?;
    let feed_locking = feed_config.locking_bytecode()?;
    let mut feed_unlock = Vec::with_capacity(feed_redeem.len() + 6);
    feed_unlock.push(OP_0);
    push_data(&mut feed_unlock, &feed_redeem);

    let feed_out_sats = feed
        .satoshis
        .checked_add(feed.commitment.fee_sats())
        .ok_or_else(|| Error::new("Delphi feed value overflow."))?;
    let next_nft = NftData {
        category: feed_config.category.clone(),
        capability: NFT_CAPABILITY_MUTABLE,
        commitment_hex: hex::encode(feed.commitment.encode()),
        amount: feed.token_amount,
    };
    let feed_out = TxOutput::holding_nft(feed_out_sats, &next_nft, &feed_locking)?;

    let mut inputs = Vec::with_capacity(1 + items.len());
    inputs.push(TxInput {
        prev_txid: parse_txid(&feed.txid)?,
        prev_vout: feed.vout,
        unlocking_bytecode: feed_unlock,
        sequence: SEQUENCE_FINAL,
    });

    let mut outputs = Vec::with_capacity(2 + items.len() * 2);
    outputs.push(feed_out);
    let mut marker = vec![OP_RETURN];
    push_data(&mut marker, OPTD_TAG);
    outputs.push(TxOutput::new(0, marker)?);

    let mut total_in = i128::from(feed.satoshis);
    let mut total_out = i128::from(feed_out_sats);
    let mut locktime: u32 = 0;

    for item in items {
        if item.coin.assets.token.is_some() {
            bail!("Delphi contract coin cannot carry a token.");
        }
        let seq = if let Some(lt) = item.readiness.required_locktime {
            locktime = locktime.max(lt);
            PAYOUT_SEQUENCE
        } else {
            SEQUENCE_FINAL
        };
        inputs.push(TxInput {
            prev_txid: parse_txid(&item.coin.txid)?,
            prev_vout: item.coin.vout,
            unlocking_bytecode: item.params.payout_unlocking_bytecode(),
            sequence: seq,
        });
        total_in += i128::from(item.coin.assets.satoshis);
        let short_sats = item.readiness.short_payout_sats;
        let long_sats = item.readiness.long_payout_sats;
        outputs.push(TxOutput::new(
            short_sats,
            item.params.short_locking_bytecode.clone(),
        )?);
        outputs.push(TxOutput::new(
            long_sats,
            item.params.long_locking_bytecode.clone(),
        )?);
        total_out += i128::from(short_sats) + i128::from(long_sats);
    }

    if !fee_coins.is_empty() {
        bail!("Use build_delphi_settlement_draft when supplying external fee coins.");
    }

    let draft_tx = Transaction {
        version: 2,
        inputs,
        outputs,
        locktime,
    };
    let min_fee = draft_tx.encode().len() as i128;
    let surplus = total_in - total_out;
    if surplus < min_fee {
        bail!(
            "Delphi settlement is short by {} sats for fees (available {surplus}, need {min_fee}). Add a fee coin.",
            min_fee - surplus
        );
    }

    let mut tx = draft_tx;
    if let Some(keeper) = keeper_locking {
        let with_keeper = TxOutput::new(0, keeper.to_vec())?;
        let fee_with_keeper =
            (tx.encode().len() as i128) - tx.outputs[1].size() + with_keeper.size();
        let rebate = surplus - fee_with_keeper;
        if rebate >= CHANGE_DUST {
            tx.outputs[1] = TxOutput::new(rebate, keeper.to_vec())?;
        }
    }
    Ok(tx)
}

/// Like [`build_delphi_settlement`], but attaches external wallet coins to cover a fee rise.
pub fn build_delphi_settlement_draft(
    feed_config: &FeedConfig,
    feed: &FeedUtxo,
    items: &[DelphiSettlementItem],
    fee_coins: &[WalletCoin],
    keeper_locking: &[u8],
) -> Result<Draft> {
    if fee_coins.is_empty() {
        let tx = build_delphi_settlement(feed_config, feed, items, &[], Some(keeper_locking))?;
        let mut sources = Vec::with_capacity(tx.inputs.len());
        sources.push(feed.output(feed_config)?);
        for item in items {
            sources.push(TxOutput::new(
                item.coin.assets.satoshis,
                item.params.locking_bytecode(),
            )?);
        }
        return Ok(Draft {
            unsigned: crate::offer::Unsigned {
                transaction: tx,
                sources,
            },
            signers: Vec::new(),
            call: None,
        });
    }
    if items.is_empty() || items.len() > MAX_BATCH_CONTRACTS {
        bail!("Batch must hold between 1 and {MAX_BATCH_CONTRACTS} contracts.");
    }
    for item in items {
        if !item.readiness.can_settle {
            bail!("Contract is not ready to settle: {}", item.readiness.reason);
        }
    }

    let feed_redeem = feed_config.redeem_script()?;
    let feed_locking = feed_config.locking_bytecode()?;
    let mut feed_unlock = Vec::with_capacity(feed_redeem.len() + 6);
    feed_unlock.push(OP_0);
    push_data(&mut feed_unlock, &feed_redeem);

    let feed_out_sats = feed
        .satoshis
        .checked_add(feed.commitment.fee_sats())
        .ok_or_else(|| Error::new("Delphi feed value overflow."))?;
    let next_nft = NftData {
        category: feed_config.category.clone(),
        capability: NFT_CAPABILITY_MUTABLE,
        commitment_hex: hex::encode(feed.commitment.encode()),
        amount: feed.token_amount,
    };
    let feed_out = TxOutput::holding_nft(feed_out_sats, &next_nft, &feed_locking)?;

    let mut draft = Draft::new(0);
    draft.unsigned.transaction.inputs.push(TxInput {
        prev_txid: parse_txid(&feed.txid)?,
        prev_vout: feed.vout,
        unlocking_bytecode: feed_unlock,
        sequence: SEQUENCE_FINAL,
    });
    draft.unsigned.sources.push(feed.output(feed_config)?);
    draft.unsigned.transaction.outputs.push(feed_out);
    let mut marker = vec![OP_RETURN];
    push_data(&mut marker, OPTD_TAG);
    draft
        .unsigned
        .transaction
        .outputs
        .push(TxOutput::new(0, marker)?);

    let mut total_in = i128::from(feed.satoshis);
    let mut total_out = i128::from(feed_out_sats);
    for item in items {
        if item.coin.assets.token.is_some() {
            bail!("Delphi contract coin cannot carry a token.");
        }
        let seq = if let Some(lt) = item.readiness.required_locktime {
            draft.unsigned.transaction.locktime = draft.unsigned.transaction.locktime.max(lt);
            PAYOUT_SEQUENCE
        } else {
            SEQUENCE_FINAL
        };
        draft.unsigned.transaction.inputs.push(TxInput {
            prev_txid: parse_txid(&item.coin.txid)?,
            prev_vout: item.coin.vout,
            unlocking_bytecode: item.params.payout_unlocking_bytecode(),
            sequence: seq,
        });
        draft.unsigned.sources.push(TxOutput::new(
            item.coin.assets.satoshis,
            item.params.locking_bytecode(),
        )?);
        total_in += i128::from(item.coin.assets.satoshis);
        let short_sats = item.readiness.short_payout_sats;
        let long_sats = item.readiness.long_payout_sats;
        draft.unsigned.transaction.outputs.push(TxOutput::new(
            short_sats,
            item.params.short_locking_bytecode.clone(),
        )?);
        draft.unsigned.transaction.outputs.push(TxOutput::new(
            long_sats,
            item.params.long_locking_bytecode.clone(),
        )?);
        total_out += i128::from(short_sats) + i128::from(long_sats);
    }

    if draft.unsigned.transaction.inputs.len() > crate::draft::MAX_INPUTS {
        bail!(
            "Delphi settlement exceeds {} inputs.",
            crate::draft::MAX_INPUTS
        );
    }
    for coin in largest_first(fee_coins, None) {
        if total_in >= total_out + draft.signed_size() {
            break;
        }
        if draft.unsigned.transaction.inputs.len() >= crate::draft::MAX_INPUTS {
            bail!(
                "This takes more than {} coins. Combine some first.",
                crate::draft::MAX_INPUTS
            );
        }
        let idx = draft.unsigned.transaction.inputs.len();
        let source = TxOutput::holding(
            &coin.coin.assets,
            &locking_bytecode_of_key(&coin.public_key)?,
        )?;
        draft.unsigned.transaction.inputs.push(TxInput {
            prev_txid: parse_txid(&coin.coin.txid)?,
            prev_vout: coin.coin.vout,
            unlocking_bytecode: Vec::new(),
            sequence: SEQUENCE_FINAL,
        });
        draft.unsigned.sources.push(source);
        draft.signers.push((idx, coin.public_key.clone()));
        total_in += i128::from(coin.coin.assets.satoshis);
    }

    let min_fee = draft.signed_size();
    let surplus = total_in - total_out;
    if surplus < min_fee {
        bail!(
            "Not enough satoshis for Delphi settlement (need {} more sats).",
            min_fee - surplus
        );
    }
    let with_keeper = TxOutput::new(0, keeper_locking.to_vec())?;
    let fee_with_keeper =
        min_fee - draft.unsigned.transaction.outputs[1].size() + with_keeper.size();
    let rebate = surplus - fee_with_keeper;
    if rebate >= CHANGE_DUST {
        draft.unsigned.transaction.outputs[1] = TxOutput::new(rebate, keeper_locking.to_vec())?;
    }
    Ok(draft)
}

/// Builds a `mutualRedeem` unsigned draft for a `DelphiHedge` contract.
pub fn build_delphi_mutual_close(
    params: &DelphiParameters,
    coin: &Holding,
    short_sats: i64,
    long_sats: i64,
) -> Result<crate::offer::Unsigned> {
    if !params.enable_mutual_redemption {
        bail!("Mutual redemption is disabled for this contract.");
    }
    if short_sats < CHANGE_DUST as i64 || long_sats < CHANGE_DUST as i64 {
        bail!("Mutual close outputs must be at least {CHANGE_DUST} sats.");
    }
    let unlocking =
        params.mutual_redeem_unlocking_bytecode(&SIGNATURE_PLACEHOLDER, &SIGNATURE_PLACEHOLDER);
    let tx = Transaction {
        version: 2,
        inputs: vec![TxInput {
            prev_txid: parse_txid(&coin.txid)?,
            prev_vout: coin.vout,
            unlocking_bytecode: unlocking,
            sequence: SEQUENCE_FINAL,
        }],
        outputs: vec![
            TxOutput::new(short_sats, params.short_locking_bytecode.clone())?,
            TxOutput::new(long_sats, params.long_locking_bytecode.clone())?,
        ],
        locktime: 0,
    };
    let min_fee = tx.encode().len() as i128;
    let surplus = i128::from(coin.assets.satoshis) - i128::from(short_sats) - i128::from(long_sats);
    if surplus < min_fee {
        bail!("Mutual close leaves only {surplus} sats for fee (need at least {min_fee}).");
    }
    Ok(crate::offer::Unsigned {
        transaction: tx,
        sources: vec![TxOutput::new(
            coin.assets.satoshis,
            params.locking_bytecode(),
        )?],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::anyhedge::tests::key;

    const MAINNET_REAL_HEX: &str = "dbc02e6b00006400cc02000086480000a4480000a2b12e6b0000";

    fn sample_feed() -> (FeedConfig, FeedUtxo) {
        let publisher = key(1);
        let cfg = FeedConfig::new(&"11".repeat(32), &publisher.public_key_hex()).unwrap();
        let utxo = FeedUtxo {
            txid: "22".repeat(32),
            vout: 0,
            satoshis: 1_000,
            commitment: DelphiCommitment::new(1_800_000_000, 100, 1, 20_000, 1_799_999_900),
            token_amount: 0,
        };
        (cfg, utxo)
    }

    fn sample_terms(duration: i64) -> NewDelphiContract {
        let short = key(2);
        let long = key(3);
        NewDelphiContract {
            mode: Mode::Hedge,
            short_payout_address: locking_bytecode_to_address(
                Network::Chipnet.prefix(),
                &short.p2pkh_locking_bytecode(),
            )
            .unwrap(),
            long_payout_address: locking_bytecode_to_address(
                Network::Chipnet.prefix(),
                &long.p2pkh_locking_bytecode(),
            )
            .unwrap(),
            short_public_key: short.public_key_hex(),
            long_public_key: long.public_key_hex(),
            enable_mutual_redemption: true,
            nominal_units: 10.0,
            duration_seconds: duration,
            low_multiplier: 0.75,
            high_multiplier: 1.5,
        }
    }

    #[test]
    fn commitment_matches_live_mainnet_delphi_vector() {
        let raw = hex::decode(MAINNET_REAL_HEX).unwrap();
        let decoded = DelphiCommitment::decode(&raw).unwrap();
        assert_eq!(decoded.timestamp, 1_798_226_139);
        assert_eq!(decoded.fee_word, 100);
        assert_eq!(decoded.fee_sats(), 10_000);
        assert_eq!(decoded.sequence, 716);
        assert_eq!(decoded.price_cents, 18_566);
        assert_eq!(decoded.price_usd(), 185.66);
        assert_eq!(decoded.reserved, 18_596);
        assert_eq!(hex::encode(decoded.encode()), MAINNET_REAL_HEX);
        assert!(DelphiCommitment::decode(&raw[..25]).is_none());
        assert!(DelphiCommitment::decode(&[raw.as_slice(), &[0]].concat()).is_none());
    }

    #[test]
    fn mainnet_is_refused() {
        let (feed, utxo) = sample_feed();
        assert!(require_chipnet(Network::Mainnet).is_err());
        assert!(feed.address(Network::Mainnet).is_err());
        assert!(create_delphi_contract(
            &sample_terms(3600),
            &feed,
            &utxo.commitment,
            Network::Mainnet,
            0
        )
        .is_err());
    }

    #[test]
    fn readiness_enforces_exact_window_and_fallback_boundaries() {
        let (feed, utxo) = sample_feed();
        let contract = create_delphi_contract(
            &sample_terms(7_200),
            &feed,
            &utxo.commitment,
            Network::Chipnet,
            0,
        )
        .unwrap();
        let params = DelphiParameters::of(&contract).unwrap();
        let start = params.start_timestamp;
        let m = params.maturity_timestamp;
        let w = m + MATURITY_WINDOW_SECONDS;
        let f = m + FALLBACK_DELAY_SECONDS;

        let check = |ts, price, mtp| {
            let c = DelphiCommitment::new(ts, 100, 2, price, mtp);
            evaluate_delphi_settlement(&params, &c, mtp)
        };

        // Before start fails even on liquidation price.
        assert!(!check(start - 1, 10_000, start - 1).can_settle);
        // At start liquidation succeeds.
        assert_eq!(
            check(start, params.low_liquidation_price as u32, start).kind,
            Some(DelphiSettlementKind::Liquidation)
        );
        assert!(!check(start, (params.low_liquidation_price + 1) as u32, start).can_settle);
        assert!(!check(start, (params.high_liquidation_price - 1) as u32, start).can_settle);
        assert_eq!(
            check(start, params.high_liquidation_price as u32, start).kind,
            Some(DelphiSettlementKind::Liquidation)
        );

        // Maturity boundaries (+/- 1s).
        assert!(!check(m - 1, 20_000, m - 1).can_settle);
        assert_eq!(
            check(m, 20_000, m).kind,
            Some(DelphiSettlementKind::Maturity)
        );
        assert_eq!(
            check(w, 20_000, w).kind,
            Some(DelphiSettlementKind::Maturity)
        );
        // Past 1-hour window before 6-hour fallback (BIP113 requires MTP > f).
        assert!(!check(w + 1, 20_000, f - 1).can_settle);
        assert!(!check(w + 1, 20_000, f).can_settle);
        let fb = check(w + 1, 20_000, f + 1);
        assert_eq!(fb.kind, Some(DelphiSettlementKind::MaturityFallback));
        assert_eq!(fb.required_locktime, Some(f as u32));
        // Sentinel price 0 is disabled.
        assert!(!check(m, 0, m).can_settle);
    }

    #[test]
    fn genesis_requires_vout_zero_and_update_advances_seq() {
        let publisher = key(4);
        let initial = DelphiCommitment::new(1_800_000_000, 100, 1, 20_000, 1_799_999_900);
        let wrong_vout = WalletCoin {
            public_key: publisher.public_key_hex(),
            coin: Holding {
                txid: "aa".repeat(32),
                vout: 1,
                assets: Assets {
                    satoshis: 10_000,
                    token: None,
                },
            },
        };
        assert!(build_feed_genesis(
            &wrong_vout,
            &publisher.public_key_hex(),
            &initial,
            &publisher.p2pkh_locking_bytecode()
        )
        .is_err());

        let right_vout = WalletCoin {
            coin: Holding {
                vout: 0,
                ..wrong_vout.coin
            },
            ..wrong_vout
        };
        let (draft, cfg) = build_feed_genesis(
            &right_vout,
            &publisher.public_key_hex(),
            &initial,
            &publisher.p2pkh_locking_bytecode(),
        )
        .unwrap();
        assert_eq!(cfg.category, "aa".repeat(32));
        assert_eq!(
            draft.unsigned.transaction.outputs[0].value,
            DELPHI_MIN_FEED_SATOSHIS as u64
        );

        let utxo = FeedUtxo {
            txid: "bb".repeat(32),
            vout: 0,
            satoshis: 25_000,
            commitment: initial,
            token_amount: 0,
        };
        assert!(build_feed_update(
            &utxo,
            &cfg,
            &initial,
            &[],
            &publisher.p2pkh_locking_bytecode()
        )
        .is_err());
        let next = DelphiCommitment::new(1_800_000_600, 100, 2, 20_100, 1_800_000_500);
        let upd = build_feed_update(&utxo, &cfg, &next, &[], &publisher.p2pkh_locking_bytecode())
            .unwrap();
        assert_eq!(upd.unsigned.transaction.outputs.len(), 2);
        assert_eq!(
            upd.unsigned.transaction.outputs[0].value,
            DELPHI_MIN_FEED_SATOSHIS as u64
        );
    }

    #[test]
    fn batched_settlement_shares_feed_input_and_pairs_outputs() {
        let (feed, utxo) = sample_feed();
        let c1 = create_delphi_contract(
            &sample_terms(3_600),
            &feed,
            &utxo.commitment,
            Network::Chipnet,
            0,
        )
        .unwrap();
        let mut t2 = sample_terms(7_200);
        t2.nominal_units = 12.0;
        let c2 = create_delphi_contract(&t2, &feed, &utxo.commitment, Network::Chipnet, 0).unwrap();
        let settle_comm = DelphiCommitment::new(
            utxo.commitment.timestamp + 3_600,
            100,
            2,
            20_500,
            utxo.commitment.timestamp + 3_500,
        );

        let make_item = |c: &DelphiContract, txid: &str| {
            let params = DelphiParameters::of(c).unwrap();
            let readiness =
                evaluate_delphi_settlement(&params, &settle_comm, settle_comm.median_time);
            DelphiSettlementItem {
                params,
                coin: Holding {
                    txid: txid.repeat(32),
                    vout: 0,
                    assets: Assets {
                        satoshis: c.required_contract_satoshis,
                        token: None,
                    },
                },
                readiness,
            }
        };
        let i1 = make_item(&c1, "33");
        assert!(i1.readiness.can_settle);
        // Second contract is not matured yet.
        let i2_early = make_item(&c2, "44");
        assert!(!i2_early.readiness.can_settle);

        let settle_both = DelphiCommitment::new(
            utxo.commitment.timestamp + 7_200,
            100,
            3,
            14_000,
            utxo.commitment.timestamp + 7_100,
        );
        let feed_now = FeedUtxo {
            commitment: settle_both,
            ..utxo.clone()
        };
        let b1 = DelphiSettlementItem {
            params: DelphiParameters::of(&c1).unwrap(),
            coin: Holding {
                txid: "33".repeat(32),
                vout: 0,
                assets: Assets {
                    satoshis: c1.required_contract_satoshis,
                    token: None,
                },
            },
            readiness: evaluate_delphi_settlement(
                &DelphiParameters::of(&c1).unwrap(),
                &settle_both,
                settle_both.median_time,
            ),
        };
        let b2 = DelphiSettlementItem {
            params: DelphiParameters::of(&c2).unwrap(),
            coin: Holding {
                txid: "44".repeat(32),
                vout: 0,
                assets: Assets {
                    satoshis: c2.required_contract_satoshis,
                    token: None,
                },
            },
            readiness: evaluate_delphi_settlement(
                &DelphiParameters::of(&c2).unwrap(),
                &settle_both,
                settle_both.median_time,
            ),
        };
        let tx = build_delphi_settlement(&feed, &feed_now, &[b1, b2], &[], None).unwrap();
        assert_eq!(tx.inputs.len(), 3);
        assert_eq!(tx.outputs.len(), 6);
        assert_eq!(
            tx.outputs[0].value,
            (feed_now.satoshis + feed_now.commitment.fee_sats()) as u64
        );
    }

    #[test]
    fn fee_rise_needs_external_coin_and_mutual_close_checks_fee() {
        let (feed, utxo) = sample_feed();
        let contract = create_delphi_contract(
            &sample_terms(3_600),
            &feed,
            &utxo.commitment,
            Network::Chipnet,
            0,
        )
        .unwrap();
        let params = DelphiParameters::of(&contract).unwrap();
        let hiked = DelphiCommitment::new(
            utxo.commitment.timestamp + 3_600,
            500,
            2,
            20_000,
            utxo.commitment.timestamp + 3_500,
        );
        let feed_hiked = FeedUtxo {
            commitment: hiked,
            ..utxo
        };
        let item = DelphiSettlementItem {
            params: params.clone(),
            coin: Holding {
                txid: "55".repeat(32),
                vout: 0,
                assets: Assets {
                    satoshis: contract.required_contract_satoshis,
                    token: None,
                },
            },
            readiness: evaluate_delphi_settlement(&params, &hiked, hiked.median_time),
        };
        assert!(build_delphi_settlement(
            &feed,
            &feed_hiked,
            std::slice::from_ref(&item),
            &[],
            None
        )
        .is_err());

        let helper = key(9);
        let draft = build_delphi_settlement_draft(
            &feed,
            &feed_hiked,
            &[item],
            &[WalletCoin {
                public_key: helper.public_key_hex(),
                coin: Holding {
                    txid: "66".repeat(32),
                    vout: 0,
                    assets: Assets {
                        satoshis: 100_000,
                        token: None,
                    },
                },
            }],
            &helper.p2pkh_locking_bytecode(),
        )
        .unwrap();
        assert_eq!(draft.unsigned.transaction.inputs.len(), 3);
        assert_eq!(draft.signers, vec![(2, helper.public_key_hex())]);

        let coin = Holding {
            txid: "77".repeat(32),
            vout: 0,
            assets: Assets {
                satoshis: 50_000,
                token: None,
            },
        };
        assert!(build_delphi_mutual_close(&params, &coin, 25_000, 25_000).is_err());
        assert!(build_delphi_mutual_close(&params, &coin, 24_000, 24_000).is_ok());
    }

    #[test]
    fn rejects_tampered_funding_terms_invalid_keys_and_token_contract_coins() {
        let (feed, utxo) = sample_feed();
        let mut bad_key = sample_terms(3_600);
        bad_key.short_public_key = format!("02{}", "ff".repeat(32));
        assert!(
            create_delphi_contract(&bad_key, &feed, &utxo.commitment, Network::Chipnet, 0).is_err()
        );

        let contract = create_delphi_contract(
            &sample_terms(3_600),
            &feed,
            &utxo.commitment,
            Network::Chipnet,
            0,
        )
        .unwrap();
        let helper = key(9);
        let wallet = vec![WalletCoin {
            public_key: helper.public_key_hex(),
            coin: Holding {
                txid: "88".repeat(32),
                vout: 0,
                assets: Assets {
                    satoshis: 500_000,
                    token: None,
                },
            },
        }];
        let mut bad_sats = contract.clone();
        bad_sats.required_contract_satoshis += 1;
        assert!(
            build_delphi_funding(&bad_sats, &wallet, &helper.p2pkh_locking_bytecode(), "").is_err()
        );
        let mut bad_addr = contract.clone();
        bad_addr.contract_address = "bchtest:pwrong".into();
        assert!(
            build_delphi_funding(&bad_addr, &wallet, &helper.p2pkh_locking_bytecode(), "").is_err()
        );
        let mut bad_fee = contract.clone();
        bad_fee.feed_fee_buffer_satoshis =
            i64::from(DELPHI_MAX_FEE_WORD) * DELPHI_FEE_UNIT_SATS + 1;
        assert!(
            build_delphi_funding(&bad_fee, &wallet, &helper.p2pkh_locking_bytecode(), "").is_err()
        );
        assert!(
            build_delphi_funding(&contract, &wallet, &helper.p2pkh_locking_bytecode(), "").is_ok()
        );

        // evaluate_delphi_settlement does not panic on zero bounds or i64::MAX maturity.
        let mut zero_bounds = DelphiParameters::of(&contract).unwrap();
        zero_bounds.low_liquidation_price = 0;
        zero_bounds.high_liquidation_price = 0;
        assert!(!evaluate_delphi_settlement(&zero_bounds, &utxo.commitment, 0).can_settle);

        let mut max_maturity = DelphiParameters::of(&contract).unwrap();
        max_maturity.maturity_timestamp = i64::MAX;
        let past_comm = DelphiCommitment::new(i64::MAX, 100, 2, 20_000, i64::MAX);
        assert!(!evaluate_delphi_settlement(&max_maturity, &past_comm, i64::MAX).can_settle);

        // build_delphi_settlement_draft rejects token-bearing contract coin and > MAX_INPUTS.
        let params = DelphiParameters::of(&contract).unwrap();
        let hiked = DelphiCommitment::new(
            utxo.commitment.timestamp + 3_600,
            500,
            2,
            20_000,
            utxo.commitment.timestamp + 3_500,
        );
        let feed_hiked = FeedUtxo {
            commitment: hiked,
            ..utxo
        };
        let token_item = DelphiSettlementItem {
            params: params.clone(),
            coin: Holding {
                txid: "55".repeat(32),
                vout: 0,
                assets: Assets {
                    satoshis: contract.required_contract_satoshis,
                    token: Some(crate::tx::TokenAmount {
                        category: "11".repeat(32),
                        amount: 1,
                    }),
                },
            },
            readiness: evaluate_delphi_settlement(&params, &hiked, hiked.median_time),
        };
        assert!(build_delphi_settlement_draft(
            &feed,
            &feed_hiked,
            &[token_item],
            &wallet,
            &helper.p2pkh_locking_bytecode(),
        )
        .is_err());

        let clean_item = DelphiSettlementItem {
            params: params.clone(),
            coin: Holding {
                txid: "55".repeat(32),
                vout: 0,
                assets: Assets {
                    satoshis: contract.required_contract_satoshis,
                    token: None,
                },
            },
            readiness: evaluate_delphi_settlement(&params, &hiked, hiked.median_time),
        };
        let dust_coins: Vec<WalletCoin> = (0..crate::draft::MAX_INPUTS)
            .map(|i| WalletCoin {
                public_key: helper.public_key_hex(),
                coin: Holding {
                    txid: format!("{i:064x}"),
                    vout: 0,
                    assets: Assets {
                        satoshis: 100,
                        token: None,
                    },
                },
            })
            .collect();
        let err = build_delphi_settlement_draft(
            &feed,
            &feed_hiked,
            &[clean_item],
            &dust_coins,
            &helper.p2pkh_locking_bytecode(),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("more than"), "{err}");

        // sign_feed_update signs with publisher key and rejects mismatched key.
        let publisher = key(1);
        let publisher_wallet = vec![WalletCoin {
            public_key: publisher.public_key_hex(),
            coin: Holding {
                txid: "99".repeat(32),
                vout: 0,
                assets: Assets {
                    satoshis: 500_000,
                    token: None,
                },
            },
        }];
        let upd_draft = build_feed_update(
            &feed_hiked,
            &feed,
            &DelphiCommitment::new(hiked.timestamp + 60, 100, 3, 20_100, hiked.median_time + 60),
            &publisher_wallet,
            &publisher.p2pkh_locking_bytecode(),
        )
        .unwrap();
        let next_comm =
            DelphiCommitment::new(hiked.timestamp + 60, 100, 3, 20_100, hiked.median_time + 60);
        assert!(sign_feed_update(upd_draft.clone(), &feed, &next_comm, &helper).is_err());
        let signed_tx = sign_feed_update(upd_draft, &feed, &next_comm, &publisher).unwrap();
        assert!(!signed_tx.inputs[0].unlocking_bytecode.is_empty());
    }
}
