// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! Transactions for a wallet to sign. A draft starts with what a contract needs
//! to spend and to pay; coins of the wallet make up the difference.

use crate::crypto::{hash160, parse_public_key, Key};
use crate::offer::{
    Coin, Unsigned, CHANGE_DUST, P2PKH_INPUT_BYTES, P2PKH_OUTPUT_BYTES, SIGNATURE_PLACEHOLDER,
};
use crate::script::{p2pkh_locking_bytecode, read_pushes};
use crate::tx::{
    parse_txid, Assets, TokenAmount, Transaction, TxInput, TxOutput, SEQUENCE_FINAL,
    SIGHASH_ALL_UTXOS_FORKID,
};
use crate::wallet_connect::{sign_request, ContractCall};
use crate::{bail, Result};
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::BTreeMap;

/// Satoshis on an output that carries tokens. Nodes ask for about 700.
pub const TOKEN_OUTPUT_SATOSHIS: i64 = 1_000;
/// An input before it is signed: outpoint, sequence and an empty script.
const EMPTY_INPUT_BYTES: i128 = 41;
pub(crate) const MAX_INPUTS: usize = 100;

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

impl WalletCoin {
    /// The same coin with its script instead of its key.
    pub fn locked(&self) -> Result<Coin> {
        Ok(Coin {
            txid: self.coin.txid.clone(),
            vout: self.coin.vout,
            satoshis: self.coin.assets.satoshis,
            locking_bytecode: locking_bytecode_of_key(&self.public_key)?,
        })
    }
}

/// The P2PKH locking script of a compressed public key.
pub fn locking_bytecode_of_key(public_key: &str) -> Result<Vec<u8>> {
    Ok(p2pkh_locking_bytecode(&hash160(&parse_public_key(
        public_key,
    )?)))
}

/// The wallet's coins of one token, or its plain BCH coins, largest first.
pub fn largest_first<'a>(wallet: &'a [WalletCoin], category: Option<&str>) -> Vec<&'a WalletCoin> {
    let is_wanted = |coin: &&WalletCoin| {
        let token = coin.coin.assets.token.as_ref();
        token.map(|token| token.category.as_str()) == category
    };
    let mut coins: Vec<_> = wallet.iter().filter(is_wanted).collect();
    coins.sort_by_key(|coin| Reverse(coin.coin.assets.amount()));
    coins
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Draft {
    pub unsigned: Unsigned,
    /// The inputs the wallet signs, and the public key each one is locked to.
    pub signers: Vec<(usize, String)>,
    /// What the contract's inputs run, when the wallet signs those too.
    pub call: Option<ContractCall>,
}

