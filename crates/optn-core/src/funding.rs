// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! The transaction in which two traders fund one contract together. Both sign
//! the whole transaction, each for its own coins.

use crate::address::address_to_locking_bytecode;
use crate::offer::{input_of, Unsigned, P2PKH_INPUT_BYTES};
use crate::tx::{varint_size, Transaction, TxOutput, SEQUENCE_FINAL};
use crate::types::{Contract, FundingInput, FundingSide, Side};
use crate::wallet_connect::sign_request;
use crate::{bail, Error, Result, ANYHEDGE_DUST};
use std::collections::BTreeSet;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FundingPlan {
    pub unsigned: Unsigned,
    /// The first inputs are the short side's.
    pub short_inputs: usize,
}

impl FundingPlan {
    pub fn unsigned_hex(&self) -> String {
        self.unsigned.transaction.encode_hex()
    }

    fn is_input_of(&self, index: usize, side: Side) -> bool {
        (index < self.short_inputs) == (side == Side::Short)
    }
}

pub fn is_p2pkh(locking_bytecode: &[u8]) -> bool {
    matches!(locking_bytecode, [0x76, 0xa9, 0x14, hash @ .., 0x88, 0xac] if hash.len() == 20)
}

/// Inputs in a fixed order, so both sides build the same transaction.
fn sorted_inputs(side: Side, party: &FundingSide) -> Result<Vec<&FundingInput>> {
    if party.inputs.is_empty() {
        bail!("The {} side has no funding inputs.", side.as_str());
    }
    let mut inputs: Vec<&FundingInput> = party.inputs.iter().collect();
    for input in &inputs {
        if input.satoshis <= 0 {
            bail!("Funding input {} has no value.", input.outpoint());
        }
        let locking = hex::decode(&input.locking_bytecode_hex).unwrap_or_default();
        if !is_p2pkh(&locking) {
            bail!("Funding input {} is not a P2PKH output.", input.outpoint());
        }
    }
    inputs.sort_by(|a, b| (&a.txid, a.vout).cmp(&(&b.txid, b.vout)));
    Ok(inputs)
}

/// The change a side gets back, or `None` when it is too small for an output
/// and goes to the miners.
fn change_of(
    side: Side,
    inputs: &[&FundingInput],
    due: i128,
    shared_bytes: i128,
    change_locking: Vec<u8>,
) -> Result<Option<TxOutput>> {
    let held: i128 = inputs.iter().map(|input| i128::from(input.satoshis)).sum();
    let fee = inputs.len() as i128 * P2PKH_INPUT_BYTES + shared_bytes;
    if held < due + fee {
        bail!(
            "Insufficient funds on the {} side: inputs total {held} sats but {} are needed ({due} due + {fee} miner fee); short by {} sats.",
            side.as_str(),
            due + fee,
            due + fee - held
        );
    }
    let mut output = TxOutput::new(0, change_locking)?;
    let change = held - due - fee - output.size();
    // Spending the output later costs a third of its smallest allowed value.
    if change < 3 * (output.size() + P2PKH_INPUT_BYTES) {
        return Ok(None);
    }
    output.value = u64::try_from(change).map_err(|_| Error::new("the change is too large"))?;
    Ok(Some(output))
}

fn fee_output(fee: &crate::types::FeeOutputRecord) -> Result<TxOutput> {
    let Some(address) = &fee.address else {
        bail!("Settlement fee output {} has no address.", fee.id);
    };
    TxOutput::new(fee.satoshis, address_to_locking_bytecode(address)?)
}

