// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.
// Parts are from AnyHedge, under the MIT licence: see the LICENSE files in vendor/anyhedge-contracts
// and vendor/anyhedge-library.

//! AnyHedge v0.12 contracts: creating one from its terms, reading it back, and
//! the payout transaction that settles it.

use crate::address::{address_to_locking_bytecode, locking_bytecode_to_address, Network};
use crate::crypto::parse_public_key;
use crate::economy::{payouts_at_price, PayoutTerms, Payouts};
use crate::fees::{fee_outputs, FeeBasis, FeeConfig, FeeOutput, FEE_DESCRIPTION, FEE_NAME};
use crate::number::round;
use crate::offer::code;
use crate::oracle::{parse_price_message, PriceMessage, SignedPrice};
use crate::script::{
    p2sh32_locking_bytecode, push_data, push_number, read_pushes, read_vm_number, OP_1,
};
use crate::terms::Terms;
use crate::tx::{parse_txid, Transaction, TxInput, TxOutput};
use crate::types::{
    other_side, Contract, ContractStatus, FeeOutputRecord, Mode, SettlementEvaluation,
    SettlementReason, Side,
};
use crate::{bail, Error, Result, ANYHEDGE_DUST, SATS_PER_BCH};
use serde_json::{json, Value};

/// AnyHedge v0.12 bytecode without its arguments, written by `contracts/build.mjs`.
pub(crate) const ANYHEDGE_CODE_HEX: &str = include_str!("anyhedge_v012.hex");
/// Most a contract may hold: 100,000 BCH.
const MAX_CONTRACT_SATS: i128 = 100_000 * SATS_PER_BCH;
/// Highest price an oracle can sign.
const MAX_PRICE: i128 = i32::MAX as i128;
/// Payouts must be exact to 0.2% at the highest price.
const MIN_DIVISION_STEPS: f64 = 500.0;
const PAYOUT_SEQUENCE: u32 = 0xffff_fffe;

/// The arguments of the contract script.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Parameters {
    pub start_timestamp: i64,
    pub maturity_timestamp: i64,
    pub low_liquidation_price: i64,
    pub high_liquidation_price: i64,
    pub payout_sats: i64,
    pub nominal_units_x_sats: i64,
    pub sats_at_high: i64,
    pub oracle_public_key: [u8; 33],
    pub short_locking_bytecode: Vec<u8>,
    pub long_locking_bytecode: Vec<u8>,
    pub enable_mutual_redemption: bool,
    pub short_public_key: [u8; 33],
    pub long_public_key: [u8; 33],
}

fn to_i64(value: i128) -> Result<i64> {
    i64::try_from(value).map_err(|_| Error::new(format!("{value} is out of range for a contract.")))
}

/// The key a side closes early with. It may be no point on the curve: whoever
/// fills an on-chain offer can put any 33 bytes here, and the contract has to
/// be settled all the same.
fn closing_key(text: &str) -> Result<[u8; 33]> {
    let bytes = hex::decode(text.trim()).ok();
    let key = bytes.and_then(|bytes| bytes.try_into().ok());
    key.ok_or_else(|| Error::new(format!("Not a 33-byte public key: {text}")))
}

impl Parameters {
    /// Rebuilds the arguments from a contract record.
    pub fn of(contract: &Contract) -> Result<Parameters> {
        Ok(Parameters {
            start_timestamp: contract.start_timestamp,
            maturity_timestamp: contract.maturity_timestamp,
            low_liquidation_price: contract.low_liquidation_price,
            high_liquidation_price: contract.high_liquidation_price,
            payout_sats: contract.payout_sats,
            nominal_units_x_sats: contract.nominal_units_x_sats_per_bch,
            sats_at_high: contract.sats_for_nominal_units_at_high_liquidation,
            oracle_public_key: parse_public_key(&contract.oracle_public_key)?,
            short_locking_bytecode: address_to_locking_bytecode(&contract.short_payout_address)?,
            long_locking_bytecode: address_to_locking_bytecode(&contract.long_payout_address)?,
            enable_mutual_redemption: contract.enable_mutual_redemption,
            short_public_key: closing_key(&contract.short_mutual_redeem_public_key)?,
            long_public_key: closing_key(&contract.long_mutual_redeem_public_key)?,
        })
    }

    pub fn redeem_script(&self) -> Vec<u8> {
        let mut script = self.arguments();
        script.extend(code(ANYHEDGE_CODE_HEX));
        script
    }

    /// The first part of the redeem script. The rest is the same in every contract.
    pub fn arguments(&self) -> Vec<u8> {
        let mut script = Vec::with_capacity(400);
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
        push_data(&mut script, &self.oracle_public_key);
        push_data(&mut script, &self.long_locking_bytecode);
        push_data(&mut script, &self.short_locking_bytecode);
        push_number(&mut script, self.enable_mutual_redemption.into());
        push_data(&mut script, &self.long_public_key);
        push_data(&mut script, &self.short_public_key);
        script
    }

