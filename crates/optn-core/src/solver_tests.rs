// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

use super::*;
use crate::anyhedge::tests::key;
use crate::option::{EarlyEnd, OptionFee, OptionTerms, PUT_SATOSHIS, SETTLE_SECONDS};
use crate::spot::{build_fill, SpotFee, SpotTerms, RESERVE};
use crate::tx::Transaction;

const NOW: i64 = 1_800_000_000;
const BCH: i64 = 100_000_000;
/// 200 dollars for one BCH.
const PRICE: i64 = 20_000;

fn category() -> String {
    format!("01{}", "cd".repeat(31))
}

fn dollars(amount: i64) -> Option<TokenAmount> {
    let category = category();
    Some(TokenAmount { category, amount })
}

fn coin(number: u8, satoshis: i64, tokens: i64) -> Holding {
    Holding {
        txid: hex::encode([number; 32]),
        vout: 0,
        assets: Assets {
            satoshis,
            token: if tokens > 0 { dollars(tokens) } else { None },
        },
    }
}

fn order(number: u8, side: SpotSide, price: i64, satoshis: i64) -> SpotOrder {
    let terms = SpotTerms {
        maker_pubkey: key(2).public_key_hex(),
        side,
        category: category(),
        price,
        min_satoshis: 1_000_000,
        end: NOW + 86_400,
        fee: Some(SpotFee {
            rate: 1_000,
            script_hash: "ab".repeat(32),
        }),
    };
    let assets = terms.coin_for(satoshis).unwrap();
    let txid = hex::encode([number; 32]);
    let coin = Holding {
        txid,
        vout: 0,
        assets,
    };
    SpotOrder {
        terms,
        coin,
        nft: None,
    }
}

fn pool(number: u8, satoshis: i64, tokens: i64) -> Pool {
    Pool {
        owner_hash: "77".repeat(20),
        coin: coin(number, satoshis, tokens),
    }
}

fn wallet(satoshis: &[i64]) -> Vec<WalletCoin> {
    let coins = (200..).zip(satoshis).map(|(number, &satoshis)| WalletCoin {
        public_key: key(3).public_key_hex(),
        coin: coin(number, satoshis, 0),
    });
    coins.collect()
}

/// The right to buy one BCH for 180 dollars, or to sell it for 220.
fn option(is_call: bool) -> OptionCoin {
    let (strike, held) = match is_call {
        true => ((TOKEN_OUTPUT_SATOSHIS, 18_000), (BCH, 0)),
        false => ((BCH, 0), (PUT_SATOSHIS, 22_000)),
    };
    let side = |(satoshis, tokens): (i64, i64)| coin(1, satoshis, tokens).assets;
    OptionCoin {
        terms: OptionTerms {
            writer_pubkey: key(4).public_key_hex(),
            premium_satoshis: 150_000,
            offer_end: NOW - 86_400,
            expiry: NOW,
            strike: side(strike),
            fee: Some(OptionFee {
                satoshis: 15_000,
                script_hash: "ab".repeat(32),
            }),
            early: None,
        },
        coin: coin(1, held.0, held.1),
    }
}

fn paid_to(transaction: &Transaction, number: u8) -> (i64, i64) {
    let own = key(number).p2pkh_locking_bytecode();
    let outputs = transaction.outputs.iter().map(|o| o.contents().unwrap());
    let own = outputs.filter(|(_, locking)| *locking == own);
    own.fold((0, 0), |(satoshis, tokens), (assets, _)| {
        let held = assets.token.map_or(0, |token| token.amount);
        (satoshis + assets.satoshis, tokens + held)
    })
}

/// What the scripts of pools and orders check, worked out once more.
fn check_places(draft: &Draft, liquidity: &Liquidity, base: usize) {
    let transaction = &draft.unsigned.transaction;
    let (inputs, outputs) = (&transaction.inputs, &transaction.outputs);
    for (index, input) in inputs.iter().enumerate() {
        let is_it = |coin: &Holding| coin.outpoint() == input.outpoint();
        let (before, script) = draft.unsigned.sources[index].contents().unwrap();
        let tokens = |assets: &Assets| assets.token.as_ref().map_or(0, |t| t.amount) as i128;
        if let Some(pool) = liquidity.pools.iter().find(|pool| is_it(&pool.coin)) {
            let (after, kept) = outputs[index].contents().unwrap();
            assert_eq!(kept, script);
            assert_eq!(script, pool.locking_bytecode().unwrap());
            let moved = i128::from((after.satoshis - before.satoshis).abs());
            let product = (i128::from(after.satoshis) - moved * 3 / 1_000) * tokens(&after);
            assert!(product >= i128::from(before.satoshis) * tokens(&before));
            assert!(index >= base);
        }
        if let Some(order) = liquidity.orders.iter().find(|order| is_it(&order.coin)) {
            let (after, kept) = outputs[index].contents().unwrap();
            assert_eq!(kept, script);
            let swapped = (after.satoshis - before.satoshis).abs();
            let fee = order.terms.fee.as_ref().map_or(0, |fee| fee.on(swapped));
            if fee > 0 {
                let (paid, to) = outputs[outputs.len() - 1 - index].contents().unwrap();
                assert!(paid.satoshis >= fee && paid.token.is_none());
                assert_eq!(hex::encode(&to[2..34]), "ab".repeat(32));
            }
            let value = i128::from(swapped) * i128::from(order.terms.price);
            let given = (tokens(&after) - tokens(&before)).abs() * SATS_PER_BCH;
            match order.terms.side {
                SpotSide::Sell => assert!(given >= value && after.satoshis >= RESERVE),
                SpotSide::Buy => assert!(value >= given),
            }
            assert!(index >= base);
        }
    }
    // It pays for its own size, and for not much more.
    let (fee, size) = (draft.unsigned.miner_fee(), draft.signed_size());
    assert!((size..=size + 600).contains(&fee), "{fee} for {size}");
}