/// Builds the unsigned funding transaction: the contract output, the
/// settlement fee outputs, then each side's change. A positive premium is paid
/// by the short side to the long side.
pub fn plan_funding(
    contract: &Contract,
    premium_satoshis: i64,
    short: &FundingSide,
    long: &FundingSide,
) -> Result<FundingPlan> {
    let premium = i128::from(premium_satoshis);
    let fees = contract
        .dev_fee_outputs
        .iter()
        .map(fee_output)
        .collect::<Result<Vec<_>>>()?;
    let short_due = i128::from(contract.short_input_satoshis)
        + fees.iter().map(TxOutput::sats).sum::<i128>()
        + premium;
    let long_due = i128::from(contract.long_input_satoshis)
        + i128::from(contract.miner_cost_in_satoshis)
        + ANYHEDGE_DUST
        - premium;
    if short_due <= 0 || long_due <= 0 {
        bail!("Premium of {premium} sats leaves a side with nothing to fund (short due {short_due}, long due {long_due}).");
    }

    let short_inputs = sorted_inputs(Side::Short, short)?;
    let long_inputs = sorted_inputs(Side::Long, long)?;
    let mut seen = BTreeSet::new();
    for input in short_inputs.iter().chain(&long_inputs) {
        if !seen.insert((&input.txid, input.vout)) {
            bail!(
                "Funding outpoint {} is used more than once.",
                input.outpoint()
            );
        }
    }

    let mut outputs = vec![TxOutput::new(
        contract.output_satoshis(),
        address_to_locking_bytecode(&contract.contract_address)?,
    )?];
    outputs.extend(fees);
    // Counts both change outputs, so it can only be too high.
    let shared = 8
        + varint_size(short_inputs.len() + long_inputs.len())
        + varint_size(outputs.len() + 2)
        + outputs.iter().map(TxOutput::size).sum::<i128>();
    let long_shared = shared / 2;
    let short_change = change_of(
        Side::Short,
        &short_inputs,
        short_due,
        shared - long_shared,
        address_to_locking_bytecode(&short.change_address)?,
    )?;
    let long_change = change_of(
        Side::Long,
        &long_inputs,
        long_due,
        long_shared,
        address_to_locking_bytecode(&long.change_address)?,
    )?;
    outputs.extend(short_change);
    outputs.extend(long_change);

    let inputs = short_inputs
        .iter()
        .chain(&long_inputs)
        .map(|input| {
            let locking = hex::decode(&input.locking_bytecode_hex)
                .map_err(|_| Error::new("a locking script is not hex"))?;
            input_of(
                &input.txid,
                input.vout,
                input.satoshis,
                locking,
                Vec::new(),
                SEQUENCE_FINAL,
            )
        })
        .collect::<Result<_>>()?;
    Ok(FundingPlan {
        unsigned: Unsigned::new(inputs, outputs, 0),
        short_inputs: short_inputs.len(),
    })
}

pub fn wallet_request(plan: &FundingPlan, contract: &Contract, side: Side) -> Result<String> {
    let address = &contract.contract_address;
    let short_name: String = address
        .rsplit(':')
        .next()
        .unwrap_or(address)
        .chars()
        .take(12)
        .collect();
    let prompt = format!(
        "Fund OPTN Hedge contract {short_name}… ({} side)",
        side.as_str()
    );
    sign_request(&plan.unsigned, None, &prompt)
}

/// Checks a side's signed copy of the planned transaction: nothing changed,
/// and all of the side's inputs are signed.
pub fn check_signed_side(plan: &FundingPlan, signed_hex: &str, side: Side) -> Result<Transaction> {
    let name = side.as_str();
    let signed = Transaction::decode_hex(signed_hex).map_err(|error| {
        Error::new(format!(
            "The {name}-signed funding transaction does not decode: {error}"
        ))
    })?;
    if signed.stripped() != plan.unsigned.transaction {
        bail!("The {name}-signed funding transaction is not the planned one.");
    }
    for index in 0..signed.inputs.len() {
        if !plan.is_input_of(index, side) {
            continue;
        }
        if signed.inputs[index].unlocking_bytecode.is_empty() {
            bail!("The {name} side left funding input {index} unsigned.");
        }
        signed
            .verify_p2pkh_input(index, &plan.unsigned.sources)
            .map_err(|error| Error::new(format!("The {name} side's funding {error}.")))?;
    }
    Ok(signed)
}