    /// Reads what [`Parameters::arguments`] wrote. Zeros can follow it.
    pub fn from_arguments(bytes: &[u8]) -> Result<Parameters> {
        let items = read_pushes(bytes)?;
        let [maturity, start, high, low, payout, at_high, nominal, oracle, long, short, mutual, long_key, short_key, rest @ ..] =
            items.as_slice()
        else {
            bail!("A contract has 13 arguments, not {}.", items.len());
        };
        if !rest.iter().all(Vec::is_empty) {
            bail!("Something follows the arguments of the contract.");
        }
        let number = |item: &[u8]| to_i64(read_vm_number(item)?);
        let key = |item: &Vec<u8>| {
            let key = item.as_slice().try_into();
            key.map_err(|_| Error::new("A public key of the contract does not have 33 bytes."))
        };
        Ok(Parameters {
            start_timestamp: number(start)?,
            maturity_timestamp: number(maturity)?,
            low_liquidation_price: number(low)?,
            high_liquidation_price: number(high)?,
            payout_sats: number(payout)?,
            nominal_units_x_sats: number(nominal)?,
            sats_at_high: number(at_high)?,
            oracle_public_key: key(oracle)?,
            short_locking_bytecode: short.clone(),
            long_locking_bytecode: long.clone(),
            enable_mutual_redemption: number(mutual)? != 0,
            short_public_key: key(short_key)?,
            long_public_key: key(long_key)?,
        })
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

    /// Miner fee the contract carries for its payout transaction, at 1 sat per byte.
    pub(crate) fn payout_miner_fee(&self) -> i128 {
        let blank = SignedPrice {
            message_hex: hex::encode([0u8; 16]),
            signature_hex: hex::encode([0u8; 64]),
        };
        let payout = self.payout_transaction([0; 32], 0, &blank, &blank, Payouts::default());
        payout.map_or(0, |transaction| transaction.encode().len() as i128)
    }

    fn payout_transaction(
        &self,
        funding_txid: [u8; 32],
        funding_output: u32,
        settlement: &SignedPrice,
        previous: &SignedPrice,
        payouts: Payouts,
    ) -> Result<Transaction> {
        let bytes = |text: &str| {
            hex::decode(text).map_err(|_| Error::new("an oracle message or signature is not hex"))
        };
        let mut unlocking = Vec::new();
        push_data(&mut unlocking, &bytes(&previous.signature_hex)?);
        push_data(&mut unlocking, &bytes(&previous.message_hex)?);
        push_data(&mut unlocking, &bytes(&settlement.signature_hex)?);
        push_data(&mut unlocking, &bytes(&settlement.message_hex)?);
        unlocking.push(OP_1);
        push_data(&mut unlocking, &self.redeem_script());
        Ok(Transaction {
            version: 2,
            inputs: vec![TxInput {
                prev_txid: funding_txid,
                prev_vout: funding_output,
                unlocking_bytecode: unlocking,
                sequence: PAYOUT_SEQUENCE,
            }],
            outputs: vec![
                TxOutput::new(payouts.short, self.short_locking_bytecode.clone())?,
                TxOutput::new(payouts.long, self.long_locking_bytecode.clone())?,
            ],
            locktime: 0,
        })
    }

    /// Refuses parameters with which the contract could liquidate at once, pay
    /// out wrongly or not be spendable at some price.
    fn check_safe(&self, start_price: i64) -> Result<()> {
        let terms = self.payout_terms();
        let (low, high) = (terms.low_liquidation_price, terms.high_liquidation_price);
        let start = i128::from(start_price);
        let nominal = terms.nominal_units_x_sats;
        if high <= start {
            bail!("High liquidation price must be greater than start price ({start}) in order to avoid instant liquidation, but got {high}. Reduce short leverage.");
        }
        if high > MAX_PRICE {
            bail!("High liquidation price must be at most {MAX_PRICE}, but got {high}. Increase short leverage.");
        }
        if low < 1 {
            bail!(
                "Low liquidation price must be at least 1 but got {low}. Increase long leverage."
            );
        }
        if low >= start {
            bail!("Low liquidation price must be less than start price ({start}) in order to avoid instant liquidation, but got {low}. Reduce long leverage.");
        }
        if nominal < SATS_PER_BCH {
            bail!("The nominal value must be at least 1 unit.");
        }
        let payout = terms.payout_sats;
        if payout < ANYHEDGE_DUST {
            bail!("Payout satoshis must be at least the dust limit ({ANYHEDGE_DUST}), but got {payout}. Increase the contract value.");
        }
        if payout > MAX_CONTRACT_SATS {
            bail!("Payout satoshis must be at most {MAX_CONTRACT_SATS}, but got {payout}. Reduce the contract value.");
        }
        let (at_high, at_low) = (nominal / high, nominal / low);
        if at_high < 1 || at_high < terms.sats_at_high {
            bail!("The nominal value is too small to pay out safely at the high liquidation price. Increase the contract value.");
        }
        if at_low > MAX_CONTRACT_SATS || payout - at_low + terms.sats_at_high < 0 {
            bail!("The nominal value is too large to pay out safely at the low liquidation price. Reduce the contract value.");
        }
        let steps = nominal as f64 / high as f64;
        if steps < MIN_DIVISION_STEPS {
            bail!("Payouts at the high liquidation price would be off by more than 0.2% ({steps:.1} steps). Increase the contract value.");
        }
        Ok(())
    }
}

/// What two sides agree on before a contract exists.
#[derive(Debug, Clone)]
pub struct NewContract {
    pub offer_id: String,
    pub unit_code: String,
    pub oracle_public_key: String,
    pub attestation_scaling: i64,
    pub mode: Mode,
    pub maker_side: Side,
    pub short_payout_address: String,
    pub long_payout_address: String,
    pub short_public_key: String,
    pub long_public_key: String,
    pub enable_mutual_redemption: bool,
    pub nominal_units: f64,
    pub start: SignedPrice,
    pub maturity_timestamp: i64,
    pub low_multiplier: f64,
    pub high_multiplier: f64,
    pub maker_premium_bps: i64,
    /// Exact premium in sats, positive when the taker pays the maker. Without
    /// it the premium is `maker_premium_bps` of the maker's collateral.
    pub premium_satoshis: Option<i64>,
    pub bch_usd_price: Option<f64>,
}

/// Margin for the funding transaction's miner fee, per side.
const SHORT_FUNDING_MARGIN: i128 = 600;
const LONG_FUNDING_MARGIN: i128 = 300;

/// Compiles a contract from its terms and works out what each side has to fund.
pub fn create_contract(
    terms: &NewContract,
    fee_config: &FeeConfig,
    network: Network,
    now_ms: i64,
) -> Result<Contract> {
    if !terms.start.is_signed_by(&terms.oracle_public_key) {
        bail!("The starting price message is not signed by the oracle.");
    }
    let start = parse_price_message(&terms.start.message_hex)?;
    if terms.maturity_timestamp <= start.timestamp {
        bail!("The contract has to mature after it starts.");
    }
    let is_simple_hedge = terms.mode == Mode::Hedge;
    let start_price = i128::from(start.price);
    let price_at = |multiplier: f64| round(multiplier * start.price as f64) as i128;
    let (low, high) = (
        price_at(terms.low_multiplier),
        price_at(terms.high_multiplier),
    );
    if low < 1 || high < 1 {
        bail!("The liquidation prices must be greater than zero.");
    }
    let nominal = round(terms.nominal_units * SATS_PER_BCH as f64) as i128;
    let sats_at_high = if is_simple_hedge { 0 } else { nominal / high };
    let payout_sats = nominal / low - sats_at_high;
    let short_input = nominal / start_price - sats_at_high;
    let long_input = payout_sats - short_input;

    let parameters = Parameters {
        start_timestamp: start.timestamp,
        maturity_timestamp: terms.maturity_timestamp,
        low_liquidation_price: to_i64(low)?,
        high_liquidation_price: to_i64(high)?,
        payout_sats: to_i64(payout_sats)?,
        nominal_units_x_sats: to_i64(nominal)?,
        sats_at_high: to_i64(sats_at_high)?,
        oracle_public_key: parse_public_key(&terms.oracle_public_key)?,
        short_locking_bytecode: address_to_locking_bytecode(&terms.short_payout_address)?,
        long_locking_bytecode: address_to_locking_bytecode(&terms.long_payout_address)?,
        enable_mutual_redemption: terms.enable_mutual_redemption,
        short_public_key: closing_key(&terms.short_public_key)?,
        long_public_key: closing_key(&terms.long_public_key)?,
    };
    parameters.check_safe(start.price)?;
    let locking = p2sh32_locking_bytecode(&parameters.redeem_script());
    let contract_address = locking_bytecode_to_address(network.prefix(), &locking)?;
    let miner_cost = parameters.payout_miner_fee();

    let fees = fee_outputs(
        fee_config,
        &FeeBasis {
            nominal_units: terms.nominal_units,
            start_price,
            long_input,
            collateral: payout_sats,
            duration_seconds: terms.maturity_timestamp - start.timestamp,
        },
        terms.bch_usd_price,
        &format!("{}:{contract_address}", terms.offer_id),
    );
    let total_fee: i128 = fees.iter().map(|fee| fee.satoshis).sum();

    let maker_collateral = match terms.maker_side {
        Side::Short => short_input,
        Side::Long => long_input,
    };
    let premium = terms.premium_satoshis.map_or(
        maker_collateral * i128::from(terms.maker_premium_bps) / 10_000,
        i128::from,
    );
    let taker_side = other_side(terms.maker_side);
    // The short side also pays the settlement fee, the long side the payout miner fee and the contract's dust.
    let premium_from_short = if taker_side == Side::Short {
        premium
    } else {
        -premium
    };
    let short_required = short_input + total_fee + SHORT_FUNDING_MARGIN + premium_from_short;
    let long_required =
        long_input + miner_cost + ANYHEDGE_DUST + LONG_FUNDING_MARGIN - premium_from_short;
    if short_required < ANYHEDGE_DUST || long_required < ANYHEDGE_DUST {
        bail!(
            "Maker premium of {} bps leaves a side funding below the {ANYHEDGE_DUST}-sat dust limit (short {short_required}, long {long_required}).",
            terms.maker_premium_bps
        );
    }

    let mut contract = Contract {
        contract_address,
        offer_id: terms.offer_id.clone(),
        oracle_public_key: terms.oracle_public_key.clone(),
        unit_code: terms.unit_code.clone(),
        mode: terms.mode,
        maker_side: terms.maker_side,
        taker_side,
        short_payout_address: terms.short_payout_address.clone(),
        long_payout_address: terms.long_payout_address.clone(),
        short_mutual_redeem_public_key: terms.short_public_key.clone(),
        long_mutual_redeem_public_key: terms.long_public_key.clone(),
        enable_mutual_redemption: terms.enable_mutual_redemption,
        is_simple_hedge,
        start_timestamp: start.timestamp,
        maturity_timestamp: terms.maturity_timestamp,
        start_price: start.price,
        human_start_price: start.price as f64 / terms.attestation_scaling as f64,
        low_liquidation_price: parameters.low_liquidation_price,
        high_liquidation_price: parameters.high_liquidation_price,
        nominal_units: terms.nominal_units,
        nominal_units_x_sats_per_bch: parameters.nominal_units_x_sats,
        sats_for_nominal_units_at_high_liquidation: parameters.sats_at_high,
        payout_sats: parameters.payout_sats,
        short_input_satoshis: to_i64(short_input)?,
        long_input_satoshis: to_i64(long_input)?,
        miner_cost_in_satoshis: to_i64(miner_cost)?,
        maker_premium_bps: terms.maker_premium_bps,
        maker_premium_satoshis: to_i64(premium)?,
        short_required_funding_satoshis: to_i64(short_required)?,
        long_required_funding_satoshis: to_i64(long_required)?,
        dev_fee_outputs: fee_records(fees)?,
        total_dev_fee_satoshis: to_i64(total_fee)?,
        starting_oracle_message: terms.start.message_hex.clone(),
        starting_oracle_signature: terms.start.signature_hex.clone(),
        status: ContractStatus::AwaitingFunding,
        created_at: now_ms,
        funding_tx_id: None,
        funding_output_index: None,
        funding_satoshis: None,
        funding_verified_at_ms: None,
        funding_height: None,
        funding_issue: None,
        contract_data_json: None,
        settlement_scan_sequence: None,
        settlement_evaluation: None,
        settlement_tx_id: None,
        settlement_type: None,
        settlement_error: None,
        settled_at_ms: None,
        earlier_settlements: None,
        batch_id: None,
        series_id: None,
        short_order_id: None,
        long_order_id: None,
        premium_bps: None,
        funding_session: None,
        mutual_close: None,
    };
    contract.contract_data_json = Some(contract_data_json(
        &contract,
        &parameters,
        terms.low_multiplier,
        terms.high_multiplier,
    ));
    Ok(contract)
}

/// Rebuilds a contract record from its terms alone, for a server that lost its
/// data. Offer, premium and fee are gone; everything a payout needs is there.
pub fn contract_from_terms(
    terms: &Terms,
    unit_code: &str,
    attestation_scaling: i64,
    network: Network,
    now_ms: i64,
) -> Result<Contract> {
    let p = &terms.parameters;
    let oracle_public_key = hex::encode(p.oracle_public_key);
    if !terms.start.is_signed_by(&oracle_public_key) {
        bail!("The starting price message is not signed by the oracle.");
    }
    let start = parse_price_message(&terms.start.message_hex)?;
    if start.timestamp != p.start_timestamp {
        bail!("The contract did not start on this price.");
    }
    if p.maturity_timestamp <= start.timestamp {
        bail!("The contract has to mature after it starts.");
    }
    if attestation_scaling <= 0 {
        bail!("The attestation scaling must be positive.");
    }
    if p.sats_at_high < 0 {
        bail!("The high-liquidation satoshis must not be negative.");
    }
    p.check_safe(start.price)?;
    let locking = p2sh32_locking_bytecode(&p.redeem_script());
    let contract_address = locking_bytecode_to_address(network.prefix(), &locking)?;
    if contract_address != terms.contract_address {
        bail!("The terms do not match their contract address.");
    }
    let short_payout_address =
        locking_bytecode_to_address(network.prefix(), &p.short_locking_bytecode)?;
    let long_payout_address =
        locking_bytecode_to_address(network.prefix(), &p.long_locking_bytecode)?;

    let start_price = i128::from(start.price);
    let nominal = i128::from(p.nominal_units_x_sats);
    let sats_at_high = i128::from(p.sats_at_high);
    let payout_sats = i128::from(p.payout_sats);
    let short_input = nominal / start_price - sats_at_high;
    let long_input = payout_sats - short_input;
    let miner_cost = p.payout_miner_fee();
    let short_required = short_input + SHORT_FUNDING_MARGIN;
    let long_required = long_input + miner_cost + ANYHEDGE_DUST + LONG_FUNDING_MARGIN;
    let is_simple_hedge = p.sats_at_high == 0;
    let low_multiplier = p.low_liquidation_price as f64 / start.price as f64;
    let high_multiplier = p.high_liquidation_price as f64 / start.price as f64;

    let mut contract = Contract {
        contract_address,
        offer_id: String::new(),
        oracle_public_key,
        unit_code: unit_code.to_string(),
        mode: if is_simple_hedge {
            Mode::Hedge
        } else {
            Mode::Long
        },
        maker_side: Side::Short,
        taker_side: Side::Long,
        short_payout_address,
        long_payout_address,
        short_mutual_redeem_public_key: hex::encode(p.short_public_key),
        long_mutual_redeem_public_key: hex::encode(p.long_public_key),
        enable_mutual_redemption: p.enable_mutual_redemption,
        is_simple_hedge,
        start_timestamp: p.start_timestamp,
        maturity_timestamp: p.maturity_timestamp,
        start_price: start.price,
        human_start_price: start.price as f64 / attestation_scaling as f64,
        low_liquidation_price: p.low_liquidation_price,
        high_liquidation_price: p.high_liquidation_price,
        nominal_units: p.nominal_units_x_sats as f64 / SATS_PER_BCH as f64,
        nominal_units_x_sats_per_bch: p.nominal_units_x_sats,
        sats_for_nominal_units_at_high_liquidation: p.sats_at_high,
        payout_sats: p.payout_sats,
        short_input_satoshis: to_i64(short_input)?,
        long_input_satoshis: to_i64(long_input)?,
        miner_cost_in_satoshis: to_i64(miner_cost)?,
        maker_premium_bps: 0,
        maker_premium_satoshis: 0,
        short_required_funding_satoshis: to_i64(short_required)?,
        long_required_funding_satoshis: to_i64(long_required)?,
        dev_fee_outputs: Vec::new(),
        total_dev_fee_satoshis: 0,
        starting_oracle_message: terms.start.message_hex.clone(),
        starting_oracle_signature: terms.start.signature_hex.clone(),
        status: ContractStatus::AwaitingFunding,
        created_at: now_ms,
        funding_tx_id: None,
        funding_output_index: None,
        funding_satoshis: None,
        funding_verified_at_ms: None,
        funding_height: None,
        funding_issue: None,
        contract_data_json: None,
        settlement_scan_sequence: None,
        settlement_evaluation: None,
        settlement_tx_id: None,
        settlement_type: None,
        settlement_error: None,
        settled_at_ms: None,
        earlier_settlements: None,
        batch_id: None,
        series_id: None,
        short_order_id: None,
        long_order_id: None,
        premium_bps: None,
        funding_session: None,
        mutual_close: None,
    };
    contract.contract_data_json = Some(contract_data_json(
        &contract,
        p,
        low_multiplier,
        high_multiplier,
    ));
    Ok(contract)
}

/// Fee outputs as contract records list them.
pub fn fee_records(fees: impl IntoIterator<Item = FeeOutput>) -> Result<Vec<FeeOutputRecord>> {
    let numbered = fees.into_iter().zip(1..);
    numbered
        .map(|(fee, index)| {
            Ok(FeeOutputRecord {
                id: format!("settlement-fee-{index}"),
                name: FEE_NAME.into(),
                description: FEE_DESCRIPTION.into(),
                address: Some(fee.address),
                satoshis: to_i64(fee.satoshis)?,
            })
        })
        .collect()
}

/// A big integer as the AnyHedge library writes it into JSON.
fn big(value: i64) -> Value {
    json!(format!("<bigint: {value}n>"))
}

/// The contract in the format other AnyHedge software reads.
fn contract_data_json(
    contract: &Contract,
    p: &Parameters,
    low_multiplier: f64,
    high_multiplier: f64,
) -> String {
    let in_oracle_units =
        |sats: i64| sats as f64 / SATS_PER_BCH as f64 * contract.start_price as f64;
    let fees: Vec<Value> = contract
        .dev_fee_outputs
        .iter()
        .map(|fee| {
            json!({
                "address": fee.address,
                "satoshis": big(fee.satoshis),
                "name": fee.name,
                "description": fee.description,
            })
        })
        .collect();
    json!({
        "version": "AnyHedge v0.12",
        "address": contract.contract_address,
        "parameters": {
            "maturityTimestamp": big(p.maturity_timestamp),
            "startTimestamp": big(p.start_timestamp),
            "highLiquidationPrice": big(p.high_liquidation_price),
            "lowLiquidationPrice": big(p.low_liquidation_price),
            "payoutSats": big(p.payout_sats),
            "nominalUnitsXSatsPerBch": big(p.nominal_units_x_sats),
            "satsForNominalUnitsAtHighLiquidation": big(p.sats_at_high),
            "oraclePublicKey": hex::encode(p.oracle_public_key),
            "longLockScript": hex::encode(&p.long_locking_bytecode),
            "shortLockScript": hex::encode(&p.short_locking_bytecode),
            "enableMutualRedemption": big(p.enable_mutual_redemption.into()),
            "longMutualRedeemPublicKey": hex::encode(p.long_public_key),
            "shortMutualRedeemPublicKey": hex::encode(p.short_public_key),
        },
        "metadata": {
            "takerSide": contract.taker_side,
            "makerSide": contract.maker_side,
            "shortPayoutAddress": contract.short_payout_address,
            "longPayoutAddress": contract.long_payout_address,
            "startingOracleMessage": contract.starting_oracle_message,
            "startingOracleSignature": contract.starting_oracle_signature,
            "durationInSeconds": big(p.maturity_timestamp - p.start_timestamp),
            "highLiquidationPriceMultiplier": json_number(high_multiplier),
            "lowLiquidationPriceMultiplier": json_number(low_multiplier),
            "isSimpleHedge": big(contract.is_simple_hedge.into()),
            "startPrice": big(contract.start_price),
            "nominalUnits": json_number(contract.nominal_units),
            "shortInputInOracleUnits": json_number(in_oracle_units(contract.short_input_satoshis)),
            "longInputInOracleUnits": json_number(in_oracle_units(contract.long_input_satoshis)),
            "shortInputInSatoshis": big(contract.short_input_satoshis),
            "longInputInSatoshis": big(contract.long_input_satoshis),
            "minerCostInSatoshis": big(contract.miner_cost_in_satoshis),
        },
        "fundings": [],
        "fees": fees,
    })
    .to_string()
}

fn json_number(value: f64) -> Value {
    crate::number::serialize(&value, serde_json::value::Serializer).unwrap_or(Value::Null)
}

/// Parses a contract JSON document (bare or wrapped in `{ "contract": ... }`)
/// and clears every field that describes funding or settlement so nothing from
/// the file is taken on trust.
pub fn read_untrusted_contract(text: &str, now_ms: i64) -> Result<Contract> {
    let unreadable = |error| Error::new(format!("The contract file is not readable: {error}"));
    let mut json: Value = serde_json::from_str(text).map_err(unreadable)?;
    if let Some(contract) = json.get_mut("contract") {
        json = contract.take();
    }
    let contract: Contract = serde_json::from_value(json).map_err(unreadable)?;
    Ok(Contract {
        status: ContractStatus::AwaitingFunding,
        created_at: now_ms,
        // The funding transaction paid them; the payout does not depend on them.
        dev_fee_outputs: Vec::new(),
        funding_tx_id: None,
        funding_output_index: None,
        funding_satoshis: None,
        funding_verified_at_ms: None,
        funding_height: None,
        funding_issue: None,
        settlement_scan_sequence: None,
        settlement_evaluation: None,
        settlement_tx_id: None,
        settlement_type: None,
        settlement_error: None,
        settled_at_ms: None,
        earlier_settlements: None,
        funding_session: None,
        mutual_close: None,
        ..contract
    })
}

/// The redeem script of a contract record, checked against its address.
pub fn checked_redeem_script(contract: &Contract) -> Result<Vec<u8>> {
    let script = Parameters::of(contract)?.redeem_script();
    if p2sh32_locking_bytecode(&script) != address_to_locking_bytecode(&contract.contract_address)?
    {
        bail!("Compiled contract does not match the stored contract address.");
    }
    Ok(script)
}

/// The coin that funds a contract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContractCoin {
    pub txid: String,
    pub vout: u32,
    pub satoshis: i64,
}

