// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! The OPTN fee of options. A new offer names the fee and the box it goes to
//! (`contracts/fee_box.cash`), and the covenant makes every buyer pay it. What
//! the boxes hold is handed out from here.

use crate::app::App;
use crate::chain::Utxo;
use optn_core::draft::Holding;
use optn_core::fee_box::{FeeBox, LEAST_SHARED, MAX_COINS, MINER_FEE};
use optn_core::fees::option_fee;
use optn_core::option::{OptionFee, OptionTerms};
use optn_core::tx::Assets;
use optn_core::{bail, Result};
use std::cmp::Reverse;
use std::collections::HashMap;
use std::time::Duration;

/// How often the boxes are looked at.
pub const SHARE_EVERY: Duration = Duration::from_secs(3_600);
/// The part of the fee, in percent, that an offer has to name at least. Time
/// passes until it is signed, and the fee goes down with it.
const LEAST_PERCENT: i128 = 95;

impl App {
    /// The fee that an option names when it is offered now. `None` when there is none.
    pub fn option_fee(
        &self,
        terms: &OptionTerms,
        collateral: &Assets,
    ) -> Result<Option<OptionFee>> {
        terms.validate()?;
        terms.check_collateral(collateral)?;
        self.check_option_size(terms, collateral)?;
        let (config, price) = (&self.config.fees, self.prices.bch_usd());
        let Some(fee_box) = FeeBox::of(config) else {
            return Ok(None);
        };
        let satoshis = option_fee(config, terms, collateral, price, self.now_seconds());
        let script_hash = fee_box.script_hash()?;
        Ok((satoshis > 0).then_some(OptionFee {
            satoshis,
            script_hash,
        }))
    }

    /// `MAX_ORDER_LOTS` holds for each option too: for its dollars, and for twice as much in BCH.
    fn check_option_size(&self, terms: &OptionTerms, collateral: &Assets) -> Result<()> {
        if self.config.option_dollars.is_empty() {
            return Ok(());
        }
        let dollar = self.dollar_of(terms, collateral)?;
        let in_cents = |units: i64| units as f64 * 100.0 / 10f64.powi(dollar.decimals.into());
        let (worth, locked) = match (&terms.strike.token, &collateral.token) {
            (Some(strike), _) => (
                in_cents(strike.amount),
                self.cents(collateral.satoshis.into())?,
            ),
            (None, Some(held)) => (in_cents(held.amount), in_cents(held.amount)),
            (None, None) => bail!("An option swaps BCH and dollars."),
        };
        self.check_cents(worth, locked)
    }

    /// Refuses an offer whose fee goes somewhere else or is too small.
    pub fn check_option_fee(&self, terms: &OptionTerms, collateral: &Assets) -> Result<()> {
        let mut named = 0;
        if let Some(fee) = &terms.fee {
            let own = FeeBox::of(&self.config.fees).map(|own| own.script_hash());
            if own.transpose()?.as_ref() != Some(&fee.script_hash) {
                bail!("The fee of this offer goes to another site.");
            }
            named = fee.satoshis;
        }
        let due = self.option_fee(terms, collateral)?;
        let due = due.map_or(0, |due| due.satoshis);
        if i128::from(named) * 100 < i128::from(due) * LEAST_PERCENT {
            bail!("The offer names a fee of {named} sats. It has to be {due} sats.");
        }
        Ok(())
    }

    /// Hands out what came in. A box of earlier settings stays in the list,
    /// because somebody can still buy an offer that names it.
    pub async fn share_fees(&self) -> Result<()> {
        let has_fees = self.has_options() || self.has_spot();
        if let Some(own) = FeeBox::of(&self.config.fees).filter(|_| has_fees) {
            self.store.save_fee_box(&own)?;
        }
        for fee_box in self.store.fee_boxes()? {
            if let Err(error) = self.share_box(&fee_box).await {
                eprintln!("Fees of options not handed out: {error}");
            }
        }
        Ok(())
    }

    /// The coins in a box that can go out now, the largest first. A miner can pay
    /// the box out of a new block. Such a coin has to rest for about 17 hours, and
    /// until then the network would refuse all others that go out with it. So the
    /// server leaves them to whoever wants to hand them out.
    async fn fees_in(&self, fee_box: &FeeBox) -> Result<Vec<Utxo>> {
        let chain = self.chain()?;
        let mut coins = chain.utxos(&fee_box.locking_bytecode()?).await?;
        coins.retain(|coin| coin.is_plain() && coin.satoshis >= MINER_FEE);
        coins.sort_by_key(|coin| Reverse(coin.satoshis));
        let mut fees = Vec::new();
        if !is_enough(&coins) {
            return Ok(fees);
        }
        let mut mined = HashMap::new();
        for coin in coins {
            if fees.len() == MAX_COINS {
                break;
            }
            if !mined.contains_key(&coin.txid) {
                // One that nobody can read must not keep all the others in the box.
                let is_mined = match chain.transaction(&coin.txid).await {
                    Ok(source) => source.is_coinbase(),
                    Err(error) => {
                        eprintln!("A fee from {} is left in its box: {error}", coin.txid);
                        true
                    }
                };
                mined.insert(coin.txid.clone(), is_mined);
            }
            if !mined[&coin.txid] {
                fees.push(coin);
            }
        }
        Ok(fees)
    }

    async fn share_box(&self, fee_box: &FeeBox) -> Result<()> {
        let coins = self.fees_in(fee_box).await?;
        if !is_enough(&coins) {
            return Ok(());
        }
        let coins = coins.into_iter().map(|coin| Holding {
            txid: coin.txid,
            vout: coin.vout,
            assets: Assets {
                satoshis: coin.satoshis,
                token: None,
            },
        });
        let shared = fee_box.share(&coins.collect::<Vec<_>>())?;
        self.chain()?.broadcast(&shared.transaction).await?;
        Ok(())
    }
}

fn is_enough(coins: &[Utxo]) -> bool {
    coins.iter().map(|coin| coin.satoshis).sum::<i64>() >= LEAST_SHARED
}
