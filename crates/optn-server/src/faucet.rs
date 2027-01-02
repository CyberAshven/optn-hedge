// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! Coins of the test network for people who want to try things out. The server
//! holds no key, so it only keeps the queue: whoever gives coins away, such as the
//! bot, asks who is waiting, pays all of them in one transaction and hands that in.

use crate::app::App;
use optn_core::address::Network;
use optn_core::number;
use optn_core::tx::Transaction;
use optn_core::{bail, Result};
use serde::Serialize;
use std::collections::HashMap;
use std::net::IpAddr;

const DAY_MS: i64 = 86_400_000;
/// Without a question from a giver for this long nobody gives coins away.
const GIVER_AWAY_MS: i64 = 60_000;
/// Addresses that one visitor can ask for in a day. An office shares one of the internet.
const MAX_PER_CLIENT: usize = 10;
const MAX_WAITING: usize = 100;
/// Less than this is no gift. It would not pay for a single order.
const LEAST_SATOSHIS: i64 = 1_000_000;

/// What an address asked for, and what it got.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Gift {
    pub address: String,
    /// `None` while it is waiting.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub txid: Option<String>,
    #[serde(serialize_with = "number::option_text::serialize")]
    pub satoshis: Option<i64>,
    #[serde(skip)]
    client: IpAddr,
    #[serde(skip)]
    asked_at_ms: i64,
}

/// Who asked within the last day. A restart of the server forgets them.
#[derive(Default)]
pub struct TestCoins {
    /// By locking script.
    gifts: HashMap<Vec<u8>, Gift>,
    giver_seen_ms: Option<i64>,
}

impl TestCoins {
    fn has_giver(&self, now_ms: i64) -> bool {
        let seen = self.giver_seen_ms;
        seen.is_some_and(|seen| now_ms - seen <= GIVER_AWAY_MS)
    }

    fn waiting(&self) -> impl Iterator<Item = &Gift> {
        self.gifts.values().filter(|gift| gift.txid.is_none())
    }
}

impl App {
    /// Puts an address into the queue. Asked again, it says what became of it.
    pub fn ask_for_test_coins(&self, address: &str, client: IpAddr) -> Result<Gift> {
        let address = address.trim();
        let script = self.locking_bytecode_of(address)?;
        let now = self.now_ms();
        let mut coins = self.test_coins.lock().unwrap();
        coins
            .gifts
            .retain(|_, gift| now - gift.asked_at_ms < DAY_MS);
        if let Some(gift) = coins.gifts.get(&script) {
            return Ok(gift.clone());
        }
        if !coins.has_giver(now) {
            bail!("Nobody gives test coins away right now. Try again in a few hours.");
        }
        let of_client = coins.gifts.values().filter(|gift| gift.client == client);
        if of_client.count() >= MAX_PER_CLIENT {
            bail!("There are test coins for {MAX_PER_CLIENT} addresses a day. Try again tomorrow.");
        }
        if coins.waiting().count() >= MAX_WAITING {
            bail!("Too many are waiting for test coins. Try again in a minute.");
        }
        let gift = Gift {
            address: address.to_string(),
            txid: None,
            satoshis: None,
            client,
            asked_at_ms: now,
        };
        coins.gifts.insert(script, gift.clone());
        Ok(gift)
    }

    /// The addresses that are waiting, the first one first. This is the question of a giver.
    pub fn waiting_for_test_coins(&self) -> Result<Vec<String>> {
        if self.config.network == Network::Mainnet {
            bail!("There are no test coins on mainnet.");
        }
        let mut coins = self.test_coins.lock().unwrap();
        coins.giver_seen_ms = Some(self.now_ms());
        let mut waiting: Vec<&Gift> = coins.waiting().collect();
        waiting.sort_by_key(|gift| (gift.asked_at_ms, &gift.address));
        let addresses = waiting.iter().map(|gift| gift.address.clone());
        Ok(addresses.collect())
    }

