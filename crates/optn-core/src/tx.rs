//! Transactions: encoding, signing digests, and P2PKH signatures.

use crate::crypto::{hash160, hash256, verify_any, Key};
use crate::script::{p2pkh_locking_bytecode, push_data, read_pushes};
use crate::{bail, Error, Result};

/// `SIGHASH_ALL | SIGHASH_FORKID`: covers every input and output.
pub const SIGHASH_ALL_FORKID: u8 = 0x41;
/// The same with `SIGHASH_UTXOS`, which also covers the coins being spent.
pub const SIGHASH_ALL_UTXOS_FORKID: u8 = 0x61;
pub const SEQUENCE_FINAL: u32 = 0xffff_ffff;

/// First byte of a locking field that carries CashTokens.
const TOKEN_PREFIX: u8 = 0xef;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TxInput {
    /// Previous txid in display (big-endian hex) order.
    pub prev_txid: [u8; 32],
    pub prev_vout: u32,
    pub unlocking_bytecode: Vec<u8>,
    pub sequence: u32,
}

impl TxInput {
    /// `"txid:vout"`.
    pub fn outpoint(&self) -> String {
        format!("{}:{}", hex::encode(self.prev_txid), self.prev_vout)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TxOutput {
    pub value: u64,
    /// The whole locking field, including any CashTokens prefix.
    pub locking_field: Vec<u8>,
}

impl TxOutput {
    pub fn new(value: impl Into<i128>, locking_bytecode: Vec<u8>) -> Result<TxOutput> {
        let value = value.into();
        match u64::try_from(value) {
            Ok(value) => Ok(TxOutput {
                value,
                locking_field: locking_bytecode,
            }),
            Err(_) => bail!("an output cannot hold {value} sats"),
        }
    }

    pub fn has_token(&self) -> bool {
        self.locking_field.first() == Some(&TOKEN_PREFIX)
    }

    /// Serialized size.
    pub fn size(&self) -> i128 {
        let length = self.locking_field.len();
        8 + varint_size(length) + length as i128
    }

    pub fn sats(&self) -> i128 {
        i128::from(self.value)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transaction {
    pub version: u32,
    pub inputs: Vec<TxInput>,
    pub outputs: Vec<TxOutput>,
    pub locktime: u32,
}

/// `"txid:vout"` split into its parts.
pub fn parse_outpoint(outpoint: &str) -> Result<([u8; 32], u32)> {
    let parsed = outpoint.split_once(':').and_then(|(txid, vout)| {
        if vout.starts_with('+') {
            return None;
        }
        Some((parse_txid(txid).ok()?, vout.parse().ok()?))
    });
    parsed.ok_or_else(|| Error::new(format!("Invalid outpoint \"{outpoint}\".")))
}

pub fn parse_txid(txid: &str) -> Result<[u8; 32]> {
    let bytes = hex::decode(txid).ok();
    bytes
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or_else(|| Error::new(format!("Invalid transaction id \"{txid}\".")))
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let slice = self
            .pos
            .checked_add(n)
            .and_then(|end| self.data.get(self.pos..end))
            .ok_or_else(|| Error::new("transaction: truncated"))?;
        self.pos += n;
        Ok(slice)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        let mut out = [0u8; N];
        out.copy_from_slice(self.take(N)?);
        Ok(out)
    }

    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.array()?))
    }

    fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.array()?))
    }

    fn varint(&mut self) -> Result<u64> {
        Ok(match self.array::<1>()?[0] {
            0xfd => u64::from(u16::from_le_bytes(self.array()?)),
            0xfe => u64::from(self.u32()?),
            0xff => self.u64()?,
            n => u64::from(n),
        })
    }

    fn var_bytes(&mut self) -> Result<Vec<u8>> {
        let length = usize::try_from(self.varint()?).unwrap_or(usize::MAX);
        Ok(self.take(length)?.to_vec())
    }
}

pub fn varint_size(n: usize) -> i128 {
    match n {
        0..=0xfc => 1,
        0xfd..=0xffff => 3,
        0x1_0000..=0xffff_ffff => 5,
        _ => 9,
    }
}

