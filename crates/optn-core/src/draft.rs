//! Transactions for a wallet to sign. A draft starts with what a contract needs
//! to spend and to pay; coins of the wallet make up the difference.

use crate::crypto::{hash160, parse_public_key};
use crate::offer::{Unsigned, CHANGE_DUST, P2PKH_INPUT_BYTES, P2PKH_OUTPUT_BYTES};
use crate::script::{p2pkh_locking_bytecode, read_pushes};
use crate::tx::{parse_txid, Assets, TokenAmount, TxInput, TxOutput, SEQUENCE_FINAL};
use crate::wallet_connect::{sign_request, ContractCall};
use crate::{bail, Result};
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::BTreeMap;

/// Satoshis on an output that carries tokens. Nodes ask for about 700.
pub const TOKEN_OUTPUT_SATOSHIS: i64 = 1_000;
/// An input before it is signed: outpoint, sequence and an empty script.
const EMPTY_INPUT_BYTES: i128 = 41;
const MAX_INPUTS: usize = 100;

/// An unspent output and what it holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Holding {
    pub txid: String,
    pub vout: u32,
    #[serde(flatten)]
    pub assets: Assets,
}

impl Holding {
    /// `"txid:vout"`.
    pub fn outpoint(&self) -> String {
        format!("{}:{}", self.txid, self.vout)
    }
}

/// A coin on the P2PKH address of one of the wallet's keys.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WalletCoin {
    pub public_key: String,
    #[serde(flatten)]
    pub coin: Holding,
}

/// The P2PKH locking script of a compressed public key.
pub fn locking_bytecode_of_key(public_key: &str) -> Result<Vec<u8>> {
    Ok(p2pkh_locking_bytecode(&hash160(&parse_public_key(
        public_key,
    )?)))
}

/// The wallet's coins of one token, or its plain BCH coins, largest first.
pub fn largest_first<'a>(wallet: &'a [WalletCoin], category: Option<&str>) -> Vec<&'a WalletCoin> {
    let amount = |coin: &WalletCoin| match &coin.coin.assets.token {
        Some(token) => token.amount,
        None => coin.coin.assets.satoshis,
    };
    let is_wanted = |coin: &&WalletCoin| {
        let token = coin.coin.assets.token.as_ref();
        token.map(|token| token.category.as_str()) == category
    };
    let mut coins: Vec<_> = wallet.iter().filter(is_wanted).collect();
    coins.sort_by_key(|coin| Reverse(amount(coin)));
    coins
}

/// A contract function that takes a signature.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SignedCall {
    pub contract: &'static str,
    pub function: &'static str,
    pub signature: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Draft {
    pub unsigned: Unsigned,
    /// The inputs the wallet signs, and the public key each one is locked to.
    pub signers: Vec<(usize, String)>,
    /// What the first input runs, when the wallet signs that too.
    pub call: Option<SignedCall>,
}

impl Draft {
    pub(crate) fn new(locktime: u32) -> Draft {
        Draft {
            unsigned: Unsigned::new(Vec::new(), Vec::new(), locktime),
            signers: Vec::new(),
            call: None,
        }
    }

    pub(crate) fn spend(
        &mut self,
        coin: &Holding,
        locking_bytecode: &[u8],
        unlocking_bytecode: Vec<u8>,
        sequence: u32,
    ) -> Result<()> {
        self.unsigned.transaction.inputs.push(TxInput {
            prev_txid: parse_txid(&coin.txid)?,
            prev_vout: coin.vout,
            unlocking_bytecode,
            sequence,
        });
        let source = TxOutput::holding(&coin.assets, locking_bytecode)?;
        self.unsigned.sources.push(source);
        Ok(())
    }

    pub(crate) fn spend_wallet_coin(&mut self, coin: &WalletCoin) -> Result<()> {
        let locking = locking_bytecode_of_key(&coin.public_key)?;
        let index = self.unsigned.sources.len();
        self.signers.push((index, coin.public_key.clone()));
        self.spend(&coin.coin, &locking, Vec::new(), SEQUENCE_FINAL)
    }