// -- pools --------------------------------------------------------------------

#[test]
fn the_script_of_a_pool_is_the_one_that_others_use() {
    let script = pool(1, BCH, 1).redeem_script().unwrap();
    assert_eq!(script.len(), 68);
    let text = hex::encode(&script);
    assert!(text.starts_with("746376a914777777"));
    for wrong in ["", "77", &"77".repeat(21), &"zz".repeat(20)] {
        let pool = Pool {
            owner_hash: wrong.into(),
            ..pool(1, BCH, 1)
        };
        assert!(pool.redeem_script().is_err(), "{wrong}");
    }
}

#[test]
fn a_pool_gives_what_its_script_allows_and_not_one_unit_more() {
    let allows = |pool: &Pool, satoshis: i128, tokens: i128| {
        let (held, paid) = pool.holds();
        let after = held + satoshis;
        (after - satoshis.abs() * 3 / 1_000) * (paid + tokens) >= held * paid
    };
    for (satoshis, tokens) in [(50 * BCH, 1_000_000), (BCH, 20_000), (12_345_678, 2_999)] {
        let pool = pool(1, satoshis, tokens);
        for part in [1, 2, 3, 7, 100, 999, tokens / 3, tokens / 2, tokens - 1] {
            let swap = pool.sell_for(part).unwrap();
            let (given, got) = (i128::from(swap.satoshis), i128::from(swap.tokens));
            assert_eq!(got, part.into());
            assert!(allows(&pool, given, -got), "{part} of {tokens}");
            assert!(!allows(&pool, given - 1, -got), "{part} of {tokens}");
        }
        assert!(pool.sell_for(tokens).is_err() && pool.sell_for(0).is_err());
        for wanted in [1, 1_000, 333_333, satoshis / 3, satoshis / 2] {
            let swap = pool.buy(wanted).unwrap();
            let (got, given) = (i128::from(swap.satoshis), i128::from(swap.tokens));
            assert!(allows(&pool, -got, given), "{wanted}");
            assert!(!allows(&pool, -got, given - 1), "{wanted}");
        }
        // Something has to stay under the tokens.
        let most = satoshis - TOKEN_OUTPUT_SATOSHIS;
        assert!(pool.buy(most + 1).is_err() && pool.buy(0).is_err());
    }
    let thousand = 1_000 * TOKEN_OUTPUT_SATOSHIS;
    assert!(pool(1, thousand, 1)
        .buy(thousand - 4 * TOKEN_OUTPUT_SATOSHIS)
        .is_ok());
}

// -- the way through them -----------------------------------------------------

#[test]
fn the_best_prices_come_first_and_pools_fill_in() {
    use SpotSide::{Buy, Sell};
    let liquidity = Liquidity {
        orders: vec![
            order(1, Buy, 19_000, BCH),
            order(2, Buy, 20_500, BCH),
            order(3, Sell, 20_600, BCH),
            order(4, Buy, 20_000, BCH),
        ],
        pools: vec![pool(5, 100 * BCH, 2_020_000), pool(6, 50 * BCH, 1_010_000)],
    };
    let coins = |want| {
        let legs = liquidity.route(want).unwrap();
        let coins = legs.iter().map(|leg| match leg.source {
            Source::Order(order) => (hex::decode(&order.coin.txid).unwrap()[0], leg.brings()),
            Source::Pool(pool) => (hex::decode(&pool.coin.txid).unwrap()[0], leg.brings()),
        });
        coins.collect::<Vec<_>>()
    };
    // The best order alone, a part of it, and all of it.
    assert_eq!(coins(Want::Tokens(5_000)), [(2, 5_000)]);
    assert_eq!(coins(Want::Tokens(20_500)), [(2, 20_500)]);
    // Then the pools, two to one, up to the price of the next order.
    let more = coins(Want::Tokens(21_500));
    assert_eq!(more.len(), 3, "{more:?}");
    assert_eq!(more[0], (2, 20_500));
    assert_eq!((more[1].0, more[2].0), (6, 5));
    assert!((332..=334).contains(&more[1].1), "{more:?}");
    assert_eq!(more.iter().map(|one| one.1).sum::<i64>(), 21_500);
    let all = coins(Want::Tokens(50_000));
    assert_eq!(all.iter().map(|one| one.1).sum::<i64>(), 50_000);
    // The pools are better than the next order only at first.
    let order = all.iter().find(|one| one.0 == 4).unwrap().1;
    assert!((17_000..18_000).contains(&order), "{all:?}");
    assert!(all.iter().all(|one| one.0 != 1), "{all:?}");
    // Who buys BCH goes to those who sell it.
    let bought = coins(Want::Satoshis(110 * BCH / 10));
    assert!(bought.iter().any(|one| one.0 == 3));
    assert_eq!(bought.iter().map(|one| one.1).sum::<i64>(), 11 * BCH);

    let empty = Liquidity::default();
    for want in [Want::Tokens(1), Want::Satoshis(1)] {
        let none = empty.route(want).unwrap_err().to_string();
        assert!(none.contains("not enough on offer"), "{none}");
    }
    let too_much = Want::Tokens(1_010_000 + 2_020_000 + 60_000);
    assert!(liquidity.route(too_much).is_err());
}

