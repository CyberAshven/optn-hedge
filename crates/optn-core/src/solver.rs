// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! Swaps through several spot orders and pools in one transaction. With them
//! somebody without dollars can pay the strike of an option: its own BCH buys
//! them on the way. Whoever does that for others is called a solver. It needs
//! one small coin, trusts nobody, and anybody can be one.
//!
//! Every order and every pool keeps what it holds in the output with the number
//! of its input. So any number of them fit into one transaction, as long as they
//! stand behind the outputs that an option looks at.

use crate::draft::{
    largest_first, locking_bytecode_of_key, Draft, Holding, WalletCoin, TOKEN_OUTPUT_SATOSHIS,
};
use crate::market::Deal;
use crate::offer::P2PKH_OUTPUT_BYTES;
use crate::option::{exercise_head, settle_head, Clock, OptionCoin};
use crate::script::{p2sh32_locking_bytecode, p2sh32_of_hash, push_data, OP_RETURN};
use crate::spot::{divide_up, fit, SpotFill, SpotOrder, SpotSide, Swap, MAX_ORDERS, RATE_UNIT};
use crate::tx::{Assets, TokenAmount, Transaction, TxInput, TxOutput, SEQUENCE_FINAL};
use crate::{bail, Error, Result, SATS_PER_BCH};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

/// The most pools that one swap goes through, those with the most BCH.
const MAX_POOLS: usize = 10;
/// A pool that would swap less than this is left out. It would cost more than it brings.
const LEAST_POOL_SATOSHIS: f64 = 20_000.0;
/// What a holder gets back from a settlement next to their payout is worth so many
/// satoshis at least. Less would hardly pay for its output.
const LEAST_BACK: i64 = 2 * TOKEN_OUTPUT_SATOSHIS;
/// How often a transaction is built anew until it pays for its own size.
const MAX_ROUNDS: usize = 10;

/// A coin with BCH and a token that swaps with anybody, as long as the product of
/// the two does not shrink. 0.3% of the BCH stays in it on top. Its owner can take
/// everything out at any time. Other apps of this network make such pools.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pool {
    /// The hash of the owner's public key.
    pub owner_hash: String,
    pub coin: Holding,
}

/// Everything that one can swap with.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Liquidity {
    #[serde(default)]
    pub orders: Vec<SpotOrder>,
    #[serde(default)]
    pub pools: Vec<Pool>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Source<'a> {
    Order(&'a SpotOrder),
    Pool(&'a Pool),
}

/// A swap with one of them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Leg<'a> {
    pub source: Source<'a>,
    /// What whoever builds the transaction does with BCH.
    pub deal: Deal,
    pub swap: Swap,
}

/// What a swap has to bring in, at least.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Want {
    /// Tokens, for as little BCH as possible.
    Tokens(i64),
    /// BCH after every fee, for as few tokens as possible.
    Satoshis(i64),
}

impl Want {
    fn deal(self) -> Deal {
        match self {
            Want::Tokens(_) => Deal::Sell,
            Want::Satoshis(_) => Deal::Buy,
        }
    }

    fn amount(self) -> i64 {
        let (Want::Tokens(amount) | Want::Satoshis(amount)) = self;
        amount
    }

    fn of(self, amount: i64) -> Want {
        match self {
            Want::Tokens(_) => Want::Tokens(amount),
            Want::Satoshis(_) => Want::Satoshis(amount),
        }
    }
}

// ---------------------------------------------------------------------------
// Pools

const POOL_HEAD: &str = "746376a914";
const POOL_TAIL: &str =
    "88ac67c0d1c0ce88c25288c0cdc0c788c0c6c0d095c0c6c0cc9490539502e80396c0cc7c94c0d3957ca268";

fn pool_fee(satoshis: i128) -> i128 {
    satoshis * 3 / 1_000
}

fn too_little() -> Error {
    Error::new("There is not enough on offer.")
}

impl Pool {
    pub fn redeem_script(&self) -> Result<Vec<u8>> {
        Pool::script_of(&self.owner_hash)
    }

    fn script_of(owner_hash: &str) -> Result<Vec<u8>> {
        let owner = hex::decode(owner_hash).ok();
        let Some(owner) = owner.filter(|hash| hash.len() == 20) else {
            bail!("The owner of a pool is a key hash of 20 bytes.");
        };
        let code = |hex: &str| hex::decode(hex).expect("a constant of this file");
        Ok([code(POOL_HEAD), owner, code(POOL_TAIL)].concat())
    }

