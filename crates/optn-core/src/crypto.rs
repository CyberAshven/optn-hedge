// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! Hashes, keys and signatures.
//!
//! Oracles and contract signatures use BCH Schnorr (2019 upgrade), which is
//! not BIP340, so it is written out here on top of `k256`. Wallets and bots may
//! also sign with ECDSA. BIP340 is there for Nostr alone.

use crate::script::p2pkh_locking_bytecode;
use crate::{bail, Error, Result};
use k256::ecdsa::signature::hazmat::{PrehashSigner, PrehashVerifier};
use k256::ecdsa::{RecoveryId, Signature, SigningKey, VerifyingKey};
use k256::elliptic_curve::bigint::{ArrayEncoding, JacobiSymbol, Odd, U256};
use k256::elliptic_curve::group::Group;
use k256::elliptic_curve::ops::Reduce;
use k256::elliptic_curve::sec1::ToSec1Point;
use k256::elliptic_curve::PrimeField;
use k256::{schnorr, ProjectivePoint, PublicKey, Scalar};
use ripemd::Ripemd160;
use sha2::{Digest, Sha256};

pub fn sha256(data: &[u8]) -> [u8; 32] {
    Sha256::digest(data).into()
}

pub fn hash256(data: &[u8]) -> [u8; 32] {
    sha256(&sha256(data))
}

pub fn hash160(data: &[u8]) -> [u8; 20] {
    Ripemd160::digest(sha256(data)).into()
}

/// A compressed public key from hex, checked to be a point on the curve.
pub fn parse_public_key(text: &str) -> Result<[u8; 33]> {
    let bytes = hex::decode(text.trim()).ok();
    match bytes.and_then(|bytes| <[u8; 33]>::try_from(bytes).ok()) {
        Some(key) if PublicKey::from_sec1_bytes(&key).is_ok() => Ok(key),
        _ => bail!("Not a compressed public key: {text}"),
    }
}

// ---------------------------------------------------------------------------
// Schnorr

const FIELD_PRIME: Odd<U256> =
    Odd::<U256>::from_be_hex("fffffffffffffffffffffffffffffffffffffffffffffffffffffffefffffc2f");
const GROUP_ORDER: U256 =
    U256::from_be_hex("fffffffffffffffffffffffffffffffebaaedce6af48a03bbfd25e8cd0364141");
/// Separates Schnorr nonces from ECDSA ones made with the same key.
const SCHNORR_NONCE_TAG: &[u8; 16] = b"Schnorr+SHA256  ";

/// The x coordinate, and whether y is a square, as BCH Schnorr needs of a nonce point.
fn nonce_point(point: &ProjectivePoint) -> ([u8; 32], bool) {
    let encoded = point.to_affine().to_sec1_point(false);
    let bytes = encoded.as_bytes(); // 0x04, x, y
    let mut x = [0u8; 32];
    x.copy_from_slice(&bytes[1..33]);
    let y = U256::from_be_slice(&bytes[33..65]);
    (
        x,
        y.jacobi_symbol_vartime(&FIELD_PRIME) == JacobiSymbol::One,
    )
}

fn schnorr_challenge(r: &[u8], public_key: &[u8; 33], digest: &[u8; 32]) -> Scalar {
    let hash = sha256(&[r, public_key, digest].concat());
    <Scalar as Reduce<U256>>::reduce(&U256::from_be_byte_array(hash.into()))
}

/// Checks a 64-byte BCH Schnorr signature over a 32-byte digest: what
/// `OP_CHECKDATASIG` does with the SHA-256 of a message.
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
    let nonce = ProjectivePoint::GENERATOR * s
        - key.to_projective() * schnorr_challenge(r, public_key, digest);
    if bool::from(nonce.is_identity()) {
        return false;
    }
    // Comparing with a reduced x also rejects an r that is not below the prime.
    let (x, y_is_square) = nonce_point(&nonce);
    x == *r && y_is_square
}

/// Checks a BIP340 signature over a 32-byte digest. Such a key is known by the
/// x coordinate of its point alone.
pub fn verify_bip340(x_only_key: &[u8; 32], digest: &[u8; 32], signature: &[u8; 64]) -> bool {
    let (Ok(key), Ok(signature)) = (
        schnorr::VerifyingKey::from_slice(x_only_key),
        schnorr::Signature::from_slice(signature),
    ) else {
        return false;
    };
    key.verify_prehash(digest, &signature).is_ok()
}

// ---------------------------------------------------------------------------
// ECDSA