/// Small numbers that look random and are the same on every run.
struct Numbers(u64);

impl Numbers {
    fn below(&mut self, most: i64) -> i64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) as i64) % most
    }
}

#[test]
fn a_route_brings_enough_and_costs_no_more_than_one_source_alone() {
    let mut numbers = Numbers(7);
    let mut found = 0;
    for round in 0..400 {
        let mut liquidity = Liquidity::default();
        for number in 0..numbers.below(6) {
            let side = [SpotSide::Sell, SpotSide::Buy][numbers.below(2) as usize];
            let price = PRICE + numbers.below(2_000) - 1_000;
            let satoshis = 1_000_000 + numbers.below(3 * BCH);
            let order = order(10 + number as u8, side, price, satoshis);
            liquidity.orders.push(order);
        }
        for number in 0..numbers.below(4) {
            let satoshis = BCH / 10 + numbers.below(40 * BCH);
            let tokens = satoshis / 5_000 * (900 + numbers.below(200)) / 1_000;
            liquidity
                .pools
                .push(pool(30 + number as u8, satoshis, tokens));
        }
        let want = match round % 2 {
            0 => Want::Tokens(200 + numbers.below(60_000)),
            _ => Want::Satoshis(1_000_000 + numbers.below(3 * BCH)),
        };
        let Ok(legs) = liquidity.route(want) else {
            continue;
        };
        found += 1;
        assert!(sum(&legs, Leg::brings) >= want.amount().into(), "{round}");
        let costs = sum(&legs, Leg::costs);
        let deal = want.deal();
        let pools = usable(&liquidity.pools);
        let of_pools = pools.iter().filter_map(|&pool| {
            let swap = match want {
                Want::Tokens(tokens) => pool.sell_for(tokens),
                Want::Satoshis(satoshis) => pool.buy(satoshis),
            };
            let source = Source::Pool(pool);
            Some(Leg {
                source,
                deal,
                swap: swap.ok()?,
            })
        });
        let of_orders = liquidity.orders.iter().filter(|order| order.deal() == deal);
        let of_orders = of_orders.filter_map(|order| order.leg_for(want).ok());
        for alone in of_pools.chain(of_orders) {
            if alone.brings() >= want.amount() {
                // A crumb that a pool is not asked for can cost a thousandth.
                let most = i128::from(alone.costs()) * 1_001 / 1_000 + 1;
                assert!(costs <= most, "{round}: {costs} and not {}", alone.costs());
            }
        }
    }
    assert!(found > 200, "{found}");
}

// -- options ------------------------------------------------------------------

#[test]
fn an_option_pays_its_own_strike() {
    let (holder, keeper) = (key(5).public_key_hex(), key(3).public_key_hex());
    let liquidity = Liquidity {
        orders: vec![
            order(11, SpotSide::Buy, PRICE, BCH / 2),
            order(12, SpotSide::Sell, PRICE + 200, BCH / 2),
        ],
        pools: vec![pool(13, 200 * BCH, 4_020_000)],
    };
    for is_call in [true, false] {
        let option = option(is_call);
        let small = wallet(&[20_000]);
        let time = NOW + 10 * 3_600;
        let (draft, payout) = settle_through(
            &option,
            &holder,
            &liquidity,
            10,
            Clock::Time(time),
            &small,
            &keeper,
        )
        .unwrap();
        check_places(&draft, &liquidity, 2);
        let transaction = &draft.unsigned.transaction;
        let strike = paid_to(transaction, 4);
        let (satoshis, tokens) = paid_to(transaction, 5);
        let back = paid_to(transaction, 3).0 - 20_000;
        if is_call {
            assert_eq!(strike, (TOKEN_OUTPUT_SATOSHIS, 18_000));
            // Ten percent of the BCH, less fees and the keeper's part.
            assert_eq!((satoshis, tokens), (payout, 0));
            assert!((9_700_000..10_100_000).contains(&payout), "{payout}");
            assert!((89_000..94_000).contains(&back), "{back}");
        } else {
            assert_eq!(strike, (BCH, 0));
            assert_eq!(tokens, payout);
            assert!((1_750..1_930).contains(&payout), "{payout}");
            // The keeper's part is in dollars, and the small coin comes back whole.
            assert!((0..3_000).contains(&back), "{back}");
            assert!((20..=22).contains(&paid_to(transaction, 3).1));
        }
        assert_eq!(draft.signers, [(1, keeper.clone())]);

        // The holder can use it before with nothing at all.
        let used = exercise_through(&option, &holder, &liquidity, &[]).unwrap();
        check_places(&used, &liquidity, 1);
        assert_eq!(used.signers, [(0, holder.clone())]);
        let transaction = &used.unsigned.transaction;
        assert_eq!(paid_to(transaction, 4), strike);
        let (satoshis, tokens) = paid_to(transaction, 5);
        match is_call {
            true => assert!(satoshis > payout && tokens == 0),
            false => assert!(tokens > payout),
        }
    }
}

