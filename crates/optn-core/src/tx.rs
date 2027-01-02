// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! Transactions: encoding, signing digests, and P2PKH signatures.

use crate::crypto::{hash160, hash256, verify_any, Key};
use crate::number;
use crate::script::{p2pkh_locking_bytecode, push_data, read_pushes};
use crate::{bail, Error, Result};
use serde::{Deserialize, Serialize};

/// `SIGHASH_ALL | SIGHASH_FORKID`: covers every input and output.
pub const SIGHASH_ALL_FORKID: u8 = 0x41;
/// The same with `SIGHASH_UTXOS`, which also covers the coins being spent.
pub const SIGHASH_ALL_UTXOS_FORKID: u8 = 0x61;
pub const SEQUENCE_FINAL: u32 = 0xffff_ffff;

/// First byte of a locking field that carries CashTokens.
pub const TOKEN_PREFIX: u8 = 0xef;
/// Bits of the byte after the token category.
const HAS_AMOUNT: u8 = 0x10;
const HAS_NFT: u8 = 0x20;
const HAS_COMMITMENT: u8 = 0x40;
/// NFT capability bits in the lower nibble.
pub const NFT_CAPABILITY_NONE: u8 = 0x00;
pub const NFT_CAPABILITY_MUTABLE: u8 = 0x01;
pub const NFT_CAPABILITY_MINTING: u8 = 0x02;

/// An NFT carried on an output, optionally alongside fungible tokens of the same category.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NftData {
    /// In display order, like a txid.
    pub category: String,
    /// 0 = immutable, 1 = mutable, 2 = minting.
    pub capability: u8,
    pub commitment_hex: String,
    /// Fungible token amount of the same category (0 when NFT-only).
    #[serde(with = "number::text")]
    pub amount: i64,
}

/// Satoshis, and the fungible tokens that sit on the same output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Assets {
    #[serde(with = "number::text")]
    pub satoshis: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<TokenAmount>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenAmount {
    /// In display order, like a txid.
    pub category: String,
    /// In the token's smallest unit.
    #[serde(with = "number::text")]
    pub amount: i64,
}

impl Assets {
    /// What coins of one kind are compared by: the tokens, or without any the satoshis.
    pub fn amount(&self) -> i64 {
        let tokens = self.token.as_ref().map(|token| token.amount);
        tokens.unwrap_or(self.satoshis)
    }
}

