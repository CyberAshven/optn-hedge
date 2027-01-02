// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! Where the fees of options go (`contracts/fee_box.cash`). Offers name the
//! address of the box, so nobody has to know the recipients to pay them. Anyone
//! can send its coins on, without a key, in equal parts and to nobody else.

use crate::crypto::hash256;
use crate::draft::{Draft, Holding};
use crate::fees::FeeConfig;
use crate::offer::Unsigned;
use crate::script::{p2sh32_locking_bytecode, push_data, push_number};
use crate::tx::{Assets, SEQUENCE_FINAL};
use crate::{bail, Error, Result};
use serde::{Deserialize, Serialize};

const FEE_BOX_CODE_HEX: &str = include_str!("fee_box_covenant.hex");
/// The covenant hands out no less than this at once.
pub const LEAST_SHARED: i64 = 50_000;
/// What the covenant leaves for the miner: for each input, and once more. A coin
/// that holds less cannot be shared.
pub const MINER_FEE: i64 = 200;
/// Coins in one transaction. The script of the first looks at every one of them, and
/// with three recipients the network lets it do so for 42.
pub const MAX_COINS: usize = 40;

/// One box for one set of recipients. Another set has another address, and so does
/// another version of the covenant. A server that keeps its boxes still finds what
/// came into them before an update.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeeBox {
    /// The covenant that the box was made with, in hex.
    code: String,
    /// The locking scripts of the recipients, in hex.
    recipients: Vec<String>,
}

impl FeeBox {
    /// The box for the recipients of these settings. Without one there is no fee.
    pub fn of(config: &FeeConfig) -> Option<FeeBox> {
        let recipients = config.recipients.iter();
        let recipients = recipients.map(|recipient| hex::encode(&recipient.locking_bytecode));
        let recipients: Vec<_> = recipients.collect();
        let code = FEE_BOX_CODE_HEX.trim().to_owned();
        (!recipients.is_empty()).then_some(FeeBox { code, recipients })
    }

    fn scripts(&self) -> Result<Vec<Vec<u8>>> {
        let scripts = self.recipients.iter().map(hex::decode);
        let scripts = scripts.collect::<std::result::Result<_, _>>();
        scripts.map_err(|_| Error::new("A recipient of the fees has no valid script."))
    }

    fn redeem_script(&self) -> Result<Vec<u8>> {
        let mut chain = Vec::new();
        for script in self.scripts()? {
            chain.extend(script);
            chain = hash256(&chain).to_vec();
        }
        let mut script = Vec::new();
        push_number(&mut script, self.recipients.len() as i128);
        push_data(&mut script, &chain);
        let code = hex::decode(&self.code);
        script.extend(code.map_err(|_| Error::new("The covenant of a fee box is not valid."))?);
        Ok(script)
    }

    /// What an offer calls the address of this box.
    pub fn script_hash(&self) -> Result<String> {
        Ok(hex::encode(hash256(&self.redeem_script()?)))
    }

    pub fn locking_bytecode(&self) -> Result<Vec<u8>> {
        Ok(p2sh32_locking_bytecode(&self.redeem_script()?))
    }

