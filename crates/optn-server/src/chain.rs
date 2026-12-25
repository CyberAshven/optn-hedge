//! Reads and writes of the Bitcoin Cash chain.

use crate::electrum::{script_hash, ChainServers, Electrum};
use optn_core::funding::is_p2pkh;
use optn_core::offer::Coin;
use optn_core::tx::{parse_outpoint, TokenAmount, Transaction};
use optn_core::{bail, Result};
use serde::Deserialize;
use serde_json::json;
use std::collections::{HashMap, HashSet};
#[cfg(test)]
use std::sync::Arc;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// So long a coin counts as spent when a transaction from here has spent it. A chain server needs
/// a second or two before its lists show that, and the next one that is asked perhaps longer.
const JUST_SPENT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Utxo {
    pub txid: String,
    pub vout: u32,
    pub satoshis: i64,
    /// 0 or below while in no block.
    pub height: i64,
    pub token: Option<TokenAmount>,
    pub has_nft: bool,
}

impl Utxo {
    pub fn outpoint(&self) -> String {
        format!("{}:{}", self.txid, self.vout)
    }

    /// Nothing on it but satoshis.
    pub fn is_plain(&self) -> bool {
        self.token.is_none() && !self.has_nft
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct HistoryItem {
    #[serde(rename = "tx_hash")]
    pub txid: String,
    pub height: i64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tip {
    pub height: i64,
    /// Median time of the last 11 blocks: the clock transaction locktimes are compared with.
    pub median_time_past: i64,
}

pub struct Chain {
    source: Source,
    /// Coins that transactions from here have spent, and when.
    just_spent: Mutex<HashMap<String, Instant>>,
}

enum Source {
    Electrum(Electrum),
    #[cfg(test)]
    Fake(Arc<crate::testing::FakeChain>),
}

impl From<Electrum> for Chain {
    fn from(electrum: Electrum) -> Chain {
        Chain::of(Source::Electrum(electrum))
    }
}

#[cfg(test)]
impl From<Arc<crate::testing::FakeChain>> for Chain {
    fn from(fake: Arc<crate::testing::FakeChain>) -> Chain {
        Chain::of(Source::Fake(fake))
    }
}

impl Chain {
    fn of(source: Source) -> Chain {
        Chain {
            source,
            just_spent: Mutex::default(),
        }
    }

    /// Finds out which servers answer and are up to date.
    pub async fn look(&self) {
        match &self.source {
            Source::Electrum(electrum) => electrum.look().await,
            #[cfg(test)]
            Source::Fake(fake) => fake.ledger().looks += 1,
        }
    }

    pub fn servers(&self) -> ChainServers {
        match &self.source {
            Source::Electrum(electrum) => electrum.servers(),
            #[cfg(test)]
            Source::Fake(fake) => fake.servers(),
        }
    }

    pub async fn utxos(&self, locking_bytecode: &[u8]) -> Result<Vec<Utxo>> {
        match &self.source {
            Source::Electrum(electrum) => electrum.utxos(locking_bytecode).await,
            #[cfg(test)]
            Source::Fake(fake) => fake.utxos(locking_bytecode),
        }
    }

    /// What a wallet can spend: a coin that a transaction from here has just spent is gone, also
    /// while the chain servers still list it.
    pub async fn unspent(&self, locking_bytecode: &[u8]) -> Result<Vec<Utxo>> {
        let mut coins = self.utxos(locking_bytecode).await?;
        let just_spent = self.just_spent.lock().unwrap();
        coins.retain(|coin| {
            let spent = just_spent.get(&coin.outpoint());
            spent.is_none_or(|at| at.elapsed() >= JUST_SPENT)
        });
        Ok(coins)
    }

    /// Every transaction that pays or spends the script.
    pub async fn history(&self, locking_bytecode: &[u8]) -> Result<Vec<HistoryItem>> {
        match &self.source {
            Source::Electrum(electrum) => {
                electrum
                    .request(
                        "blockchain.scripthash.get_history",
                        json!([script_hash(locking_bytecode)]),
                    )
                    .await
            }
            #[cfg(test)]
            Source::Fake(fake) => fake.history(locking_bytecode),
        }
    }

    pub async fn transaction(&self, txid: &str) -> Result<Transaction> {
        match &self.source {
            Source::Electrum(electrum) => electrum.transaction(txid).await,
            #[cfg(test)]
            Source::Fake(fake) => fake.transaction(txid),
        }
    }

    pub async fn tip(&self) -> Result<Tip> {
        match &self.source {
            Source::Electrum(electrum) => electrum.tip().await,
            #[cfg(test)]
            Source::Fake(fake) => fake.tip(),
        }
    }

    /// Sends a transaction and returns its id. One that the network already has counts as sent.
    pub async fn broadcast(&self, transaction: &Transaction) -> Result<String> {
        let txid = transaction.txid();
        let sent = match &self.source {
            Source::Electrum(electrum) => {
                electrum.broadcast(&txid, &transaction.encode_hex()).await
            }
            #[cfg(test)]
            Source::Fake(fake) => fake.broadcast(transaction),
        };
        if let Err(refused) = sent {
            // The answer may have got lost, or somebody sent the same transaction first.
            match self.transaction(&txid).await {
                Ok(known) if known == *transaction => {}
                _ => return Err(refused),
            }
        }
        let now = Instant::now();
        let spent = transaction
            .inputs
            .iter()
            .map(|input| (input.outpoint(), now));
        let mut just_spent = self.just_spent.lock().unwrap();
        just_spent.retain(|_, at| now.duration_since(*at) < JUST_SPENT);
        just_spent.extend(spent);
        Ok(txid)
    }

    /// Looks the coins up. Only unspent P2PKH coins without a token can pay for something here.
    pub async fn coins(&self, outpoints: &[String]) -> Result<Vec<Coin>> {
        let mut seen = HashSet::new();
        for outpoint in outpoints {
            let (_, vout) = parse_outpoint(outpoint)?;
            let (txid, _) = outpoint.split_once(':').expect("checked above");
            // One coin has one spelling, or it could be named twice.
            if *outpoint != format!("{}:{vout}", txid.to_lowercase()) {
                bail!("Funding outpoint \"{outpoint}\" must be lowercase \"txid:vout\".");
            }
            if !seen.insert(outpoint) {
                bail!("Duplicate funding outpoint {outpoint}.");
            }
        }
        let coins = all(outpoints.iter().map(|outpoint| self.coin(outpoint))).await;
        coins.into_iter().collect()
    }

    async fn coin(&self, outpoint: &str) -> Result<Coin> {
        let (_, vout) = parse_outpoint(outpoint)?;
        let (txid, _) = outpoint.split_once(':').expect("checked above");
        let transaction = self.transaction(txid).await?;
        let Some(output) = transaction.outputs.get(vout as usize) else {
            bail!("Transaction {txid} has no output {vout}.");
        };
        if output.has_token() {
            bail!("Outpoint {outpoint} carries a CashToken; only plain BCH coins can fund a contract.");
        }
        if !is_p2pkh(&output.locking_field) {
            bail!("Outpoint {outpoint} is not a P2PKH output.");
        }
        let unspent = self.unspent(&output.locking_field).await?;
        if !unspent.iter().any(|c| c.txid == txid && c.vout == vout) {
            bail!("Outpoint {outpoint} is already spent or unknown to the chain.");
        }
        Ok(Coin {
            txid: txid.to_string(),
            vout,
            satoshis: output.value as i64,
            locking_bytecode: output.locking_field.clone(),
        })
    }
}

/// Runs futures side by side and returns their results in order.
pub async fn all<F: std::future::Future>(futures: impl Iterator<Item = F>) -> Vec<F::Output> {
    let mut running: Vec<_> = futures.map(|future| (Box::pin(future), None)).collect();
    std::future::poll_fn(|context| {
        let mut waiting = false;
        for (future, result) in running.iter_mut().filter(|(_, result)| result.is_none()) {
            match future.as_mut().poll(context) {
                std::task::Poll::Ready(value) => *result = Some(value),
                std::task::Poll::Pending => waiting = true,
            }
        }
        if waiting {
            std::task::Poll::Pending
        } else {
            std::task::Poll::Ready(())
        }
    })
    .await;
    running
        .into_iter()
        .filter_map(|(_, result)| result)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{payment, spending, FakeChain, Trader, World};
    use optn_core::Error;

    #[tokio::test]
    async fn only_plain_unspent_coins_can_pay() {
        let fake = Arc::new(FakeChain::default());
        let script = Trader::new(11).script();
        let token = [&[0xef], &[1; 32][..], &[0x10, 1], &script].concat();
        let outputs = [script.clone(), token, vec![0x51], script.clone()];
        let txid = fake.add(payment(&outputs.map(|script| (script, 1_000))));
        fake.add(spending(&txid, 3));
        let chain = Chain::from(fake);

        let coin = |vout: &str| format!("{txid}:{vout}");
        let coins = chain.coins(&[coin("0")]).await.unwrap();
        assert_eq!((coins.len(), coins[0].satoshis), (1, 1_000));
        assert_eq!(
            (coins[0].outpoint(), &coins[0].locking_bytecode),
            (coin("0"), &script)
        );
        for (outpoints, expected) in [
            (vec![coin("1")], "carries a CashToken"),
            (vec![coin("2")], "not a P2PKH output"),
            (vec![coin("3")], "already spent"),
            (vec![coin("4")], "has no output 4"),
            (vec![coin("0"), coin("0")], "Duplicate"),
            (vec![coin("0").to_uppercase()], "must be lowercase"),
            (vec![coin("00")], "must be lowercase"),
            (vec!["zz:0".into()], "outpoint"),
            (vec![format!("{}:0", "ab".repeat(32))], "No such"),
        ] {
            let refused = chain.coins(&outpoints).await.unwrap_err().to_string();
            assert!(refused.contains(expected), "{expected}: {refused}");
        }
    }

    /// Pays a coin of the short side to the long one.
    fn spend(world: &World, outpoint: &str, satoshis: i64) -> Transaction {
        let (txid, _) = outpoint.split_once(':').unwrap();
        let mut transaction = spending(txid, 0);
        transaction.outputs = payment(&[(world.long.script(), satoshis.into())]).outputs;
        let sources = world.chain.transaction(txid).unwrap().outputs;
        let signed = transaction.sign_p2pkh_input(0, &world.short.key, &sources);
        signed.unwrap();
        transaction
    }

    #[tokio::test]
    async fn a_coin_that_was_just_spent_from_here_is_gone_for_wallets() {
        let world = World::new(&[]);
        let chain = world.app.chain().unwrap();
        let script = world.short.script();
        let [first, second] = [10_000, 20_000].map(|satoshis| world.fund(&world.short, satoshis));
        let outpoints = |coins: Result<Vec<Utxo>>| {
            let coins = coins.unwrap().into_iter();
            coins.map(|coin| coin.outpoint()).collect::<Vec<_>>()
        };
        // The lists of a chain server are a moment behind.
        world.chain.stop_indexing();
        chain
            .broadcast(&spend(&world, &first, 9_000))
            .await
            .unwrap();
        let both = [first.clone(), second.clone()];
        assert_eq!(outpoints(chain.utxos(&script).await), both);
        assert_eq!(outpoints(chain.unspent(&script).await), both[1..]);
        let refused = chain.coins(&both[..1]).await.unwrap_err();
        assert!(refused.to_string().contains("already spent"), "{refused}");
        // What the network refuses spends nothing.
        world.chain.ledger().refusal = Some("no".into());
        let refused = chain.broadcast(&spend(&world, &second, 19_000)).await;
        assert_eq!(refused, Err(Error::new("no")));
        assert_eq!(outpoints(chain.unspent(&script).await), both[1..]);
        // After a while the chain servers know better: the transaction may have got lost.
        let earlier = Instant::now().checked_sub(JUST_SPENT).unwrap();
        chain.just_spent.lock().unwrap().insert(first, earlier);
        assert_eq!(outpoints(chain.unspent(&script).await), both);
        world.chain.ledger().refusal = None;
        chain
            .broadcast(&spend(&world, &second, 19_000))
            .await
            .unwrap();
        let remembered = chain
            .just_spent
            .lock()
            .unwrap()
            .keys()
            .cloned()
            .collect::<Vec<_>>();
        assert_eq!(remembered, [second]);
    }

    #[tokio::test]
    async fn a_transaction_that_arrived_counts_as_sent() {
        let world = World::new(&[]);
        let chain = world.app.chain().unwrap();
        let spend = |outpoint: String, satoshis| spend(&world, &outpoint, satoshis);
        let coin = world.fund(&world.short, 10_000);
        let transaction = spend(coin.clone(), 9_000);
        world.chain.ledger().loses_answers = true;
        assert_eq!(chain.broadcast(&transaction).await, Ok(transaction.txid()));
        world.chain.ledger().loses_answers = false;
        assert_eq!(chain.broadcast(&transaction).await, Ok(transaction.txid()));
        let conflict = chain.broadcast(&spend(coin, 8_000)).await.unwrap_err();
        assert!(conflict.to_string().contains("conflict"), "{conflict}");
        let cheap = spend(world.fund(&world.short, 10_000), 9_999);
        assert!(chain.broadcast(&cheap).await.is_err());
        assert_eq!(world.chain.ledger().sent, [transaction]);
    }
}
