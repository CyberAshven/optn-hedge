//! The dollar tokens options are struck in, and the test dollar of chipnet with
//! the script that gives it away (`contracts/faucet.cash`).

use crate::address::Network;
use crate::draft::{largest_first, locking_bytecode_of_key, Draft, Holding, WalletCoin};
use crate::offer::code;
use crate::script::{p2sh32_locking_bytecode, push_data, push_number};
use crate::tx::{Assets, TokenAmount, SEQUENCE_FINAL};
use crate::{bail, Result};
use serde::Serialize;

const FAUCET_CODE_HEX: &str = include_str!("faucet_covenant.hex");

/// A token that is worth one dollar, or stands in for one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DollarToken {
    pub category: &'static str,
    pub symbol: &'static str,
    pub name: &'static str,
    pub decimals: u8,
}

/// Test dollars one claim gives: 10,000.00.
pub const TEST_DOLLARS_PER_CLAIM: i64 = 1_000_000;
const TEST_DOLLAR: DollarToken = DollarToken {
    category: "9b785712700e540bd2cdf87a62588c7d19987c4da9d93c2a32d00188b90bc7ef",
    symbol: "TEST-USD",
    name: "OPTN Hedge test dollar",
    decimals: 2,
};

/// The tokens options may be struck in. There are none on mainnet before the
/// option contract has been audited.
pub fn dollar_tokens(network: Network) -> &'static [DollarToken] {
    match network {
        Network::Mainnet => &[],
        Network::Chipnet => &[TEST_DOLLAR],
    }
}

fn faucet_redeem_script() -> Vec<u8> {
    let mut script = Vec::new();
    push_number(&mut script, TEST_DOLLARS_PER_CLAIM.into());
    script.extend(code(FAUCET_CODE_HEX));
    script
}

/// Where the test dollars wait for whoever wants some.
pub fn faucet_locking_bytecode() -> Vec<u8> {
    p2sh32_locking_bytecode(&faucet_redeem_script())
}

/// Takes one claim out of the faucet's `coin`. The tokens go to the wallet key
/// that pays the miner fee.
pub fn build_claim(coin: &Holding, wallet: &[WalletCoin]) -> Result<Draft> {
    let Some(payer) = largest_first(wallet, None).into_iter().next() else {
        bail!("Claiming test dollars takes a little BCH for the miner fee.");
    };
    let token = coin.assets.token.as_ref();
    let Some(token) = token.filter(|token| token.amount > TEST_DOLLARS_PER_CLAIM) else {
        bail!("The faucet is empty.");
    };
    let rest = Assets {
        satoshis: coin.assets.satoshis,
        token: Some(TokenAmount {
            category: token.category.clone(),
            amount: token.amount - TEST_DOLLARS_PER_CLAIM,
        }),
    };
    let faucet = faucet_locking_bytecode();
    let mut unlocking = Vec::new();
    push_data(&mut unlocking, &faucet_redeem_script());
    let mut draft = Draft::new(0);
    draft.spend(coin, &faucet, unlocking, SEQUENCE_FINAL)?;
    draft.pay(&rest, &faucet)?;
    draft.complete(wallet, &locking_bytecode_of_key(&payer.public_key)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::anyhedge::tests::key;

    #[test]
    fn a_claim_takes_its_share_and_leaves_the_rest() {
        let coin = |amount| Holding {
            txid: "ab".repeat(32),
            vout: 1,
            assets: Assets {
                satoshis: 1_000,
                token: Some(TokenAmount {
                    category: "cd".repeat(32),
                    amount,
                }),
            },
        };
        let payer = WalletCoin {
            public_key: key(3).public_key_hex(),
            coin: Holding {
                txid: "ef".repeat(32),
                vout: 0,
                assets: Assets {
                    satoshis: 10_000,
                    token: None,
                },
            },
        };
        let wallet = [payer];
        let draft = build_claim(&coin(TEST_DOLLARS_PER_CLAIM + 5), &wallet).unwrap();
        let held = |index: usize| {
            let output = &draft.unsigned.transaction.outputs[index];
            let (assets, locking) = output.contents().unwrap();
            (assets.token.unwrap().amount, locking)
        };
        assert_eq!(held(0), (5, &faucet_locking_bytecode()[..]));
        let home = key(3).p2pkh_locking_bytecode();
        assert_eq!(held(1), (TEST_DOLLARS_PER_CLAIM, &home[..]));
        assert_eq!(draft.unsigned.transaction.outputs[0].value, 1_000);
        assert_eq!(draft.signers, [(1, key(3).public_key_hex())]);

        assert!(build_claim(&coin(TEST_DOLLARS_PER_CLAIM + 1), &wallet).is_ok());
        assert!(build_claim(&coin(TEST_DOLLARS_PER_CLAIM), &wallet).is_err());
        assert!(build_claim(&coin(TEST_DOLLARS_PER_CLAIM + 5), &[]).is_err());
    }

    #[test]
    fn mainnet_has_no_dollar_yet() {
        assert!(dollar_tokens(Network::Mainnet).is_empty());
        assert_eq!(dollar_tokens(Network::Chipnet).len(), 1);
    }
}