#[test]
fn a_settlement_waits_until_the_holder_gets_less_than_it_brings() {
    let (holder, keeper) = (key(5).public_key_hex(), key(3).public_key_hex());
    let liquidity = Liquidity {
        orders: vec![order(11, SpotSide::Buy, PRICE, 2 * BCH)],
        pools: Vec::new(),
    };
    let option = option(true);
    let settle = |time, wallet: &[WalletCoin]| {
        settle_through(
            &option,
            &holder,
            &liquidity,
            10,
            Clock::Time(time),
            wallet,
            &keeper,
        )
    };
    let small = wallet(&[20_000]);
    let early = settle(NOW, &small).unwrap_err().to_string();
    assert!(early.contains("does not pay yet"), "{early}");
    // At the first second at which it pays, the holder gets at least their share.
    let is_ok = |time: &i64| settle(*time, &small).is_ok();
    let first = (NOW..NOW + SETTLE_SECONDS).step_by(60).find(is_ok).unwrap();
    let (_, payout) = settle(first, &small).unwrap();
    let share = option
        .terms
        .holder_share(&option.coin.assets, Clock::Time(first));
    let share = share.unwrap().satoshis;
    assert!(payout >= share && payout < share + BCH / 100);

    let nothing = settle(first, &[]).unwrap_err().to_string();
    assert!(nothing.contains("a coin of your own"), "{nothing}");
    let late = settle(NOW + SETTLE_SECONDS, &small);
    assert!(late.is_err());

    // Dollars that cost more than the option holds.
    let cheap = Liquidity {
        orders: vec![order(11, SpotSide::Buy, 15_000, 2 * BCH)],
        pools: Vec::new(),
    };
    let worth_nothing = |result: Result<()>| {
        let refused = result.unwrap_err().to_string();
        assert!(refused.contains("worth nothing"), "{refused}");
    };
    let last = NOW + SETTLE_SECONDS - 1;
    let settled = settle_through(
        &option,
        &holder,
        &cheap,
        0,
        Clock::Time(last),
        &small,
        &keeper,
    );
    worth_nothing(settled.map(|_| ()));
    worth_nothing(exercise_through(&option, &holder, &cheap, &small).map(|_| ()));
}

/// An option about less, with a strike in dollars for a call and in satoshis for a put.
fn small_option(is_call: bool, held: i64, strike: i64) -> OptionCoin {
    let mut option = option(is_call);
    option.terms.fee = None;
    option.terms.premium_satoshis = 10_000;
    if is_call {
        option.coin.assets.satoshis = held;
        option.terms.strike.token = dollars(strike);
    } else {
        option.coin.assets.token = dollars(held);
        option.terms.strike.satoshis = strike;
    }
    option
}

#[test]
fn what_an_order_brings_beyond_the_strike_is_for_the_holder() {
    let (holder, keeper) = (key(5).public_key_hex(), key(3).public_key_hex());
    let time = NOW + SETTLE_SECONDS - 600;
    let settle = |option: &OptionCoin, side| {
        let market = Liquidity {
            orders: vec![order(11, side, PRICE, 2 * BCH)],
            pools: vec![],
        };
        let small = wallet(&[20_000]);
        let (draft, payout) = settle_through(
            option,
            &holder,
            &market,
            50,
            Clock::Time(time),
            &small,
            &keeper,
        )
        .unwrap();
        check_places(&draft, &market, 2);
        let transaction = &draft.unsigned.transaction;
        (payout, paid_to(transaction, 5), paid_to(transaction, 3))
    };
    // The order swaps 0.01 BCH for 2 dollars at least, and the strike is one.
    let (payout, got, kept) = settle(&small_option(true, 1_500_000, 100), SpotSide::Buy);
    assert_eq!(got, (payout + TOKEN_OUTPUT_SATOSHIS, 100));
    // Less 5,000 for the keeper, 3,000 for the order's fee and two outputs, and the miners.
    assert!((490_000..492_000).contains(&payout), "{payout}");
    assert!((5_000..5_200).contains(&(kept.0 - 20_000)) && kept.1 == 0);
    // A cent is worth 5,000 satoshis here, so the last one goes back and nothing when there is none.
    let (_, got, _) = settle(&small_option(true, 1_500_000, 199), SpotSide::Buy);
    assert_eq!(got.1, 1);
    let (payout, got, _) = settle(&small_option(true, 1_500_000, 200), SpotSide::Buy);
    assert_eq!(got, (payout, 0));

    // The same for BCH, and the keeper gets their small coin back and not much more.
    let (payout, got, kept) = settle(&small_option(false, 400, 500_000), SpotSide::Sell);
    assert_eq!(got.1, payout);
    assert!((485_000..500_000).contains(&got.0), "{got:?}");
    assert!((0..100).contains(&(kept.0 - 20_000)), "{kept:?}");
}

