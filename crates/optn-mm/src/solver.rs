// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! Trading with what others have on offer (`optn_core::solver`): spot orders, and
//! the pools the bot is told about. The dollars for an ended option come out of them in the
//! transaction that settles it (see [`crate::keeper`]), and orders that fit each
//! other are filled together. The bot puts up nothing for either, so it cannot
//! lose anything: a transaction that does not pay is not sent.
//!
//! Anybody can run this part alone with `optn-mm solve`. It asks for no price of
//! an oracle and needs one small coin.

use crate::{read, Bot, Failure};
use optn_core::address::locking_bytecode_to_address;
use optn_core::solver::{cross, gain, Liquidity, Pool};
use optn_core::spot::SpotOrder;
use optn_core::tokens::dollar_tokens;
use optn_core::tx::TxInput;
use serde_json::json;
use std::collections::VecDeque;

/// Attempts in one round at most for each dollar. Matched contracts wait for the bot meanwhile.
const MAX_PER_ROUND: usize = 5;
/// How long the bot leaves the orders in a dollar alone after the network refused a transaction.
const REST_SECONDS: i64 = 60;

/// Where the bot finds something to swap with, besides the orders on its server.
#[derive(Debug, Clone, Default)]
pub struct Market {
    /// The hashes of the public keys that own pools.
    pub pool_owners: Vec<String>,
    /// What filling orders that fit each other has to leave, in satoshis.
    pub least_satoshis: i64,
}

impl Bot {
    /// Everything that the bot can swap with now.
    pub(crate) fn liquidity(&self) -> Result<Liquidity, String> {
        let book = self.call("GET", "/api/v1/spot", None)?;
        let orders: Vec<SpotOrder> = read(&book["orders"], "spot orders")?;
        let mut pools = Vec::new();
        for owner in &self.config.market.pool_owners {
            let script = Pool::locking_bytecode_of(owner)?;
            let address = locking_bytecode_to_address(self.config.network.prefix(), &script)?;
            let coins = self.holdings(&address)?.into_iter();
            pools.extend(coins.map(|coin| Pool {
                owner_hash: owner.clone(),
                coin,
            }));
        }
        Ok(Liquidity { orders, pools })
    }

    /// Fills orders that pay each other, as long as that leaves enough.
    pub fn cross_orders(&mut self, now_seconds: i64) -> Result<Vec<String>, String> {
        let mut log = Vec::new();
        let all = self.liquidity()?;
        let (me, script) = (self.key.public_key_hex(), self.key.p2pkh_locking_bytecode());
        for dollar in dollar_tokens(self.config.network) {
            let name = format!("orders and pools in {}", dollar.symbol);
            if self.resting.contains(&name, now_seconds) {
                continue;
            }
            let mut markets = VecDeque::from([all.clone().in_token(dollar.category)]);
            let mut attempts = 0;
            while let Some(market) = markets.pop_front().filter(|_| attempts < MAX_PER_ROUND) {
                let Some(draft) = cross(&market, self.config.market.least_satoshis, &me)? else {
                    continue;
                };
                attempts += 1;
                let earned = gain(&draft, &script)?.satoshis;
                let transaction = draft.sign(&self.key)?;
                let what = format!("{} {name}", transaction.inputs.len());
                let request = json!({ "signedTransactionHex": transaction.encode_hex() });
                let Err(failure) = self.call("POST", "/api/v1/spot/submit", Some(request)) else {
                    log.push(format!("filled {what}, and {earned} sats were left"));
                    markets = VecDeque::from([market.after(&transaction)?]);
                    continue;
                };
                log.push(format!("fill {what} failed: {failure}"));
                self.resting.add(name.clone(), now_seconds, REST_SECONDS);
                if matches!(failure, Failure::Unclear(_)) {
                    break;
                }
                // One of them has changed, and nobody says which. So each half of them gets
                // another chance without the other one.
                let coins = transaction.inputs.iter().map(TxInput::outpoint);
                let coins: Vec<_> = coins.collect();
                for half in 0..2 {
                    let out = coins.iter().skip(half).step_by(2).collect();
                    markets.push_back(market.without(&out));
                }
            }
        }
        Ok(log)
    }
}