impl ContractCoin {
    pub fn of(contract: &Contract) -> Result<ContractCoin> {
        match (
            &contract.funding_tx_id,
            contract.funding_output_index,
            contract.funding_satoshis,
        ) {
            (Some(txid), Some(vout), Some(satoshis)) => Ok(ContractCoin {
                txid: txid.clone(),
                vout,
                satoshis,
            }),
            _ => bail!("Contract has no verified funding."),
        }
    }
}

// ---------------------------------------------------------------------------
// Settlement

/// The first price message that settles a contract, with the one before it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scan {
    Settles {
        reason: SettlementReason,
        settlement: SignedPrice,
        previous: SignedPrice,
    },
    /// Nothing settles yet; the next scan goes on from this price sequence.
    NothingUpTo(i64),
}

/// Whether the contract accepts `current` as its settlement price when
/// `previous` came right before it.
fn settlement_reason(
    contract: &Contract,
    previous: &PriceMessage,
    current: &PriceMessage,
) -> Option<SettlementReason> {
    if current.price_sequence != previous.price_sequence + 1
        || previous.timestamp >= contract.maturity_timestamp
        || current.timestamp < contract.start_timestamp
    {
        return None;
    }
    if current.timestamp >= contract.maturity_timestamp {
        Some(SettlementReason::Maturation)
    } else if current.price <= contract.low_liquidation_price
        || current.price >= contract.high_liquidation_price
    {
        Some(SettlementReason::Liquidation)
    } else {
        None
    }
}