    pub fn locking_bytecode(&self) -> Result<Vec<u8>> {
        Pool::locking_bytecode_of(&self.owner_hash)
    }

    /// Where the pools of this owner are, in every token.
    pub fn locking_bytecode_of(owner_hash: &str) -> Result<Vec<u8>> {
        Ok(p2sh32_locking_bytecode(&Pool::script_of(owner_hash)?))
    }

    fn holds(&self) -> (i128, i128) {
        let Assets { satoshis, token } = &self.coin.assets;
        let tokens = token.as_ref().map_or(0, |token| token.amount);
        ((*satoshis).into(), tokens.into())
    }

    fn category(&self) -> Option<&str> {
        let token = self.coin.assets.token.as_ref();
        token.map(|token| token.category.as_str())
    }

    /// The least BCH that buys `tokens` from it.
    fn sell_for(&self, tokens: i64) -> Result<Swap> {
        let (satoshis, held) = self.holds();
        let left = held - i128::from(tokens);
        if tokens < 1 || left < 1 {
            return Err(too_little());
        }
        let needed = divide_up(satoshis * held, left) - satoshis;
        let mut given = (needed * 1_000 / 997 - 2).max(1);
        while given - pool_fee(given) < needed {
            given += 1;
        }
        Ok(Swap {
            satoshis: fit(given),
            tokens,
            fee: 0,
        })
    }

    /// The fewest tokens that buy `wanted` satoshis from it.
    fn buy(&self, wanted: i64) -> Result<Swap> {
        let (satoshis, held) = self.holds();
        let left = satoshis - i128::from(wanted);
        let counted = left - pool_fee(wanted.into());
        if wanted < 1 || held < 1 || left < TOKEN_OUTPUT_SATOSHIS.into() || counted < 1 {
            return Err(too_little());
        }
        Ok(Swap {
            satoshis: wanted,
            tokens: fit(divide_up(satoshis * held, counted) - held),
            fee: 0,
        })
    }

    /// Tokens for the first satoshi.
    fn price(&self, deal: Deal) -> f64 {
        let (satoshis, tokens) = self.holds();
        let price = tokens as f64 / satoshis as f64;
        match deal {
            Deal::Sell => price * 0.997,
            Deal::Buy => price * 1.003,
        }
    }

    /// What it brings in until the next satoshi would be at a worse price than
    /// this: tokens for who sells BCH, satoshis for who buys.
    fn until(&self, deal: Deal, price: f64) -> f64 {
        let (satoshis, tokens) = self.holds();
        let (satoshis, tokens) = (satoshis as f64, tokens as f64);
        let brings = match deal {
            Deal::Sell => tokens - (satoshis * tokens * price / 0.997).sqrt(),
            Deal::Buy => (satoshis - (satoshis * tokens * 1.003 / price).sqrt()) / 1.003,
        };
        brings.max(0.0)
    }
}

// ---------------------------------------------------------------------------
// Orders and pools together

impl SpotOrder {
    /// What whoever fills it does with BCH.
    pub(crate) fn deal(&self) -> Deal {
        match self.terms.side {
            SpotSide::Sell => Deal::Buy,
            SpotSide::Buy => Deal::Sell,
        }
    }

    /// Tokens for one satoshi, with the fee in it.
    fn price(&self) -> f64 {
        let rate = self.terms.fee.as_ref().map_or(0, |fee| fee.rate) as f64 / RATE_UNIT as f64;
        let price = self.terms.price as f64 / SATS_PER_BCH as f64;
        match self.terms.side {
            SpotSide::Sell => price / (1.0 - rate),
            SpotSide::Buy => price / (1.0 + rate),
        }
    }

    fn open(&self) -> i64 {
        self.terms.open_satoshis(&self.coin.assets)
    }

    /// The BCH that has to change hands here for it. All there is, if that is less.
    fn needs(&self, want: Want) -> i64 {
        let open = self.open();
        let satoshis = match want {
            Want::Tokens(tokens) => fit(self.terms.cost(tokens.into())),
            Want::Satoshis(net) => {
                let fee = |satoshis| self.terms.fee.as_ref().map_or(0, |fee| fee.on(satoshis));
                let mut gross = net.min(open);
                while gross < open && gross - fee(gross) < net {
                    gross += net - (gross - fee(gross));
                }
                gross
            }
        };
        satoshis.min(open)
    }

