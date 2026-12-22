//! The Bitcoin Cash pieces the bot needs: WIF keys, P2PKH CashAddresses,
//! transaction (de)serialisation, the BIP143-style `SIGHASH_ALL | FORKID`
//! digest, and low-S DER ECDSA signing.
//!
//! Signing uses ECDSA (RustCrypto `k256`), which the BCH VM accepts for P2PKH
//! and the OPTN Hedge server accepts for order and funding-input digests.
//! Oracles sign prices with BCH Schnorr, which is not BIP340, so its check is
//! written out here on top of `k256`.

use k256::ecdsa::signature::hazmat::PrehashSigner;
use k256::ecdsa::{Signature, SigningKey};
use k256::elliptic_curve::bigint::{ArrayEncoding, JacobiSymbol, Odd, U256};
use k256::elliptic_curve::group::Group;
use k256::elliptic_curve::ops::Reduce;
use k256::elliptic_curve::sec1::ToSec1Point;
use k256::elliptic_curve::PrimeField;
use k256::{ProjectivePoint, PublicKey, Scalar};
use ripemd::Ripemd160;
use sha2::{Digest, Sha256};

/// `SIGHASH_ALL | SIGHASH_FORKID`.
pub const SIGHASH_ALL_FORKID: u8 = 0x41;

#[derive(Debug, PartialEq, Eq)]
pub enum BchError {
    Wif(&'static str),
    Tx(&'static str),
    Key,
}

impl std::fmt::Display for BchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BchError::Wif(m) => write!(f, "WIF: {m}"),
            BchError::Tx(m) => write!(f, "transaction: {m}"),
            BchError::Key => write!(f, "invalid private key"),
        }
    }
}

impl std::error::Error for BchError {}

pub fn sha256(data: &[u8]) -> [u8; 32] {
    Sha256::digest(data).into()
}

pub fn hash256(data: &[u8]) -> [u8; 32] {
    sha256(&sha256(data))
}

pub fn hash160(data: &[u8]) -> [u8; 20] {
    Ripemd160::digest(sha256(data)).into()
}

/// The field prime of secp256k1.
const FIELD_PRIME: Odd<U256> =
    Odd::<U256>::from_be_hex("fffffffffffffffffffffffffffffffffffffffffffffffffffffffefffffc2f");

/// Checks a 64-byte BCH Schnorr signature (2019 upgrade) over a 32-byte
/// digest: what `OP_CHECKDATASIG` does with the SHA-256 of a message.
pub fn verify_schnorr(public_key: &[u8; 33], digest: &[u8; 32], signature: &[u8]) -> bool {
    let Ok(signature) = <&[u8; 64]>::try_from(signature) else {
        return false;
    };
    let (r, s) = signature.split_at(32);
    let Ok(key) = PublicKey::from_sec1_bytes(public_key) else {
        return false;
    };
    let Some(s) = <[u8; 32]>::try_from(s)
        .ok()
        .and_then(|bytes| Option::<Scalar>::from(Scalar::from_repr(bytes.into())))
    else {
        return false;
    };
    let challenge = sha256(&[r, public_key, digest].concat());
    let challenge = <Scalar as Reduce<U256>>::reduce(&U256::from_be_byte_array(challenge.into()));
    let nonce = ProjectivePoint::GENERATOR * s - key.to_projective() * challenge;
    if bool::from(nonce.is_identity()) {
        return false;
    }
    let point = nonce.to_affine().to_sec1_point(false);
    let bytes = point.as_bytes(); // 0x04, x, y
    let y = U256::from_be_slice(&bytes[33..65]);
    // Comparing with a reduced x also rejects an r that is not below the prime.
    bytes[1..33] == *r && y.jacobi_symbol_vartime(&FIELD_PRIME) == JacobiSymbol::One
}

// ---------------------------------------------------------------------------
// Keys

/// A compressed-key wallet: the bot's single signing key.
pub struct Key {
    signing: SigningKey,
    /// 33-byte compressed public key.
    pub public_key: [u8; 33],
}