pub fn write_varint(out: &mut Vec<u8>, n: u64) {
    match n {
        0..=0xfc => out.push(n as u8),
        0xfd..=0xffff => {
            out.push(0xfd);
            out.extend_from_slice(&(n as u16).to_le_bytes());
        }
        0x1_0000..=0xffff_ffff => {
            out.push(0xfe);
            out.extend_from_slice(&(n as u32).to_le_bytes());
        }
        _ => {
            out.push(0xff);
            out.extend_from_slice(&n.to_le_bytes());
        }
    }
}

fn write_var_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    write_varint(out, bytes.len() as u64);
    out.extend_from_slice(bytes);
}

fn write_outpoint(out: &mut Vec<u8>, input: &TxInput) {
    out.extend(input.prev_txid.iter().rev());
    out.extend_from_slice(&input.prev_vout.to_le_bytes());
}

fn write_output(out: &mut Vec<u8>, output: &TxOutput) {
    out.extend_from_slice(&output.value.to_le_bytes());
    write_var_bytes(out, &output.locking_field);
}

impl Transaction {
    pub fn decode(bytes: &[u8]) -> Result<Transaction> {
        let mut r = Reader {
            data: bytes,
            pos: 0,
        };
        let version = r.u32()?;
        let input_count = r.varint()?;
        if input_count > 10_000 {
            bail!("transaction: too many inputs");
        }
        let mut inputs = Vec::new();
        for _ in 0..input_count {
            let mut prev_txid: [u8; 32] = r.array()?;
            prev_txid.reverse();
            inputs.push(TxInput {
                prev_txid,
                prev_vout: r.u32()?,
                unlocking_bytecode: r.var_bytes()?,
                sequence: r.u32()?,
            });
        }
        let output_count = r.varint()?;
        if output_count > 10_000 {
            bail!("transaction: too many outputs");
        }
        let mut outputs = Vec::new();
        for _ in 0..output_count {
            outputs.push(TxOutput {
                value: r.u64()?,
                locking_field: r.var_bytes()?,
            });
        }
        let locktime = r.u32()?;
        let transaction = Transaction {
            version,
            inputs,
            outputs,
            locktime,
        };
        // Also refuses lengths that are not in their shortest form, which nodes refuse too.
        if r.pos != bytes.len() || transaction.encode() != bytes {
            bail!("transaction: not in its standard form");
        }
        Ok(transaction)
    }