/// Takes each side's signatures for its own inputs and returns the complete transaction.
pub fn merge_signed_funding(
    plan: &FundingPlan,
    contract: &Contract,
    signed_short_hex: &str,
    signed_long_hex: &str,
) -> Result<Transaction> {
    let mut merged = check_signed_side(plan, signed_short_hex, Side::Short)?;
    let long = check_signed_side(plan, signed_long_hex, Side::Long)?;
    for (index, input) in long.inputs.into_iter().enumerate() {
        if plan.is_input_of(index, Side::Long) {
            merged.inputs[index] = input;
        }
    }
    check_funding(&merged, contract)?;
    let (fee, size) = (plan.unsigned.miner_fee(), merged.encode().len() as i128);
    if fee < size {
        bail!("The funding transaction pays {fee} sats in fees for {size} bytes.");
    }
    Ok(merged)
}

/// Checks that a transaction funds `contract`: an output pays its address the
/// exact amount, and every settlement fee output is there. Returns the index of
/// the contract output. Other payments to the address change nothing: anybody
/// can add one, and the contract holds what it needs without them.
pub fn check_funding(transaction: &Transaction, contract: &Contract) -> Result<u32> {
    let locking = address_to_locking_bytecode(&contract.contract_address)?;
    let expected = contract.output_satoshis();
    let outputs = &transaction.outputs;
    let mut paid = (0..outputs.len()).filter(|&index| outputs[index].locking_field == locking);
    let first = paid.clone().next();
    let Some(index) = paid.find(|&index| outputs[index].sats() == expected) else {
        match first {
            Some(index) => bail!(
                "Contract output is {} sats; expected exactly {expected}.",
                outputs[index].value
            ),
            None => bail!("No output pays the contract."),
        }
    };
    let mut used = BTreeSet::from([index]);
    for fee in &contract.dev_fee_outputs {
        let wanted = fee_output(fee)?;
        let Some(paid) = (0..outputs.len()).find(|index| {
            !used.contains(index)
                && outputs[*index].locking_field == wanted.locking_field
                && outputs[*index].value >= wanted.value
        }) else {
            bail!(
                "Missing settlement fee output {} of at least {} sats.",
                fee.id,
                fee.satoshis
            );
        };
        used.insert(paid);
    }
    u32::try_from(index).map_err(|_| Error::new("too many outputs"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::address::p2pkh_address;
    use crate::anyhedge::tests::{funded_contract, key};
    use crate::crypto::{hash160, Key};
    use crate::types::{FeeOutputRecord, Mode};

    fn party(key: &Key, txid: u8, coins: &[i64]) -> FundingSide {
        FundingSide {
            inputs: coins
                .iter()
                .zip(0..)
                .map(|(&satoshis, vout)| FundingInput {
                    txid: hex::encode([txid; 32]),
                    vout,
                    satoshis,
                    locking_bytecode_hex: hex::encode(key.p2pkh_locking_bytecode()),
                })
                .collect(),
            change_address: p2pkh_address("bchtest", &hash160(&key.public_key)),
            submitted_at_ms: 1,
            signed: false,
            signed_transaction_hex: None,
        }
    }

    fn contract_with_fee() -> Contract {
        let mut contract = funded_contract(Mode::Hedge);
        contract.dev_fee_outputs = vec![FeeOutputRecord {
            id: "settlement-fee-1".into(),
            name: String::new(),
            description: String::new(),
            address: Some(p2pkh_address("bchtest", &[9; 20])),
            satoshis: 20_000,
        }];
        contract
    }

    fn sign(plan: &FundingPlan, side: Side, key: &Key) -> String {
        let mut transaction = plan.unsigned.transaction.clone();
        for index in 0..transaction.inputs.len() {
            if plan.is_input_of(index, side) {
                transaction
                    .sign_p2pkh_input(index, key, &plan.unsigned.sources)
                    .unwrap();
            }
        }
        transaction.encode_hex()
    }

    #[test]
    fn both_sides_fund_one_contract() {
        let contract = contract_with_fee();
        let (short, long) = (key(2), key(3));
        let plan = plan_funding(
            &contract,
            -700,
            &party(&short, 0xbb, &[25_000_000, 500_000]),
            &party(&long, 0xaa, &[20_000_000]),
        )
        .unwrap();
        assert_eq!(plan.short_inputs, 2);
        assert_eq!(plan.unsigned.transaction.outputs.len(), 4);
        let signed = [
            sign(&plan, Side::Short, &short),
            sign(&plan, Side::Long, &long),
        ];
        let merged = merge_signed_funding(&plan, &contract, &signed[0], &signed[1]).unwrap();
        assert_eq!(check_funding(&merged, &contract), Ok(0));
        let size = merged.encode().len() as i128;
        assert!((size..size + 12).contains(&plan.unsigned.miner_fee()));
        // The long side pays 700 sats to the short side.
        let paid = |index: usize, held: i128| held - merged.outputs[index].sats();
        let long_due = i128::from(contract.long_input_satoshis + contract.miner_cost_in_satoshis)
            + ANYHEDGE_DUST
            + 700;
        assert!((1..400).contains(&(paid(3, 20_000_000) - long_due)));

        assert!(merge_signed_funding(&plan, &contract, &signed[1], &signed[0]).is_err());
        let wrong_key = sign(&plan, Side::Long, &long);
        let mut changed = Transaction::decode_hex(&wrong_key).unwrap();
        changed.outputs[3].value += 1;
        assert!(check_signed_side(&plan, &changed.encode_hex(), Side::Long).is_err());
        let request = wallet_request(&plan, &contract, Side::Long).unwrap();
        assert!(request.contains("(long side)"));
    }

    #[test]
    fn small_change_goes_to_the_miners_and_missing_sats_are_refused() {
        let contract = contract_with_fee();
        let short = party(&key(2), 0xbb, &[30_000_000]);
        let plan = |satoshis| {
            let long = party(&key(3), 0xaa, &[satoshis]);
            plan_funding(&contract, 0, &short, &long)
        };
        let with_change = plan(20_000_000).unwrap().unsigned.transaction;
        let least = 20_000_000 - with_change.outputs[3].value as i64;
        assert_eq!(
            plan(least + 546).unwrap().unsigned.transaction.outputs[3].value,
            546
        );
        assert_eq!(
            plan(least + 545)
                .unwrap()
                .unsigned
                .transaction
                .outputs
                .len(),
            3
        );
        assert!(plan(least - 34).is_ok());
        assert!(plan(least - 35).is_err());
        let twice = party(&key(3), 0xbb, &[20_000_000]);
        assert!(plan_funding(&contract, 0, &short, &twice).is_err());
    }

    #[test]
    fn funding_must_pay_the_contract_exactly_and_every_fee() {
        let contract = contract_with_fee();
        let plan = plan_funding(
            &contract,
            0,
            &party(&key(2), 0xbb, &[30_000_000]),
            &party(&key(3), 0xaa, &[20_000_000]),
        )
        .unwrap();
        let good = plan.unsigned.transaction;
        assert_eq!(check_funding(&good, &contract), Ok(0));
        for (output, change) in [(0, 1), (0, -1), (1, -1)] {
            let mut bad = good.clone();
            let value = &mut bad.outputs[output].value;
            *value = value.saturating_add_signed(change);
            assert!(check_funding(&bad, &contract).is_err());
        }
        // More money for the same address neither helps nor hurts.
        let mut other = good.outputs[0].clone();
        other.value = 700;
        let mut extra = good.clone();
        extra.outputs.push(other.clone());
        assert_eq!(check_funding(&extra, &contract), Ok(0));
        extra.outputs.swap(0, 4);
        assert_eq!(check_funding(&extra, &contract), Ok(4));
        extra.outputs[4] = other;
        assert!(check_funding(&extra, &contract).is_err());
        extra.outputs.clear();
        assert!(check_funding(&extra, &contract).is_err());
    }
}
