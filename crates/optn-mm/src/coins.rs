// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! The bot's own coins. Each quote needs one of its own, but contracts pay out
//! odd amounts, and a gift arrives as one large coin. So the bot makes coins of
//! the right size out of what it has. It also gives test coins away.

use crate::{quote_limits, read, BookOrder, Bot};
use optn_core::address::address_to_locking_bytecode;
use optn_core::checks::cost_limit;
use optn_core::draft::{Draft, WalletCoin};
use optn_core::offer::{hedge_amounts, P2PKH_INPUT_BYTES, P2PKH_OUTPUT_BYTES};
use optn_core::offer_series::offer_shape_for_series;
use optn_core::series::{parse_series_id, Side};
use std::cmp::Reverse;
use std::collections::HashSet;

const DAY_SECONDS: i64 = 86_400;
/// How far the price may fall before the coins are too small for the quotes.
const ROOM_FOR_A_FALL_PERCENT: i64 = 5;
/// Coins spent in one transaction at most.
const MAX_SPENT: usize = 50;
/// Addresses paid in one transaction at most.
const MAX_GIFTS: usize = 50;
/// Each order needs coins of its own, so a gift comes as several.
const COINS_PER_GIFT: i64 = 4;
/// How long the bot waits when it could not give anything.
const REST_SECONDS: i64 = 60;

/// Test coins for whoever asks the server for some.
#[derive(Debug, Clone, Copy)]
pub struct Gifts {
    /// For each address.
    pub satoshis: i64,
    /// Most satoshis in 24 hours.
    pub daily_satoshis: i64,
}

/// Which of the free coins to spend, and how many coins of `size` satoshis to
/// make out of them, to have `wanted` of at least that size. `None` when there are
/// enough, or when it would not bring any more. `free` holds the satoshis of each.
pub fn better_coins(free: &[i64], size: i64, wanted: usize) -> Option<(Vec<usize>, usize)> {
    let good = free.iter().filter(|satoshis| **satoshis >= size).count();
    let missing = wanted.checked_sub(good).filter(|missing| *missing > 0)?;
    let mut order: Vec<usize> = (0..free.len()).collect();
    order.sort_by_key(|&index| Reverse(free[index]));
    // Large coins first, as one of them often does. Those that are good as they are stay.
    order.retain(|&index| free[index] < size || free[index] >= 2 * size);
    let (mut spent, mut held, mut lost, mut made) = (Vec::new(), 0, 0, 0);
    for index in order.into_iter().take(MAX_SPENT) {
        spent.push(index);
        held += i128::from(free[index]);
        lost += usize::from(free[index] >= size);
        let output = i128::from(size) + P2PKH_OUTPUT_BYTES;
        let fixed = 12 + P2PKH_OUTPUT_BYTES + spent.len() as i128 * P2PKH_INPUT_BYTES;
        let most = usize::try_from((held - fixed) / output).unwrap_or(0);
        made = most.min(lost + missing);
        if made == lost + missing {
            break;
        }
    }
    (made > lost).then_some((spent, made))
}

impl Bot {
    /// What the dearest quote of the settings can cost, also after a fall of the price.
    fn coin_size(&self, now_seconds: i64) -> Result<i64, String> {
        let (short, long) = quote_limits(self.config.mid_bps, self.config.half_spread_bps);
        let quotes = self.config.series.iter();
        let quotes = quotes.map(|series| (series, i64::from(self.config.lots)));
        let board = self.config.board.iter();
        let offers = board.flat_map(|board| board.series.iter().map(|series| (series, board.lots)));
        let mut prices = Vec::new();
        let mut size = 0;
        for (series, lots) in quotes.chain(offers) {
            let oracle = self.oracle_of(series)?;
            let known = prices.iter().find(|(key, _)| *key == &oracle.public_key);
            let price = match known {
                Some((_, price)) => *price,
                None => self.current_price(oracle, now_seconds)?,
            };
            prices.push((&oracle.public_key, price));
            let shape = offer_shape_for_series(&parse_series_id(series)?, oracle);
            let low = price * (100 - ROOM_FOR_A_FALL_PERCENT) / 100;
            let amounts = hedge_amounts(&shape, low, lots);
            for (side, limit) in [(Side::Short, short), (Side::Long, long)] {
                let fee = self.config.max_fee_bps.into();
                size = size.max(cost_limit(side, &amounts, limit.into(), fee));
            }
        }
        i64::try_from(size).map_err(|_| "the quotes are too large".into())
    }

    /// Coins that no quote and no contract needs.
    pub(crate) fn free_coins(&self, open: &[BookOrder]) -> Result<Vec<WalletCoin>, String> {
        let reserved: HashSet<String> = self.reserved_coins(open)?;
        let coins = self.holdings(&self.address)?.into_iter();
        let free = coins
            .filter(|coin| coin.assets.token.is_none() && !reserved.contains(&coin.outpoint()));
        Ok(free.map(|coin| self.wallet_coin(coin)).collect())
    }