/// The strikes go across more than one cent, which is 5,000 satoshis here.
#[test]
fn a_put_is_settled_whatever_its_strike_is() {
    let (holder, keeper) = (key(5).public_key_hex(), key(3).public_key_hex());
    let market = Liquidity {
        orders: vec![order(11, SpotSide::Sell, PRICE, 2 * BCH)],
        pools: vec![],
    };
    let small = wallet(&[20_000]);
    let clock = Clock::Time(NOW + SETTLE_SECONDS - 600);
    // What the keeper has more afterwards, and the BCH that go back to the holder.
    let settle = |strike: i64| {
        let option = small_option(false, 400, strike);
        let settled = settle_through(&option, &holder, &market, 50, clock, &small, &keeper);
        let (draft, payout) = settled.unwrap_or_else(|e| panic!("{strike}: {e}"));
        let transaction = &draft.unsigned.transaction;
        assert_eq!(paid_to(transaction, 4).0, strike);
        let (got, kept) = (paid_to(transaction, 5), paid_to(transaction, 3).0 - 20_000);
        assert_eq!(got.1, payout);
        assert!((0..LEAST_BACK).contains(&kept), "{strike}: {kept}");
        (kept, got.0 - TOKEN_OUTPUT_SATOSHIS)
    };
    const STEP: i64 = 50;
    let strikes: Vec<i64> = (1_200_000..1_205_500).step_by(STEP as usize).collect();
    let goes_back: Vec<bool> = strikes.iter().map(|&strike| settle(strike).1 > 0).collect();
    // Each satoshi more for the writer is one less for the others, until nothing goes back.
    let last = goes_back.windows(2).position(|pair| pair == [true, false]);
    let near = strikes[last.unwrap()];
    let near: Vec<_> = (near..=near + STEP).map(settle).collect();
    let first = near.iter().position(|(_, back)| *back == 0).unwrap();
    assert_eq!(near[first].0, LEAST_BACK - 1);
    assert_eq!(near[first - 1].1, LEAST_BACK - P2PKH_OUTPUT_BYTES as i64);
}

#[test]
fn tokens_go_back_when_they_are_worth_an_output() {
    let strike = small_option(true, 1_500_000, 100).terms.strike;
    let sell = order(11, SpotSide::Buy, PRICE, BCH);
    let back = |costs, tokens| {
        let legs = [Leg {
            source: Source::Order(&sell),
            deal: Deal::Sell,
            swap: Swap {
                satoshis: costs,
                tokens,
                fee: 0,
            },
        }];
        tokens_back(&strike, &legs).map(|back| back.token.unwrap().amount)
    };
    // One of 101 cents that cost 2,000 satoshis each, and a little less.
    assert_eq!(back(101 * LEAST_BACK, 101), Some(1));
    assert_eq!(back(101 * LEAST_BACK - 1, 101), None);
    assert_eq!(back(101 * LEAST_BACK, 100), None);
}

/// A pool with hardly anything in it asks for very much for the last dollars.
#[test]
fn a_bad_pool_does_not_come_before_a_good_order() {
    let orders = vec![
        order(11, SpotSide::Buy, PRICE, 1_000_000),
        order(12, SpotSide::Buy, PRICE, BCH),
    ];
    let route = |tokens, pools| {
        let market = Liquidity {
            orders: orders.clone(),
            pools,
        };
        let legs = market.route(Want::Tokens(tokens)).unwrap();
        let has_pool = legs.iter().any(|leg| matches!(leg.source, Source::Pool(_)));
        (sum(&legs, Leg::costs), has_pool)
    };
    // The first order brings two dollars, and 1.90 are less than one fill of the second.
    let (costs, _) = route(390, vec![]);
    assert_eq!(costs, 2_002_000);
    assert_eq!(route(390, vec![pool(13, 2_000_000, 250)]), (costs, false));
    // A large one at the same price costs less, because it sells no more than that.
    let (less, has_pool) = route(390, vec![pool(13, 1_000 * BCH, 20_000_000)]);
    assert!(has_pool && less < costs, "{less}");
}