impl Draft {
    /// A whole transaction, in which the wallet signs for `coins`.
    pub fn of(unsigned: Unsigned, coins: &[WalletCoin]) -> Draft {
        let mut signers = Vec::new();
        for (index, input) in unsigned.transaction.inputs.iter().enumerate() {
            let outpoint = input.outpoint();
            let own = coins.iter().find(|coin| coin.coin.outpoint() == outpoint);
            signers.extend(own.map(|coin| (index, coin.public_key.clone())));
        }
        Draft {
            unsigned,
            signers,
            call: None,
        }
    }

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
        let source = TxOutput::holding(&coin.assets, locking_bytecode)?;
        self.spend_output(coin, source, unlocking_bytecode, sequence)
    }

    /// Spends a coin that holds more than its assets say, like an NFT.
    pub(crate) fn spend_output(
        &mut self,
        coin: &Holding,
        source: TxOutput,
        unlocking_bytecode: Vec<u8>,
        sequence: u32,
    ) -> Result<()> {
        self.unsigned.transaction.inputs.push(TxInput {
            prev_txid: parse_txid(&coin.txid)?,
            prev_vout: coin.vout,
            unlocking_bytecode,
            sequence,
        });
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

    /// Puts an input behind all others.
    pub(crate) fn move_to_end(&mut self, index: usize) {
        let inputs = &mut self.unsigned.transaction.inputs;
        let last = inputs.len() - 1;
        inputs[index..].rotate_left(1);
        self.unsigned.sources[index..].rotate_left(1);
        for (signed, _) in &mut self.signers {
            if *signed == index {
                *signed = last;
            } else if *signed > index {
                *signed -= 1;
            }
        }
    }

    /// What the inputs hold beyond the outputs: satoshis, and each token. NFTs do not count.
    pub(crate) fn left_over(&self) -> Result<(i128, BTreeMap<String, i128>)> {
        let mut satoshis = 0;
        let mut tokens = BTreeMap::new();
        let inputs = self.unsigned.sources.iter().map(|source| (source, 1));
        let outputs = self.unsigned.transaction.outputs.iter();
        for (output, sign) in inputs.chain(outputs.map(|output| (output, -1))) {
            let (assets, _) = output.contents_beside_nft()?;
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

    /// Spends `coins` and pays these amounts to these scripts. Coins of `wallet`
    /// make up what is missing, and what is left over goes to `change`.
    pub fn payment(
        coins: &[WalletCoin],
        outputs: &[(i64, Vec<u8>)],
        wallet: &[WalletCoin],
        change: &[u8],
    ) -> Result<Draft> {
        let mut draft = Draft::new(0);
        for coin in coins {
            draft.spend_wallet_coin(coin)?;
        }
        for &(satoshis, ref script) in outputs {
            let token = None;
            draft.pay(&Assets { satoshis, token }, script)?;
        }
        draft.complete(wallet, change)
    }

    /// The transaction with every signature that is asked for, all by one key.
    pub fn sign(self, key: &Key) -> Result<Transaction> {
        let sources = self.unsigned.sources;
        let mut transaction = self.unsigned.transaction;
        for (index, signer) in self.signers {
            if signer != key.public_key_hex() {
                bail!("Input {index} is signed by {signer}, which is another key.");
            }
            let unlocking = &transaction.inputs[index].unlocking_bytecode;
            let Some(redeem_script) = read_pushes(unlocking)?.pop() else {
                transaction.sign_p2pkh_input(index, key, &sources)?;
                continue;
            };
            let sighash_type = SIGHASH_ALL_UTXOS_FORKID;
            let digest = transaction.sighash(index, &redeem_script, &sources, sighash_type)?;
            // The first thing on the stack of a contract is the signature it wants.
            let unlocking = &mut transaction.inputs[index].unlocking_bytecode;
            let place = unlocking.get_mut(1..=SIGNATURE_PLACEHOLDER.len());
            let Some(place) = place.filter(|place| **place == SIGNATURE_PLACEHOLDER) else {
                bail!("Input {index} has no place for a signature.");
            };
            let (signature, kind) = place.split_at_mut(64);
            signature.copy_from_slice(&key.sign_schnorr(&digest));
            kind.copy_from_slice(&[sighash_type]);
        }
        Ok(transaction)
    }

    /// The request for a wallet to sign its inputs.
    pub fn request(&self, prompt: &str) -> Result<String> {
        sign_request(&self.unsigned, self.call.as_ref(), prompt)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wallet(key: &Key, satoshis: &[i64]) -> Vec<WalletCoin> {
        let coins = (0..).zip(satoshis).map(|(vout, &satoshis)| WalletCoin {
            public_key: key.public_key_hex(),
            coin: Holding {
                txid: "ab".repeat(32),
                vout,
                assets: Assets {
                    satoshis,
                    token: None,
                },
            },
        });
        coins.collect()
    }

    #[test]
    fn a_payment_spends_what_it_is_told_to_and_returns_the_rest() {
        let key = Key::from_secret(&[7; 32]).unwrap();
        let own = key.p2pkh_locking_bytecode();
        let to = vec![0x51];
        let coins = wallet(&key, &[30_000, 50_000, 40_000]);
        let outputs = [(20_000, to.clone()), (15_000, to.clone())];

        // Named coins are all spent, and nothing else is.
        let split = Draft::payment(&coins[..2], &outputs, &[], &own).unwrap();
        let signed = split.sign(&key).unwrap();
        let spent: Vec<_> = signed.inputs.iter().map(|input| input.prev_vout).collect();
        assert_eq!(spent, [0, 1]);
        let paid: Vec<_> = signed.outputs.iter().map(TxOutput::sats).collect();
        let fee = 80_000 - paid.iter().sum::<i128>();
        assert_eq!(paid[..2], [20_000, 15_000]);
        assert_eq!(signed.outputs[2].locking_field, own);
        // One satoshi for each byte. Signatures can be a little shorter than the most they can be.
        let size = signed.encode().len() as i128;
        assert!((size..size + 8).contains(&fee), "{fee} for {size} bytes");

        // Without names the largest coins pay.
        let sent = Draft::payment(&[], &outputs, &coins, &own).unwrap();
        let inputs = sent.unsigned.transaction.inputs.iter();
        assert_eq!(inputs.map(|input| input.prev_vout).collect::<Vec<_>>(), [1]);
        assert!(Draft::payment(&coins[..1], &outputs, &[], &own).is_err());
    }
}
