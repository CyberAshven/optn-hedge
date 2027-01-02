// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! Who may act for a public key.

use crate::app::App;
use optn_core::address::address_to_locking_bytecode;
use optn_core::crypto::{hash160, parse_public_key, verify_digest_signature};
use optn_core::offer::Coin;
use optn_core::proof::{check_proof, decode_proof, PROOF_PREFIX};
use optn_core::script::p2pkh_locking_bytecode;
use optn_core::tx::TxOutput;
use optn_core::{bail, Error, Result};

pub enum Authorization {
    /// The key signed the digest.
    Signature,
    /// The owner signed a transaction that spends these coins and can never be mined.
    Proof(Vec<Coin>),
}

impl App {
    /// Checks that `public_key` agreed to `digest`: with a signature over it, or
    /// with `proof:` and a transaction (for wallets that sign no messages).
    pub async fn authorize(
        &self,
        digest: &[u8; 32],
        public_key: &str,
        signature: &str,
    ) -> Result<Authorization> {
        let signature = signature.trim();
        let Some(proof_hex) = signature.strip_prefix(PROOF_PREFIX) else {
            if verify_digest_signature(digest, public_key, signature) {
                return Ok(Authorization::Signature);
            }
            bail!("signature does not verify");
        };
        let proof = decode_proof(proof_hex)?;
        let outpoints: Vec<_> = proof.inputs.iter().map(|input| input.outpoint()).collect();
        let coins = self.chain()?.coins(&outpoints).await?;
        let sources: Result<Vec<_>> = coins
            .iter()
            .map(|coin| TxOutput::new(coin.satoshis, coin.locking_bytecode.clone()))
            .collect();
        check_proof(&proof, digest, public_key, &sources?)?;
        Ok(Authorization::Proof(coins))
    }

    /// Looks up coins that `public_key` named with a signature. It only speaks
    /// for coins on its own address; a proof spends the coins, so it speaks for
    /// any coin of the wallet.
    pub async fn coins_of_key(&self, outpoints: &[String], public_key: &str) -> Result<Vec<Coin>> {
        let own = p2pkh_locking_bytecode(&hash160(&parse_public_key(public_key)?));
        let coins = self.chain()?.coins(outpoints).await?;
        if let Some(coin) = coins.iter().find(|coin| coin.locking_bytecode != own) {
            bail!(
                "Funding outpoint {} is not locked to the P2PKH address of the key that signed.",
                coin.outpoint()
            );
        }
        Ok(coins)
    }

    /// The script of an address of this server's network.
    pub fn locking_bytecode_of(&self, address: &str) -> Result<Vec<u8>> {
        let prefix = self.config.network.prefix();
        let has_prefix = address
            .split_once(':')
            .is_some_and(|(given, _)| given.eq_ignore_ascii_case(prefix));
        if !has_prefix {
            bail!("Address must start with {prefix}:");
        }
        address_to_locking_bytecode(address)
            .map_err(|_| Error::new(format!("Invalid Bitcoin Cash address: {address}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{spending, World};
    use optn_core::proof::build_proof;

    const DIGEST: [u8; 32] = [5; 32];

    #[tokio::test]
    async fn a_signature_or_a_transaction_that_is_never_mined_authorizes() {
        let world = World::new(&[]);
        let (app, trader) = (&world.app, &world.short);
        let key = trader.public_key();
        let signature = format!(" {} ", trader.sign(&DIGEST));
        let signed = app.authorize(&DIGEST, &key, &signature).await.unwrap();
        assert!(matches!(signed, Authorization::Signature));
        assert!(app.authorize(&[6; 32], &key, &signature).await.is_err());
        let other_key = world.long.public_key();
        assert!(app
            .authorize(&DIGEST, &other_key, &signature)
            .await
            .is_err());

        let coin = world.fund(trader, 20_000);
        let coins = app
            .chain()
            .unwrap()
            .coins(std::slice::from_ref(&coin))
            .await
            .unwrap();
        let proof = build_proof(&coins, &DIGEST, &trader.script()).unwrap();
        let mut transaction = proof.transaction;
        let unsigned = format!("proof:{}", transaction.encode_hex());
        assert!(app.authorize(&DIGEST, &key, &unsigned).await.is_err());
        transaction
            .sign_p2pkh_input(0, &trader.key, &proof.sources)
            .unwrap();
        let proof = format!("proof:{}", transaction.encode_hex());
        match app.authorize(&DIGEST, &key, &proof).await.unwrap() {
            Authorization::Proof(proven) => assert_eq!(proven, coins),
            Authorization::Signature => panic!("not a signature"),
        }
        assert!(app.authorize(&[6; 32], &key, &proof).await.is_err());
        assert!(app.authorize(&DIGEST, &other_key, &proof).await.is_err());
        // The node would refuse it for decades.
        assert!(app.chain().unwrap().broadcast(&transaction).await.is_err());

        world
            .chain
            .add(spending(coin.split_once(':').unwrap().0, 0));
        let refused = app.authorize(&DIGEST, &key, &proof).await.err().unwrap();
        assert!(refused.to_string().contains("already spent"), "{refused}");
    }

    #[test]
    fn addresses_of_another_network_are_refused() {
        let world = World::new(&[]);
        let address = world.short.address();
        let script = world.app.locking_bytecode_of(&address);
        assert_eq!(script, Ok(world.short.script()));
        let upper = address.to_uppercase();
        assert_eq!(
            world.app.locking_bytecode_of(&upper),
            Ok(world.short.script())
        );
        let bare = address.trim_start_matches("bchtest:");
        for wrong in [bare, &format!("bitcoincash:{bare}"), &address[..40], ""] {
            assert!(world.app.locking_bytecode_of(wrong).is_err(), "{wrong}");
        }
    }
}
