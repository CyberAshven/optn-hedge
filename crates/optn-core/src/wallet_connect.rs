// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! `bch_signTransaction` requests of the WalletConnect and WizardConnect
//! wallet protocols, in the extended JSON those wallets read.

use crate::offer::Unsigned;
use crate::script::read_pushes;
use crate::tx::{NFT_CAPABILITY_MINTING, NFT_CAPABILITY_MUTABLE};
use crate::Result;
use serde::Serialize;

/// The contract function a wallet signs, and which of its arguments are
/// placeholders for signatures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContractCall {
    pub contract_name: &'static str,
    pub function: &'static str,
    pub signature_arguments: &'static [&'static str],
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Request<'a> {
    transaction: String,
    source_outputs: Vec<SourceOutput<'a>>,
    broadcast: bool,
    user_prompt: &'a str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SourceOutput<'a> {
    outpoint_transaction_hash: String,
    outpoint_index: u32,
    sequence_number: u32,
    unlocking_bytecode: String,
    locking_bytecode: String,
    value_satoshis: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    token: Option<Token>,
    #[serde(skip_serializing_if = "Option::is_none")]
    contract: Option<Contract<'a>>,
}

#[derive(Serialize)]
struct Token {
    category: String,
    amount: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    nft: Option<Nft>,
}

#[derive(Serialize)]
struct Nft {
    capability: &'static str,
    commitment: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Contract<'a> {
    abi_function: Function<'a>,
    redeem_script: String,
    artifact: Artifact<'a>,
}

#[derive(Serialize)]
struct Function<'a> {
    name: &'a str,
    inputs: Vec<Argument<'a>>,
}

#[derive(Serialize)]
struct Argument<'a> {
    name: &'a str,
    #[serde(rename = "type")]
    kind: &'a str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Artifact<'a> {
    contract_name: &'a str,
}

fn bytes(data: &[u8]) -> String {
    format!("<Uint8Array: 0x{}>", hex::encode(data))
}

/// Asks a wallet to sign its inputs of `unsigned` without broadcasting. An input
/// that has its unlocking script already is one of the contract, and runs `call`.
pub fn sign_request(
    unsigned: &Unsigned,
    call: Option<&ContractCall>,
    user_prompt: &str,
) -> Result<String> {
    let mut source_outputs = Vec::new();
    let inputs = unsigned.transaction.inputs.iter().zip(&unsigned.sources);
    for (input, source) in inputs {
        let (satoshis, nft, locking_bytecode, token) = if source.has_token() {
            let (sats, maybe_nft, locking) = source.nft_contents()?;
            if let Some(nft) = maybe_nft {
                let capability = match nft.capability {
                    NFT_CAPABILITY_MUTABLE => "mutable",
                    NFT_CAPABILITY_MINTING => "minting",
                    _ => "none",
                };
                let token = Some(Token {
                    category: format!("<Uint8Array: 0x{}>", nft.category),
                    amount: format!("<bigint: {}n>", nft.amount),
                    nft: Some(Nft {
                        capability,
                        commitment: format!("<Uint8Array: 0x{}>", nft.commitment_hex),
                    }),
                });
                (sats, true, locking, token)
            } else {
                let (assets, locking) = source.contents()?;
                let token = assets.token.map(|t| Token {
                    category: format!("<Uint8Array: 0x{}>", t.category),
                    amount: format!("<bigint: {}n>", t.amount),
                    nft: None,
                });
                (assets.satoshis, false, locking, token)
            }
        } else {
            let (assets, locking) = source.contents()?;
            (assets.satoshis, false, locking, None)
        };
        let _ = nft;
        let redeem_script = read_pushes(&input.unlocking_bytecode)?.pop();
        let contract = call.zip(redeem_script).map(|(call, script)| Contract {
            abi_function: Function {
                name: call.function,
                inputs: call
                    .signature_arguments
                    .iter()
                    .map(|&name| Argument { name, kind: "sig" })
                    .collect(),
            },
            redeem_script: bytes(&script),
            artifact: Artifact {
                contract_name: call.contract_name,
            },
        });
        source_outputs.push(SourceOutput {
            outpoint_transaction_hash: bytes(&input.prev_txid),
            outpoint_index: input.prev_vout,
            sequence_number: input.sequence,
            unlocking_bytecode: bytes(&input.unlocking_bytecode),
            locking_bytecode: bytes(locking_bytecode),
            value_satoshis: format!("<bigint: {}n>", satoshis),
            token,
            contract,
        });
    }
    let request = Request {
        transaction: unsigned.transaction.encode_hex(),
        source_outputs,
        broadcast: false,
        user_prompt,
    };
    Ok(serde_json::to_string_pretty(&request).expect("a request holds only text and numbers"))
}