const BASE58_ALPHABET: &[u8; 58] = b"123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";

fn base58_decode(input: &str) -> Result<Vec<u8>, BchError> {
    let mut bytes: Vec<u8> = Vec::new();
    for ch in input.bytes() {
        let digit = BASE58_ALPHABET
            .iter()
            .position(|&c| c == ch)
            .ok_or(BchError::Wif("not base58"))? as u32;
        let mut carry = digit;
        for byte in bytes.iter_mut().rev() {
            carry += u32::from(*byte) * 58;
            *byte = (carry & 0xff) as u8;
            carry >>= 8;
        }
        while carry > 0 {
            bytes.insert(0, (carry & 0xff) as u8);
            carry >>= 8;
        }
    }
    let leading_zeros = input.bytes().take_while(|&c| c == b'1').count();
    let mut out = vec![0u8; leading_zeros];
    out.extend(bytes);
    Ok(out)
}

impl Key {
    /// Decodes a compressed-key WIF (mainnet `0x80` or testnet/chipnet `0xef`).
    pub fn from_wif(wif: &str) -> Result<Key, BchError> {
        let raw = base58_decode(wif.trim())?;
        if raw.len() != 38 {
            return Err(BchError::Wif("expected a compressed-key WIF (38 bytes)"));
        }
        let (body, checksum) = raw.split_at(34);
        if hash256(body)[..4] != *checksum {
            return Err(BchError::Wif("bad checksum"));
        }
        if body[0] != 0x80 && body[0] != 0xef {
            return Err(BchError::Wif("unknown version byte"));
        }
        if body[33] != 0x01 {
            return Err(BchError::Wif("not a compressed-key WIF"));
        }
        Key::from_secret(&body[1..33])
    }

    pub fn from_secret(secret: &[u8]) -> Result<Key, BchError> {
        let signing = SigningKey::from_slice(secret).map_err(|_| BchError::Key)?;
        let point = signing.verifying_key().to_sec1_point(true);
        let public_key: [u8; 33] = point.as_bytes().try_into().map_err(|_| BchError::Key)?;
        Ok(Key {
            signing,
            public_key,
        })
    }

    pub fn public_key_hex(&self) -> String {
        hex::encode(self.public_key)
    }

    /// Low-S DER ECDSA over a 32-byte digest (RFC 6979 nonces).
    pub fn sign_digest_der(&self, digest: &[u8; 32]) -> Vec<u8> {
        let signature: Signature = self
            .signing
            .sign_prehash(digest)
            .expect("a 32-byte prehash always signs");
        let signature = signature.normalize_s();
        signature.to_der().as_bytes().to_vec()
    }

    pub fn p2pkh_locking_bytecode(&self) -> Vec<u8> {
        p2pkh_locking_bytecode(&hash160(&self.public_key))
    }
}

pub fn p2pkh_locking_bytecode(pubkey_hash: &[u8; 20]) -> Vec<u8> {
    let mut script = Vec::with_capacity(25);
    script.extend_from_slice(&[0x76, 0xa9, 0x14]);
    script.extend_from_slice(pubkey_hash);
    script.extend_from_slice(&[0x88, 0xac]);
    script
}

// ---------------------------------------------------------------------------
// CashAddress (P2PKH only)

const CHARSET: &[u8; 32] = b"qpzry9x8gf2tvdw0s3jn54khce6mua7l";

fn polymod(values: &[u8]) -> u64 {
    const GENERATORS: [u64; 5] = [
        0x98_f2bc_8e61,
        0x79_b76d_99e2,
        0xf3_3e5f_b3c4,
        0xae_2eab_e2a8,
        0x1e_4f43_e470,
    ];
    let mut c: u64 = 1;
    for &d in values {
        let c0 = (c >> 35) as u8;
        c = ((c & 0x07_ffff_ffff) << 5) ^ u64::from(d);
        for (i, g) in GENERATORS.iter().enumerate() {
            if c0 & (1 << i) != 0 {
                c ^= g;
            }
        }
    }
    c ^ 1
}

