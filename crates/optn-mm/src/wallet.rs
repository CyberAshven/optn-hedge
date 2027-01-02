// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! What the bot holds, and how it pays with it for options.

use crate::hedges::{missing_dollars, Listed};
use crate::{read, Bot, Failure};
use optn_core::address::{locking_bytecode_to_address, Network};
use optn_core::draft::{Draft, Holding, WalletCoin};
use optn_core::tokens::{build_claim, faucet_locking_bytecode, TEST_DOLLARS_PER_CLAIM};
use optn_core::tx::{TokenAmount, Transaction};
use serde_json::json;
use std::collections::HashSet;

impl Bot {
    /// Everything on the bot's address that no quote of it needs, tokens too.
    pub(crate) fn wallet(&self) -> Result<Vec<WalletCoin>, String> {
        let reserved = self.reserved_coins(&self.my_open_orders()?)?;
        let coins = self.holdings(&self.address)?.into_iter();
        let free = coins.filter(|coin| !reserved.contains(&coin.outpoint()));
        Ok(free.map(|coin| self.wallet_coin(coin)).collect())
    }

    pub(crate) fn wallet_coin(&self, coin: Holding) -> WalletCoin {
        WalletCoin {
            public_key: self.key.public_key_hex(),
            coin,
        }
    }

    pub(crate) fn holdings(&self, address: &str) -> Result<Vec<Holding>, String> {
        let request = json!({ "addresses": [address], "tokens": true });
        let value = self.call("POST", "/api/v1/chain/utxos", Some(request))?;
        read(&value["utxos"], "coins")
    }

    /// Signs a draft and sends it through the server.
    pub(crate) fn submit(
        &self,
        path: &str,
        draft: Draft,
        wallet: &mut Vec<WalletCoin>,
    ) -> Result<(), Failure> {
        self.send(path, &draft.sign(&self.key)?, wallet)
    }

    pub(crate) fn send(
        &self,
        path: &str,
        transaction: &Transaction,
        wallet: &mut Vec<WalletCoin>,
    ) -> Result<(), Failure> {
        let request = json!({ "signedTransactionHex": transaction.encode_hex() });
        self.call("POST", path, Some(request))?;
        self.has_sent(transaction, wallet);
        Ok(())
    }

    /// The server lists the old coins for a moment longer. After this, `wallet`
    /// is what the bot has now.
    pub(crate) fn has_sent(&self, transaction: &Transaction, wallet: &mut Vec<WalletCoin>) {
        let inputs = transaction.inputs.iter();
        let spent: HashSet<String> = inputs.map(|input| input.outpoint()).collect();
        wallet.retain(|coin| !spent.contains(&coin.coin.outpoint()));
        let own = self.key.p2pkh_locking_bytecode();
        let outputs = (0..).zip(&transaction.outputs);
        wallet.extend(outputs.filter_map(|(vout, output)| {
            let (assets, locking) = output.contents().ok()?;
            let txid = transaction.txid();
            (locking == own).then(|| self.wallet_coin(Holding { txid, vout, assets }))
        }));
    }

    /// Makes sure that the wallet can pay out `needed`. Test dollars are free, so the bot
    /// gets more when it holds less. Real ones have to be there, and `rights`, which the
    /// bot has bought, need theirs as well.
    pub(crate) fn have_dollars(
        &self,
        needed: &TokenAmount,
        rights: &[Listed],
        wallet: &mut Vec<WalletCoin>,
    ) -> Result<(), String> {
        if self.config.network != Network::Chipnet {
            return missing_dollars(needed, rights, wallet).map_or(Ok(()), Err);
        }
        let tokens = wallet.iter().filter_map(|c| c.coin.assets.token.as_ref());
        let dollars = tokens.filter(|token| token.category == needed.category);
        let held: i128 = dollars.map(|token| i128::from(token.amount)).sum();
        if held >= i128::from(needed.amount) {
            return Ok(());
        }
        let faucet = faucet_locking_bytecode();
        let faucet = locking_bytecode_to_address(self.config.network.prefix(), &faucet)?;
        let has_enough = |coin: &&Holding| {
            let token = coin.assets.token.as_ref();
            token
                .is_some_and(|t| t.category == needed.category && t.amount > TEST_DOLLARS_PER_CLAIM)
        };
        let coins = self.holdings(&faucet)?;
        let coin = coins.iter().find(has_enough);
        let coin = coin.ok_or("the faucet has no test dollars left")?;
        let claim = build_claim(coin, wallet)?;
        Ok(self.submit("/api/v1/test-dollars", claim, wallet)?)
    }
}