/// Checks a DER signature with a low S value over a 32-byte digest.
pub fn verify_ecdsa_der(public_key: &[u8; 33], digest: &[u8; 32], signature: &[u8]) -> bool {
    let (Ok(key), Ok(signature)) = (
        VerifyingKey::from_sec1_bytes(public_key),
        Signature::from_der(signature),
    ) else {
        return false;
    };
    signature.normalize_s() == signature && key.verify_prehash(digest, &signature).is_ok()
}

/// Checks what follows a P2PKH coin's signature push without its sighash
/// byte: 64 bytes are Schnorr, anything else DER, as consensus has it.
pub fn verify_any(public_key: &[u8; 33], digest: &[u8; 32], signature: &[u8]) -> bool {
    if signature.len() == 64 {
        verify_schnorr(public_key, digest, signature)
    } else {
        verify_ecdsa_der(public_key, digest, signature)
    }
}

/// The digest wallets sign for a text message.
pub fn signed_message_hash(message: &str) -> [u8; 32] {
    let mut bytes = b"\x18Bitcoin Signed Message:\n".to_vec();
    crate::tx::write_varint(&mut bytes, message.len() as u64);
    bytes.extend_from_slice(message.as_bytes());
    hash256(&bytes)
}

/// The compressed key that made a base64, 65-byte recoverable signature over a text message.
pub fn recover_signed_message_key(message: &str, signature_base64: &str) -> Option<[u8; 33]> {
    let bytes = base64_decode(signature_base64)?;
    let (&header, body) = bytes.split_first()?;
    if bytes.len() != 65 || !(27..=34).contains(&header) {
        return None;
    }
    let signature = Signature::from_slice(body).ok()?;
    let mut id = (header - 27) & 3;
    let normalized = signature.normalize_s();
    if normalized != signature {
        id ^= 1;
    }
    let key = VerifyingKey::recover_from_prehash(
        &signed_message_hash(message),
        &normalized,
        RecoveryId::from_byte(id)?,
    )
    .ok()?;
    key.to_sec1_point(true).as_bytes().try_into().ok()
}

/// Whether `signature` by `public_key` covers a 32-byte digest. Accepted: hex
/// Schnorr or DER low-S ECDSA over the digest (bots), or a base64 signed
/// message of the digest's lowercase hex text (wallets).
pub fn verify_digest_signature(digest: &[u8; 32], public_key_hex: &str, signature: &str) -> bool {
    let signature = signature.trim();
    let Ok(public_key) = parse_public_key(public_key_hex) else {
        return false;
    };
    match hex::decode(signature) {
        Ok(bytes) => (8..=72).contains(&bytes.len()) && verify_any(&public_key, digest, &bytes),
        Err(_) => recover_signed_message_key(&hex::encode(digest), signature) == Some(public_key),
    }
}

fn base64_decode(text: &str) -> Option<Vec<u8>> {
    if text.is_empty() || !text.len().is_multiple_of(4) {
        return None;
    }
    let body = text
        .strip_suffix("==")
        .or(text.strip_suffix('='))
        .unwrap_or(text);
    let mut out = Vec::with_capacity(body.len() * 3 / 4);
    let (mut buffer, mut bits) = (0u32, 0);
    for ch in body.bytes() {
        let value = match ch {
            b'A'..=b'Z' => ch - b'A',
            b'a'..=b'z' => ch - b'a' + 26,
            b'0'..=b'9' => ch - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        buffer = (buffer << 6 | u32::from(value)) & 0xff_ffff;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
        }
    }
    Some(out)
}

// ---------------------------------------------------------------------------
// Private keys

/// A compressed-key wallet: one private key.
#[derive(Clone)]
pub struct Key {
    signing: SigningKey,
    /// 33-byte compressed public key.
    pub public_key: [u8; 33],
}

const BASE58_ALPHABET: &[u8; 58] = b"123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";