/// Walks price messages in sequence order from `cursor` on and finds the first
/// one that settles the contract. Stops at the first gap, so a message a relay
/// left out never makes a later one count.
pub fn scan_for_settlement(contract: &Contract, messages: &[SignedPrice], cursor: i64) -> Scan {
    let mut by_sequence = std::collections::BTreeMap::new();
    for signed in messages {
        if let Ok(parsed) = parse_price_message(&signed.message_hex) {
            by_sequence.insert(parsed.price_sequence, (parsed, signed));
        }
    }
    let Some(mut previous) = by_sequence.get(&cursor) else {
        return Scan::NothingUpTo(cursor);
    };
    while let Some(current) = by_sequence.get(&(previous.0.price_sequence + 1)) {
        if let Some(reason) = settlement_reason(contract, &previous.0, &current.0) {
            return Scan::Settles {
                reason,
                settlement: current.1.clone(),
                previous: previous.1.clone(),
            };
        }
        previous = current;
    }
    Scan::NothingUpTo(previous.0.price_sequence)
}

/// A scan result with the payouts the contract will enforce.
pub fn evaluate_settlement(
    contract: &Contract,
    scan: &Scan,
    now_ms: i64,
) -> Result<SettlementEvaluation> {
    let mut evaluation = SettlementEvaluation {
        ready: false,
        reason: SettlementReason::Pending,
        checked_at_ms: now_ms,
        oracle_price_value: None,
        oracle_timestamp: None,
        settlement_message_hex: None,
        settlement_signature_hex: None,
        previous_message_hex: None,
        previous_signature_hex: None,
        short_payout_satoshis: None,
        long_payout_satoshis: None,
    };
    if let Scan::Settles {
        reason,
        settlement,
        previous,
    } = scan
    {
        let price = parse_price_message(&settlement.message_hex)?;
        let payouts = payouts_at_price(&contract.payout_terms(), price.price.into());
        evaluation.ready = true;
        evaluation.reason = *reason;
        evaluation.oracle_price_value = Some(price.price);
        evaluation.oracle_timestamp = Some(price.timestamp);
        evaluation.settlement_message_hex = Some(settlement.message_hex.clone());
        evaluation.settlement_signature_hex = Some(settlement.signature_hex.clone());
        evaluation.previous_message_hex = Some(previous.message_hex.clone());
        evaluation.previous_signature_hex = Some(previous.signature_hex.clone());
        evaluation.short_payout_satoshis = Some(to_i64(payouts.short)?);
        evaluation.long_payout_satoshis = Some(to_i64(payouts.long)?);
    }
    Ok(evaluation)
}