fn to_5bit(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut acc: u32 = 0;
    let mut bits = 0;
    for &byte in data {
        acc = (acc << 8) | u32::from(byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(((acc >> bits) & 31) as u8);
        }
    }
    if bits > 0 {
        out.push(((acc << (5 - bits)) & 31) as u8);
    }
    out
}

/// P2PKH CashAddress with prefix (`bitcoincash` or `bchtest`).
pub fn p2pkh_cash_address(prefix: &str, pubkey_hash: &[u8; 20]) -> String {
    let mut payload = vec![0x00u8]; // version: P2PKH, 160-bit hash
    payload.extend_from_slice(pubkey_hash);
    let data = to_5bit(&payload);
    let mut checksum_input: Vec<u8> = prefix.bytes().map(|b| b & 0x1f).collect();
    checksum_input.push(0);
    checksum_input.extend_from_slice(&data);
    checksum_input.extend_from_slice(&[0; 8]);
    let checksum = polymod(&checksum_input);
    let mut address = format!("{prefix}:");
    for &d in &data {
        address.push(CHARSET[d as usize] as char);
    }
    for i in 0..8 {
        address.push(CHARSET[((checksum >> (5 * (7 - i))) & 31) as usize] as char);
    }
    address
}

// ---------------------------------------------------------------------------
// Transactions

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TxInput {
    /// Previous txid in display (big-endian hex) order.
    pub prev_txid: [u8; 32],
    pub prev_vout: u32,
    pub unlocking_bytecode: Vec<u8>,
    pub sequence: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TxOutput {
    pub value: u64,
    /// The whole locking field, including any CashTokens prefix.
    pub locking_field: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transaction {
    pub version: u32,
    pub inputs: Vec<TxInput>,
    pub outputs: Vec<TxOutput>,
    pub locktime: u32,
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], BchError> {
        let end = self
            .pos
            .checked_add(n)
            .ok_or(BchError::Tx("length overflow"))?;
        let slice = self
            .data
            .get(self.pos..end)
            .ok_or(BchError::Tx("truncated"))?;
        self.pos = end;
        Ok(slice)
    }
    fn u32(&mut self) -> Result<u32, BchError> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn u64(&mut self) -> Result<u64, BchError> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn varint(&mut self) -> Result<u64, BchError> {
        let first = self.take(1)?[0];
        Ok(match first {
            0xfd => u64::from(u16::from_le_bytes(self.take(2)?.try_into().unwrap())),
            0xfe => u64::from(self.u32()?),
            0xff => self.u64()?,
            n => u64::from(n),
        })
    }
    fn var_bytes(&mut self) -> Result<Vec<u8>, BchError> {
        let len = usize::try_from(self.varint()?).map_err(|_| BchError::Tx("length overflow"))?;
        if len > self.data.len() {
            return Err(BchError::Tx("truncated"));
        }
        Ok(self.take(len)?.to_vec())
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

impl Transaction {
    pub fn decode(bytes: &[u8]) -> Result<Transaction, BchError> {
        let mut r = Reader {
            data: bytes,
            pos: 0,
        };
        let version = r.u32()?;
        let input_count = r.varint()?;
        if input_count > 10_000 {
            return Err(BchError::Tx("too many inputs"));
        }
        let mut inputs = Vec::new();
        for _ in 0..input_count {
            let mut prev_txid: [u8; 32] = r.take(32)?.try_into().unwrap();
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
            return Err(BchError::Tx("too many outputs"));
        }
        let mut outputs = Vec::new();
        for _ in 0..output_count {
            outputs.push(TxOutput {
                value: r.u64()?,
                locking_field: r.var_bytes()?,
            });
        }
        let locktime = r.u32()?;
        if r.pos != bytes.len() {
            return Err(BchError::Tx("trailing bytes"));
        }
        Ok(Transaction {
            version,
            inputs,
            outputs,
            locktime,
        })
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&self.version.to_le_bytes());
        write_varint(&mut out, self.inputs.len() as u64);
        for input in &self.inputs {
            let mut txid = input.prev_txid;
            txid.reverse();
            out.extend_from_slice(&txid);
            out.extend_from_slice(&input.prev_vout.to_le_bytes());
            write_var_bytes(&mut out, &input.unlocking_bytecode);
            out.extend_from_slice(&input.sequence.to_le_bytes());
        }
        write_varint(&mut out, self.outputs.len() as u64);
        for output in &self.outputs {
            out.extend_from_slice(&output.value.to_le_bytes());
            write_var_bytes(&mut out, &output.locking_field);
        }
        out.extend_from_slice(&self.locktime.to_le_bytes());
        out
    }

    /// `SIGHASH_ALL | FORKID` digest for spending a plain (token-free) coin.
    pub fn sighash_all_forkid(
        &self,
        input_index: usize,
        prev_locking_bytecode: &[u8],
        prev_value: u64,
    ) -> Result<[u8; 32], BchError> {
        let input = self
            .inputs
            .get(input_index)
            .ok_or(BchError::Tx("no such input"))?;
        let mut prevouts = Vec::with_capacity(self.inputs.len() * 36);
        let mut sequences = Vec::with_capacity(self.inputs.len() * 4);
        for i in &self.inputs {
            let mut txid = i.prev_txid;
            txid.reverse();
            prevouts.extend_from_slice(&txid);
            prevouts.extend_from_slice(&i.prev_vout.to_le_bytes());
            sequences.extend_from_slice(&i.sequence.to_le_bytes());
        }
        let mut outputs = Vec::new();
        for o in &self.outputs {
            outputs.extend_from_slice(&o.value.to_le_bytes());
            write_var_bytes(&mut outputs, &o.locking_field);
        }
        let mut preimage = Vec::with_capacity(256);
        preimage.extend_from_slice(&self.version.to_le_bytes());
        preimage.extend_from_slice(&hash256(&prevouts));
        preimage.extend_from_slice(&hash256(&sequences));
        let mut txid = input.prev_txid;
        txid.reverse();
        preimage.extend_from_slice(&txid);
        preimage.extend_from_slice(&input.prev_vout.to_le_bytes());
        write_var_bytes(&mut preimage, prev_locking_bytecode);
        preimage.extend_from_slice(&prev_value.to_le_bytes());
        preimage.extend_from_slice(&input.sequence.to_le_bytes());
        preimage.extend_from_slice(&hash256(&outputs));
        preimage.extend_from_slice(&self.locktime.to_le_bytes());
        preimage.extend_from_slice(&u32::from(SIGHASH_ALL_FORKID).to_le_bytes());
        Ok(hash256(&preimage))
    }

    /// Signs a P2PKH input locked to `key`: `<DER sig + 0x41> <pubkey>`.
    pub fn sign_p2pkh_input(
        &mut self,
        input_index: usize,
        key: &Key,
        prev_value: u64,
    ) -> Result<(), BchError> {
        let digest =
            self.sighash_all_forkid(input_index, &key.p2pkh_locking_bytecode(), prev_value)?;
        let mut signature = key.sign_digest_der(&digest);
        signature.push(SIGHASH_ALL_FORKID);
        let mut unlocking = Vec::with_capacity(signature.len() + 35);
        unlocking.push(signature.len() as u8);
        unlocking.extend_from_slice(&signature);
        unlocking.push(33);
        unlocking.extend_from_slice(&key.public_key);
        self.inputs[input_index].unlocking_bytecode = unlocking;
        Ok(())
    }
}

/// `"txid:vout"` of an input, as the server writes outpoints.
pub fn outpoint_string(input: &TxInput) -> String {
    format!("{}:{}", hex::encode(input.prev_txid), input.prev_vout)
}
