// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

use super::*;
use crate::testing::{order_digest, spending, Trader, World, COIN, DAY, SERIES, START, WEEK};
use optn_core::proof::build_proof;
use optn_core::types::ContractStatus;

async fn clear(world: &World) -> Option<BatchRecord> {
    world.app.run_batch(SERIES).await.unwrap()
}

async fn refusal(world: &World, order: SubmitOrderRequest) -> String {
    let refused = world.app.submit_order(order).await;
    refused.unwrap_err().to_string()
}

fn stored(world: &World, order: &SeriesOrder) -> SeriesOrder {
    (*world.app.store.order(&order.id).unwrap()).clone()
}

#[tokio::test]
async fn orders_that_cross_become_a_contract_at_the_next_price() {
    let world = World::new(&[]);
    let short = world.place(Side::Short, 10, 20).await;
    let long = world.place(Side::Long, 10, 10).await;
    assert!(clear(&world).await.is_none());
    let start = world.next_price(40_100);
    let batch = clear(&world).await.unwrap();
    assert_eq!(batch.id, "USD-HEDGE-7D:101");
    assert_eq!(batch.result.clearing_premium_bps, Some(10));
    assert_eq!(batch.result.matched_lots, 10);
    // Anybody who runs the engine on the published input gets the same result.
    assert_eq!(clear_batch(&batch.input), Ok(batch.result.clone()));

    let contract = world.contract(&batch.contract_addresses[0]);
    assert_eq!(contract.status, ContractStatus::AwaitingFunding);
    assert_eq!(contract.starting_oracle_message, start.signed.message_hex);
    assert_eq!(contract.start_price, 40_100);
    assert_eq!(contract.maturity_timestamp, START + 60 + WEEK);
    assert_eq!(contract.nominal_units, 10_000.0);
    assert_eq!(contract.premium_bps, Some(10));
    assert_eq!(contract.short_payout_address, world.short.address());
    assert_eq!(contract.long_payout_address, world.long.address());
    assert_eq!(contract.batch_id.as_ref(), Some(&batch.id));
    assert_eq!(contract.short_order_id.as_ref(), Some(&short.id));
    assert_eq!(contract.long_order_id.as_ref(), Some(&long.id));
    for order in [short, long] {
        let order = stored(&world, &order);
        assert_eq!(order.status, OrderStatus::Filled);
        assert_eq!((order.remaining_lots, order.filled_lots), (0, 10));
        assert_eq!(order.contract_addresses, batch.contract_addresses);
    }
    assert_eq!(
        *world
            .app
            .store
            .latest_batches(9, |batch| batch.series_id == SERIES)[0],
        batch
    );
    let series = world.app.series_list();
    let series = series.iter().find(|series| series.id == SERIES).unwrap();
    assert_eq!(series.last_clearing_premium_bps, Some(10));
    assert_eq!(series.last_cleared_at_ms, Some(world.now()));
    world.next_price(40_100);
    assert!(clear(&world).await.is_none());
}

/// So nobody can place an order knowing the price it clears at.
#[tokio::test]
async fn an_order_as_old_as_the_price_waits_for_the_next_one() {
    let world = World::new(&[]);
    let short = world.place(Side::Short, 10, 20).await;
    world.set_clock((START + 60) * 1_000 - 1);
    world.place(Side::Long, 4, 10).await;
    world.advance(1);
    world.place(Side::Long, 6, 10).await;
    world.price_at(START + 60, 40_000);
    assert_eq!(clear(&world).await.unwrap().result.matched_lots, 4);
    let order = stored(&world, &short);
    assert_eq!((order.status, order.remaining_lots), (OrderStatus::Open, 6));
    world.next_price(40_000);
    assert_eq!(clear(&world).await.unwrap().result.matched_lots, 6);
}

#[tokio::test]
async fn windows_without_a_cross_leave_no_record() {
    let world = World::new(&[]);
    world.place(Side::Short, 10, 5).await;
    world.place(Side::Long, 10, 10).await;
    for _ in 0..3 {
        world.next_price(40_000);
        world.app.run_due_batches().await;
    }
    assert!(world.app.store.latest_batches(9, |_| true).is_empty());
    let state = world.app.store.series_state(SERIES).unwrap();
    assert_eq!(state.open_oracle_sequence, 103);
    world.place(Side::Long, 10, 5).await;
    world.next_price(40_000);
    world.app.run_due_batches().await;
    let batches = world.app.store.latest_batches(9, |_| true);
    assert_eq!(batches[0].id, "USD-HEDGE-7D:104");
}