#[test]
fn an_early_auction_pays_its_own_strike() {
    let (holder, keeper) = (key(5).public_key_hex(), key(3).public_key_hex());
    let mut option = option(true);
    let mut early = EarlyEnd {
        tokens: 17_820,
        watch_pubkey: None,
        running: 17_820,
    };
    option.terms.early = Some(early.clone());
    let market = Liquidity {
        orders: vec![order(11, SpotSide::Buy, PRICE, 2 * BCH)],
        pools: vec![],
    };
    let settle = |option: &OptionCoin, age| {
        let (age, small) = (Clock::Age(age), wallet(&[20_000]));
        settle_through(option, &holder, &market, 10, age, &small, &keeper)
    };
    // The strike takes 0.891 BCH, so the share has to fall to a tenth first.
    assert!(settle(&option, 41).is_err());
    let (draft, payout) = settle(&option, 42).unwrap();
    check_places(&draft, &market, 2);
    assert_eq!(draft.unsigned.transaction.inputs[0].sequence, 0x0040_002a);
    assert_eq!(paid_to(&draft.unsigned.transaction, 4).1, 17_820);
    assert!((10_700_000..10_730_000).contains(&payout), "{payout}");
    // The holder can use it for the same.
    let used = exercise_through(&option, &holder, &market, &[]).unwrap();
    assert_eq!(paid_to(&used.unsigned.transaction, 4).1, 17_820);
    early.running = 0;
    option.terms.early = Some(early);
    assert!(settle(&option, 42).is_err());
}

#[test]
fn an_order_that_only_swaps_more_comes_last() {
    let mut large = order(11, SpotSide::Buy, PRICE + 50, 2 * BCH);
    large.terms.min_satoshis = BCH;
    let orders = [large.clone(), order(12, SpotSide::Buy, PRICE, 2 * BCH)];
    let route = |tokens, orders: &[SpotOrder], pools| {
        let market = Liquidity {
            orders: orders.to_vec(),
            pools,
        };
        let legs = market.route(Want::Tokens(tokens)).unwrap();
        let prices = legs.iter().map(|leg| match leg.source {
            Source::Order(order) => order.terms.price,
            Source::Pool(_) => 0,
        });
        (prices.collect::<Vec<_>>(), sum(&legs, Leg::brings))
    };
    // One BCH of it costs 200.50 dollars.
    let whole = PRICE + 50;
    assert_eq!(route(whole, &orders, vec![]).0, [whole]);
    assert_eq!(route(whole - 1, &orders, vec![]).0, [PRICE]);
    let pools = vec![pool(13, 100 * BCH, 1_900_000)];
    assert_eq!(route(10_000, &orders[..1], pools).0, [0]);
    // With nothing else there it still does it.
    let (prices, brings) = route(10_000, &orders[..1], vec![]);
    assert_eq!((prices, brings), (vec![whole], whole.into()));
    // And so does the one that costs least among those.
    let mut larger = large.clone();
    larger.terms.min_satoshis = 3 * BCH / 2;
    larger.terms.price += 1;
    assert_eq!(route(10_000, &[larger, large], vec![]).0, [whole]);
}

#[test]
fn nobody_blocks_the_book_with_crumbs() {
    // 200 dollars, out of crumbs of about two at the best price and something large behind them.
    let crumbs = |count: u8| {
        let crumb = |i| order(20 + i, SpotSide::Buy, PRICE + 1, 1_010_000);
        (0..count).map(crumb)
    };
    let deep = order(11, SpotSide::Buy, PRICE, 50 * BCH);
    let most = MAX_ORDERS as u8;
    for count in [most - 1, most, most + 1, 3 * most] {
        let market = Liquidity {
            orders: crumbs(count).chain([deep.clone()]).collect(),
            pools: vec![],
        };
        let legs = market.route(Want::Tokens(20_000)).unwrap();
        assert_eq!(legs.len(), MAX_ORDERS, "{count}");
        assert!(sum(&legs, Leg::brings) >= 20_000);
        let is_deep = |leg: &&Leg| leg.source == Source::Order(&deep);
        assert_eq!(legs.iter().filter(is_deep).count(), 1, "{count}");
    }
    // Crumbs alone are not enough, however many there are.
    let market = Liquidity {
        orders: crumbs(3 * most).collect(),
        pools: vec![],
    };
    assert!(market.route(Want::Tokens(20_000)).is_err());
    assert!(market.route(Want::Tokens(i64::from(most) * 202)).is_ok());
    assert!(market
        .route(Want::Tokens(i64::from(most) * 202 + 1))
        .is_err());
}

// -- orders that fit each other -------------------------------------------------

#[test]
fn orders_that_fit_are_filled_and_the_difference_stays() {
    let own = key(3).public_key_hex();
    let meet = |liquidity: &Liquidity, least| {
        let draft = cross(liquidity, least, &own).unwrap()?;
        check_places(&draft, liquidity, 0);
        let gained = gain(&draft, &key(3).p2pkh_locking_bytecode())
            .unwrap()
            .satoshis;
        assert!(gained >= least);
        Some(gained)
    };
    let with = |sell: i64, buy: i64, pools: Vec<Pool>| Liquidity {
        orders: vec![
            order(11, SpotSide::Sell, sell, BCH),
            order(12, SpotSide::Buy, buy, 3 * BCH / 2),
        ],
        pools,
    };
    // One percent apart, of which the two fees take a fifth.
    let gained = meet(&with(20_000, 20_200, vec![]), 0).unwrap();
    assert!((760_000..800_000).contains(&gained), "{gained}");
    assert_eq!(meet(&with(20_000, 20_200, vec![]), 800_000), None);
    // Apart by less than the fees, and the wrong way round.
    for buy in [20_030, 20_000, 19_000] {
        assert_eq!(meet(&with(20_000, buy, vec![]), 0), None);
    }
    // A pool in between pays what the other order does not.
    let pools = |price: i64| vec![pool(13, 1_000 * BCH, 1_000 * price)];
    let to_pool = meet(&with(20_000, 19_000, pools(20_300)), 0).unwrap();
    assert!((800_000..1_500_000).contains(&to_pool), "{to_pool}");
    let from_pool = meet(&with(21_000, 20_000, pools(19_700)), 0).unwrap();
    assert!((900_000..2_500_000).contains(&from_pool), "{from_pool}");
    assert_eq!(meet(&with(20_100, 19_900, pools(20_000)), 0), None);
    // With nothing of one side there is nothing to do.
    assert_eq!(meet(&Liquidity::default(), 0), None);
}

