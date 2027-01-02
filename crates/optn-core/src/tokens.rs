// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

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

/// No dollar token here counts finer than this.
const MOST_DECIMALS: u8 = 6;

impl DollarToken {
    /// What `units` of it are in millionths of a dollar, to compare amounts of two tokens.
    pub fn millionths(&self, units: i64) -> i128 {
        i128::from(units) * 10i128.pow((MOST_DECIMALS - self.decimals).into())
    }
}

/// Test dollars one claim gives: 10,000.00.
pub const TEST_DOLLARS_PER_CLAIM: i64 = 1_000_000;
const TEST_DOLLAR: DollarToken = DollarToken {
    category: "9b785712700e540bd2cdf87a62588c7d19987c4da9d93c2a32d00188b90bc7ef",
    symbol: "TEST-USD",
    name: "OPTN Hedge test dollar",
    decimals: 2,
};
/// The dollars of mainnet, as their issuers publish them: paryonusd.com and
/// docs.riftenlabs.com/moria. MUSD is the one of Moria v2; v1 had 2 decimals.
const REAL_DOLLARS: [DollarToken; 2] = [
    DollarToken {
        category: "2469acc5afa4b10cb5b5c04afb89c3a3ffd61c5da9c01e26d00951cae2a02544",
        symbol: "PUSD",
        name: "ParyonUSD",
        decimals: 2,
    },
    DollarToken {
        category: "905c7a59452f4d2bad9a5d4938dd1c3e08aa77148b34d42ec5d5b7e419216e70",
        symbol: "MUSD",
        name: "Moria USD",
        decimals: 6,
    },
];

/// The tokens options may be struck in. Whoever runs a server chooses among them.
pub fn dollar_tokens(network: Network) -> &'static [DollarToken] {
    match network {
        Network::Mainnet => &REAL_DOLLARS,
        Network::Chipnet => &[TEST_DOLLAR],
    }
}

/// The one of these tokens with this symbol.
pub fn dollar_token(network: Network, symbol: &str) -> Option<&'static DollarToken> {
    let mut known = dollar_tokens(network).iter();
    known.find(|token| token.symbol.eq_ignore_ascii_case(symbol))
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
    fn each_network_has_dollars_of_its_own() {
        let found = |network, symbol| {
            dollar_token(network, symbol).map(|token| (&token.category[..8], token.decimals))
        };
        assert_eq!(found(Network::Mainnet, "PUSD"), Some(("2469acc5", 2)));
        assert_eq!(found(Network::Mainnet, "musd"), Some(("905c7a59", 6)));
        assert_eq!(found(Network::Chipnet, "TEST-USD"), Some(("9b785712", 2)));
        assert_eq!(found(Network::Mainnet, "TEST-USD"), None);
        assert_eq!(found(Network::Chipnet, "PUSD"), None);
    }

    #[test]
    fn a_dollar_is_as_much_in_every_token() {
        for token in [Network::Mainnet, Network::Chipnet]
            .map(dollar_tokens)
            .concat()
        {
            assert!(token.decimals <= MOST_DECIMALS, "{}", token.symbol);
            let dollar = 10i64.pow(token.decimals.into());
            assert_eq!(token.millionths(dollar), 1_000_000, "{}", token.symbol);
            assert!(token.millionths(i64::MAX) > 0, "{}", token.symbol);
        }
    }
}