#[tokio::test]
async fn after_an_outage_only_a_recent_price_clears() {
    for (age, expected) in [(300, "USD-HEDGE-7D:155"), (301, "USD-HEDGE-7D:156")] {
        let world = World::new(&[]);
        world.place(Side::Short, 10, 20).await;
        world.place(Side::Long, 10, 20).await;
        for _ in 101..=156 {
            world.next_price(40_000);
        }
        world.set_clock((START + 55 * 60 + age) * 1_000);
        assert_eq!(clear(&world).await.unwrap().id, expected);
    }
}

#[tokio::test]
async fn nothing_clears_while_chainlink_shows_another_price() {
    let world = World::new(&[("CHAINLINK_BSC_RPC_URLS", "https://node")]);
    world.place(Side::Short, 10, 20).await;
    world.place(Side::Long, 10, 20).await;
    world.next_price(40_000);
    assert!(clear(&world).await.is_none());
    world.chainlink_reports(400).await;
    world.next_price(40_801);
    assert!(clear(&world).await.is_none());
    world.next_price(40_800);
    assert_eq!(clear(&world).await.unwrap().id, "USD-HEDGE-7D:103");
}

/// Equal fills of the same two keys at one price would be one contract.
#[tokio::test]
async fn an_equal_fill_goes_back_on_the_book() {
    let world = World::new(&[]);
    for _ in 0..2 {
        world.place(Side::Short, 5, 20).await;
        world.place(Side::Long, 5, 20).await;
    }
    world.next_price(40_000);
    let batch = clear(&world).await.unwrap();
    assert_eq!(batch.result.fills.len(), 2);
    assert_eq!(batch.contract_addresses.len(), 1);
    assert_eq!(batch.failed_fills.len(), 1);
    assert!(batch.failed_fills[0].error.contains("exists already"));
    let open = world.app.list_orders(Some(SERIES), OrderStatus::Open, 9);
    let lots: Vec<_> = open.iter().map(|order| order.remaining_lots).collect();
    assert_eq!(lots, [5, 5]);
    world.next_price(40_000);
    let next = clear(&world).await.unwrap();
    assert_eq!(next.contract_addresses.len(), 1);
}

#[tokio::test]
async fn an_order_shows_the_coins_it_may_need() {
    let world = World::new(&[]);
    let oracle = world.app.series_oracle("USD").unwrap();
    let series = parse_series_id(SERIES).unwrap();
    for side in [Side::Short, Side::Long] {
        let required = required_funds(&series, oracle, side, 10, 20, 40_000) as i64;
        for (satoshis, expected) in [(required - 1, false), (required, true)] {
            let trader = world.trader(side);
            let mut order = world.order(trader, side, 10, 20);
            order.funding_outpoints = vec![world.fund(trader, satoshis)];
            order.signature = trader.sign(&order_digest(&order));
            let accepted = world.app.submit_order(order).await.is_ok();
            assert_eq!(accepted, expected, "{satoshis}");
        }
    }
    // 100 dollars at 400 are 0.25 BCH. The long side adds as much, enough down to half the price.
    let nominal_units = lots_to_nominal_units(10, oracle.attestation_scaling);
    let (short, long) = collateral(&series, nominal_units, 40_000);
    assert_eq!((short, long), (25_000_000, 25_000_000));
}

#[tokio::test]
async fn the_fee_is_known_before_an_order_is_signed() {
    let world = World::new(&[]);
    let oracle = world.app.series_oracle("USD").unwrap();
    let series = parse_series_id(SERIES).unwrap();
    let fee = world.app.expected_fee(&series, oracle, 10, 40_100);
    world.place(Side::Short, 10, 20).await;
    world.place(Side::Long, 10, 10).await;
    world.next_price(40_100);
    let batch = clear(&world).await.unwrap();
    let contract = world.contract(&batch.contract_addresses[0]);
    assert!(fee > 0);
    assert_eq!(fee, contract.total_dev_fee_satoshis.into());

    let without = World::new(&[
        ("OPTN_HEDGE_FEE_RECIPIENT_1", ""),
        ("OPTN_HEDGE_FEE_RECIPIENT_2", ""),
    ]);
    assert_eq!(without.app.expected_fee(&series, oracle, 10, 40_100), 0);
}