#[test]
fn the_book_moves_on_with_a_transaction() {
    let own = key(3).public_key_hex();
    let liquidity = Liquidity {
        orders: vec![
            order(11, SpotSide::Sell, 20_000, BCH),
            order(12, SpotSide::Sell, 21_000, BCH),
        ],
        pools: vec![pool(13, 1_000 * BCH, 20_300_000), pool(14, BCH, 5)],
    };
    let first = cross(&liquidity, 0, &own).unwrap().unwrap();
    let transaction = first.unsigned.transaction;
    let left = liquidity.clone().after(&transaction).unwrap();
    // The first order is filled, and the pool is in the output with the number of its input.
    assert_eq!(left.orders, liquidity.orders[1..]);
    assert_eq!(left.pools[1], liquidity.pools[1]);
    let Pool { coin, .. } = &left.pools[0];
    assert_eq!(coin.txid, transaction.txid());
    let is_old = |input: &TxInput| input.outpoint() == liquidity.pools[0].coin.outpoint();
    let place = transaction.inputs.iter().position(is_old).unwrap();
    assert_eq!(coin.vout as usize, place);
    assert!(coin.assets.satoshis > 1_000 * BCH);
    assert_eq!(cross(&left, 0, &own).unwrap(), None);

    // Somebody takes a pool back: what stands in its place is no pool.
    let mut taken = transaction;
    taken.outputs[place].locking_field = key(5).p2pkh_locking_bytecode();
    assert_eq!(liquidity.clone().after(&taken).unwrap().pools.len(), 1);
    taken.outputs.truncate(place);
    assert_eq!(liquidity.after(&taken).unwrap().pools.len(), 1);
}

#[test]
fn only_one_token_is_in_a_swap() {
    let other = "ef".repeat(32);
    let mut foreign = order(12, SpotSide::Sell, PRICE, BCH);
    foreign.terms.category = other.clone();
    let mut pools = vec![pool(13, BCH, 5), pool(14, BCH, 5)];
    pools[1].coin.assets.token.as_mut().unwrap().category = other;
    pools.push(pool(15, BCH, 0));
    let orders = vec![order(11, SpotSide::Sell, PRICE, BCH), foreign];
    let found = Liquidity { orders, pools }.in_token(&category());
    assert_eq!((found.orders.len(), found.pools.len()), (1, 1));
}

#[test]
fn a_coin_that_is_listed_twice_is_spent_once() {
    let sell = order(11, SpotSide::Sell, PRICE, BCH);
    let buy = order(12, SpotSide::Buy, PRICE + 400, 3 * BCH);
    let twice = Liquidity {
        orders: vec![sell.clone(), sell, buy],
        pools: vec![pool(13, BCH, 20_000), pool(13, BCH, 20_000)],
    };
    let once = twice.in_token(&category());
    assert_eq!((once.orders.len(), once.pools.len()), (2, 1));
}

#[test]
fn coins_can_be_left_out() {
    let all = Liquidity {
        orders: vec![
            order(11, SpotSide::Sell, PRICE, BCH),
            order(12, SpotSide::Buy, PRICE, BCH),
        ],
        pools: vec![pool(13, BCH, 20_000), pool(14, BCH, 20_000)],
    };
    let out = [all.orders[0].coin.outpoint(), all.pools[1].coin.outpoint()];
    let out = out.iter().collect();
    let left = all.without(&out);
    assert_eq!((all.count_of(&out), left.count_of(&out)), (2, 0));
    assert_eq!(left.orders, all.orders[1..]);
    assert_eq!(left.pools, all.pools[..1]);
}

