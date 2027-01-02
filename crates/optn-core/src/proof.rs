// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! Proof of key for wallets that can only sign transactions. The wallet signs a
//! transaction that spends its coins to an `OP_RETURN` committing to a digest,
//! with the change back to its own address. A locktime in the year 2100 with
//! non-final sequences keeps it from being mined; even mined, the value would
//! return to the same address.

use crate::crypto::{hash160, parse_public_key};
use crate::offer::{input_of, Coin, Unsigned, CHANGE_DUST, P2PKH_INPUT_BYTES, P2PKH_OUTPUT_BYTES};
use crate::script::{p2pkh_locking_bytecode, push_data, OP_RETURN};
use crate::tx::{Transaction, TxOutput, SEQUENCE_FINAL};
use crate::{bail, Error, Result};

pub const PROOF_LOCKTIME: u32 = 4_102_444_800;
const PROOF_SEQUENCE: u32 = 0xffff_fffe;
const PROOF_TAG: &[u8] = b"OPTN-HEDGE-PROOF";
/// Starts a signature that carries a proof: `proof:<transaction hex>`.
pub const PROOF_PREFIX: &str = "proof:";
pub const MAX_PROOF_INPUTS: usize = 20;

fn commitment(digest: &[u8; 32]) -> Vec<u8> {
    let mut script = vec![OP_RETURN];
    push_data(&mut script, PROOF_TAG);
    push_data(&mut script, digest);
    script
}

/// The unsigned proof. The first coin must belong to the identity key.
pub fn build_proof(
    coins: &[Coin],
    digest: &[u8; 32],
    change_locking_bytecode: &[u8],
) -> Result<Unsigned> {
    if coins.is_empty() {
        bail!("A proof needs at least one coin.");
    }
    let commitment = TxOutput::new(0, commitment(digest))?;
    let total: i128 = coins.iter().map(|coin| i128::from(coin.satoshis)).sum();
    let bytes =
        10 + coins.len() as i128 * P2PKH_INPUT_BYTES + commitment.size() + P2PKH_OUTPUT_BYTES;
    let mut outputs = vec![commitment];
    if total - bytes >= CHANGE_DUST {
        outputs.push(TxOutput::new(
            total - bytes,
            change_locking_bytecode.to_vec(),
        )?);
    }
    let inputs = coins
        .iter()
        .map(|coin| {
            input_of(
                &coin.txid,
                coin.vout,
                coin.satoshis,
                coin.locking_bytecode.clone(),
                Vec::new(),
                PROOF_SEQUENCE,
            )
        })
        .collect::<Result<_>>()?;
    Ok(Unsigned::new(inputs, outputs, PROOF_LOCKTIME))
}

/// Decodes the transaction of a `proof:` signature.
pub fn decode_proof(proof_hex: &str) -> Result<Transaction> {
    let proof =
        Transaction::decode_hex(proof_hex).map_err(|_| Error::new("proof tx does not decode"))?;
    if !(1..=MAX_PROOF_INPUTS).contains(&proof.inputs.len()) {
        bail!("proof tx must spend 1-{MAX_PROOF_INPUTS} coins");
    }
    Ok(proof)
}

/// Checks a proof against the coins it spends: every input is signed by its
/// owner over the whole transaction, the first coin and the change belong to
/// the identity key, the transaction cannot be mined, and it commits to `digest`.
pub fn check_proof(
    proof: &Transaction,
    digest: &[u8; 32],
    identity_public_key: &str,
    sources: &[TxOutput],
) -> Result<()> {
    let identity = p2pkh_locking_bytecode(&hash160(&parse_public_key(identity_public_key)?));
    if sources.is_empty() || sources.len() != proof.inputs.len() {
        bail!("source outputs do not match inputs");
    }
    if proof.locktime < PROOF_LOCKTIME {
        bail!("proof tx locktime is before 2100-01-01");
    }
    if proof
        .inputs
        .iter()
        .any(|input| input.sequence == SEQUENCE_FINAL)
    {
        bail!("proof tx inputs must have non-final sequence numbers");
    }
    if sources[0].locking_field != identity {
        bail!("the first coin is not locked to the identity key");
    }
    let (first, change) = match proof.outputs.as_slice() {
        [first] => (Some(first), None),
        [first, change] => (Some(first), Some(change)),
        [] => (None, None),
        _ => bail!("proof tx may have at most two outputs"),
    };
    if first.map(|output| &output.locking_field) != Some(&commitment(digest)) {
        bail!("proof tx does not commit to this digest");
    }
    if change.is_some_and(|output| output.locking_field != identity) {
        bail!("proof tx change must go back to the identity key");
    }
    let sum = |outputs: &[TxOutput]| outputs.iter().map(TxOutput::sats).sum::<i128>();
    if sum(&proof.outputs) > sum(sources) {
        bail!("proof tx spends more than its coins hold");
    }
    for index in 0..proof.inputs.len() {
        proof.verify_p2pkh_input(index, sources)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::anyhedge::tests::key;

    const DIGEST: [u8; 32] = [0x5a; 32];

    fn signed(owners: &[u8]) -> (Transaction, Vec<TxOutput>) {
        let coins: Vec<Coin> = owners
            .iter()
            .map(|&owner| Coin {
                txid: hex::encode([owner; 32]),
                vout: 3,
                satoshis: 10_000,
                locking_bytecode: key(owner).p2pkh_locking_bytecode(),
            })
            .collect();
        let unsigned = build_proof(&coins, &DIGEST, &coins[0].locking_bytecode).unwrap();
        let mut transaction = unsigned.transaction;
        for (index, &owner) in owners.iter().enumerate() {
            transaction
                .sign_p2pkh_input(index, &key(owner), &unsigned.sources)
                .unwrap();
        }
        (transaction, unsigned.sources)
    }

    #[test]
    fn a_proof_holds_for_its_key_and_digest_only() {
        let (proof, sources) = signed(&[2, 3]);
        let identity = key(2).public_key_hex();
        assert_eq!(check_proof(&proof, &DIGEST, &identity, &sources), Ok(()));
        assert!(check_proof(&proof, &[0; 32], &identity, &sources).is_err());
        assert!(check_proof(&proof, &DIGEST, &key(3).public_key_hex(), &sources).is_err());
        assert!(check_proof(&proof, &DIGEST, &identity, &sources[..1]).is_err());
        let decoded = decode_proof(&proof.encode_hex()).unwrap();
        assert_eq!(decoded, proof);

        let changes: [fn(&mut Transaction); 5] = [
            |t| t.locktime -= 1,
            |t| t.inputs[1].sequence = SEQUENCE_FINAL,
            |t| t.outputs[1].value += 1,
            |t| t.outputs.clear(),
            |t| t.inputs[1].unlocking_bytecode.clear(),
        ];
        for change in changes {
            let mut changed = proof.clone();
            change(&mut changed);
            assert!(check_proof(&changed, &DIGEST, &identity, &sources).is_err());
        }
    }

    #[test]
    fn a_proof_spends_at_most_twenty_coins() {
        let (proof, _) = signed(&[2; 1]);
        let with_inputs = |count: usize| {
            let mut many = proof.clone();
            many.inputs = vec![proof.inputs[0].clone(); count];
            decode_proof(&many.encode_hex())
        };
        assert!(with_inputs(20).is_ok());
        assert!(with_inputs(21).is_err());
    }
}
