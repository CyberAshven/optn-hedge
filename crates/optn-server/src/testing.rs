//! A chain for tests: a list of transactions from which coins and history follow.

use crate::chain::{HistoryItem, Utxo};
use optn_core::tx::{Transaction, TxOutput};
use optn_core::{bail, Error, Result};
use std::sync::Mutex;

#[derive(Default)]
struct Ledger {
    /// With the height of their block, 0 while in none.
    transactions: Vec<(Transaction, i64)>,
    median_time_past: i64,
    refusal: Option<String>,
    offline: bool,
}

#[derive(Default)]
pub struct FakeChain(Mutex<Ledger>);

impl FakeChain {
    fn ledger(&self) -> Result<std::sync::MutexGuard<'_, Ledger>> {
        let ledger = self.0.lock().unwrap();
        if ledger.offline {
            bail!("chain server offline");
        }
        Ok(ledger)
    }

    pub fn utxos(&self, locking_bytecode: &[u8]) -> Result<Vec<Utxo>> {
        let ledger = self.ledger()?;
        let mut coins = Vec::new();
        for (transaction, height) in &ledger.transactions {
            for (vout, output) in transaction.outputs.iter().enumerate() {
                let outpoint = format!("{}:{vout}", transaction.txid());
                let spent = ledger.spender(&outpoint).is_some();
                if output.locking_field == locking_bytecode && !spent {
                    coins.push(Utxo {
                        txid: transaction.txid(),
                        vout: vout as u32,
                        satoshis: output.value as i64,
                        height: *height,
                        has_token: output.has_token(),
                    });
                }
            }
        }
        Ok(coins)
    }

    pub fn history(&self, locking_bytecode: &[u8]) -> Result<Vec<HistoryItem>> {
        let ledger = self.ledger()?;
        let touches = |transaction: &Transaction| {
            let pays = |output: &TxOutput| output.locking_field == locking_bytecode;
            transaction.outputs.iter().any(pays)
                || transaction.inputs.iter().any(|input| {
                    let source = ledger.output(&input.outpoint());
                    source.is_some_and(pays)
                })
        };
        Ok(ledger
            .transactions
            .iter()
            .filter(|(transaction, _)| touches(transaction))
            .map(|(transaction, height)| HistoryItem {
                txid: transaction.txid(),
                height: *height,
            })
            .collect())
    }

    pub fn transaction(&self, txid: &str) -> Result<Transaction> {
        let ledger = self.ledger()?;
        let found = ledger.transactions.iter().find(|(t, _)| t.txid() == txid);
        found
            .map(|(transaction, _)| transaction.clone())
            .ok_or_else(|| Error::new("No such mempool or blockchain transaction."))
    }

    pub fn median_time_past(&self) -> i64 {
        self.0.lock().unwrap().median_time_past
    }

    pub fn broadcast(&self, transaction: &Transaction) -> Result<String> {
        let mut ledger = self.ledger()?;
        if let Some(reason) = &ledger.refusal {
            bail!("{reason}");
        }
        for input in &transaction.inputs {
            let outpoint = input.outpoint();
            if ledger.output(&outpoint).is_none() {
                bail!("missing inputs");
            }
            if ledger.spender(&outpoint).is_some() {
                bail!("txn-mempool-conflict");
            }
        }
        ledger.transactions.push((transaction.clone(), 0));
        Ok(transaction.txid())
    }
}

impl Ledger {
    fn output(&self, outpoint: &str) -> Option<&TxOutput> {
        let (txid, vout) = outpoint.split_once(':')?;
        let (transaction, _) = self.transactions.iter().find(|(t, _)| t.txid() == txid)?;
        transaction.outputs.get(vout.parse::<usize>().ok()?)
    }

    fn spender(&self, outpoint: &str) -> Option<&Transaction> {
        let spends = |t: &Transaction| t.inputs.iter().any(|input| input.outpoint() == outpoint);
        let found = self.transactions.iter().find(|(t, _)| spends(t));
        found.map(|(transaction, _)| transaction)
    }
}