/// The transaction that pays out a funded contract. It needs no key: the
/// oracle's two signatures and the contract decide everything.
pub fn build_settlement(
    contract: &Contract,
    evaluation: &SettlementEvaluation,
) -> Result<Transaction> {
    let signed = |message: &Option<String>, signature: &Option<String>| {
        let (Some(message_hex), Some(signature_hex)) = (message.clone(), signature.clone()) else {
            bail!("Settlement evaluation is missing oracle messages.");
        };
        let signed = SignedPrice {
            message_hex,
            signature_hex,
        };
        if !signed.is_signed_by(&contract.oracle_public_key) {
            bail!("A settlement message is not signed by the oracle.");
        }
        Ok::<_, Error>((parse_price_message(&signed.message_hex)?, signed))
    };
    if !evaluation.ready {
        bail!("Contract is not ready to settle.");
    }
    let settlement = signed(
        &evaluation.settlement_message_hex,
        &evaluation.settlement_signature_hex,
    )?;
    let previous = signed(
        &evaluation.previous_message_hex,
        &evaluation.previous_signature_hex,
    )?;
    if settlement_reason(contract, &previous.0, &settlement.0) != Some(evaluation.reason) {
        bail!("The oracle messages do not settle this contract.");
    }
    checked_redeem_script(contract)?;
    let coin = ContractCoin::of(contract)?;
    let payouts = payouts_at_price(&contract.payout_terms(), settlement.0.price.into());
    let transaction = Parameters::of(contract)?.payout_transaction(
        parse_txid(&coin.txid)?,
        coin.vout,
        &settlement.1,
        &previous.1,
        payouts,
    )?;
    let miner_fee = i128::from(coin.satoshis) - payouts.short - payouts.long;
    if miner_fee < transaction.encode().len() as i128 {
        bail!("The contract holds too little to pay out.");
    }
    Ok(transaction)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::crypto::Key;
    use crate::offer::{hedge_amounts, hedge_redeem_script, OfferShape, Party};
    use crate::oracle::tests::signed_price;

    pub(crate) const START: i64 = 1_800_000_000;

    pub(crate) fn key(byte: u8) -> Key {
        Key::from_secret(&[byte; 32]).unwrap()
    }

    fn address(key: &Key) -> String {
        crate::address::p2pkh_address("bchtest", &crate::crypto::hash160(&key.public_key))
    }

    pub(crate) fn new_contract(mode: Mode, nominal_units: f64) -> NewContract {
        NewContract {
            offer_id: "test".into(),
            unit_code: "USD".into(),
            oracle_public_key: key(1).public_key_hex(),
            attestation_scaling: 100,
            mode,
            maker_side: Side::Short,
            short_payout_address: address(&key(2)),
            long_payout_address: address(&key(3)),
            short_public_key: key(2).public_key_hex(),
            long_public_key: key(3).public_key_hex(),
            enable_mutual_redemption: true,
            nominal_units,
            start: signed_price(&key(1), START, 100, 40_000),
            maturity_timestamp: START + 86_400,
            low_multiplier: 0.75,
            high_multiplier: 10.0,
            maker_premium_bps: 0,
            premium_satoshis: Some(500),
            bch_usd_price: None,
        }
    }

    /// A contract with a coin, starting at 400.00 USD.
    pub(crate) fn funded_contract(mode: Mode) -> Contract {
        let terms = new_contract(mode, 10_000.0);
        let mut contract =
            create_contract(&terms, &FeeConfig::default(), Network::Chipnet, 1).unwrap();
        contract.funding_tx_id = Some(hex::encode([0xcd; 32]));
        contract.funding_output_index = Some(0);
        contract.funding_satoshis = Some(contract.output_satoshis() as i64);
        contract
    }

    #[test]
    fn a_contract_made_here_is_the_one_an_offer_fill_makes() {
        for mode in [Mode::Hedge, Mode::Long] {
            let contract = funded_contract(mode);
            let shape = OfferShape {
                oracle_public_key: contract.oracle_public_key.clone(),
                nominal_units_per_lot: 1_000,
                low_liquidation_bps: 7_500,
                high_liquidation_bps: 100_000,
                is_simple_hedge: mode == Mode::Hedge,
                duration_in_seconds: 86_400,
            };
            let amounts = hedge_amounts(&shape, 40_000, 10);
            let [short, long] =
                [2, 3].map(|byte| Party::from_public_key(&key(byte).public_key_hex()).unwrap());
            let script = hedge_redeem_script(&shape, &amounts, START, &short, &long).unwrap();
            assert_eq!(checked_redeem_script(&contract), Ok(script.clone()));
            assert_eq!(
                contract.miner_cost_in_satoshis as i128,
                crate::offer::PAYOUT_BASE_BYTES + script.len() as i128
            );
            assert_eq!(contract.short_input_satoshis as i128, amounts.short_input);
            assert_eq!(contract.long_input_satoshis as i128, amounts.long_input);
        }
    }

    #[test]
    fn unsafe_terms_are_refused() {
        let create = |change: &dyn Fn(&mut NewContract)| {
            let mut terms = new_contract(Mode::Long, 10_000.0);
            change(&mut terms);
            create_contract(&terms, &FeeConfig::default(), Network::Chipnet, 1)
        };
        assert!(create(&|_| {}).is_ok());
        assert!(create(&|t| t.low_multiplier = 1.0).is_err());
        assert!(create(&|t| t.low_multiplier = 39_999.0 / 40_000.0).is_ok());
        assert!(create(&|t| t.low_multiplier = 0.0).is_err());
        assert!(create(&|t| t.high_multiplier = 1.0).is_err());
        assert!(create(&|t| {
            t.high_multiplier = 40_001.0 / 40_000.0;
            // Enough for the short side to have something to fund.
            (t.nominal_units, t.premium_satoshis) = (40_000.0, None);
        })
        .is_ok());
        assert!(create(&|t| t.nominal_units = 0.9).is_err());
        assert!(create(&|t| t.nominal_units = f64::NAN).is_err());
        assert!(create(&|t| t.nominal_units = 1e12).is_err());
        // 500 steps at the highest price: 2 units over 400,000 per BCH.
        assert!(create(&|t| t.nominal_units = 2.0).is_ok());
        assert!(create(&|t| t.nominal_units = 1.99).is_err());
        assert!(create(&|t| t.maturity_timestamp = START).is_err());
        assert!(create(&|t| t.oracle_public_key = key(4).public_key_hex()).is_err());
        // The taker (long) pays the premium until nothing is left for the short side to fund.
        assert!(create(&|t| t.premium_satoshis = Some(30_000_000)).is_err());
    }

    #[test]
    fn a_scan_finds_the_first_message_that_settles() {
        let contract = funded_contract(Mode::Long);
        let oracle = key(1);
        let price = |minutes: i64, sequence, price| {
            signed_price(&oracle, START + minutes * 60, sequence, price)
        };
        let quiet = vec![
            price(0, 100, 40_000),
            price(1, 101, 30_001),
            price(2, 102, 399_999),
        ];
        assert_eq!(
            scan_for_settlement(&contract, &quiet, 100),
            Scan::NothingUpTo(102)
        );
        assert_eq!(
            scan_for_settlement(&contract, &quiet, 99),
            Scan::NothingUpTo(99)
        );
        let settles = |extra: Vec<SignedPrice>, cursor| {
            let messages: Vec<_> = quiet.iter().cloned().chain(extra).collect();
            match scan_for_settlement(&contract, &messages, cursor) {
                Scan::Settles {
                    reason, settlement, ..
                } => Some((
                    reason,
                    parse_price_message(&settlement.message_hex)
                        .unwrap()
                        .price_sequence,
                )),
                Scan::NothingUpTo(_) => None,
            }
        };
        let liquidated = Some((SettlementReason::Liquidation, 103));
        assert_eq!(settles(vec![price(3, 103, 30_000)], 100), liquidated);
        assert_eq!(settles(vec![price(3, 103, 400_000)], 100), liquidated);
        // A gap hides what comes after it.
        assert_eq!(settles(vec![price(4, 104, 30_000)], 100), None);
        assert_eq!(settles(vec![price(1_439, 103, 40_000)], 100), None);
        let matured = Some((SettlementReason::Maturation, 103));
        assert_eq!(settles(vec![price(1_440, 103, 40_000)], 100), matured);
        // Only the first message at or after maturity counts.
        let late = vec![price(1_440, 103, 40_000), price(1_441, 104, 41_000)];
        assert_eq!(settles(late, 103), None);
    }

    #[test]
    fn a_settlement_pays_what_the_contract_enforces() {
        let contract = funded_contract(Mode::Hedge);
        let oracle = key(1);
        let messages = vec![
            signed_price(&oracle, START + 86_399, 200, 41_000),
            signed_price(&oracle, START + 86_400, 201, 50_000),
        ];
        let scan = scan_for_settlement(&contract, &messages, 200);
        let evaluation = evaluate_settlement(&contract, &scan, 5).unwrap();
        assert_eq!(evaluation.reason, SettlementReason::Maturation);
        let transaction = build_settlement(&contract, &evaluation).unwrap();
        // 100 USD at 500 USD per BCH.
        assert_eq!(transaction.outputs[0].value, 20_000_000);
        let paid: i128 = transaction.outputs.iter().map(TxOutput::sats).sum();
        let left = contract.funding_satoshis.unwrap() as i128 - paid;
        assert_eq!(
            left,
            contract.miner_cost_in_satoshis as i128 + ANYHEDGE_DUST
        );
        assert_eq!(
            transaction.encode().len() as i64,
            contract.miner_cost_in_satoshis
        );

        let mut early = evaluation.clone();
        early.reason = SettlementReason::Liquidation;
        assert!(build_settlement(&contract, &early).is_err());
        let mut forged = evaluation.clone();
        forged.settlement_signature_hex = forged.previous_signature_hex.clone();
        assert!(build_settlement(&contract, &forged).is_err());
        let mut poor = contract.clone();
        poor.funding_satoshis = Some(paid as i64 + contract.miner_cost_in_satoshis - 1);
        assert!(build_settlement(&poor, &evaluation).is_err());
        let mut other = contract;
        other.payout_sats += 1;
        assert!(build_settlement(&other, &evaluation).is_err());
    }

    #[test]
    fn a_contract_rebuilt_from_terms_matches_its_original_for_funding_and_payout() {
        let oracle = key(1);
        for mode in [Mode::Hedge, Mode::Long] {
            let original = funded_contract(mode);
            let terms = crate::terms::Terms::of(&original).unwrap();
            let bytes = terms.to_bytes().unwrap();
            let read = crate::terms::Terms::from_bytes(&bytes, Network::Chipnet).unwrap();
            let mut rebuilt = contract_from_terms(&read, "USD", 100, Network::Chipnet, 42).unwrap();
            assert_eq!(rebuilt.contract_address, original.contract_address);
            assert_eq!(rebuilt.mode, original.mode);
            assert_eq!(rebuilt.is_simple_hedge, original.is_simple_hedge);
            assert_eq!(rebuilt.output_satoshis(), original.output_satoshis());
            assert_eq!(rebuilt.short_input_satoshis, original.short_input_satoshis);
            assert_eq!(rebuilt.long_input_satoshis, original.long_input_satoshis);
            assert_eq!(
                rebuilt.miner_cost_in_satoshis,
                original.miner_cost_in_satoshis
            );
            assert_eq!(rebuilt.status, ContractStatus::AwaitingFunding);
            assert_eq!(rebuilt.created_at, 42);
            assert!(rebuilt.dev_fee_outputs.is_empty());
            assert_eq!(crate::terms::Terms::of(&rebuilt), Ok(read));
            assert_eq!(
                checked_redeem_script(&rebuilt),
                checked_redeem_script(&original)
            );
            assert!(rebuilt.contract_data_json.is_some());

            // Both produce the exact same payout transaction.
            rebuilt.funding_tx_id = original.funding_tx_id.clone();
            rebuilt.funding_output_index = original.funding_output_index;
            rebuilt.funding_satoshis = original.funding_satoshis;
            let messages = vec![
                signed_price(&oracle, START + 86_399, 200, 41_000),
                signed_price(&oracle, START + 86_400, 201, 50_000),
            ];
            let scan_orig = scan_for_settlement(&original, &messages, 200);
            let scan_rebuilt = scan_for_settlement(&rebuilt, &messages, 200);
            let eval_orig = evaluate_settlement(&original, &scan_orig, 5).unwrap();
            let eval_rebuilt = evaluate_settlement(&rebuilt, &scan_rebuilt, 5).unwrap();
            assert_eq!(
                build_settlement(&rebuilt, &eval_rebuilt),
                build_settlement(&original, &eval_orig)
            );
        }

        // Wrong network, wrong address, bad scaling, negative sats_at_high, or unsafe terms fail.
        let terms = crate::terms::Terms::of(&funded_contract(Mode::Hedge)).unwrap();
        assert!(contract_from_terms(&terms, "USD", 100, Network::Mainnet, 1).is_err());
        assert!(contract_from_terms(&terms, "USD", 0, Network::Chipnet, 1).is_err());
        let mut bad = terms.clone();
        bad.parameters.maturity_timestamp = bad.parameters.start_timestamp;
        assert!(contract_from_terms(&bad, "USD", 100, Network::Chipnet, 1).is_err());
        let mut bad = terms.clone();
        bad.parameters.sats_at_high = -1;
        assert!(contract_from_terms(&bad, "USD", 100, Network::Chipnet, 1).is_err());
        let mut bad = terms;
        bad.contract_address = address(&key(2));
        assert!(contract_from_terms(&bad, "USD", 100, Network::Chipnet, 1).is_err());
    }
}