#[tokio::test]
async fn orders_outside_the_rules_are_refused() {
    let world = World::new(&[("MAX_ORDER_LOTS", "10")]);
    let refused = |change: &dyn Fn(&mut SubmitOrderRequest)| {
        let mut order = world.order(&world.short, Side::Short, 10, 20);
        change(&mut order);
        order.signature = world.short.sign(&order_digest(&order));
        refusal(&world, order)
    };
    assert!(refused(&|o| o.lots = 0).await.contains("from 1 to 10"));
    assert!(refused(&|o| o.lots = 11).await.contains("from 1 to 10"));
    assert!(refused(&|o| o.limit_premium_bps = 10_001)
        .await
        .contains("10000"));
    assert!(refused(&|o| o.limit_premium_bps = -10_001)
        .await
        .contains("10000"));
    assert!(refused(&|o| o.id = "a b".into()).await.contains("Order id"));
    assert!(refused(&|o| o.id = String::new())
        .await
        .contains("Order id"));
    assert!(refused(&|o| o.id = "a".repeat(129))
        .await
        .contains("Order id"));
    let euro = refused(&|o| o.series_id = "EUR-HEDGE-7D".into()).await;
    assert!(euro.contains("EUR is not listed"), "{euro}");
    assert!(refused(&|o| o.series_id = "USD-HEDGE-8D".into())
        .await
        .contains("USD-HEDGE-8D"));
    let upper = refused(&|o| o.trader_pubkey = o.trader_pubkey.to_uppercase()).await;
    assert!(upper.contains("lowercase"), "{upper}");
    let no_coin = refused(&|o| o.funding_outpoints.clear()).await;
    assert!(no_coin.contains("1-20"), "{no_coin}");
    let many = refused(&|o| o.funding_outpoints = vec![String::new(); 21]).await;
    assert!(many.contains("1-20"), "{many}");

    let foreign = world.fund(&world.long, COIN);
    let foreign = refused(&|o| o.funding_outpoints = vec![foreign.clone()]).await;
    assert!(
        foreign.contains("not locked to the P2PKH address"),
        "{foreign}"
    );
    let mut changed = world.order(&world.short, Side::Short, 9, 20);
    changed.lots = 10;
    let changed = refusal(&world, changed).await;
    assert!(changed.contains("signature does not verify"), "{changed}");
    let mut widest = world.order(&world.short, Side::Short, 10, -10_000);
    widest.id = "a".repeat(128);
    widest.signature = world.short.sign(&order_digest(&widest));
    assert!(world.app.submit_order(widest).await.is_ok());
}

#[tokio::test]
async fn an_id_or_a_coin_serves_one_order() {
    let world = World::new(&[]);
    let first = world.order(&world.short, Side::Short, 10, 20);
    world.app.submit_order(first.clone()).await.unwrap();
    let again = refusal(&world, first.clone()).await;
    assert!(again.contains("already exists"), "{again}");
    let mut same_coin = world.order(&world.short, Side::Short, 10, 20);
    same_coin.funding_outpoints = first.funding_outpoints.clone();
    same_coin.signature = world.short.sign(&order_digest(&same_coin));
    let reserved = refusal(&world, same_coin.clone()).await;
    assert!(reserved.contains("already reserved"), "{reserved}");
    let signature = world.short.sign(&cancel_signing_digest(&first.id));
    let cancelled = world.app.cancel_order(&first.id, &signature).await;
    cancelled.unwrap();
    assert!(world.app.submit_order(same_coin).await.is_ok());

    let spent = world.order(&world.short, Side::Short, 10, 20);
    let (txid, _) = spent.funding_outpoints[0].split_once(':').unwrap();
    world.chain.add(spending(txid, 0));
    assert!(refusal(&world, spent).await.contains("already spent"));
}