    /// Whether the order allows no swap as small as that.
    fn is_too_large_for(&self, want: Want) -> bool {
        self.needs(want) < self.terms.min_satoshis.min(self.open())
    }

    /// Fills as much as it takes, or all there is. Never less than the order allows.
    fn leg_for(&self, want: Want) -> Result<Leg<'_>> {
        let satoshis = self.needs(want).max(self.terms.min_satoshis);
        let satoshis = satoshis.min(self.open());
        Ok(Leg {
            source: Source::Order(self),
            deal: self.deal(),
            swap: self.terms.swap(&self.coin.assets, satoshis)?,
        })
    }
}

impl Leg<'_> {
    /// With the fee: what the swap costs in BCH, or what it brings in.
    fn satoshis(&self) -> i64 {
        match self.deal {
            Deal::Sell => self.swap.satoshis + self.swap.fee,
            Deal::Buy => self.swap.satoshis - self.swap.fee,
        }
    }

    fn brings(&self) -> i64 {
        match self.deal {
            Deal::Sell => self.swap.tokens,
            Deal::Buy => self.satoshis(),
        }
    }

    fn costs(&self) -> i64 {
        match self.deal {
            Deal::Sell => self.satoshis(),
            Deal::Buy => self.swap.tokens,
        }
    }

    fn lock(&self) -> Result<(&Holding, Vec<u8>, Vec<u8>, Assets)> {
        Ok(match self.source {
            Source::Order(SpotOrder { terms, coin, .. }) => (
                coin,
                terms.locking_bytecode()?,
                terms.unlocking(0, None)?,
                terms.after(&coin.assets, &self.swap),
            ),
            Source::Pool(pool) => {
                let mut unlocking = Vec::new();
                push_data(&mut unlocking, &pool.redeem_script()?);
                let mut assets = pool.coin.assets.clone();
                let sign = match self.deal {
                    Deal::Sell => 1,
                    Deal::Buy => -1,
                };
                assets.satoshis += sign * self.swap.satoshis;
                if let Some(token) = &mut assets.token {
                    token.amount -= sign * self.swap.tokens;
                }
                (&pool.coin, pool.locking_bytecode()?, unlocking, assets)
            }
        })
    }
}

fn sum<'a>(legs: &[Leg<'a>], of: impl Fn(&Leg<'a>) -> i64) -> i128 {
    legs.iter().map(|leg| i128::from(of(leg))).sum()
}

/// The pools among `pools` that one swap would go through.
fn usable(pools: &[Pool]) -> Vec<&Pool> {
    let is_usable = |pool: &&Pool| {
        let (satoshis, tokens) = pool.holds();
        satoshis > i128::from(TOKEN_OUTPUT_SATOSHIS) && tokens > 1
    };
    let mut pools: Vec<_> = pools.iter().filter(is_usable).collect();
    pools.sort_by_key(|pool| -pool.coin.assets.satoshis);
    pools.truncate(MAX_POOLS);
    pools
}

/// Splits a swap so that the last satoshi costs the same in every pool.
fn split<'a>(pools: &[&'a Pool], want: Want) -> Result<Vec<Leg<'a>>> {
    let (deal, missing) = (want.deal(), want.amount());
    let prices = pools.iter().map(|pool| pool.price(deal));
    let best = match deal {
        Deal::Sell => prices.fold(0.0, f64::max),
        Deal::Buy => prices.fold(f64::INFINITY, f64::min),
    };
    // So many times worse than the best price.
    let price = |worse: f64| match deal {
        Deal::Sell => best / worse.exp(),
        Deal::Buy => best * worse.exp(),
    };
    let found = |worse: f64| -> f64 {
        let shares = pools.iter().map(|pool| pool.until(deal, price(worse)));
        shares.sum()
    };
    let (mut low, mut high) = (0.0, 50.0);
    if pools.is_empty() || found(high) < missing as f64 {
        return Err(too_little());
    }
    for _ in 0..100 {
        let middle = (low + high) / 2.0;
        match found(middle) < missing as f64 {
            true => low = middle,
            false => high = middle,
        }
    }
    let price = price(high);
    let shares = pools.iter().map(|&pool| (pool, pool.until(deal, price)));
    let mut shares: Vec<_> = shares.collect();
    shares.sort_by(|one, other| other.1.total_cmp(&one.1));
    let is_worth_it = |share: f64| match deal {
        Deal::Sell => share / price >= LEAST_POOL_SATOSHIS,
        Deal::Buy => share >= LEAST_POOL_SATOSHIS,
    };
    let mut legs = Vec::new();
    let mut left = missing;
    for &(pool, share) in shares[1..].iter().filter(|(_, share)| is_worth_it(*share)) {
        let share = (share as i64).min(left);
        legs.push((pool, share));
        left -= share;
    }
    // The largest one takes what is left, and what was rounded off.
    legs.push((shares[0].0, left));
    let legs = legs.into_iter().filter(|(_, share)| *share > 0);
    let legs = legs.map(|(pool, share)| {
        let swap = match deal {
            Deal::Sell => pool.sell_for(share)?,
            Deal::Buy => pool.buy(share)?,
        };
        let source = Source::Pool(pool);
        Ok(Leg { source, deal, swap })
    });
    legs.collect()
}

