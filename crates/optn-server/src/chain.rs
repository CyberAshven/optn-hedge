// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! Reads and writes of the Bitcoin Cash chain.

use crate::electrum::{ChainServers, Electrum, NotSent, SEATS, TOO_LONG};
use crate::nodes::Nodes;
use optn_core::funding::is_p2pkh;
use optn_core::offer::Coin;
use optn_core::tx::{parse_outpoint, TokenAmount, Transaction};
use optn_core::{bail, Error, Result};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
#[cfg(test)]
use std::sync::Arc;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tokio::sync::Semaphore;

/// So long a coin counts as spent when a transaction from here has spent it. A chain server needs
/// a second or two before its lists show that, and the next one that is asked perhaps longer.
const JUST_SPENT: Duration = Duration::from_secs(60);
/// Most coins that a wallet can have here. An address can have a hundred thousand.
pub const MAX_WALLET_COINS: usize = 10_000;
pub const TOO_MANY_COINS: &str =
    "These addresses have more than 10,000 coins, which is more than this server can list.";
/// So long an address with more of them is not looked up again.
const CROWDED_FOR: Duration = Duration::from_secs(3_600);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Utxo {
    pub txid: String,
    pub vout: u32,
    pub satoshis: i64,
    /// 0 or below while in no block.
    pub height: i64,
    pub token: Option<TokenAmount>,
    pub nft: Option<Nft>,
}

/// The NFT on a coin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Nft {
    /// In display order, like a txid.
    pub category: String,
    pub commitment_hex: String,
}

impl Utxo {
    pub fn outpoint(&self) -> String {
        format!("{}:{}", self.txid, self.vout)
    }

    /// Nothing on it but satoshis.
    pub fn is_plain(&self) -> bool {
        self.token.is_none() && self.nft.is_none()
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

/// How a payout went out.
#[derive(Debug, PartialEq, Eq)]
pub enum Sent {
    /// A chain server has it.
    ByServers,
    /// Only nodes of the network have it. The chain servers will show it once they are back.
    ByNodes,
}

pub struct Chain {
    source: Source,
    /// For payouts that no chain server takes. `None` when no node is listed.
    pub nodes: Option<Nodes>,
    /// Coins that transactions from here have spent, with the id of the transaction and when it
    /// was sent.
    just_spent: Mutex<HashMap<String, (String, Instant)>>,
    /// Scripts with too many coins, and when that turned out.
    crowded: Mutex<HashMap<Vec<u8>, Instant>>,
    /// For what visitors want to know, so that a contract does not have to wait for all of them.
    turns: Semaphore,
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
            nodes: None,
            just_spent: Mutex::default(),
            crowded: Mutex::default(),
            turns: Semaphore::new(SEATS),
        }
    }

