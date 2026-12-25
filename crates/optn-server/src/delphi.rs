//! Chainlink's BCH/USD price on the Bitcoin Cash chain itself: Delphi, a
//! contract by Riften Labs. A coin with an NFT always lies at the same script,
//! and the commitment of the NFT says the price. Every update spends the coin
//! and makes it again, mostly after 15 to 30 minutes.

use crate::chain::{Chain, Utxo};
use crate::guard::{Reference, Way};
use optn_core::tx::TOKEN_PREFIX;
use optn_core::{bail, Result};

const CATEGORY: &str = "22d2f91c9b52dd81e6bf4b61253e15596feebeff8946c081b295fd8fa31aef18";
const LOCKING_BYTECODE: &str =
    "aa20daa9166145c40e00eaa01f6b52f2775a89b03bd3966f12eddc42f0bb692cf76c87";
/// A mutable NFT with a commitment and no other tokens beside it.
const TOKEN_BITS: u8 = 0x61;
const COMMITMENT_BYTES: usize = 26;
/// Between two updates there were never more than 45 minutes, apart from two
/// failures in the first days.
pub const MAX_AGE_MS: i64 = 3_600_000;

/// The newest price. While two chain servers answer, one of them alone cannot
/// make it up: the transaction has to hold what the server lists, and a second
/// server has to know it. Anybody can send coins to the script, so the list is
/// read like the one of a wallet, which may be too long.
pub async fn read(chain: &Chain) -> Result<Reference> {
    let coins = chain.unspent(&[bytes(LOCKING_BYTECODE)]).await?;
    let priced = coins.iter().flatten().filter_map(|coin| {
        let commitment = commitment_of(coin)?;
        Some((coin, commitment, price_in(&commitment)?))
    });
    let Some((coin, commitment, price)) = priced.max_by_key(|(_, _, price)| price.at_ms) else {
        bail!("Delphi: there is no price on the chain");
    };
    let transaction = chain.transaction(&coin.txid).await?;
    let output = transaction.outputs.get(coin.vout as usize);
    let is_there = output.is_some_and(|output| output.locking_field == locking_field(&commitment));
    if !is_there || !chain.has(&coin.txid).await? {
        bail!("Delphi: a chain server listed a price that is not on the chain");
    }
    Ok(price)
}

fn bytes(constant: &str) -> Vec<u8> {
    hex::decode(constant).expect("the constant is hex")
}

fn commitment_of(coin: &Utxo) -> Option<[u8; COMMITMENT_BYTES]> {
    let nft = coin.nft.as_ref().filter(|nft| nft.category == CATEGORY)?;
    hex::decode(&nft.commitment_hex).ok()?.try_into().ok()
}

/// Little endian: the time in seconds (6 bytes), a constant (2), the number of
/// the update (4), the price in cents (4) and more that is not needed here.
fn price_in(commitment: &[u8; COMMITMENT_BYTES]) -> Option<Reference> {
    let number = |from: usize, to: usize| {
        let digits = commitment[from..to].iter().rev();
        digits.fold(0, |number, digit| number << 8 | i64::from(*digit))
    };
    let (seconds, cents) = (number(0, 6), number(12, 16));
    (seconds > 0 && cents > 0).then_some(Reference {
        price: cents as f64 / 100.0,
        at_ms: seconds * 1_000,
        way: Way::BitcoinCash,
    })
}