/// The order of a book for who buys or sells BCH in it.
fn best_first(deal: Deal, one: &SpotOrder, other: &SpotOrder) -> Ordering {
    match deal {
        Deal::Sell => other.price().total_cmp(&one.price()),
        Deal::Buy => one.price().total_cmp(&other.price()),
    }
}

impl Liquidity {
    /// The cheapest way to what is wanted: orders at the best prices, and pools
    /// as far as they are better than the next order. When that takes more orders
    /// than fit, larger ones come in for the smallest, so nobody can block the
    /// book with crumbs. An order that only swaps more than what is missing comes last,
    /// unless it costs less than the pools, which can be very small.
    pub fn route(&self, want: Want) -> Result<Vec<Leg<'_>>> {
        let deal = want.deal();
        let pools = usable(&self.pools);
        let mut orders: Vec<_> = self.orders.iter().filter(|o| o.deal() == deal).collect();
        orders.sort_by(|one, other| best_first(deal, one, other));
        let mut legs: Vec<Leg<'_>> = Vec::new();
        let mut too_large = Vec::new();
        let mut missing = want.amount();
        for order in orders {
            let until = |pool: &&Pool| pool.until(deal, order.price());
            let from_pools: f64 = pools.iter().map(until).sum();
            let wanted = missing.saturating_sub(from_pools as i64);
            if wanted <= 0 {
                break;
            }
            let is_full = legs.len() == MAX_ORDERS;
            let places = (0..legs.len()).filter(|_| is_full);
            let smallest = places.min_by_key(|&place| legs[place].brings());
            let freed = smallest.map_or(0, |place| legs[place].brings());
            let wanted = want.of(wanted.saturating_add(freed));
            if order.is_too_large_for(wanted) {
                too_large.push(order);
                continue;
            }
            // One that cannot be filled does not stop the others.
            let Ok(leg) = order.leg_for(wanted) else {
                continue;
            };
            if leg.brings() <= freed {
                continue;
            }
            if let Some(place) = smallest {
                legs.remove(place);
            }
            missing = missing.saturating_add(freed).saturating_sub(leg.brings());
            legs.push(leg);
        }
        if missing > 0 {
            let missing = want.of(missing);
            let from_pools = split(&pools, missing);
            let all = too_large.iter().filter_map(|o| o.leg_for(missing).ok());
            let all = all.filter(|leg| leg.brings() >= missing.amount());
            let cheapest = all.min_by_key(Leg::costs);
            let costs = from_pools.as_ref().map(|legs| sum(legs, Leg::costs));
            let costs = costs.unwrap_or(i128::MAX);
            match cheapest.filter(|leg| i128::from(leg.costs()) < costs) {
                Some(leg) => legs.push(leg),
                None => legs.extend(from_pools?),
            }
        }
        Ok(legs)
    }

    /// The best price of who buys or sells BCH here, in tokens for one satoshi.
    fn best_price(&self, deal: Deal) -> f64 {
        let orders = self.orders.iter().filter(|o| o.deal() == deal);
        let orders = orders.map(SpotOrder::price);
        let pools = usable(&self.pools).into_iter();
        let prices = orders.chain(pools.map(|pool| pool.price(deal)));
        match deal {
            Deal::Sell => prices.fold(0.0, f64::max),
            Deal::Buy => prices.fold(f64::INFINITY, f64::min),
        }
    }

    fn only(&self, side: SpotSide, with_pools: bool) -> Liquidity {
        let orders = self.orders.iter().filter(|o| o.terms.side == side);
        Liquidity {
            orders: orders.cloned().collect(),
            pools: match with_pools {
                true => self.pools.clone(),
                false => Vec::new(),
            },
        }
    }

    /// What is left of it after a transaction. Orders and pools go on in the output
    /// with the number of their input, unless somebody has taken them back.
    pub fn after(mut self, transaction: &Transaction) -> Result<Liquidity> {
        let inputs = transaction.inputs.iter().map(TxInput::outpoint);
        let places: HashMap<String, usize> = inputs.zip(0..).collect();
        let move_on = |coin: &mut Holding, locking: Vec<u8>| -> Result<bool> {
            let Some(&place) = places.get(&coin.outpoint()) else {
                return Ok(true);
            };
            let Some(output) = transaction.outputs.get(place) else {
                return Ok(false);
            };
            let (assets, paid_to) = output.contents()?;
            let (txid, vout) = (transaction.txid(), place as u32);
            *coin = Holding { txid, vout, assets };
            Ok(paid_to == locking)
        };
        let mut left = Liquidity::default();
        for mut order in self.orders.drain(..) {
            let is_there = move_on(&mut order.coin, order.terms.locking_bytecode()?)?;
            if is_there && !order.terms.is_filled(&order.coin.assets) {
                left.orders.push(order);
            }
        }
        for mut pool in self.pools.drain(..) {
            let locking = pool.locking_bytecode()?;
            if move_on(&mut pool.coin, locking)? {
                left.pools.push(pool);
            }
        }
        Ok(left)
    }

    /// Only what is about this token, and every coin once. Nothing else can be in the same swap.
    pub fn in_token(mut self, category: &str) -> Liquidity {
        let mut coins = HashSet::new();
        let mut is_new = |coin: &Holding| coins.insert(coin.outpoint());
        self.orders
            .retain(|order| order.terms.category == category && is_new(&order.coin));
        self.pools
            .retain(|pool| pool.category() == Some(category) && is_new(&pool.coin));
        self
    }

    /// The same without these coins.
    pub fn without(&self, coins: &HashSet<&String>) -> Liquidity {
        let is_left = |coin: &Holding| !coins.contains(&coin.outpoint());
        let mut left = self.clone();
        left.orders.retain(|order| is_left(&order.coin));
        left.pools.retain(|pool| is_left(&pool.coin));
        left
    }

    /// How many of these coins are in it.
    pub fn count_of(&self, coins: &HashSet<&String>) -> usize {
        let orders = self.orders.iter().map(|order| &order.coin);
        let all = orders.chain(self.pools.iter().map(|pool| &pool.coin));
        all.filter(|coin| coins.contains(&coin.outpoint())).count()
    }
}