#[tokio::test]
async fn nobody_trades_with_themselves() {
    let world = World::new(&[]);
    let short = world.place(Side::Short, 10, 20).await;
    let own = |side, limit| world.order(&world.short, side, 10, limit);
    let refused = refusal(&world, own(Side::Long, 20)).await;
    let reason = format!("your own order {}. Cancel that one first.", short.id);
    assert!(refused.contains(&reason), "{refused}");
    // One basis point more, and the two do not meet. The market maker quotes like this.
    let long = world.app.submit_order(own(Side::Long, 21)).await.unwrap();
    let refused = refusal(&world, own(Side::Short, 21)).await;
    assert!(refused.contains(&long.id), "{refused}");
    let mut elsewhere = own(Side::Long, 20);
    elsewhere.series_id = "USD-HEDGE-1D".into();
    elsewhere.signature = world.short.sign(&order_digest(&elsewhere));
    world.app.submit_order(elsewhere).await.unwrap();
    // Somebody else may take either.
    world.place(Side::Long, 10, 20).await;
}

/// Wallets that sign no messages sign a transaction that spends the coins.
#[tokio::test]
async fn a_proof_may_show_coins_on_several_keys_of_a_wallet() {
    let world = World::new(&[]);
    let (trader, second_key) = (&world.short, Trader::new(12));
    let mut order = world.order(trader, Side::Short, 10, 20);
    order.funding_outpoints = vec![
        world.fund(trader, 20_000_000),
        world.fund(&second_key, 80_000_000),
    ];
    let digest = order_digest(&order);
    order.signature = trader.sign(&digest);
    let plain = refusal(&world, order.clone()).await;
    assert!(plain.contains("not locked to the P2PKH address"), "{plain}");

    let chain = world.app.chain().unwrap();
    let coins = chain.coins(&order.funding_outpoints).await.unwrap();
    let mut proof = build_proof(&coins, &digest, &trader.script()).unwrap();
    let transaction = &mut proof.transaction;
    let sign = transaction.sign_p2pkh_input(0, &trader.key, &proof.sources);
    sign.unwrap();
    order.signature = format!("proof:{}", transaction.encode_hex());
    assert!(refusal(&world, order.clone())
        .await
        .contains("does not verify"));
    let sign = transaction.sign_p2pkh_input(1, &second_key.key, &proof.sources);
    sign.unwrap();
    order.signature = format!("proof:{}", transaction.encode_hex());
    let mut turned = order.clone();
    turned.funding_outpoints.reverse();
    assert!(world.app.submit_order(turned).await.is_err());
    world.app.submit_order(order).await.unwrap();

    world.place(Side::Long, 10, 20).await;
    world.next_price(40_000);
    assert_eq!(clear(&world).await.unwrap().result.matched_lots, 10);
}

#[tokio::test]
async fn only_the_trader_cancels_an_order() {
    let world = World::new(&[]);
    let short = world.place(Side::Short, 10, 20).await;
    let long = world.place(Side::Long, 10, 20).await;
    let digest = cancel_signing_digest(&short.id);
    for signature in [
        world.long.sign(&digest),
        world.short.sign(&cancel_signing_digest(&long.id)),
    ] {
        let refused = world.app.cancel_order(&short.id, &signature).await;
        assert!(refused.is_err());
    }
    assert!(world.app.cancel_order("none", "").await.is_err());
    let signature = world.short.sign(&digest);
    let cancelled = world.app.cancel_order(&short.id, &signature).await.unwrap();
    assert_eq!(cancelled.status, OrderStatus::Cancelled);
    world.next_price(40_000);
    assert!(clear(&world).await.is_none());
    let again = world.app.cancel_order(&short.id, &signature).await;
    assert_eq!(again.unwrap(), cancelled);

    // An order that is filled stays filled.
    let next = world.place(Side::Short, 10, 20).await;
    world.next_price(40_000);
    clear(&world).await.unwrap();
    let signature = world.short.sign(&cancel_signing_digest(&next.id));
    let filled = world.app.cancel_order(&next.id, &signature).await.unwrap();
    assert_eq!(filled.status, OrderStatus::Filled);
}

