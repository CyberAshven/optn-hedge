//! Who may act for a public key.

use crate::app::App;
use optn_core::address::address_to_locking_bytecode;
use optn_core::crypto::verify_digest_signature;
use optn_core::offer::Coin;
use optn_core::proof::{check_proof, decode_proof, PROOF_PREFIX};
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