    /// Sends a transaction that pays addresses in the queue.
    pub async fn give_test_coins(&self, signed_hex: &str) -> Result<String> {
        let transaction = Transaction::decode_hex(signed_hex.trim())?;
        // One gift can be several coins.
        let mut paid: HashMap<Vec<u8>, i64> = HashMap::new();
        for output in &transaction.outputs {
            let held = paid.entry(output.locking_field.clone()).or_default();
            *held = held.saturating_add(i64::try_from(output.value).unwrap_or(0));
        }
        {
            let coins = self.test_coins.lock().unwrap();
            paid.retain(|script, satoshis| {
                let gift = coins.gifts.get(script);
                let is_waiting = gift.is_some_and(|gift| gift.txid.is_none());
                is_waiting && *satoshis >= LEAST_SATOSHIS
            });
        }
        if paid.is_empty() {
            bail!("This pays nobody who is waiting for test coins.");
        }
        let txid = self.chain()?.broadcast(&transaction).await?;
        let mut coins = self.test_coins.lock().unwrap();
        for (script, satoshis) in paid {
            if let Some(gift) = coins.gifts.get_mut(&script) {
                gift.txid = Some(txid.clone());
                gift.satoshis = Some(satoshis);
            }
        }
        Ok(txid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{World, COIN};
    use optn_core::address::p2pkh_address;
    use optn_core::draft::Draft;
    use std::net::Ipv4Addr;

    fn visitor(number: u8) -> IpAddr {
        Ipv4Addr::new(10, 0, 0, number).into()
    }

    #[tokio::test]
    async fn an_address_gets_test_coins_once_a_day() {
        let world = World::new(&[]);
        let app = &world.app;
        let address = world.short.address();
        // Nobody gives any before a giver has asked who is waiting.
        assert!(app.ask_for_test_coins(&address, visitor(1)).is_err());
        assert_eq!(app.waiting_for_test_coins(), Ok(vec![]));

        let gift = app.ask_for_test_coins(&address, visitor(1)).unwrap();
        assert_eq!((gift.txid, gift.satoshis), (None, None));
        world.advance(1);
        let other = world.long.address();
        app.ask_for_test_coins(&other, visitor(2)).unwrap();
        // Asking again does not queue it twice.
        app.ask_for_test_coins(&address.to_uppercase(), visitor(3))
            .unwrap();
        assert_eq!(
            app.waiting_for_test_coins(),
            Ok(vec![address.clone(), other.clone()])
        );

        // Too little, or for somebody who did not ask.
        let (short, long, third) = (
            world.short.script(),
            world.long.script(),
            world.third.script(),
        );
        world.fund(&world.third, COIN);
        let pay = |outputs: &[(i64, Vec<u8>)]| {
            let wallet = world.wallet(&world.third);
            let draft = Draft::payment(&[], outputs, &wallet, &third);
            world.third.sign_draft(draft.unwrap())
        };
        for outputs in [
            [(999_999, short.clone()), (5_000_000, third.clone())],
            [(5_000_000, third.clone()), (5_000_000, third.clone())],
        ] {
            assert!(app.give_test_coins(&pay(&outputs)).await.is_err());
        }
        // Two coins for the first one, and one for the other.
        let gift = pay(&[
            (400_000, short.clone()),
            (600_000, short),
            (2_000_000, long),
        ]);
        let txid = app.give_test_coins(&gift).await.unwrap();
        assert_eq!(app.waiting_for_test_coins(), Ok(vec![]));
        let sent = |address: &str| {
            let gift = app.ask_for_test_coins(address, visitor(1)).unwrap();
            (gift.txid, gift.satoshis)
        };
        assert_eq!(sent(&address), (Some(txid.clone()), Some(1_000_000)));
        assert_eq!(sent(&other), (Some(txid), Some(2_000_000)));
        assert!(app.give_test_coins(&gift).await.is_err());

        world.advance(DAY_MS);
        app.waiting_for_test_coins().unwrap();
        assert_eq!(sent(&address), (None, None));
    }

    #[test]
    fn one_visitor_cannot_empty_the_faucet() {
        let world = World::new(&[]);
        let app = &world.app;
        app.waiting_for_test_coins().unwrap();
        let address = |number: u8| crate::testing::Trader::new(number).address();
        for number in 0..MAX_PER_CLIENT as u8 {
            app.ask_for_test_coins(&address(100 + number), visitor(1))
                .unwrap();
        }
        assert!(app.ask_for_test_coins(&address(1), visitor(1)).is_err());
        assert!(app.ask_for_test_coins(&address(1), visitor(2)).is_ok());
        assert!(app
            .ask_for_test_coins("bitcoincash:qq", visitor(2))
            .is_err());

        world.advance(GIVER_AWAY_MS);
        assert!(app.ask_for_test_coins(&address(2), visitor(3)).is_ok());
        world.advance(1);
        assert!(app.ask_for_test_coins(&address(3), visitor(3)).is_err());
        // Whoever is in the queue already stays there.
        assert!(app.ask_for_test_coins(&address(1), visitor(2)).is_ok());
    }

    #[test]
    fn there_are_none_on_mainnet() {
        let fees = |byte| p2pkh_address("bitcoincash", &[byte; 20]);
        let world = World::new(&[
            ("BCH_NETWORK", "mainnet"),
            ("OPTN_HEDGE_FEE_RECIPIENT_1", &fees(1)),
            ("OPTN_HEDGE_FEE_RECIPIENT_2", &fees(2)),
        ]);
        assert!(world.app.waiting_for_test_coins().is_err());
        let address = p2pkh_address("bitcoincash", &[3; 20]);
        assert!(world.app.ask_for_test_coins(&address, visitor(1)).is_err());
    }
}
