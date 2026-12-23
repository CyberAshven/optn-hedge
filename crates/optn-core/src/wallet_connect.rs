//! `bch_signTransaction` requests of the WalletConnect and WizardConnect
//! wallet protocols, in the extended JSON those wallets read.

use crate::offer::Unsigned;
use crate::Result;
use serde::Serialize;

/// Tells a wallet that the first input runs a contract function and which
/// placeholder arguments of it are signatures.
#[derive(Debug, Clone)]
pub struct ContractCall<'a> {
    pub contract_name: &'a str,
    pub function: &'a str,
    pub signature_arguments: &'a [&'a str],
    pub redeem_script: &'a [u8],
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

/// Asks a wallet to sign its inputs of `unsigned` without broadcasting.
pub fn sign_request(
    unsigned: &Unsigned,
    call: Option<&ContractCall>,
    user_prompt: &str,
) -> Result<String> {
    let mut source_outputs = Vec::new();
    let inputs = unsigned.transaction.inputs.iter().zip(&unsigned.sources);
    for (index, (input, source)) in inputs.enumerate() {
        let (assets, locking_bytecode) = source.contents()?;
        source_outputs.push(SourceOutput {
            outpoint_transaction_hash: bytes(&input.prev_txid),
            outpoint_index: input.prev_vout,
            sequence_number: input.sequence,
            unlocking_bytecode: bytes(&input.unlocking_bytecode),
            locking_bytecode: bytes(locking_bytecode),
            value_satoshis: format!("<bigint: {}n>", assets.satoshis),
            token: assets.token.map(|token| Token {
                category: format!("<Uint8Array: 0x{}>", token.category),
                amount: format!("<bigint: {}n>", token.amount),
            }),
            contract: call.filter(|_| index == 0).map(|call| Contract {
                abi_function: Function {
                    name: call.function,
                    inputs: call
                        .signature_arguments
                        .iter()
                        .map(|&name| Argument { name, kind: "sig" })
                        .collect(),
                },
                redeem_script: bytes(call.redeem_script),
                artifact: Artifact {
                    contract_name: call.contract_name,
                },
            }),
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