fn base58_decode(input: &str) -> Option<Vec<u8>> {
    let mut bytes: Vec<u8> = Vec::new();
    for ch in input.bytes() {
        let mut carry = BASE58_ALPHABET.iter().position(|&c| c == ch)? as u32;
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
    Some(out)
}

fn base58_encode(input: &[u8]) -> String {
    let mut digits: Vec<u8> = Vec::new();
    for &byte in input {
        let mut carry = u32::from(byte);
        for digit in digits.iter_mut().rev() {
            carry += u32::from(*digit) * 256;
            *digit = (carry % 58) as u8;
            carry /= 58;
        }
        while carry > 0 {
            digits.insert(0, (carry % 58) as u8);
            carry /= 58;
        }
    }
    let zeros = input.iter().take_while(|&&byte| byte == 0).map(|_| &0);
    let digits = zeros.chain(&digits);
    let text = digits.map(|&digit| char::from(BASE58_ALPHABET[usize::from(digit)]));
    text.collect()
}

/// The compressed-key WIF of a secret, as wallets take it in.
pub fn wif_of(secret: &[u8; 32], is_mainnet: bool) -> Result<String> {
    Key::from_secret(secret)?;
    let version = if is_mainnet { 0x80 } else { 0xef };
    let mut raw = [&[version][..], secret, &[1]].concat();
    let checksum = hash256(&raw);
    raw.extend(&checksum[..4]);
    Ok(base58_encode(&raw))
}

impl Key {
    /// Decodes a compressed-key WIF (mainnet `0x80` or testnet/chipnet `0xef`).
    pub fn from_wif(wif: &str) -> Result<Key> {
        let Some(raw) = base58_decode(wif.trim()) else {
            bail!("WIF: not base58");
        };
        if raw.len() != 38 {
            bail!("WIF: expected a compressed-key WIF (38 bytes)");
        }
        let (body, checksum) = raw.split_at(34);
        if hash256(body)[..4] != *checksum {
            bail!("WIF: bad checksum");
        }
        if body[0] != 0x80 && body[0] != 0xef {
            bail!("WIF: unknown version byte");
        }
        if body[33] != 0x01 {
            bail!("WIF: not a compressed-key WIF");
        }
        Key::from_secret(&body[1..33])
    }

    pub fn from_secret(secret: &[u8]) -> Result<Key> {
        let invalid = || Error::new("invalid private key");
        let signing = SigningKey::from_slice(secret).map_err(|_| invalid())?;
        let point = signing.verifying_key().to_sec1_point(true);
        let public_key: [u8; 33] = point.as_bytes().try_into().map_err(|_| invalid())?;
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
        signature.normalize_s().to_der().as_bytes().to_vec()
    }

    /// 64-byte BCH Schnorr signature over a 32-byte digest, with the nonces other BCH software uses.
    pub fn sign_schnorr(&self, digest: &[u8; 32]) -> [u8; 64] {
        let secret = self.signing.to_bytes();
        let mut nonces = rfc6979::KGenerator::<Sha256, U256>::new(
            &secret,
            digest,
            SCHNORR_NONCE_TAG,
            &GROUP_ORDER,
        );
        let mut candidate = [0u8; 32];
        nonces.fill_next_k(&mut candidate);
        let mut nonce = Option::<Scalar>::from(Scalar::from_repr(candidate.into()))
            .expect("the generator only returns numbers below the group order");
        let (r, y_is_square) = nonce_point(&(ProjectivePoint::GENERATOR * nonce));
        if !y_is_square {
            nonce = -nonce;
        }
        let challenge = schnorr_challenge(&r, &self.public_key, digest);
        let s = nonce + challenge * *self.signing.as_nonzero_scalar().as_ref();
        let mut signature = [0u8; 64];
        signature[..32].copy_from_slice(&r);
        signature[32..].copy_from_slice(&s.to_repr());
        signature
    }

    /// The name of this key where BIP340 is used.
    pub fn x_only_public_key(&self) -> [u8; 32] {
        let x = self.public_key[1..].try_into();
        x.expect("33 bytes without the first one")
    }

    /// 64-byte BIP340 signature over a 32-byte digest, always the same one for the same digest.
    pub fn sign_bip340(&self, digest: &[u8; 32]) -> [u8; 64] {
        let signing = schnorr::SigningKey::from(*self.signing.as_nonzero_scalar());
        let signature: schnorr::Signature = signing
            .sign_prehash(digest)
            .expect("a 32-byte prehash always signs");
        signature.to_bytes()
    }

    pub fn p2pkh_locking_bytecode(&self) -> Vec<u8> {
        p2pkh_locking_bytecode(&hash160(&self.public_key))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schnorr_signatures_verify_and_are_bound_to_key_and_digest() {
        for byte in 1..20u8 {
            let key = Key::from_secret(&[byte; 32]).unwrap();
            let other = Key::from_secret(&[byte + 1; 32]).unwrap();
            let digest = sha256(&[byte]);
            let signature = key.sign_schnorr(&digest);
            assert!(verify_schnorr(&key.public_key, &digest, &signature));
            assert!(!verify_schnorr(&other.public_key, &digest, &signature));
            assert!(!verify_schnorr(
                &key.public_key,
                &sha256(&digest),
                &signature
            ));
            assert!(!verify_schnorr(&key.public_key, &digest, &signature[..63]));
        }
    }

    /// The first two and the first wrong one of the test vectors of BIP340.
    #[test]
    fn bip340_signatures_are_those_of_the_specification() {
        fn bytes<const N: usize>(text: &str) -> [u8; N] {
            hex::decode(text).unwrap().try_into().unwrap()
        }
        let mut secret = [0; 32];
        secret[31] = 3;
        let key = Key::from_secret(&secret).unwrap();
        let name = key.x_only_public_key();
        assert_eq!(
            hex::encode(name),
            "f9308a019258c31049344f85f89d5229b531c845836f99b08601f113bce036f9"
        );
        let signature = key.sign_bip340(&[0; 32]);
        assert_eq!(hex::encode(signature), "e907831f80848d1069a5371b402410364bdf1c5f8307b0084c55f1ce2dca821525f66a4a85ea8b71e482a74f382d2ce5ebeee8fdb2172f477df4900d310536c0");
        assert!(verify_bip340(&name, &[0; 32], &signature));
        assert!(!verify_bip340(&name, &[1; 32], &signature));
        assert!(!verify_bip340(&name, &[0; 32], &[0xff; 64]));
        assert!(!verify_bip340(&[0xff; 32], &[0; 32], &signature));

        let name = bytes("dff1d77f2a671c5f36183726db2341be58feae1da2deced843240f7b502ba659");
        let digest = bytes("243f6a8885a308d313198a2e03707344a4093822299f31d0082efa98ec4e6c89");
        let right = bytes("6896bd60eeae296db48a229ff71dfe071bde413e6d43f917dc8dcf8c78de33418906d11ac976abccb20b091292bff4ea897efcb639ea871cfa95f6de339e4b0a");
        // Its nonce has an odd y coordinate.
        let wrong = bytes("fff97bd5755eeea420453a14355235d382f6472f8568a18b2f057a14602975563cc27944640ac607cd107ae10923d9ef7a73c643e166be5ebeafa34b1ac553e2");
        assert!(verify_bip340(&name, &digest, &right));
        assert!(!verify_bip340(&name, &digest, &wrong));
    }

    #[test]
    fn digest_signatures_come_in_two_hex_forms() {
        let key = Key::from_secret(&[7; 32]).unwrap();
        let digest = sha256(b"order");
        let der = hex::encode(key.sign_digest_der(&digest));
        let schnorr = hex::encode(key.sign_schnorr(&digest));
        for signature in [&der, &schnorr] {
            assert!(verify_digest_signature(
                &digest,
                &key.public_key_hex(),
                signature
            ));
            assert!(!verify_digest_signature(
                &sha256(b"x"),
                &key.public_key_hex(),
                signature
            ));
        }
        assert!(!verify_digest_signature(&digest, &key.public_key_hex(), ""));
        assert!(!verify_digest_signature(&digest, "02", &der));
    }

    #[test]
    fn base64_decodes_and_rejects() {
        assert_eq!(base64_decode("aGVsbG8="), Some(b"hello".to_vec()));
        assert_eq!(base64_decode("aGVsbA=="), Some(b"hell".to_vec()));
        assert_eq!(base64_decode("aGVs"), Some(b"hel".to_vec()));
        assert_eq!(base64_decode("aGV"), None);
        assert_eq!(base64_decode("aG V"), None);
        assert_eq!(base64_decode(""), None);
    }

    #[test]
    fn a_wif_is_written_the_way_it_is_read() {
        // The example of the format's own description, with the mark of a compressed key.
        let secret = "0c28fca386c7a227600b2fe50b7cae11ec86d3bf1fbe471be89827e19d72aa1d";
        let secret: [u8; 32] = hex::decode(secret).unwrap().try_into().unwrap();
        let wif = wif_of(&secret, true).unwrap();
        assert_eq!(wif, "KwdMAjGmerYanjeui5SHS7JkmpZvVipYvB2LJGU1ZxJwYvP98617");
        for (secret, is_mainnet) in [(secret, false), ([0x01; 32], true), ([0x7f; 32], false)] {
            let wif = wif_of(&secret, is_mainnet).unwrap();
            let key = Key::from_wif(&wif).unwrap();
            let same = Key::from_secret(&secret).unwrap();
            assert_eq!(key.public_key, same.public_key);
        }
        assert_eq!(base58_encode(&[0, 0, 1]), "112");
        assert!(wif_of(&[0; 32], true).is_err());
    }
}