    /// Hands out what `coins` of this box hold. Nobody signs.
    pub fn share(&self, coins: &[Holding]) -> Result<Unsigned> {
        if !(1..=MAX_COINS).contains(&coins.len()) {
            bail!("One transaction shares 1 to {MAX_COINS} coins.");
        }
        let (locking, script) = (self.locking_bytecode()?, self.redeem_script()?);
        let mut unlocking = Vec::new();
        push_data(&mut unlocking, &script);
        let mut draft = Draft::new(0);
        for coin in coins {
            draft.spend(coin, &locking, unlocking.clone(), SEQUENCE_FINAL)?;
        }
        if coins.iter().any(|coin| coin.assets.satoshis < MINER_FEE) {
            bail!("A coin of less than {MINER_FEE} sats costs more than it brings.");
        }
        let held: i64 = coins.iter().map(|coin| coin.assets.satoshis).sum();
        if held < LEAST_SHARED {
            bail!("Fees are shared from {LEAST_SHARED} sats on.");
        }
        let count = self.recipients.len() as i64;
        let part = Assets {
            satoshis: held / count,
            token: None,
        };
        for script in self.scripts()? {
            draft.pay(&part, &script)?;
        }
        let miner_fee = draft.signed_size() as i64;
        if miner_fee > (coins.len() as i64 + 1) * MINER_FEE {
            bail!("The transaction is larger than the covenant pays for.");
        }
        for output in &mut draft.unsigned.transaction.outputs {
            output.value = ((held - miner_fee) / count) as u64;
        }
        Ok(draft.unsigned)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::address::p2pkh_address;

    fn fee_box(count: u8) -> FeeBox {
        let mut config = FeeConfig::default();
        for n in 1..=count {
            config.add_recipient(format!("{n}"), p2pkh_address("bchtest", &[n; 20]));
        }
        FeeBox::of(&config).unwrap()
    }

    fn coins(satoshis: &[i64]) -> Vec<Holding> {
        let coins = satoshis.iter().zip(0..);
        let coins = coins.map(|(&satoshis, vout)| Holding {
            txid: "ab".repeat(32),
            vout,
            assets: Assets {
                satoshis,
                token: None,
            },
        });
        coins.collect()
    }

    #[test]
    fn every_set_of_recipients_has_a_box_of_its_own() {
        assert_eq!(FeeBox::of(&FeeConfig::default()), None);
        let boxes = [1, 2, 3].map(fee_box);
        let hashes = boxes.each_ref().map(|one| one.script_hash().unwrap());
        assert!(hashes[0] != hashes[1] && hashes[1] != hashes[2] && hashes[0] != hashes[2]);
        let turned = FeeBox {
            recipients: boxes[1].recipients.iter().rev().cloned().collect(),
            ..boxes[1].clone()
        };
        assert_ne!(turned.script_hash().unwrap(), hashes[1]);
        let locking = boxes[1].locking_bytecode().unwrap();
        assert_eq!(hex::encode(&locking), format!("aa20{}87", hashes[1]));
        // What a server keeps is enough to find the box again.
        let kept = serde_json::to_string(&boxes[1]).unwrap();
        assert_eq!(serde_json::from_str::<FeeBox>(&kept).unwrap(), boxes[1]);
        // One made with an earlier covenant keeps the address that its offers name.
        let earlier = kept.replace(FEE_BOX_CODE_HEX.trim(), "51");
        let earlier: FeeBox = serde_json::from_str(&earlier).unwrap();
        assert_ne!(earlier.script_hash().unwrap(), hashes[1]);
        assert!(earlier.redeem_script().unwrap().ends_with(&[0x51]));
    }

    #[test]
    fn the_recipients_share_all_but_the_miner_fee() {
        for count in 1..=3 {
            let held = [60_000, 40_000, 1_000];
            let shared = fee_box(count).share(&coins(&held)).unwrap().transaction;
            assert_eq!(shared.outputs.len(), usize::from(count));
            let paid: Vec<_> = shared.outputs.iter().map(|output| output.sats()).collect();
            assert!(paid.iter().all(|part| *part == paid[0]));
            let fee = 101_000 - paid.iter().sum::<i128>();
            let size = shared.encode().len() as i128;
            assert!((size..size + 3).contains(&fee), "{fee} for {size} bytes");
            assert!(fee <= 4 * i128::from(MINER_FEE));
        }
    }

    #[test]
    fn it_shares_from_its_least_on_and_forty_coins_at_most() {
        let share = |held: &[i64]| fee_box(3).share(&coins(held));
        assert!(share(&[LEAST_SHARED]).is_ok());
        assert!(share(&[LEAST_SHARED - 1]).is_err());
        assert!(share(&[]).is_err());
        assert!(share(&[LEAST_SHARED, MINER_FEE]).is_ok());
        assert!(share(&[LEAST_SHARED, MINER_FEE - 1]).is_err());
        assert!(share(&[2_000; MAX_COINS]).is_ok());
        assert!(share(&[2_000; MAX_COINS + 1]).is_err());
    }
}