/// The output that says so: the token first, then the script.
fn locking_field(commitment: &[u8; COMMITMENT_BYTES]) -> Vec<u8> {
    let mut category = bytes(CATEGORY);
    category.reverse();
    let mut field = vec![TOKEN_PREFIX];
    field.extend(category);
    field.extend([TOKEN_BITS, COMMITMENT_BYTES as u8]);
    field.extend(commitment);
    field.extend(bytes(LOCKING_BYTECODE));
    field
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::testing::{payment_of, FakeChain};
    use optn_core::tx::TxOutput;
    use std::sync::Arc;

    /// What the chain held on 25 December 2026, 22:18.
    const REAL: &str = "dbc02e6b00006400cc02000086480000a4480000a2b12e6b0000";

    fn commitment(cents: u32, seconds: i64) -> [u8; COMMITMENT_BYTES] {
        let mut commitment: [u8; COMMITMENT_BYTES] = bytes(REAL).try_into().unwrap();
        commitment[..6].copy_from_slice(&seconds.to_le_bytes()[..6]);
        commitment[12..16].copy_from_slice(&cents.to_le_bytes());
        commitment
    }

    /// The coin with a price that was said at this time.
    pub(crate) fn coin(cents: u32, seconds: i64) -> TxOutput {
        TxOutput::new(1_000, locking_field(&commitment(cents, seconds))).unwrap()
    }

    fn at(chain: &Arc<FakeChain>, coin: TxOutput) -> String {
        chain.add(payment_of(vec![coin]))
    }

    async fn price(chain: &Arc<FakeChain>) -> Result<(f64, i64)> {
        let read = read(&Chain::from(chain.clone())).await?;
        assert_eq!(read.way, Way::BitcoinCash);
        Ok((read.price, read.at_ms))
    }

    #[tokio::test]
    async fn the_price_is_read_from_the_newest_coin() {
        let chain = Arc::new(FakeChain::default());
        let none = price(&chain).await.unwrap_err().to_string();
        assert_eq!(none, "Delphi: there is no price on the chain");
        let real = TxOutput::new(1_000, locking_field(&bytes(REAL).try_into().unwrap())).unwrap();
        at(&chain, real);
        assert_eq!(price(&chain).await, Ok((185.66, 1_798_226_139_000)));
        at(&chain, coin(18_700, 1_798_226_138));
        assert_eq!(price(&chain).await, Ok((185.66, 1_798_226_139_000)));
        at(&chain, coin(18_701, 1_798_226_140));
        assert_eq!(price(&chain).await, Ok((187.01, 1_798_226_140_000)));
    }

    #[tokio::test]
    async fn other_coins_at_the_script_say_nothing() {
        let chain = Arc::new(FakeChain::default());
        let changed = |change: &dyn Fn(&mut Vec<u8>)| {
            let mut coin = coin(18_566, 1_798_226_139);
            change(&mut coin.locking_field);
            coin
        };
        at(
            &chain,
            TxOutput::new(1_000, bytes(LOCKING_BYTECODE)).unwrap(),
        );
        // Another token, a commitment that is one byte shorter or longer, no price and no time.
        at(&chain, changed(&|field| field[1] ^= 1));
        at(
            &chain,
            changed(&|field| {
                field[34] = 25;
                field.remove(35);
            }),
        );
        at(
            &chain,
            changed(&|field| {
                field[34] = 27;
                field.insert(35, 1);
            }),
        );
        at(&chain, coin(0, 1_798_226_139));
        at(&chain, coin(18_566, 0));
        assert!(price(&chain).await.is_err());
        at(&chain, coin(1, 1));
        assert_eq!(price(&chain).await, Ok((0.01, 1_000)));
    }

    #[tokio::test]
    async fn one_chain_server_cannot_make_a_price_up() {
        let chain = Arc::new(FakeChain::default());
        let txid = at(&chain, coin(18_566, 1_798_226_139));
        chain.ledger().made_up = Some(txid);
        let refused = price(&chain).await.unwrap_err().to_string();
        assert!(refused.contains("not on the chain"), "{refused}");
        // It lists another commitment than the transaction holds.
        chain.ledger().made_up = None;
        chain.ledger().listed_commitment = Some(hex::encode(commitment(20_000, 1_798_226_139)));
        let refused = price(&chain).await.unwrap_err().to_string();
        assert!(refused.contains("not on the chain"), "{refused}");
        chain.ledger().listed_commitment = None;
        assert!(price(&chain).await.is_ok());
    }
}