impl TokenAmount {
    /// The category as scripts and transactions carry it.
    pub fn category_bytes(&self) -> Result<[u8; 32]> {
        let mut category = parse_txid(&self.category)
            .map_err(|_| Error::new(format!("Invalid token category \"{}\".", self.category)))?;
        category.reverse();
        Ok(category)
    }
}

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

    /// An output that holds `assets`.
    pub fn holding(assets: &Assets, locking_bytecode: &[u8]) -> Result<TxOutput> {
        let mut field = Vec::new();
        if let Some(token) = &assets.token {
            let amount = u64::try_from(token.amount).unwrap_or_default();
            if amount == 0 {
                bail!("An output cannot hold {} tokens.", token.amount);
            }
            field.push(TOKEN_PREFIX);
            field.extend_from_slice(&token.category_bytes()?);
            field.push(HAS_AMOUNT);
            write_varint(&mut field, amount);
        }
        field.extend_from_slice(locking_bytecode);
        TxOutput::new(assets.satoshis, field)
    }

    const MAX_NFT_COMMITMENT_BYTES: usize = 128;

    /// An output that holds an NFT (and optional fungible tokens of the same category).
    pub fn holding_nft(
        satoshis: impl Into<i128>,
        nft: &NftData,
        locking_bytecode: &[u8],
    ) -> Result<TxOutput> {
        if nft.capability > NFT_CAPABILITY_MINTING {
            bail!("unknown NFT capability {:#04x}", nft.capability);
        }
        let commitment = hex::decode(&nft.commitment_hex)
            .map_err(|_| Error::new("NFT commitment is not hex"))?;
        if commitment.len() > Self::MAX_NFT_COMMITMENT_BYTES {
            bail!(
                "NFT commitment exceeds {} bytes",
                Self::MAX_NFT_COMMITMENT_BYTES
            );
        }
        let mut category = parse_txid(&nft.category)
            .map_err(|_| Error::new(format!("Invalid token category \"{}\".", nft.category)))?;
        category.reverse();
        let mut bits = HAS_NFT | nft.capability;
        if !commitment.is_empty() {
            bits |= HAS_COMMITMENT;
        }
        if nft.amount < 0 {
            bail!("An output cannot hold {} tokens.", nft.amount);
        }
        if nft.amount > 0 {
            bits |= HAS_AMOUNT;
        }
        let mut field = Vec::new();
        field.push(TOKEN_PREFIX);
        field.extend_from_slice(&category);
        field.push(bits);
        if !commitment.is_empty() {
            write_var_bytes(&mut field, &commitment);
        }
        if nft.amount > 0 {
            write_varint(&mut field, nft.amount as u64);
        }
        field.extend_from_slice(locking_bytecode);
        TxOutput::new(satoshis, field)
    }

    /// Reads an output that may hold an NFT, returning `(satoshis, nft, locking_bytecode)`.
    pub fn nft_contents(&self) -> Result<(i64, Option<NftData>, &[u8])> {
        let satoshis =
            i64::try_from(self.value).map_err(|_| Error::new("an output holds too many sats"))?;
        let Some((&TOKEN_PREFIX, rest)) = self.locking_field.split_first() else {
            return Ok((satoshis, None, &self.locking_field));
        };
        let mut reader = Reader { data: rest, pos: 0 };
        let mut category: [u8; 32] = reader.array()?;
        category.reverse();
        let [bits] = reader.array::<1>()?;
        if bits & 0x80 != 0 {
            bail!("unknown token bits {bits:#04x}");
        }
        if bits & HAS_NFT == 0 {
            let (assets, locking) = self.contents()?;
            return Ok((assets.satoshis, None, locking));
        }
        let capability = bits & 0x0f;
        if capability > NFT_CAPABILITY_MINTING {
            bail!("unknown NFT capability {capability:#04x}");
        }
        let commitment = if bits & HAS_COMMITMENT != 0 {
            let bytes = reader.var_bytes()?;
            if bytes.is_empty() {
                bail!("NFT HAS_COMMITMENT flag set with empty commitment");
            }
            if bytes.len() > Self::MAX_NFT_COMMITMENT_BYTES {
                bail!(
                    "NFT commitment exceeds {} bytes",
                    Self::MAX_NFT_COMMITMENT_BYTES
                );
            }
            bytes
        } else {
            Vec::new()
        };
        let amount = if bits & HAS_AMOUNT != 0 {
            match i64::try_from(reader.varint()?).ok().filter(|&n| n > 0) {
                Some(n) => n,
                None => bail!("the output holds an impossible amount of tokens"),
            }
        } else {
            0
        };
        Ok((
            satoshis,
            Some(NftData {
                category: hex::encode(category),
                capability,
                commitment_hex: hex::encode(commitment),
                amount,
            }),
            &rest[reader.pos..],
        ))
    }

    /// What the output holds, and its locking script. Outputs with an NFT are
    /// refused: nothing here deals with them.
    pub fn contents(&self) -> Result<(Assets, &[u8])> {
        let satoshis =
            i64::try_from(self.value).map_err(|_| Error::new("an output holds too many sats"))?;
        let Some((&TOKEN_PREFIX, rest)) = self.locking_field.split_first() else {
            let token = None;
            return Ok((Assets { satoshis, token }, &self.locking_field));
        };
        let mut reader = Reader { data: rest, pos: 0 };
        let mut category: [u8; 32] = reader.array()?;
        category.reverse();
        match reader.array::<1>()? {
            [HAS_AMOUNT] => {}
            [bits] if bits & HAS_NFT != 0 => bail!("the output holds an NFT"),
            [bits] => bail!("unknown token bits {bits:#04x}"),
        }
        let Some(amount) = i64::try_from(reader.varint()?).ok().filter(|&n| n > 0) else {
            bail!("the output holds an impossible amount of tokens");
        };
        let token = Some(TokenAmount {
            category: hex::encode(category),
            amount,
        });
        Ok((Assets { satoshis, token }, &rest[reader.pos..]))
    }

    /// What the output holds besides an NFT, and that NFT if there is one.
    pub fn contents_beside_nft(&self) -> Result<(Assets, Option<NftData>)> {
        let (satoshis, nft, _) = self.nft_contents()?;
        let Some(nft) = nft else {
            return Ok((self.contents()?.0, None));
        };
        let token = (nft.amount > 0).then(|| TokenAmount {
            category: nft.category.clone(),
            amount: nft.amount,
        });
        Ok((Assets { satoshis, token }, Some(nft)))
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

/// Whether the coin has this locking script, with or without tokens on it.
fn is_locked_with(coin: Option<&TxOutput>, locking_bytecode: &[u8]) -> bool {
    let contents = coin.and_then(|coin| coin.contents().ok());
    contents.is_some_and(|(_, locking)| locking == locking_bytecode)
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

    /// Whether a miner made these coins with a block. They spend no other ones.
    pub fn is_coinbase(&self) -> bool {
        self.inputs.len() == 1 && self.inputs[0].prev_txid == [0; 32]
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
        let locking = match source.contents() {
            Ok((_, locking)) => locking,
            Err(_) => source.nft_contents()?.2,
        };
        let token_prefix = &source.locking_field[..source.locking_field.len() - locking.len()];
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
        preimage.extend_from_slice(token_prefix);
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
        if !is_locked_with(sources.get(input_index), &covered) {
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
        if !is_locked_with(sources.get(input_index), &locking) {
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
    fn tokens_round_trip_next_to_the_locking_script() {
        let locking = p2pkh_locking_bytecode(&[7; 20]);
        let mut category = [0xab; 32];
        category[0] = 1;
        let holding = |amount| {
            let token = Some(TokenAmount {
                category: hex::encode(category),
                amount,
            });
            let satoshis = 1_000;
            Assets { satoshis, token }
        };
        for amount in [1, 0xfc, 0xfd, 0xffff, 0x1_0000, 0xffff_ffff, i64::MAX] {
            let output = TxOutput::holding(&holding(amount), &locking).unwrap();
            assert!(output.has_token());
            assert_eq!(output.contents(), Ok((holding(amount), &locking[..])));
        }
        for amount in [0, -1] {
            assert!(TxOutput::holding(&holding(amount), &locking).is_err());
        }
        // The category is written like the txid of an input: last byte first.
        let output = TxOutput::holding(&holding(5), &locking).unwrap();
        assert_eq!(output.locking_field[..3], [0xef, 0xab, 0xab]);
        assert_eq!(output.locking_field[32..35], [1, 0x10, 5]);

        let plain = TxOutput::new(900, locking.clone()).unwrap();
        let (satoshis, token) = (900, None);
        assert_eq!(
            plain.contents(),
            Ok((Assets { satoshis, token }, &locking[..]))
        );
        // An NFT, an unknown bit, no tokens at all, and more than there can be.
        let with = |rest: &[u8]| TxOutput {
            value: 1_000,
            locking_field: [&output.locking_field[..33], rest, &locking].concat(),
        };
        assert!(with(&[0x10, 5]).contents().is_ok());
        for bad in [
            &[0x20][..],
            &[0x30, 5],
            &[0x62, 1, 0xaa],
            &[0x00],
            &[0x90, 5],
            &[0x10, 0],
            &[0x10, 0xff, 0, 0, 0, 0, 0, 0, 0, 0x80],
        ] {
            assert!(with(bad).contents().is_err(), "{bad:02x?}");
        }
        for cut in 1..35 {
            let mut short = output.clone();
            short.locking_field.truncate(cut);
            assert!(short.contents().is_err(), "{cut}");
        }
    }

    #[test]
    fn nft_contents_rejects_malformed_non_nft_and_bad_commitments() {
        let locking = p2pkh_locking_bytecode(&[7; 20]);
        let category = [0xab; 32];
        let with = |rest: &[u8]| TxOutput {
            value: 1_000,
            locking_field: [&[TOKEN_PREFIX], &category[..], rest, &locking].concat(),
        };
        let tx = Transaction {
            version: 2,
            inputs: vec![TxInput {
                prev_txid: [1; 32],
                prev_vout: 0,
                unlocking_bytecode: Vec::new(),
                sequence: SEQUENCE_FINAL,
            }],
            outputs: vec![TxOutput::new(900, locking.clone()).unwrap()],
            locktime: 0,
        };
        for bad in [&[0x00][..], &[0x40], &[0x10, 0]] {
            let out = with(bad);
            assert!(out.nft_contents().is_err(), "{bad:02x?}");
            assert!(
                tx.sighash(0, &locking, &[out], SIGHASH_ALL_FORKID).is_err(),
                "{bad:02x?}"
            );
        }
        // Valid FT-only output still parses cleanly.
        let ft = with(&[0x10, 5]);
        assert_eq!(ft.nft_contents().unwrap(), (1_000, None, &locking[..]));
        // Empty commitment with HAS_COMMITMENT set is rejected.
        assert!(with(&[0x61, 0]).nft_contents().is_err());
        // 128-byte commitment succeeds; 129-byte commitment fails.
        let max_nft = NftData {
            category: hex::encode([0xab; 32]),
            capability: NFT_CAPABILITY_MUTABLE,
            commitment_hex: hex::encode([0x42; 128]),
            amount: 0,
        };
        let out_max = TxOutput::holding_nft(1_000, &max_nft, &locking).unwrap();
        assert_eq!(out_max.nft_contents().unwrap().1, Some(max_nft.clone()));
        let too_long = NftData {
            commitment_hex: hex::encode([0x42; 129]),
            ..max_nft
        };
        assert!(TxOutput::holding_nft(1_000, &too_long, &locking).is_err());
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
