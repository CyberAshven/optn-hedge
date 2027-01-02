// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! CashAddresses of P2PKH and P2SH outputs.

use crate::crypto::{hash256, sha256};
use crate::script::p2pkh_locking_bytecode;
use crate::{bail, Error, Result};
use serde::{Deserialize, Serialize};

const CHARSET: &[u8; 32] = b"qpzry9x8gf2tvdw0s3jn54khce6mua7l";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Network {
    Mainnet,
    Chipnet,
}

impl Network {
    pub fn as_str(self) -> &'static str {
        match self {
            Network::Mainnet => "mainnet",
            Network::Chipnet => "chipnet",
        }
    }

    pub fn prefix(self) -> &'static str {
        match self {
            Network::Mainnet => "bitcoincash",
            Network::Chipnet => "bchtest",
        }
    }
}

fn polymod(values: impl Iterator<Item = u8>) -> u64 {
    const GENERATORS: [u64; 5] = [
        0x98_f2bc_8e61,
        0x79_b76d_99e2,
        0xf3_3e5f_b3c4,
        0xae_2eab_e2a8,
        0x1e_4f43_e470,
    ];
    let mut c: u64 = 1;
    for d in values {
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

fn prefix_values(prefix: &str) -> impl Iterator<Item = u8> + '_ {
    prefix.bytes().map(|b| b & 0x1f).chain([0])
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

/// Undoes [`to_5bit`]; `None` when the padding is not zero or too long.
fn from_5bit(data: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut acc: u32 = 0;
    let mut bits = 0;
    for &value in data {
        acc = ((acc << 5) | u32::from(value)) & 0xfff;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    (bits < 5 && acc & ((1 << bits) - 1) == 0).then_some(out)
}

const TYPE_P2PKH: u8 = 0;
const TYPE_P2SH: u8 = 1;

fn encode(prefix: &str, kind: u8, hash: &[u8]) -> String {
    let size = if hash.len() == 32 { 3 } else { 0 };
    let mut payload = vec![kind << 3 | size];
    payload.extend_from_slice(hash);
    let data = to_5bit(&payload);
    let checksum = polymod(
        prefix_values(prefix)
            .chain(data.iter().copied())
            .chain([0; 8]),
    );
    let mut address = format!("{prefix}:");
    let checksum = (0..8).map(|i| ((checksum >> (5 * (7 - i))) & 31) as u8);
    for value in data.iter().copied().chain(checksum) {
        address.push(CHARSET[usize::from(value)] as char);
    }
    address
}

pub fn p2pkh_address(prefix: &str, pubkey_hash: &[u8; 20]) -> String {
    encode(prefix, TYPE_P2PKH, pubkey_hash)
}

/// The address of a P2PKH, P2SH20 or P2SH32 locking script.
pub fn locking_bytecode_to_address(prefix: &str, locking: &[u8]) -> Result<String> {
    match locking {
        [0x76, 0xa9, 0x14, hash @ .., 0x88, 0xac] if hash.len() == 20 => {
            Ok(encode(prefix, TYPE_P2PKH, hash))
        }
        [0xa9, 0x14, hash @ .., 0x87] if hash.len() == 20 => Ok(encode(prefix, TYPE_P2SH, hash)),
        [0xaa, 0x20, hash @ .., 0x87] if hash.len() == 32 => Ok(encode(prefix, TYPE_P2SH, hash)),
        _ => bail!("the locking script has no address"),
    }
}

/// The locking script an address (with its prefix) stands for.
pub fn address_to_locking_bytecode(address: &str) -> Result<Vec<u8>> {
    decode(address)
        .ok_or_else(|| Error::new(format!("Invalid address {address}: not a CashAddress")))
}

/// The network a CashAddress belongs to (`bitcoincash:` or `bchtest:`).
/// Rejects invalid addresses and regtest addresses.
pub fn network_of_address(address: &str) -> Result<Network> {
    let address = address.trim();
    address_to_locking_bytecode(address)?;
    let lower = address.to_ascii_lowercase();
    let (prefix, _) = lower
        .split_once(':')
        .ok_or_else(|| Error::new(format!("Invalid address {address}: not a CashAddress")))?;
    match prefix {
        "bitcoincash" => Ok(Network::Mainnet),
        "bchtest" => Ok(Network::Chipnet),
        _ => bail!("Unsupported network prefix \"{prefix}\" in address {address}."),
    }
}

/// Electrum names a script by its reversed SHA-256.
pub fn script_hash(locking_bytecode: &[u8]) -> String {
    let mut hash = sha256(locking_bytecode);
    hash.reverse();
    hex::encode(hash)
}

/// A block after every split of the chain so far, with its height. The first
/// block does not do: other coins and another test network have the same.
pub fn checkpoint(network: Network) -> (u32, &'static str) {
    match network {
        Network::Mainnet => (
            932_228,
            "0000000000000000005a48a20e13f038be389952014373478b6a6a90d40e4680",
        ),
        Network::Chipnet => (
            390_000,
            "0000000000bbbc7baf40311bba2f9bb72cff7845681264956ae65dfcd7a34f81",
        ),
    }
}

/// The block id of an 80-byte raw block header in hex.
pub fn block_id(header_hex: &str) -> Result<String> {
    let bytes: [u8; 80] = hex::decode(header_hex.trim())
        .ok()
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or_else(|| Error::new("A block header must be 80 bytes of hex."))?;
    let mut hash = hash256(&bytes);
    hash.reverse();
    Ok(hex::encode(hash))
}

fn decode(address: &str) -> Option<Vec<u8>> {
    let lower = address.to_ascii_lowercase();
    if address != lower && address != address.to_ascii_uppercase() {
        return None;
    }
    let (prefix, body) = lower.split_once(':')?;
    if !matches!(prefix, "bitcoincash" | "bchtest" | "bchreg") {
        return None;
    }
    let values: Vec<u8> = body
        .bytes()
        .map(|b| CHARSET.iter().position(|&c| c == b).map(|v| v as u8))
        .collect::<Option<_>>()?;
    if values.len() < 8 || polymod(prefix_values(prefix).chain(values.iter().copied())) != 0 {
        return None;
    }
    let payload = from_5bit(&values[..values.len() - 8])?;
    let (&version, hash) = payload.split_first()?;
    // Types 2 and 3 are the token-aware forms of the same scripts.
    match (version >> 3 & 0x0f, version & 0x87, hash.len()) {
        (0 | 2, 0, 20) => Some(p2pkh_locking_bytecode(hash.try_into().ok()?)),
        (1 | 3, 0, 20) => Some([&[0xa9, 0x14], hash, &[0x87]].concat()),
        (1 | 3, 3, 32) => Some([&[0xaa, 0x20], hash, &[0x87]].concat()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_round_trip() {
        let scripts = [
            p2pkh_locking_bytecode(&[7; 20]),
            [&[0xa9, 0x14][..], &[8; 20], &[0x87]].concat(),
            [&[0xaa, 0x20][..], &[9; 32], &[0x87]].concat(),
        ];
        for prefix in ["bitcoincash", "bchtest"] {
            for script in &scripts {
                let address = locking_bytecode_to_address(prefix, script).unwrap();
                assert_eq!(address_to_locking_bytecode(&address).as_ref(), Ok(script));
                assert_eq!(
                    address_to_locking_bytecode(&address.to_uppercase()).as_ref(),
                    Ok(script)
                );
            }
        }
        assert!(locking_bytecode_to_address("bchtest", &[0x6a]).is_err());
    }

    #[test]
    fn one_wrong_character_is_caught() {
        let good = p2pkh_address("bitcoincash", &[7; 20]);
        for at in "bitcoincash:".len()..good.len() {
            let mut bytes = good.clone().into_bytes();
            bytes[at] = if bytes[at] == b'q' { b'p' } else { b'q' };
            let bad = String::from_utf8(bytes).unwrap();
            assert!(address_to_locking_bytecode(&bad).is_err(), "{bad}");
        }
        for bad in ["", "bitcoincash:", "bitcoincash:qqqq", &good[12..]] {
            assert!(address_to_locking_bytecode(bad).is_err(), "{bad}");
        }
        assert!(address_to_locking_bytecode(&good.replace("bitcoincash", "bchtest")).is_err());
        assert!(address_to_locking_bytecode(&good.replacen('q', "Q", 1)).is_err());
    }

    #[test]
    fn network_script_hash_and_checkpoint_helpers() {
        let main = p2pkh_address("bitcoincash", &[7; 20]);
        let chip = p2pkh_address("bchtest", &[7; 20]);
        let reg = p2pkh_address("bchreg", &[7; 20]);
        assert_eq!(network_of_address(&main), Ok(Network::Mainnet));
        assert_eq!(
            network_of_address(&format!(" {} ", chip.to_uppercase())),
            Ok(Network::Chipnet)
        );
        assert!(network_of_address(&reg).is_err());
        assert!(network_of_address("not-an-address").is_err());

        let locking = address_to_locking_bytecode(&chip).unwrap();
        let mut expected_hash = sha256(&locking);
        expected_hash.reverse();
        assert_eq!(script_hash(&locking), hex::encode(expected_hash));

        assert_eq!(checkpoint(Network::Mainnet).0, 932_228);
        assert_eq!(checkpoint(Network::Chipnet).0, 390_000);
        assert!(checkpoint(Network::Mainnet).1.starts_with("000000000000"));
        assert!(checkpoint(Network::Chipnet).1.starts_with("0000000000bb"));

        let chipnet_390k = "00000020ee37932c365869a608a1dffbb0f6e4d3f7a01a6a5700aa079a13000000000000dfb14abe76eb9a293a28f9ce60b0bcc5e78a53c381fb1849d2ae2e56579bac61e4242e6bffff001db81b9213";
        assert_eq!(
            block_id(chipnet_390k).as_deref(),
            Ok(checkpoint(Network::Chipnet).1)
        );
        assert!(block_id(&chipnet_390k[..158]).is_err());
        assert!(block_id(&format!("{chipnet_390k}00")).is_err());
        assert!(block_id(&"zz".repeat(80)).is_err());
    }
}
