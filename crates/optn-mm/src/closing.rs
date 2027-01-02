// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! Ending a contract before its time. That needs both sides, and the bot agrees
//! to what the other one proposes when it is fair: when the bot gets what the
//! contract is worth to it at the price of now.

use crate::Bot;
use optn_core::checks::check_prepared_close;
use optn_core::economy::payouts_at_price;
use optn_core::types::{Contract, ContractStatus, MutualClose, SessionStatus, Side};
use serde_json::json;

/// How long the bot leaves a proposal alone that it did not agree to.
const REST_SECONDS: i64 = 60;

fn is_fair(offered: i128, worth: i128, gives_away_bps: u32) -> bool {
    offered * 10_000 >= worth * (10_000 - i128::from(gives_away_bps))
}

/// The side of the bot in a contract, and the proposal that waits for its signature.
fn proposal<'a>(contract: &'a Contract, me: &str, now_ms: i64) -> Option<(Side, &'a MutualClose)> {
    let mut sides = [Side::Short, Side::Long].into_iter();
    let side = sides.find(|side| contract.public_key(*side) == me)?;
    let close = contract.mutual_close.as_ref()?;
    let is_signed = match side {
        Side::Short => close.short_signed,
        Side::Long => close.long_signed,
    };
    let is_running = matches!(
        contract.status,
        ContractStatus::Funded | ContractStatus::SettlementReady
    );
    let is_open = close.status == SessionStatus::CollectingSignatures;
    (is_running && is_open && !is_signed && close.expires_at_ms > now_ms).then_some((side, close))
}

impl Bot {
    /// Signs the early closes that others propose and that are fair.
    pub fn close_early(&mut self, now_seconds: i64) -> Result<Vec<String>, String> {
        let mut log = Vec::new();
        let Some(gives_away_bps) = self.config.early_close_bps else {
            return Ok(log);
        };
        let me = self.key.public_key_hex();
        for contract in self.contracts()? {
            let address = &contract.contract_address;
            let Some((side, close)) = proposal(&contract, &me, now_seconds * 1_000) else {
                continue;
            };
            // A new proposal for the same contract is another one.
            let id = format!("{address} {}", close.proposed_at_ms);
            if self.resting.contains(&id, now_seconds) {
                continue;
            }
            log.push(
                match self.agree_to_close(&contract, side, close, gives_away_bps, now_seconds) {
                    Ok(satoshis) => format!("closed {address} early for {satoshis} sats"),
                    Err(e) => {
                        self.resting.add(id, now_seconds, REST_SECONDS);
                        format!("did not close {address} early: {e}")
                    }
                },
            );
        }
        Ok(log)
    }

    fn agree_to_close(
        &self,
        contract: &Contract,
        side: Side,
        close: &MutualClose,
        gives_away_bps: u32,
        now_seconds: i64,
    ) -> Result<i128, String> {
        // The address of the contract stands for all of its terms, and a signature
        // for other terms is worth nothing.
        let plan = check_prepared_close(contract, close, &self.key.public_key_hex())?;
        let mut oracles = self.oracles.iter();
        let oracle = oracles.find(|oracle| oracle.public_key == contract.oracle_public_key);
        let price = self.current_price(oracle.ok_or("unknown oracle")?, now_seconds)?;
        let worth = payouts_at_price(&contract.payout_terms(), price.into());
        let (offered, worth) = match side {
            Side::Short => (plan.payouts.short, worth.short),
            Side::Long => (plan.payouts.long, worth.long),
        };
        if !is_fair(offered, worth, gives_away_bps) {
            return Err(format!("it pays {offered} sats, and {worth} is right"));
        }
        let signature = hex::encode(plan.sign(&self.key)?);
        let path = format!(
            "/api/v1/contracts/{}/mutual-close",
            contract.contract_address
        );
        let signed = json!({ "side": side, "signatureHex": signature });
        self.call("POST", &path, Some(signed))?;
        Ok(offered)
    }
}

#[cfg(test)]
mod tests {
    use super::is_fair;

    #[test]
    fn a_close_is_fair_when_the_bot_loses_no_more_than_it_agreed_to() {
        assert!(is_fair(1_000_000, 1_000_000, 0) && is_fair(1_000_001, 1_000_000, 0));
        assert!(!is_fair(999_999, 1_000_000, 0));
        assert!(is_fair(995_000, 1_000_000, 50));
        assert!(!is_fair(994_999, 1_000_000, 50));
    }
}