    pub fn decode_hex(text: &str) -> Result<Transaction> {
        match hex::decode(text.trim()) {
            Ok(bytes) => Transaction::decode(&bytes),
            Err(_) => bail!("transaction: not hex"),
        }
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&self.version.to_le_bytes());
        write_varint(&mut out, self.inputs.len() as u64);
        for input in &self.inputs {
            write_outpoint(&mut out, input);
            write_var_bytes(&mut out, &input.unlocking_bytecode);
            out.extend_from_slice(&input.sequence.to_le_bytes());
        }
        write_varint(&mut out, self.outputs.len() as u64);
        for output in &self.outputs {
            write_output(&mut out, output);
        }
        out.extend_from_slice(&self.locktime.to_le_bytes());
        out
    }

    pub fn encode_hex(&self) -> String {
        hex::encode(self.encode())
    }

    /// Transaction id in display order.
    pub fn txid(&self) -> String {
        let mut hash = hash256(&self.encode());
        hash.reverse();
        hex::encode(hash)
    }

    /// A copy with every unlocking script removed: what the signers agree on.
    pub fn stripped(&self) -> Transaction {
        let mut stripped = self.clone();
        for input in &mut stripped.inputs {
            input.unlocking_bytecode.clear();
        }
        stripped
    }

    /// The digest a signature of `sighash_type` covers. `covered` is the P2PKH
    /// locking script or the redeem script; `sources` are the coins the inputs
    /// spend, in input order.
    pub fn sighash(
        &self,
        input_index: usize,
        covered: &[u8],
        sources: &[TxOutput],
        sighash_type: u8,
    ) -> Result<[u8; 32]> {
        if !matches!(sighash_type, SIGHASH_ALL_FORKID | SIGHASH_ALL_UTXOS_FORKID) {
            bail!("unsupported signature type {sighash_type:#04x}");
        }
        let (Some(input), Some(source)) = (self.inputs.get(input_index), sources.get(input_index))
        else {
            bail!("transaction: no such input");
        };
        if sources.len() != self.inputs.len() {
            bail!("transaction: the coins do not match the inputs");
        }
        if source.has_token() {
            bail!("coins with tokens are not signed here");
        }
        let (mut prevouts, mut sequences) = (Vec::new(), Vec::new());
        for other in &self.inputs {
            write_outpoint(&mut prevouts, other);
            sequences.extend_from_slice(&other.sequence.to_le_bytes());
        }
        let mut preimage = self.version.to_le_bytes().to_vec();
        preimage.extend_from_slice(&hash256(&prevouts));
        if sighash_type == SIGHASH_ALL_UTXOS_FORKID {
            let mut coins = Vec::new();
            sources
                .iter()
                .for_each(|coin| write_output(&mut coins, coin));
            preimage.extend_from_slice(&hash256(&coins));
        }
        preimage.extend_from_slice(&hash256(&sequences));
        write_outpoint(&mut preimage, input);
        write_var_bytes(&mut preimage, covered);
        preimage.extend_from_slice(&source.value.to_le_bytes());
        preimage.extend_from_slice(&input.sequence.to_le_bytes());
        let mut outputs = Vec::new();
        self.outputs
            .iter()
            .for_each(|output| write_output(&mut outputs, output));
        preimage.extend_from_slice(&hash256(&outputs));
        preimage.extend_from_slice(&self.locktime.to_le_bytes());
        preimage.extend_from_slice(&u32::from(sighash_type).to_le_bytes());
        Ok(hash256(&preimage))
    }

    /// Signs a P2PKH input locked to `key`: `<DER signature> <public key>`.
    pub fn sign_p2pkh_input(
        &mut self,
        input_index: usize,
        key: &Key,
        sources: &[TxOutput],
    ) -> Result<()> {
        let covered = key.p2pkh_locking_bytecode();
        if sources.get(input_index).map(|coin| &coin.locking_field) != Some(&covered) {
            bail!("input {input_index} is not locked to this key");
        }
        let digest = self.sighash(input_index, &covered, sources, SIGHASH_ALL_FORKID)?;
        let mut signature = key.sign_digest_der(&digest);
        signature.push(SIGHASH_ALL_FORKID);
        let unlocking = &mut self.inputs[input_index].unlocking_bytecode;
        unlocking.clear();
        push_data(unlocking, &signature);
        push_data(unlocking, &key.public_key);
        Ok(())
    }

    /// Checks that a P2PKH input carries its owner's signature over the whole
    /// transaction, and returns the owner's public key.
    pub fn verify_p2pkh_input(&self, input_index: usize, sources: &[TxOutput]) -> Result<[u8; 33]> {
        let invalid = |what: &str| Error::new(format!("input {input_index} {what}"));
        let input = self
            .inputs
            .get(input_index)
            .ok_or_else(|| invalid("does not exist"))?;
        let pushes = read_pushes(&input.unlocking_bytecode)
            .map_err(|_| invalid("is not a P2PKH signature"))?;
        let [signature, public_key] = pushes.as_slice() else {
            return Err(invalid("is not a P2PKH signature"));
        };
        let public_key: [u8; 33] = public_key
            .as_slice()
            .try_into()
            .map_err(|_| invalid("is not signed by a compressed key"))?;
        let locking = p2pkh_locking_bytecode(&hash160(&public_key));
        if sources.get(input_index).map(|coin| &coin.locking_field) != Some(&locking) {
            return Err(invalid("is signed by a key that does not own the coin"));
        }
        let (sighash_type, signature) = signature
            .split_last()
            .ok_or_else(|| invalid("is not signed"))?;
        if !matches!(*sighash_type, SIGHASH_ALL_FORKID | SIGHASH_ALL_UTXOS_FORKID) {
            return Err(invalid("is not signed with SIGHASH_ALL"));
        }
        let digest = self.sighash(input_index, &locking, sources, *sighash_type)?;
        if !verify_any(&public_key, &digest, signature) {
            return Err(invalid("has a signature that does not verify"));
        }
        // Nodes only accept the shortest pushes, and a third party could swap in longer ones.
        let mut minimal = Vec::with_capacity(input.unlocking_bytecode.len());
        push_data(&mut minimal, &pushes[0]);
        push_data(&mut minimal, &pushes[1]);
        if minimal != input.unlocking_bytecode {
            return Err(invalid("is not minimally encoded"));
        }
        Ok(public_key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn example() -> (Transaction, Key, Vec<TxOutput>) {
        let key = Key::from_secret(&[5; 32]).unwrap();
        let input = |vout| TxInput {
            prev_txid: [0xab; 32],
            prev_vout: vout,
            unlocking_bytecode: Vec::new(),
            sequence: 0,
        };
        let coin = |value| TxOutput {
            value,
            locking_field: key.p2pkh_locking_bytecode(),
        };
        let transaction = Transaction {
            version: 2,
            inputs: vec![input(0), input(1)],
            outputs: vec![coin(900)],
            locktime: 0,
        };
        let sources = vec![coin(1_000), coin(2_000)];
        (transaction, key, sources)
    }

    #[test]
    fn a_signature_covers_every_output_and_both_kinds_verify() {
        let (mut transaction, key, sources) = example();
        for index in 0..2 {
            transaction.sign_p2pkh_input(index, &key, &sources).unwrap();
            assert_eq!(
                transaction.verify_p2pkh_input(index, &sources),
                Ok(key.public_key)
            );
        }
        let mut changed = transaction.clone();
        changed.outputs[0].value += 1;
        assert!(changed.verify_p2pkh_input(0, &sources).is_err());
        let mut poorer = sources.clone();
        poorer[0].value -= 1;
        assert!(transaction.verify_p2pkh_input(0, &poorer).is_err());

        let locking = key.p2pkh_locking_bytecode();
        let digest = transaction
            .sighash(0, &locking, &sources, SIGHASH_ALL_UTXOS_FORKID)
            .unwrap();
        let mut signature = key.sign_schnorr(&digest).to_vec();
        signature.push(SIGHASH_ALL_UTXOS_FORKID);
        let mut unlocking = Vec::new();
        push_data(&mut unlocking, &signature);
        push_data(&mut unlocking, &key.public_key);
        transaction.inputs[0].unlocking_bytecode = unlocking;
        assert!(transaction.verify_p2pkh_input(0, &sources).is_ok());
        // With SIGHASH_UTXOS the other input's coin is covered too.
        let mut other = sources.clone();
        other[1].value -= 1;
        assert!(transaction.verify_p2pkh_input(0, &other).is_err());
    }

    #[test]
    fn decoding_refuses_anything_but_the_standard_form() {
        let (transaction, ..) = example();
        let bytes = transaction.encode();
        assert_eq!(Transaction::decode(&bytes), Ok(transaction));
        assert!(Transaction::decode(&bytes[..bytes.len() - 1]).is_err());
        assert!(Transaction::decode(&[&bytes[..], &[0]].concat()).is_err());
        // Two inputs written as a 3-byte count.
        let long_count = [&bytes[..4], &[0xfd, 2, 0], &bytes[5..]].concat();
        assert!(Transaction::decode(&long_count).is_err());
    }

    #[test]
    fn outpoints_parse_strictly() {
        let txid = "ab".repeat(32);
        assert_eq!(parse_outpoint(&format!("{txid}:7")), Ok(([0xab; 32], 7)));
        for bad in [
            "",
            "ab:1",
            &txid,
            &format!("{txid}:"),
            &format!("{txid}:+1"),
        ] {
            assert!(parse_outpoint(bad).is_err(), "{bad}");
        }
    }
}