#[tokio::test]
async fn a_key_that_funds_nothing_is_suspended() {
    let world = World::new(&[]);
    let key = world.short.public_key();
    let default = || Changes {
        fundings: vec![(key.clone(), false)],
        ..Changes::default()
    };
    for _ in 0..2 {
        world.app.store.save(default()).unwrap();
    }
    world.place(Side::Short, 10, 20).await;
    world.app.store.save(default()).unwrap();
    let order = world.order(&world.short, Side::Short, 10, 20);
    let refused = refusal(&world, order.clone()).await;
    assert!(refused.contains("suspended"), "{refused}");
    // Unless it funded as many before.
    let funded = Changes {
        fundings: vec![(key.clone(), true); 3],
        ..Changes::default()
    };
    world.app.store.save(funded).unwrap();
    assert!(world.app.submit_order(order).await.is_ok());
}

#[tokio::test]
async fn an_order_leaves_room_before_the_oracle_ends() {
    // An order rests for up to an hour, a week follows, and three days are kept free.
    let last = START + 30 + WEEK + 3_600 + 3 * DAY;
    for (ending, expected) in [(last, true), (last - 1, false)] {
        let world = World::new(&[("OPTN_ORACLE_ENDING_TIMESTAMP", &ending.to_string())]);
        let order = world.order(&world.short, Side::Short, 10, 20);
        let accepted = world.app.submit_order(order).await.is_ok();
        assert_eq!(accepted, expected, "{ending}");
    }
}

/// The side that did its part keeps its place in the queue.
#[tokio::test]
async fn a_fill_that_is_not_funded_goes_back_to_the_honest_side() {
    let world = World::new(&[]);
    let short = world.place(Side::Short, 10, 20).await;
    let long = world.place(Side::Long, 10, 20).await;
    world.next_price(40_000);
    let batch = clear(&world).await.unwrap();
    let address = &batch.contract_addresses[0];
    world.commit_coin(address, Side::Short, COIN).await.unwrap();
    world.advance(600_001);
    world.app.expire_funding().await;
    assert_eq!(world.contract(address).status, ContractStatus::Voided);
    let honest = stored(&world, &short);
    assert_eq!((honest.status, honest.seq), (OrderStatus::Open, short.seq));
    assert_eq!((honest.remaining_lots, honest.filled_lots), (10, 0));
    assert!(honest.contract_addresses.is_empty());
    let defaulted = stored(&world, &long);
    assert_eq!(defaulted.status, OrderStatus::Cancelled);
    assert_eq!(defaulted.reject_reason.as_deref(), Some("fundingDefault"));

    world.place(Side::Long, 10, 20).await;
    world.price_at(world.now() / 1_000 + 1, 40_000);
    let next = clear(&world).await.unwrap();
    assert_eq!(next.result.fills[0].short_order_id, short.id);
}

#[tokio::test]
async fn the_book_adds_up_the_lots_of_each_premium() {
    let world = World::new(&[]);
    for (side, lots, limit) in [
        (Side::Short, 1, 10),
        (Side::Short, 2, 20),
        (Side::Short, 3, 10),
        (Side::Long, 4, 30),
        (Side::Long, 5, 25),
    ] {
        world.place(side, lots, limit).await;
    }
    let series = world.app.series_list();
    assert_eq!(series.len(), 16);
    let series = series.iter().find(|series| series.id == SERIES).unwrap();
    let pairs = |levels: &[BookLevel]| -> Vec<(i32, i64)> {
        let pair = |level: &BookLevel| (level.premium_bps, level.lots);
        levels.iter().map(pair).collect()
    };
    assert_eq!(pairs(&series.short_levels), [(20, 2), (10, 4)]);
    assert_eq!(pairs(&series.long_levels), [(25, 5), (30, 4)]);
    let listed = world.app.list_orders(None, OrderStatus::Open, 2);
    assert_eq!(listed.iter().map(|o| o.seq).collect::<Vec<_>>(), [1, 2]);
    assert!(world
        .app
        .list_orders(Some("USD-LONG2X-7D"), OrderStatus::Open, 9)
        .is_empty());
}