    /// Merges small coins and splits large ones when there are fewer of the size
    /// of a quote than the bot needs for the missing quotes and as a reserve.
    pub fn prepare_coins(&self, now_seconds: i64) -> Result<Vec<String>, String> {
        let quotes = 2 * self.config.series.len();
        let offers = 2 * self
            .config
            .board
            .as_ref()
            .map_or(0, |board| board.series.len());
        if self.config.spare_coins == 0 || quotes + offers == 0 {
            return Ok(Vec::new());
        }
        let open = self.my_open_orders()?;
        let placed = self.my_onchain_offers()?.len();
        let missing = quotes.saturating_sub(open.len()) + offers.saturating_sub(placed);
        let free = self.free_coins(&open)?;
        let satoshis: Vec<i64> = free.iter().map(|coin| coin.coin.assets.satoshis).collect();
        let size = self.coin_size(now_seconds)?;
        let wanted = missing + self.config.spare_coins;
        let Some((spent, made)) = better_coins(&satoshis, size, wanted) else {
            return Ok(Vec::new());
        };
        let spent: Vec<WalletCoin> = spent.iter().map(|&index| free[index].clone()).collect();
        let own = self.key.p2pkh_locking_bytecode();
        let outputs = vec![(size, own.clone()); made];
        let draft = Draft::payment(&spent, &outputs, &[], &own)?;
        self.submit("/api/v1/chain/transactions", draft, &mut Vec::new())?;
        Ok(vec![format!(
            "made {made} coin(s) of {size} sats out of {}",
            spent.len()
        )])
    }

    /// Pays everybody who is waiting for test coins, as far as the day allows. When
    /// it does not, the bot stops asking, and the server tells people that there are none.
    pub fn give_test_coins(&mut self, now_seconds: i64) -> Result<Vec<String>, String> {
        const RESTING: &str = "gifts of test coins";
        let Some(gifts) = self.config.gifts else {
            return Ok(Vec::new());
        };
        self.given
            .retain(|(when, _)| *when > now_seconds - DAY_SECONDS);
        let given: i64 = self.given.iter().map(|(_, satoshis)| satoshis).sum();
        let left = (gifts.daily_satoshis - given) / gifts.satoshis.max(1);
        if left <= 0 || self.resting.contains(RESTING, now_seconds) {
            return Ok(Vec::new());
        }
        let value = self.call("GET", "/api/v1/test-coins", None)?;
        let waiting: Vec<String> = read(&value["waiting"], "who waits for test coins")?;
        let scripts = waiting
            .iter()
            .map(|address| address_to_locking_bytecode(address));
        let count = MAX_GIFTS.min(usize::try_from(left).unwrap_or(MAX_GIFTS));
        let scripts: Vec<_> = scripts.take(count).collect::<optn_core::Result<_>>()?;
        if scripts.is_empty() {
            return Ok(Vec::new());
        }
        let coin = gifts.satoshis / COINS_PER_GIFT;
        let first = gifts.satoshis - coin * (COINS_PER_GIFT - 1);
        let gift = |script: &Vec<u8>| {
            let coins = (0..COINS_PER_GIFT).map(|index| if index == 0 { first } else { coin });
            let coins = coins.map(|satoshis| (satoshis, script.clone()));
            coins.collect::<Vec<_>>()
        };
        let outputs: Vec<_> = scripts.iter().flat_map(gift).collect();
        let result = self.pay_gifts(&outputs);
        if result.is_err() {
            self.resting.add(RESTING.into(), now_seconds, REST_SECONDS);
        }
        result?;
        let count = scripts.len();
        let total = gifts.satoshis * count as i64;
        self.given.push((now_seconds, total));
        Ok(vec![format!(
            "gave test coins to {count} address(es): {total} sats"
        )])
    }

    fn pay_gifts(&self, outputs: &[(i64, Vec<u8>)]) -> Result<(), String> {
        let free = self.free_coins(&self.my_open_orders()?)?;
        let own = self.key.p2pkh_locking_bytecode();
        let draft = Draft::payment(&[], outputs, &free, &own)?;
        let path = "/api/v1/test-coins/pay";
        Ok(self.submit(path, draft, &mut Vec::new())?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coins_are_made_only_when_that_brings_more_of_the_right_size() {
        let size = 1_000_000;
        // Enough as it is, also with coins that are a little too large.
        assert_eq!(better_coins(&[size, size + 5, 7], size, 2), None);
        assert_eq!(better_coins(&[], size, 2), None);
        assert_eq!(better_coins(&[size], size, 0), None);
        // One large coin makes all, and nothing else is spent.
        let split = better_coins(&[size, 10 * size, 30], size, 4);
        assert_eq!(split, Some((vec![1], 3)));
        // A coin of twice the size and a bit makes two. One satoshi less does not.
        let fee = (12 + P2PKH_OUTPUT_BYTES + P2PKH_INPUT_BYTES + 2 * P2PKH_OUTPUT_BYTES) as i64;
        assert_eq!(better_coins(&[2 * size + fee], size, 2), Some((vec![0], 2)));
        assert_eq!(better_coins(&[2 * size + fee - 1], size, 2), None);
        // Small ones are merged, the largest first, and no more of them than it takes.
        let small = [400_000, 500_000, 300_000, 600_000];
        assert_eq!(better_coins(&small, size, 1), Some((vec![3, 1], 1)));
        assert_eq!(better_coins(&small, size, 3), Some((vec![3, 1, 0, 2], 1)));
        assert_eq!(better_coins(&[400_000, 500_000], size, 1), None);
        // A coin that is good already is left alone.
        assert_eq!(
            better_coins(&[size + 1, 600_000, 500_000], size, 2),
            Some((vec![1, 2], 1))
        );
    }
}