#[test]
fn who_trades_right_away_gets_the_best_prices() {
    use SpotSide::{Buy, Sell};
    let book = [
        order(1, Sell, PRICE + 200, BCH),
        order(2, Sell, PRICE, BCH / 2),
        order(3, Buy, PRICE - 200, BCH),
        order(4, Sell, PRICE + 100, BCH / 4),
    ];
    let plan = |deal, satoshis, most| trade_now(&book, deal, satoshis, most);
    let filled = |plan: &Plan| -> Vec<(i64, i64)> {
        let fills = plan.fills.iter();
        fills
            .map(|fill| (fill.order.terms.price, fill.satoshis))
            .collect()
    };
    let bought = plan(Deal::Buy, BCH, 20);
    let (half, quarter) = (BCH / 2, BCH / 4);
    assert_eq!(
        filled(&bought),
        [
            (PRICE, half),
            (PRICE + 100, quarter),
            (PRICE + 200, quarter)
        ]
    );
    assert_eq!(bought.swap.satoshis, BCH);
    assert_eq!(bought.swap.tokens, 10_000 + 5_025 + 5_050);
    assert_eq!(bought.swap.fee, BCH / 1_000);
    let draft = build_fill(
        &bought.fills,
        &key(3).public_key_hex(),
        &wallet_with_dollars(),
    );
    let own = key(3).p2pkh_locking_bytecode();
    let got = gain(&draft.unwrap(), &own).unwrap();
    assert_eq!(got.tokens, -bought.swap.tokens);
    assert!((BCH - BCH / 1_000 - 5_000..BCH - BCH / 1_000).contains(&got.satoshis));

    // Two fills at most: the larger one behind comes in for the smallest. And never more than there is.
    let two = plan(Deal::Buy, BCH, 2);
    assert_eq!(filled(&two), [(PRICE, half), (PRICE + 200, half)]);
    assert_eq!(plan(Deal::Buy, half + quarter, 2).swap.tokens, 15_025);
    assert!(plan(Deal::Buy, BCH, 0).fills.is_empty());
    assert_eq!(
        plan(Deal::Buy, 5 * BCH, 20).swap.satoshis,
        BCH + half + quarter
    );
    assert_eq!(plan(Deal::Buy, 5 * BCH, 99).fills.len(), 3);
    let sold = plan(Deal::Sell, BCH / 10, 20);
    assert_eq!(filled(&sold), [(PRICE - 200, BCH / 10)]);
    assert_eq!(sold.swap.tokens, 1_980);
    // The rest is too small for one more fill, and so is the whole.
    let least = book[0].terms.min_satoshis;
    assert_eq!(filled(&plan(Deal::Buy, half + least, 20)).len(), 2);
    // One unit of the token buys this much. A buyer pays whole units and gets all that they buy.
    let unit = BCH / PRICE;
    let more = plan(Deal::Buy, half + least - 1, 20);
    assert_eq!(more.fills.len(), 2);
    assert!((half + least..half + least + unit).contains(&more.swap.satoshis));
    assert_eq!(
        filled(&plan(Deal::Buy, half + least - unit - 1, 20)).len(),
        1
    );
    assert!(plan(Deal::Buy, least - unit, 20).fills.is_empty());
    assert!(plan(Deal::Buy, 0, 20).fills.is_empty());
    assert!(trade_now(&[], Deal::Buy, BCH, 20).fills.is_empty());
}

#[test]
fn nobody_blocks_who_trades_right_away_with_crumbs() {
    let crumb = |i: u8| order(20 + i, SpotSide::Sell, PRICE, 1_000_000);
    let deep = order(11, SpotSide::Sell, PRICE + 1, 50 * BCH);
    for (count, most) in [(19, 20), (20, 20), (21, 20), (40, 20), (6, 6)] {
        let book: Vec<_> = (0..count).map(crumb).chain([deep.clone()]).collect();
        let Plan { fills, swap } = trade_now(&book, Deal::Buy, 10 * BCH, most);
        assert_eq!(fills.len(), most, "{count}");
        // A buyer pays whole cents, and gets all that they buy.
        assert!((10 * BCH..10 * BCH + 5_000).contains(&swap.satoshis));
        let of_deep = fills.iter().filter(|fill| fill.order == deep);
        assert_eq!(of_deep.count(), 1, "{count}");
    }
    // Crumbs alone are all there is.
    let book: Vec<_> = (0..40).map(crumb).collect();
    let Plan { swap, .. } = trade_now(&book, Deal::Buy, 10 * BCH, 20);
    assert_eq!(swap.satoshis, 20 * 1_000_000);
}

/// No amount of BCH is a whole number of cents at such a price.
#[test]
fn a_buyer_can_take_a_part_of_an_order_at_any_price() {
    for price in [18_531, 18_568, 19_999, 20_001] {
        let book = [order(1, SpotSide::Sell, price, BCH)];
        let least = book[0].terms.min_satoshis;
        for wanted in [least, least + 1, BCH / 3, BCH - least, BCH - 1, BCH] {
            let Plan { fills, swap } = trade_now(&book, Deal::Buy, wanted, 20);
            assert_eq!(fills.len(), 1, "{wanted} at {price}");
            assert!(swap.satoshis >= wanted && swap.satoshis <= BCH);
            assert!(swap.satoshis - wanted <= BCH / price, "{wanted} at {price}");
            let taker = key(3).public_key_hex();
            build_fill(&fills, &taker, &wallet_with_dollars()).unwrap();
        }
    }
}

fn wallet_with_dollars() -> Vec<WalletCoin> {
    let coins = [coin(200, BCH, 0), coin(201, 1_000, 30_000)];
    let public_key = key(3).public_key_hex();
    let coins = coins.into_iter().map(|coin| WalletCoin {
        public_key: public_key.clone(),
        coin,
    });
    coins.collect()
}