    pub(crate) fn pay(&mut self, assets: &Assets, locking_bytecode: &[u8]) -> Result<()> {
        let output = TxOutput::holding(assets, locking_bytecode)?;
        self.unsigned.transaction.outputs.push(output);
        Ok(())
    }

    /// Bytes once every input is signed, which is also the miner fee in satoshis.
    pub(crate) fn signed_size(&self) -> i128 {
        let transaction = &self.unsigned.transaction;
        let is_empty = |input: &&TxInput| input.unlocking_bytecode.is_empty();
        let to_sign = transaction.inputs.iter().filter(is_empty).count() as i128;
        transaction.encode().len() as i128 + to_sign * (P2PKH_INPUT_BYTES - EMPTY_INPUT_BYTES)
    }

    /// What the inputs hold beyond the outputs: satoshis, and each token.
    fn left_over(&self) -> Result<(i128, BTreeMap<String, i128>)> {
        let mut satoshis = 0;
        let mut tokens = BTreeMap::new();
        let inputs = self.unsigned.sources.iter().map(|source| (source, 1));
        let outputs = self.unsigned.transaction.outputs.iter();
        for (output, sign) in inputs.chain(outputs.map(|output| (output, -1))) {
            let (assets, _) = output.contents()?;
            satoshis += sign * i128::from(assets.satoshis);
            if let Some(token) = assets.token {
                *tokens.entry(token.category).or_default() += sign * i128::from(token.amount);
            }
        }
        Ok((satoshis, tokens))
    }

    /// Adds coins of the wallet, largest first, until the outputs and the miner
    /// fee are paid for. Everything left over goes to `change`: every token that
    /// goes in comes out again.
    pub(crate) fn complete(mut self, wallet: &[WalletCoin], change: &[u8]) -> Result<Draft> {
        let (_, tokens) = self.left_over()?;
        for (category, mut left) in tokens {
            let mut coins = largest_first(wallet, Some(&category)).into_iter();
            while left < 0 {
                let Some(coin) = coins.next() else {
                    bail!(
                        "The wallet does not hold enough tokens: {} are missing.",
                        -left
                    );
                };
                let held = coin.coin.assets.token.as_ref();
                left += held.map_or(0, |token| i128::from(token.amount));
                self.spend_wallet_coin(coin)?;
            }
            if let Ok(amount @ 1..) = i64::try_from(left) {
                let token = Some(TokenAmount { category, amount });
                let satoshis = TOKEN_OUTPUT_SATOSHIS;
                self.pay(&Assets { satoshis, token }, change)?;
            }
        }
        let mut coins = largest_first(wallet, None).into_iter();
        loop {
            let left = self.left_over()?.0 - self.signed_size();
            if left >= 0 {
                let rest = left - P2PKH_OUTPUT_BYTES;
                if rest >= CHANGE_DUST {
                    let change = TxOutput::new(rest, change.to_vec())?;
                    self.unsigned.transaction.outputs.push(change);
                }
                break;
            }
            let Some(coin) = coins.next() else {
                bail!(
                    "The wallet does not hold enough BCH: {} sats are missing.",
                    -left
                );
            };
            if !self.spends(&coin.coin) {
                self.spend_wallet_coin(coin)?;
            }
        }
        if self.unsigned.sources.len() > MAX_INPUTS {
            bail!("This takes more than {MAX_INPUTS} coins of the wallet. Combine some first.");
        }
        Ok(self)
    }

    fn spends(&self, coin: &Holding) -> bool {
        let outpoint = coin.outpoint();
        let inputs = &self.unsigned.transaction.inputs;
        inputs.iter().any(|input| input.outpoint() == outpoint)
    }

    /// The request for a wallet to sign its inputs.
    pub fn request(&self, prompt: &str) -> Result<String> {
        let Some(call) = self.call else {
            return sign_request(&self.unsigned, None, prompt);
        };
        let unlocking = &self.unsigned.transaction.inputs[0].unlocking_bytecode;
        let redeem_script = read_pushes(unlocking)?.pop().unwrap_or_default();
        let call = ContractCall {
            contract_name: call.contract,
            function: call.function,
            signature_arguments: &[call.signature],
            redeem_script: &redeem_script,
        };
        sign_request(&self.unsigned, Some(&call), prompt)
    }
}
