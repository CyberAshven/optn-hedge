// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! Bitcoin Cash script pieces: minimal pushes, VM numbers, push-only parsing.

use crate::crypto::hash256;
use crate::{bail, Result};

pub const OP_0: u8 = 0x00;
pub const OP_1: u8 = 0x51;
pub const OP_RETURN: u8 = 0x6a;

/// Appends the shortest push of `data`.
pub fn push_data(script: &mut Vec<u8>, data: &[u8]) {
    match data {
        [] => script.push(OP_0),
        [n @ 1..=16] => script.push(0x50 + n),
        [0x81] => script.push(0x4f),
        _ => {
            match data.len() {
                len @ 0..=75 => script.push(len as u8),
                len @ 76..=0xff => script.extend_from_slice(&[0x4c, len as u8]),
                len @ 0x100..=0xffff => {
                    script.push(0x4d);
                    script.extend_from_slice(&(len as u16).to_le_bytes());
                }
                len => {
                    script.push(0x4e);
                    script.extend_from_slice(&(len as u32).to_le_bytes());
                }
            }
            script.extend_from_slice(data);
        }
    }
}

/// Appends a push of `value` as the VM encodes numbers.
pub fn push_number(script: &mut Vec<u8>, value: i128) {
    push_data(script, &vm_number(value));
}

/// Little-endian magnitude with the sign in the top bit, as short as possible.
pub fn vm_number(value: i128) -> Vec<u8> {
    let mut bytes = value.unsigned_abs().to_le_bytes().to_vec();
    while bytes.last() == Some(&0) {
        bytes.pop();
    }
    if bytes.last().is_some_and(|top| top & 0x80 != 0) {
        bytes.push(0);
    }
    if value < 0 {
        if let Some(top) = bytes.last_mut() {
            *top |= 0x80;
        }
    }
    bytes
}

/// Reads a minimally encoded VM number.
pub fn read_vm_number(bytes: &[u8]) -> Result<i128> {
    if bytes.len() > 15 {
        bail!("number is too long");
    }
    let mut magnitude = [0u8; 16];
    magnitude[..bytes.len()].copy_from_slice(bytes);
    let mut negative = false;
    if let Some(last) = bytes.len().checked_sub(1) {
        negative = magnitude[last] & 0x80 != 0;
        magnitude[last] &= 0x7f;
    }
    let value = i128::from_le_bytes(magnitude);
    let value = if negative { -value } else { value };
    if vm_number(value) != bytes {
        bail!("number is not minimally encoded");
    }
    Ok(value)
}

/// The items a push-only script leaves on the stack.
pub fn read_pushes(script: &[u8]) -> Result<Vec<Vec<u8>>> {
    let mut items = Vec::new();
    let mut rest = script;
    while let Some((&opcode, tail)) = rest.split_first() {
        let (length_bytes, data_length) = match opcode {
            0x00..=0x4b => (0, usize::from(opcode)),
            0x4c..=0x4e => {
                let width = 1usize << (opcode - 0x4c);
                let Some(raw) = tail.get(..width) else {
                    bail!("script is cut short");
                };
                let mut length = [0u8; 4];
                length[..width].copy_from_slice(raw);
                (width, u32::from_le_bytes(length) as usize)
            }
            0x4f => {
                items.push(vec![0x81]);
                rest = tail;
                continue;
            }
            0x51..=0x60 => {
                items.push(vec![opcode - 0x50]);
                rest = tail;
                continue;
            }
            _ => bail!("script is not push-only"),
        };
        let Some(data) = length_bytes
            .checked_add(data_length)
            .and_then(|end| tail.get(length_bytes..end))
        else {
            bail!("script is cut short");
        };
        items.push(data.to_vec());
        rest = &tail[length_bytes + data_length..];
    }
    Ok(items)
}

pub fn p2pkh_locking_bytecode(pubkey_hash: &[u8; 20]) -> Vec<u8> {
    let mut script = Vec::with_capacity(25);
    script.extend_from_slice(&[0x76, 0xa9, 0x14]);
    script.extend_from_slice(pubkey_hash);
    script.extend_from_slice(&[0x88, 0xac]);
    script
}

pub fn p2sh32_locking_bytecode(redeem_script: &[u8]) -> Vec<u8> {
    p2sh32_of_hash(&hash256(redeem_script))
}

/// The same for a redeem script of which only the hash is known.
pub fn p2sh32_of_hash(hash: &[u8; 32]) -> Vec<u8> {
    let mut script = Vec::with_capacity(35);
    script.extend_from_slice(&[0xaa, 0x20]);
    script.extend_from_slice(hash);
    script.push(0x87);
    script
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_round_trip_at_every_width() {
        let widths = [0, 1, 16, 17, 127, 128, 255, 256, 32_767, 32_768];
        for value in widths.into_iter().chain([i128::from(i64::MAX)]) {
            for signed in [value, -value] {
                assert_eq!(read_vm_number(&vm_number(signed)), Ok(signed));
            }
        }
        assert_eq!(vm_number(-1), [0x81]);
        assert_eq!(vm_number(128), [0x80, 0x00]);
        assert!(read_vm_number(&[0x01, 0x00]).is_err());
    }

    #[test]
    fn pushes_round_trip_at_every_length_boundary() {
        for length in [0, 1, 2, 75, 76, 255, 256, 65_535, 65_536] {
            let data = vec![0xab; length];
            let mut script = Vec::new();
            push_data(&mut script, &data);
            assert_eq!(read_pushes(&script), Ok(vec![data]), "{length}");
            if script.len() > 1 {
                script.pop();
                assert!(read_pushes(&script).is_err(), "{length} cut short");
            }
        }
        assert_eq!(
            read_pushes(&[0x4f, 0x51, 0x60]),
            Ok(vec![vec![0x81], vec![1], vec![16]])
        );
        assert!(read_pushes(&[0xac]).is_err());
    }
}