// ---------------------------------------------------------------------------
// Transactions

/// Lays swaps behind what a draft has so far, then `more`, and lets coins of the
/// wallet pay what is missing. What is left over goes to `change`.
pub(crate) fn complete_with(
    mut draft: Draft,
    legs: &[Leg<'_>],
    more: Option<TxOutput>,
    wallet: &[WalletCoin],
    change: &[u8],
) -> Result<Draft> {
    let base = draft.unsigned.transaction.outputs.len();
    let mut coins = largest_first(wallet, None).into_iter();
    while draft.unsigned.sources.len() < base {
        let Some(coin) = coins.next() else {
            bail!("This takes a coin of your own, however small.");
        };
        draft.spend_wallet_coin(coin)?;
    }
    if draft.unsigned.sources.len() > base {
        bail!("Swaps need an output for every input before them.");
    }
    let mut legs: Vec<&Leg<'_>> = legs.iter().collect();
    // An order looks for its fee as many places from the end as its input has before it.
    legs.sort_by_key(|leg| leg.swap.fee == 0);
    let mut fees = Vec::new();
    for leg in legs {
        let (coin, locking, unlocking, after) = leg.lock()?;
        draft.spend(coin, &locking, unlocking, SEQUENCE_FINAL)?;
        draft.pay(&after, &locking)?;
        if let Source::Order(order) = leg.source {
            if let Some(fee) = order.terms.fee.as_ref().filter(|_| leg.swap.fee > 0) {
                fees.push(TxOutput::new(
                    leg.swap.fee,
                    p2sh32_of_hash(&fee.hash_bytes()?),
                )?);
            }
        }
    }
    let outputs = &mut draft.unsigned.transaction.outputs;
    outputs.extend(more);
    let (first, due) = (outputs.len(), fees.len());
    // So many outputs stand behind the fees. Change takes their places, if there is any.
    let behind = if due > 0 { base } else { 0 };
    outputs.extend(fees.into_iter().rev());
    for _ in 0..behind {
        outputs.push(TxOutput::new(0, vec![OP_RETURN])?);
    }
    let before = outputs.len();
    let mut draft = draft.complete(wallet, change)?;
    let outputs = &mut draft.unsigned.transaction.outputs;
    let returned = outputs.len() - before;
    outputs.drain(first + due..first + due + behind.min(returned));
    let more = returned.saturating_sub(behind);
    outputs[first..first + due + more].rotate_left(due);
    Ok(draft)
}

/// What a transaction leaves the owner of this script with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Gain {
    #[serde(with = "crate::number::text")]
    pub satoshis: i64,
    #[serde(with = "crate::number::text")]
    pub tokens: i64,
}