    pub fn with_nodes(self, nodes: Option<Nodes>) -> Chain {
        Chain { nodes, ..self }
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

    pub async fn has_coins(&self, locking_bytecode: &[u8]) -> Result<bool> {
        match &self.source {
            Source::Electrum(electrum) => electrum.has_coins(locking_bytecode).await,
            #[cfg(test)]
            Source::Fake(fake) => fake.has_coins(locking_bytecode),
        }
    }

    /// What a wallet can spend at each of these scripts. A coin that a transaction from here has
    /// just spent is gone, also while the chain servers still list it.
    pub async fn unspent(&self, scripts: &[Vec<u8>]) -> Result<Vec<Vec<Utxo>>> {
        let mut wallet = self.wallet_coins(scripts).await?;
        let spender = |coin: &Utxo| self.just_spent_by(&coin.outpoint());
        let mut known = HashSet::new();
        for txid in (wallet.iter().flatten().filter_map(spender)).collect::<HashSet<_>>() {
            if self.has(&txid).await? {
                known.insert(txid);
            }
        }
        for coins in &mut wallet {
            coins.retain(|coin| spender(coin).is_none_or(|txid| !known.contains(&txid)));
        }
        Ok(wallet)
    }

    /// The lists of a chain server, if they are not too long for a wallet.
    async fn wallet_coins(&self, scripts: &[Vec<u8>]) -> Result<Vec<Vec<Utxo>>> {
        if scripts.iter().any(|script| self.is_crowded(script)) {
            bail!("{TOO_MANY_COINS}");
        }
        // Most addresses of a wallet are empty, and that is a short answer.
        let turn = self.turns.acquire().await;
        let filled = all(scripts.iter().map(|script| self.has_coins(script))).await;
        drop(turn);
        let filled = filled.into_iter().collect::<Result<Vec<_>>>()?;
        let filled: Vec<_> = (0..scripts.len()).filter(|place| filled[*place]).collect();
        let mut wallet = vec![Vec::new(); scripts.len()];
        let mut count = 0;
        // A few at a time, so that nobody reads all of a wallet with too many coins.
        for places in filled.chunks(SEATS) {
            let lists = places.iter().map(|place| self.coins_of(&scripts[*place]));
            for (place, coins) in places.iter().zip(all(lists).await) {
                wallet[*place] = coins?;
                count += wallet[*place].len();
            }
            if count > MAX_WALLET_COINS {
                bail!("{TOO_MANY_COINS}");
            }
        }
        Ok(wallet)
    }

    async fn coins_of(&self, script: &[u8]) -> Result<Vec<Utxo>> {
        let _turn = self.turns.acquire().await;
        // It can have turned out while this one waited.
        if self.is_crowded(script) {
            bail!("{TOO_MANY_COINS}");
        }
        let coins = self.utxos(script).await;
        let is_crowded = match &coins {
            Ok(coins) => coins.len() > MAX_WALLET_COINS,
            Err(error) => *error == Error::new(TOO_LONG),
        };
        if is_crowded {
            let mut crowded = self.crowded.lock().unwrap();
            crowded.retain(|_, at| at.elapsed() < CROWDED_FOR);
            crowded.insert(script.to_vec(), Instant::now());
            bail!("{TOO_MANY_COINS}");
        }
        coins
    }

    /// Whether it turned out a while ago that the script has too many coins.
    fn is_crowded(&self, script: &[u8]) -> bool {
        let crowded = self.crowded.lock().unwrap();
        (crowded.get(script)).is_some_and(|at| at.elapsed() < CROWDED_FOR)
    }

    /// The transaction from here that spent the coin a moment ago.
    fn just_spent_by(&self, outpoint: &str) -> Option<String> {
        let just_spent = self.just_spent.lock().unwrap();
        let (txid, at) = just_spent.get(outpoint)?;
        (at.elapsed() < JUST_SPENT).then(|| txid.clone())
    }

    /// Whether the chain shows the coin and nobody has spent it.
    pub async fn is_unspent(&self, outpoint: &str) -> Result<bool> {
        match &self.source {
            Source::Electrum(electrum) => {
                let (_, vout) = parse_outpoint(outpoint)?;
                electrum.is_unspent(&outpoint[..64], vout).await
            }
            #[cfg(test)]
            Source::Fake(fake) => {
                fake.take_a_moment().await;
                fake.is_unspent(outpoint)
            }
        }
    }

    /// Whether the network has the transaction, for which one chain server alone does not do.
    pub async fn has(&self, txid: &str) -> Result<bool> {
        match &self.source {
            Source::Electrum(electrum) => electrum.has(txid).await,
            #[cfg(test)]
            Source::Fake(fake) => fake.has(txid),
        }
    }

    /// Every transaction that pays or spends the script.
    pub async fn history(&self, locking_bytecode: &[u8]) -> Result<Vec<HistoryItem>> {
        match &self.source {
            Source::Electrum(electrum) => electrum.history(locking_bytecode).await,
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

    /// The time that the network goes by once the block of this height is there. The age of
    /// a coin counts from the one of the block before its own.
    pub async fn median_time_past(&self, height: i64) -> Result<i64> {
        match &self.source {
            Source::Electrum(electrum) => electrum.median_time_past(height).await,
            #[cfg(test)]
            Source::Fake(fake) => fake.median_time_past(height),
        }
    }

    /// Sends a transaction and returns its id. One that the network already has counts as sent.
    pub async fn broadcast(&self, transaction: &Transaction) -> Result<String> {
        let sent = self.give_to_servers(transaction).await;
        sent.map_err(|not_sent| not_sent.reason)?;
        Ok(transaction.txid())
    }

    /// Sends a payout, through nodes of the network when no chain server takes it. Nobody can use
    /// this to have us pass on something else: the terms of a contract fix its payout.
    pub async fn pay_out(&self, payout: &Transaction, was_out: bool) -> Result<Sent> {
        let Err(NotSent { reason, is_refused }) = self.give_to_servers(payout).await else {
            return Ok(Sent::ByServers);
        };
        let nodes = self.nodes.as_ref().filter(|_| !is_refused);
        let given = nodes.ok_or(reason.clone())?.give(payout, was_out).await;
        given.map_err(|error| Error::new(format!("{error} Chain servers: {reason}")))?;
        Ok(Sent::ByNodes)
    }

    async fn give_to_servers(&self, transaction: &Transaction) -> std::result::Result<(), NotSent> {
        let txid = transaction.txid();
        let sent = match &self.source {
            Source::Electrum(electrum) => {
                electrum.broadcast(&txid, &transaction.encode_hex()).await
            }
            #[cfg(test)]
            Source::Fake(fake) => fake.broadcast(transaction),
        };
        if let Err(not_sent) = sent {
            // The answer may have got lost, or somebody sent the same transaction first.
            match self.transaction(&txid).await {
                Ok(known) if known == *transaction => {}
                _ => return Err(not_sent),
            }
        }
        let now = Instant::now();
        let inputs = transaction.inputs.iter();
        let spent = inputs.map(|input| (input.outpoint(), (txid.clone(), now)));
        let mut just_spent = self.just_spent.lock().unwrap();
        just_spent.retain(|_, (_, at)| now.duration_since(*at) < JUST_SPENT);
        just_spent.extend(spent);
        Ok(())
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
        let _turn = self.turns.acquire().await;
        let gone = format!("Outpoint {outpoint} is already spent or unknown to the chain.");
        let is_gone = match self.just_spent_by(outpoint) {
            Some(spender) => self.has(&spender).await?,
            None => false,
        };
        if is_gone || !self.is_unspent(outpoint).await? {
            bail!("{gone}");
        }
        let transaction = self.transaction(txid).await?;
        let Some(output) = transaction.outputs.get(vout as usize) else {
            bail!("{gone}");
        };
        if output.has_token() {
            bail!("Outpoint {outpoint} carries a CashToken; only plain BCH coins can fund a contract.");
        }
        if !is_p2pkh(&output.locking_field) {
            bail!("Outpoint {outpoint} is not a P2PKH output.");
        }
        Ok(Coin {
            txid: txid.to_string(),
            vout,
            satoshis: output.value as i64,
            locking_bytecode: output.locking_field.clone(),
        })
    }
}

/// Runs futures side by side and returns their results in order. They share what tokio lets one task
/// do before it has to pause. So another one is the first each time, or one that always finds
/// something to read would leave nothing for those behind it.
pub async fn all<F: std::future::Future>(futures: impl Iterator<Item = F>) -> Vec<F::Output> {
    let mut running: Vec<_> = futures.map(|future| (Box::pin(future), None)).collect();
    let mut first = 0;
    std::future::poll_fn(|context| {
        let mut waiting = false;
        let (later, sooner) = running.split_at_mut(first);
        let in_turn = sooner.iter_mut().chain(later);
        for (future, result) in in_turn.filter(|(_, result)| result.is_none()) {
            match future.as_mut().poll(context) {
                std::task::Poll::Ready(value) => *result = Some(value),
                std::task::Poll::Pending => waiting = true,
            }
        }
        first = (first + 1) % running.len().max(1);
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
    use std::cell::Cell;
    use std::future::Pending;
    use tokio::task::coop::consume_budget;
    use tokio::time::timeout;

    #[tokio::test]
    async fn one_that_never_rests_leaves_the_others_their_turn() {
        for restless in 0..3 {
            let the_others = Cell::new(2);
            let work = async |number| {
                if number != restless {
                    // More than one turn, each of which needs something of what they share.
                    for _ in 0..1_000 {
                        consume_budget().await;
                    }
                    the_others.set(the_others.get() - 1);
                }
                while the_others.get() > 0 {
                    consume_budget().await;
                }
                number
            };
            let results = timeout(Duration::from_secs(60), all((0..3).map(work))).await;
            assert_eq!(results, Ok(vec![0, 1, 2]), "number {restless}");
        }
        assert_eq!(all(std::iter::empty::<Pending<()>>()).await, []);
    }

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
            (vec![coin("4")], "unknown to the chain"),
            (vec![coin("0"), coin("0")], "Duplicate"),
            (vec![coin("0").to_uppercase()], "must be lowercase"),
            (vec![coin("00")], "must be lowercase"),
            (vec!["zz:0".into()], "outpoint"),
            (vec![format!("{}:0", "ab".repeat(32))], "unknown to"),
        ] {
            let refused = chain.coins(&outpoints).await.unwrap_err().to_string();
            assert!(refused.contains(expected), "{expected}: {refused}");
        }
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
        let wallet = [script.clone()];
        let unspent = async || chain.unspent(&wallet).await.map(|lists| lists.concat());
        // The lists of a chain server are a moment behind.
        world.chain.stop_index();
        let spender = chain.broadcast(&world.spend(&first, 9_000)).await;
        let spender = spender.unwrap();
        let both = [first.clone(), second.clone()];
        assert_eq!(outpoints(chain.utxos(&script).await), both);
        assert_eq!(outpoints(unspent().await), both[1..]);
        let refused = chain.coins(&both[..1]).await.unwrap_err();
        assert!(refused.to_string().contains("already spent"), "{refused}");
        // What the network refuses spends nothing.
        world.chain.ledger().refusal = Some("no".into());
        let refused = chain.broadcast(&world.spend(&second, 19_000)).await;
        assert_eq!(refused, Err(Error::new("no")));
        assert_eq!(outpoints(unspent().await), both[1..]);
        // Nor does what one chain server says it took, when no other one has it.
        world.chain.ledger().made_up = Some(spender.clone());
        assert_eq!(outpoints(unspent().await), both);
        assert_eq!(chain.coins(&both).await.unwrap().len(), 2);
        world.chain.ledger().made_up = None;
        assert_eq!(outpoints(unspent().await), both[1..]);
        // After a while the chain servers know better: the transaction may have got lost.
        let earlier = Instant::now().checked_sub(JUST_SPENT).unwrap();
        let spent = (spender, earlier);
        chain.just_spent.lock().unwrap().insert(first, spent);
        assert_eq!(outpoints(unspent().await), both);
        world.chain.ledger().refusal = None;
        chain
            .broadcast(&world.spend(&second, 19_000))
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
    async fn an_address_with_too_many_coins_is_looked_up_once_an_hour() {
        let fake = Arc::new(FakeChain::default());
        let [script, other, empty] = [11, 12, 13].map(|key| Trader::new(key).script());
        let coins = vec![(script.clone(), 1_000); MAX_WALLET_COINS];
        fake.add(payment(&coins));
        let chain = Chain::from(fake.clone());
        let wallet = [empty.clone(), script.clone(), other.clone()];
        let too_many = Err(Error::new(TOO_MANY_COINS));
        let count = async |scripts| {
            let lists: Vec<Vec<Utxo>> = chain.unspent(scripts).await?;
            Ok(lists.iter().map(Vec::len).collect::<Vec<_>>())
        };
        assert_eq!(count(&wallet).await, Ok(vec![0, MAX_WALLET_COINS, 0]));
        // Three short questions, and one for the only list that is not empty.
        assert_eq!(fake.ledger().asked, 3 + 1);
        // Too many together are too many as well, but each of the lists can be had.
        fake.add(payment(&[(other.clone(), 1_000)]));
        assert_eq!(count(&wallet).await, too_many);
        assert_eq!(count(&wallet[1..2]).await, Ok(vec![MAX_WALLET_COINS]));
        assert_eq!(count(&wallet[2..]).await, Ok(vec![1]));

        fake.add(payment(&coins[..1]));
        let before = fake.ledger().asked;
        for _ in 0..3 {
            assert_eq!(count(&wallet[..2]).await, too_many);
        }
        assert_eq!(fake.ledger().asked - before, 2 + 1);
        let earlier = Instant::now().checked_sub(CROWDED_FOR).unwrap();
        let crowded = |at| chain.crowded.lock().unwrap().insert(script.clone(), at);
        crowded(earlier);
        assert_eq!(count(&wallet[..2]).await, too_many);
        assert_eq!(fake.ledger().asked - before, 2 * (2 + 1));
        // Whoever watches a contract there still sees everything.
        let all = chain.utxos(&script).await.unwrap();
        assert_eq!(all.len(), MAX_WALLET_COINS + 1);
    }

    #[tokio::test]
    async fn a_transaction_that_arrived_counts_as_sent() {
        let world = World::new(&[]);
        let chain = world.app.chain().unwrap();
        let coin = world.fund(&world.short, 10_000);
        let transaction = world.spend(&coin, 9_000);
        world.chain.ledger().loses_answers = true;
        assert_eq!(chain.broadcast(&transaction).await, Ok(transaction.txid()));
        world.chain.ledger().loses_answers = false;
        assert_eq!(chain.broadcast(&transaction).await, Ok(transaction.txid()));
        let conflict = chain
            .broadcast(&world.spend(&coin, 8_000))
            .await
            .unwrap_err();
        assert!(conflict.to_string().contains("conflict"), "{conflict}");
        let cheap = world.spend(&world.fund(&world.short, 10_000), 9_999);
        assert!(chain.broadcast(&cheap).await.is_err());
        assert_eq!(world.chain.ledger().sent, [transaction]);
    }
}