/// Less than nothing when the transaction costs them something.
pub fn gain(draft: &Draft, own: &[u8]) -> Result<Gain> {
    let sum = |outputs: &[TxOutput]| -> Result<(i128, i128)> {
        let mut total = (0, 0);
        for output in outputs {
            let (assets, locking) = output.contents()?;
            if locking == own {
                total.0 += i128::from(assets.satoshis);
                total.1 += i128::from(assets.token.map_or(0, |token| token.amount));
            }
        }
        Ok(total)
    };
    let after = sum(&draft.unsigned.transaction.outputs)?;
    let before = sum(&draft.unsigned.sources)?;
    Ok(Gain {
        satoshis: fit(after.0 - before.0),
        tokens: fit(after.1 - before.1),
    })
}

/// What has to come in for the strike of an option, and `more` satoshis next to BCH.
fn want(strike: &Assets, more: i64) -> Want {
    match &strike.token {
        Some(TokenAmount { amount, .. }) => Want::Tokens(*amount),
        None => Want::Satoshis(strike.satoshis.saturating_add(more)),
    }
}

/// What the collateral has left when the strike is bought with a part of it.
fn left_after(option: &OptionCoin, legs: &[Leg<'_>]) -> Result<i64> {
    let whole = i128::from(option.coin.assets.amount());
    let left = whole - sum(legs, Leg::costs);
    let left = i64::try_from(left).ok().filter(|left| *left > 0);
    left.ok_or_else(|| Error::new("At these prices the option is worth nothing."))
}

/// Tokens that the swaps bring in beyond the strike, for the holder. That happens
/// when an order only allows more than it takes.
fn tokens_back(strike: &Assets, legs: &[Leg<'_>]) -> Option<Assets> {
    let TokenAmount { category, amount } = strike.token.as_ref()?;
    let brought = sum(legs, Leg::brings);
    let more = brought - i128::from(*amount);
    let worth = more * sum(legs, Leg::costs) / brought.max(1);
    (worth >= LEAST_BACK.into()).then(|| Assets {
        satoshis: TOKEN_OUTPUT_SATOSHIS,
        token: Some(TokenAmount {
            category: category.clone(),
            amount: fit(more),
        }),
    })
}

/// Settles an option after its end, or in its early auction, with nothing but what
/// it holds: orders and pools swap a part of it for the strike. The keeper gets `margin_bps` of what
/// that costs, and the holder all the rest: what the swaps bring in beyond the
/// strike goes to them in an output of its own. Returns what the holder gets of
/// the collateral. The wallet only needs one small coin, which comes back.
pub fn settle_through(
    option: &OptionCoin,
    holder: &str,
    liquidity: &Liquidity,
    margin_bps: u32,
    clock: Clock,
    wallet: &[WalletCoin],
    keeper: &str,
) -> Result<(Draft, i64)> {
    let OptionCoin { terms, coin } = option;
    let least = terms.holder_share(&coin.assets, clock)?.amount();
    let strike = terms.strike_at(clock)?;
    let own = locking_bytecode_of_key(keeper)?;
    let holders = locking_bytecode_of_key(holder)?;
    let pays_in_bch = strike.token.is_some();
    let mut costs = 0;
    // The same for BCH, which is known once the miners are paid.
    let mut bch_back = None;
    for _ in 0..MAX_ROUNDS {
        let legs = liquidity.route(want(&strike, costs))?;
        let margin = sum(&legs, Leg::costs) * i128::from(margin_bps);
        let margin = fit(divide_up(margin, 10_000));
        let (costs_here, due) = match pays_in_bch {
            true => (costs, margin),
            false => (0, 0),
        };
        let payout = left_after(option, &legs)? - margin - costs_here;
        if payout < least {
            bail!("It does not pay yet: the holder can ask for {least}, and {payout} would be left for them.");
        }
        let back = tokens_back(&strike, &legs).or_else(|| bch_back.clone());
        let back = back.map(|back| TxOutput::holding(&back, &holders));
        let draft = settle_head(terms, holder, coin, payout, clock)?;
        let draft = complete_with(draft, &legs, back.transpose()?, wallet, &own)?;
        let missing = due - gain(&draft, &own)?.satoshis;
        if missing > 0 {
            // BCH is bought for whole units of the token, and one of them can be worth more
            // than what is missing. So the next round asks for more than this one has brought.
            costs = missing
                + match pays_in_bch {
                    true => costs,
                    false => fit(sum(&legs, Leg::brings)) - strike.satoshis,
                };
            continue;
        }
        if pays_in_bch || bch_back.is_some() || -missing < LEAST_BACK {
            return Ok((draft, payout));
        }
        bch_back = Some(Assets {
            satoshis: -missing - P2PKH_OUTPUT_BYTES as i64,
            token: None,
        });
    }
    bail!("The costs of this settlement do not come to rest.");
}

/// Uses an option with nothing but what it holds: orders and pools swap a part of
/// it for the strike, and the holder gets the rest. The holder signs.
pub fn exercise_through(
    option: &OptionCoin,
    holder: &str,
    liquidity: &Liquidity,
    wallet: &[WalletCoin],
) -> Result<Draft> {
    let own = locking_bytecode_of_key(holder)?;
    let head = exercise_head(std::slice::from_ref(option), holder)?;
    let strike = option.terms.strike_now();
    let legs = liquidity.route(want(&strike, 0))?;
    left_after(option, &legs)?;
    // What the option holds pays the miners as well, if it can. Then the wallet may be empty.
    for costs in (0..MAX_ROUNDS as i64).map(|round| round * 1_000) {
        let legs = liquidity.route(want(&strike, costs));
        let legs = legs.and_then(|legs| left_after(option, &legs).map(|_| legs));
        let draft = legs.and_then(|legs| complete_with(head.clone(), &legs, None, &[], &own));
        if draft.is_ok() {
            return draft;
        }
    }
    complete_with(head, &legs, None, wallet, &own)
}

/// Fills orders that pay each other, and pools on one side of them, when that
/// leaves the key `own` with at least `least` satoshis. It takes no coin for that:
/// the difference pays the miners too.
pub fn cross(liquidity: &Liquidity, least: i64, own: &str) -> Result<Option<Draft>> {
    let own = locking_bytecode_of_key(own)?;
    let mut best: Option<(i64, Draft)> = None;
    for pools_sell in [false, true] {
        let mut sellers = liquidity.only(SpotSide::Sell, pools_sell);
        let mut buyers = liquidity.only(SpotSide::Buy, !pools_sell);
        // The others can only make it worse.
        let (ask, bid) = (sellers.best_price(Deal::Buy), buyers.best_price(Deal::Sell));
        sellers.orders.retain(|order| order.price() < bid);
        buyers.orders.retain(|order| order.price() > ask);
        let Some(legs) = both_sides(&sellers, &buyers) else {
            continue;
        };
        // The difference may be too small for the miners.
        let Ok(draft) = complete_with(Draft::new(0), &legs, None, &[], &own) else {
            continue;
        };
        let gained = gain(&draft, &own)?.satoshis;
        if gained >= least && best.as_ref().is_none_or(|(most, _)| *most < gained) {
            best = Some((gained, draft));
        }
    }
    Ok(best.map(|(_, draft)| draft))
}

/// What somebody gets who trades with the book right away.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Plan {
    pub fills: Vec<SpotFill>,
    /// All of them together.
    #[serde(flatten)]
    pub swap: Swap,
}

/// Buys or sells `satoshis` with the orders that have the best prices, in at most
/// `most` fills. When there is less on offer, the plan is for less. When the best ones
/// are too many, larger ones come in for the smallest, as in [`Liquidity::route`]. Tokens
/// come in whole units, so a buyer gets up to what one more unit pays for.
pub fn trade_now(orders: &[SpotOrder], deal: Deal, satoshis: i64, most: usize) -> Plan {
    let mut orders: Vec<_> = orders.iter().filter(|o| o.deal() == deal).collect();
    orders.sort_by(|one, other| best_first(deal, one, other));
    let most = most.min(MAX_ORDERS);
    let mut fills: Vec<(SpotFill, Swap)> = Vec::new();
    let mut missing = satoshis;
    for order in orders {
        if missing <= 0 || most == 0 {
            break;
        }
        let places = (0..fills.len()).filter(|_| fills.len() == most);
        let smallest = places.min_by_key(|&place| fills[place].1.satoshis);
        let freed = smallest.map_or(0, |place| fills[place].1.satoshis);
        let (terms, held) = (&order.terms, &order.coin.assets);
        let wanted = missing.saturating_add(freed).min(terms.open_satoshis(held));
        // One that takes no fill this small does not stop the others.
        let Some(swap) = terms.swap(held, wanted).ok().filter(|s| s.satoshis > freed) else {
            continue;
        };
        if let Some(place) = smallest {
            fills.remove(place);
        }
        missing = missing.saturating_add(freed) - swap.satoshis;
        let fill = SpotFill {
            order: order.clone(),
            satoshis: wanted,
        };
        fills.push((fill, swap));
    }
    let mut all = Swap {
        satoshis: 0,
        tokens: 0,
        fee: 0,
    };
    for (_, swap) in &fills {
        all.satoshis += swap.satoshis;
        all.tokens = all.tokens.saturating_add(swap.tokens);
        all.fee += swap.fee;
    }
    Plan {
        fills: fills.into_iter().map(|(fill, _)| fill).collect(),
        swap: all,
    }
}

/// Buys BCH from `sellers` and sells as much of it to `buyers` as pays for it.
/// The amount is the one that leaves the most.
fn both_sides<'a>(sellers: &'a Liquidity, buyers: &'a Liquidity) -> Option<Vec<Leg<'a>>> {
    let at = |satoshis: i64| {
        let mut legs = sellers.route(Want::Satoshis(satoshis)).ok()?;
        let tokens = fit(sum(&legs, |leg| leg.swap.tokens));
        let sold = buyers.route(Want::Tokens(tokens)).ok()?;
        let left = sum(&legs, Leg::satoshis) - sum(&sold, Leg::satoshis);
        legs.extend(sold);
        Some((left, legs))
    };
    let of_orders = sellers.orders.iter().map(|order| {
        let open = order.open();
        let rate = order.terms.fee.as_ref().map_or(0, |fee| fee.on(open));
        open - rate
    });
    let of_pools = sellers
        .pools
        .iter()
        .map(|pool| pool.coin.assets.satoshis / 2);
    let mut opens: Vec<i64> = of_orders.clone().collect();
    opens.sort_unstable();
    let most: i64 = of_orders.chain(of_pools).fold(0, i64::saturating_add);
    // Whole orders, and steps of a quarter between the smallest amount and the largest.
    let mut amounts: Vec<i64> = opens
        .iter()
        .scan(0i64, |all, open| {
            *all = all.saturating_add(*open);
            Some(*all)
        })
        .chain(opens.iter().copied())
        .collect();
    let mut step = crate::spot::MIN_SATOSHIS;
    while step < most {
        amounts.push(step);
        step += step / 4;
    }
    amounts.push(most);
    let left = |amount: i64| at(amount).map_or(i128::MIN, |(left, _)| left);
    let mut best = amounts.iter().copied().max_by_key(|&amount| left(amount))?;
    // Between two steps there can be a better one.
    let (mut low, mut high) = (best - best / 4, best.saturating_add(best / 4).min(most));
    while high - low > 1_000 {
        let third = (high - low) / 3;
        match left(low + third) < left(high - third) {
            true => low += third,
            false => high -= third,
        }
    }
    if left(low) > left(best) {
        best = low;
    }
    let (left, legs) = at(best)?;
    (left > 0).then_some(legs)
}

#[cfg(test)]
#[path = "solver_tests.rs"]
mod tests;
