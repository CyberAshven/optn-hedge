// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

use super::*;
use crate::testing::{payment, Trader, World, SERIES, START};
use optn_core::types::SettlementType;

/// Every trader funds its offers and takes with coins of 10 BCH.
const COINS: i64 = 1_000_000_000;
const MINUTE: i64 = 60_000;

fn from_hex(transaction_hex: String) -> SubmitOfferRequest {
    SubmitOfferRequest {
        transaction_hex: Some(transaction_hex),
        txid: None,
    }
}

fn from_txid(txid: &str) -> SubmitOfferRequest {
    SubmitOfferRequest {
        transaction_hex: None,
        txid: Some(txid.into()),
    }
}

async fn post(world: &World, side: Side, lots: i64, limit: i64) -> OnchainOffer {
    let trader = world.trader(side);
    let request = world.offer_request(trader, side, lots, limit);
    world.post_offer(trader, request).await
}

/// An offer that is filled with at least `least` lots at a time.
async fn post_strict(world: &World, side: Side, lots: i64, limit: i64, least: i64) -> OnchainOffer {
    let trader = world.trader(side);
    let mut request = world.offer_request(trader, side, lots, limit);
    request.min_fill_lots = Some(least);
    world.post_offer(trader, request).await
}

/// The signed funding of an offer with terms the server did not make.
async fn funding_with(world: &World, trader: &Trader, terms: &OfferTerms) -> Transaction {
    let coin = world.fund(trader, COINS);
    let coins = world.app.chain().unwrap().coins(&[coin]).await.unwrap();
    let plan = build_offer_funding(terms, &coins, &trader.script(), None).unwrap();
    let mut transaction = plan.unsigned.transaction;
    let sources = &plan.unsigned.sources;
    let signed = transaction.sign_p2pkh_input(0, &trader.key, sources);
    signed.unwrap();
    transaction
}

/// What a taker's wallet signs and sends back, for an offer on some server.
async fn signed_take(
    app: &App,
    world: &World,
    taker: &Trader,
    id: &str,
    lots: i64,
) -> Result<(PreparedOfferSpend, String)> {
    let request = TakeOfferRequest {
        taker_pubkey: taker.public_key(),
        lots,
        funding_outpoints: vec![world.fund(taker, COINS)],
        change_address: taker.address(),
    };
    let prepared = app.prepare_take(id, request).await?;
    let signed = taker.approve(&prepared.wallet_connect_request);
    Ok((prepared, signed))
}

async fn take(world: &World, taker: &Trader, id: &str, lots: i64) -> Result<OnchainOffer> {
    let (_, signed) = signed_take(&world.app, world, taker, id, lots).await?;
    world.app.submit_offer_spend(id, &signed).await
}

/// The owner's signed cancel, not sent yet.
fn signed_cancel(world: &World, offer: &OnchainOffer) -> String {
    let prepared = world.app.prepare_cancel(&offer.id).unwrap();
    let owner = world.trader(offer.terms.side);
    owner.approve(&prepared.wallet_connect_request)
}

fn cancel_elsewhere(world: &World, offer: &OnchainOffer) {
    let signed = signed_cancel(world, offer);
    world.chain.add(Transaction::decode_hex(&signed).unwrap());
}

fn offer(world: &World, posted: &OnchainOffer) -> OnchainOffer {
    world.app.offer(&posted.id).unwrap()
}

fn status(world: &World, posted: &OnchainOffer) -> OnchainOfferStatus {
    offer(world, posted).status
}

fn open_offers(world: &World) -> Vec<String> {
    let open = OnchainOfferStatus::Open;
    let offers = world.app.list_offers(Some(SERIES), open, 99);
    offers.into_iter().map(|offer| offer.id).collect()
}

fn contract_of(world: &World, posted: &OnchainOffer) -> Contract {
    let offer = offer(world, posted);
    world.contract(&offer.fills.last().unwrap().contract_address)
}

/// One pass over the chain a minute after the last one.
async fn look(world: &World) {
    world.advance(MINUTE);
    world.app.refresh_offers().await;
}

// -- posting ----------------------------------------------------------------

#[tokio::test]
async fn an_offer_is_listed_from_its_transaction_alone() {
    let world = World::new(&[]);
    let posted = post(&world, Side::Short, 10, 20).await;
    assert_eq!(posted.status, OnchainOfferStatus::Open);
    assert_eq!(posted.original_lots, 10);
    assert_eq!(posted.id, format!("{}:0", posted.txid));
    assert_eq!(world.chain.balance(&posted.address), posted.satoshis);
    assert_eq!(open_offers(&world), [posted.id.as_str()]);
    let open = OnchainOfferStatus::Open;
    assert!(world
        .app
        .list_offers(Some("USD-HEDGE-1D"), open, 9)
        .is_empty());
    assert_eq!(world.app.list_offers(None, open, 9).len(), 1);

    // Another server needs nothing but the chain.
    let other = world.another_server(&[]);
    world.advance(1_000);
    let found = other.submit_offer(from_txid(&posted.txid)).await.unwrap();
    assert_eq!((&found.id, &found.terms), (&posted.id, &posted.terms));
    let again = other.submit_offer(from_txid(&posted.txid)).await.unwrap();
    assert_eq!(again, found);
    assert_eq!(world.chain.ledger().sent.len(), 1);
}

#[tokio::test]
async fn what_is_no_offer_is_refused() {
    let world = World::new(&[("MAX_ORDER_LOTS", "10")]);
    let refused = async |submit: SubmitOfferRequest| {
        let refused = world.app.submit_offer(submit).await;
        refused.unwrap_err().to_string()
    };
    let plain = world.chain.add(payment(&[(world.short.script(), 1_000)]));
    let plain = refused(from_txid(&plain)).await;
    assert!(plain.contains("announces no valid offer"), "{plain}");
    assert!(refused(from_txid("zz")).await.contains("64-character txid"));
    assert!(refused(from_hex(" ".into()))
        .await
        .contains("64-character txid"));
    assert!(refused(from_hex("00".into())).await.len() > 5);
    let nothing = SubmitOfferRequest::default();
    assert!(refused(nothing).await.contains("64-character txid"));

    let posted = post(&world, Side::Short, 10, 20).await;
    let funding = world.chain.transaction(&posted.txid).unwrap();
    let mixed = SubmitOfferRequest {
        transaction_hex: Some(funding.encode_hex()),
        txid: Some("ab".repeat(32)),
    };
    assert!(refused(mixed).await.contains("another txid"));
    let mut only_announced = funding.clone();
    only_announced.outputs.remove(0);
    let missing = refused(from_hex(only_announced.encode_hex())).await;
    assert!(missing.contains("No output"), "{missing}");
    let mut too_little = funding.clone();
    too_little.outputs[0].value = posted.terms.required_satoshis() as u64 - 1;
    let too_little = refused(from_hex(too_little.encode_hex())).await;
    assert!(too_little.contains("are needed to fill it"), "{too_little}");

    let other = world.another_server(&[]);
    cancel_elsewhere(&world, &posted);
    let spent = other.submit_offer(from_txid(&posted.txid)).await;
    assert!(spent.unwrap_err().to_string().contains("already spent"));

    let prepare = async |change: &dyn Fn(&mut PrepareOfferRequest)| {
        let mut request = world.offer_request(&world.short, Side::Short, 10, 20);
        change(&mut request);
        let refused = world.app.prepare_offer(request).await;
        refused.unwrap_err().to_string()
    };
    assert!(prepare(&|r| r.lots = 11).await.contains("from 1 to 10"));
    assert!(prepare(&|r| r.lots = 0).await.contains("from 1 to 10"));
    assert!(prepare(&|r| r.min_fill_lots = Some(11))
        .await
        .contains("minFillLots"));
    let euro = prepare(&|r| r.series_id = "EUR-HEDGE-7D".into()).await;
    assert!(euro.contains("EUR is not listed"), "{euro}");
    let small = world.fund(&world.short, 100_000);
    let small = prepare(&|r| r.funding_outpoints = vec![small.clone()]).await;
    assert!(small.contains("The coins hold 100000 sats"), "{small}");
    assert!(prepare(&|r| r.funding_outpoints.clear())
        .await
        .contains("1-20"));
    let mainnet = |r: &mut PrepareOfferRequest| {
        r.change_address = r.change_address.replace("bchtest", "bitcoincash");
    };
    assert!(prepare(&mainnet).await.contains("must start with bchtest"));
}

#[tokio::test]
async fn an_offer_nobody_could_fill_is_not_listed() {
    let world = World::new(&[]);
    let trader = &world.long;
    let request = world.offer_request(trader, Side::Long, 10, 20);
    let good = world.app.prepare_offer(request).await.unwrap().terms;
    let longest = max_offer_window_seconds(&good.shape, Side::Long);
    let listed = async |change: &dyn Fn(&mut OfferTerms)| {
        let mut terms = good.clone();
        change(&mut terms);
        let funding = funding_with(&world, trader, &terms).await;
        let listed = world.app.submit_offer(from_hex(funding.encode_hex()));
        listed.await.is_ok()
    };
    assert!(listed(&|_| ()).await);
    let costs = fixed_cost_satoshis(Side::Long);
    assert!(!listed(&|t| t.fixed_cost_satoshis = costs - 1).await);
    assert!(listed(&|t| t.fixed_cost_satoshis = costs + 1).await);
    // The price is 40,000. Half and twice that still count as near.
    let range = |terms: &mut OfferTerms, min: i64, max: i64| {
        (terms.min_start_price, terms.max_start_price) = (min, max);
    };
    assert!(!listed(&|t| range(t, 80_001, 90_000)).await);
    assert!(listed(&|t| range(t, 80_000, 90_000)).await);
    assert!(!listed(&|t| range(t, 15_000, 19_999)).await);
    assert!(listed(&|t| range(t, 15_000, 20_000)).await);
    let ends = |terms: &mut OfferTerms, seconds: i64| {
        terms.valid_until = terms.valid_from + seconds;
        terms.refund_time = terms.valid_until;
    };
    assert!(!listed(&|t| ends(t, longest + 1)).await);
    assert!(listed(&|t| ends(t, longest)).await);
    let now = world.app.now_seconds();
    let ended = |terms: &mut OfferTerms| {
        terms.valid_from = now - 1_000;
        terms.valid_until = now;
    };
    assert!(!listed(&ended).await);
    assert!(!listed(&|t| t.shape.low_liquidation_bps = 6_000).await);
    let stranger = world.third.public_key();
    assert!(!listed(&|t| t.shape.oracle_public_key = stranger.clone()).await);
}

/// The best offer for a taker first, and at the end those out of reach at this price.
#[tokio::test]
async fn offers_are_listed_best_first() {
    let world = World::new(&[]);
    let trader = &world.short;
    let template = world.offer_request(trader, Side::Short, 10, 99);
    let template = world.app.prepare_offer(template).await.unwrap().terms;
    let mut posted = Vec::new();
    for (limit, highest) in [
        (90, 39_999),
        (5, 41_000),
        (20, 40_000),
        (10, 41_000),
        (20, 41_000),
    ] {
        let terms = OfferTerms {
            limit_premium_bps: limit,
            max_start_price: highest,
            ..template.clone()
        };
        let funding = funding_with(&world, trader, &terms).await;
        let listed = world.app.submit_offer(from_hex(funding.encode_hex()));
        posted.push(listed.await.unwrap().id);
    }
    let expected = [2, 4, 3, 1, 0].map(|index: usize| posted[index].clone());
    assert_eq!(open_offers(&world), expected);
    let first = world.app.list_offers(None, OnchainOfferStatus::Open, 1);
    assert_eq!(first[0].id, posted[2]);

    let world = World::new(&[]);
    let mut posted = Vec::new();
    for limit in [30, 25, 40] {
        posted.push(post(&world, Side::Long, 10, limit).await.id);
    }
    assert_eq!(
        open_offers(&world),
        [1, 0, 2].map(|index: usize| posted[index].clone())
    );
}

// -- matching ---------------------------------------------------------------

#[tokio::test]
async fn crossing_offers_fill_each_other_at_the_next_price() {
    let world = World::new(&[]);
    let short = post(&world, Side::Short, 10, 20).await;
    let long = post(&world, Side::Long, 10, 10).await;
    assert_eq!(world.app.match_offers().await, 0);
    let start = world.next_price(40_100);
    assert_eq!(world.app.match_offers().await, 1);
    for posted in [&short, &long] {
        let filled = offer(&world, posted);
        assert_eq!(filled.status, OnchainOfferStatus::Filled);
        assert_eq!((filled.terms.lots, filled.original_lots), (0, 10));
        assert_eq!(filled.closed_txid.as_ref(), Some(&filled.fills[0].txid));
        assert_eq!(filled.fills[0].start_price, 40_100);
    }
    let contract = contract_of(&world, &short);
    assert_eq!(contract, contract_of(&world, &long));
    assert_eq!(contract.status, ContractStatus::Funded);
    assert_eq!(contract.short_order_id, Some(short.id));
    assert_eq!(contract.long_order_id, Some(long.id));
    assert_eq!(contract.short_payout_address, world.short.address());
    assert_eq!(contract.long_payout_address, world.long.address());
    assert_eq!(contract.starting_oracle_message, start.signed.message_hex);
    assert_eq!(contract.maturity_timestamp, START + 60 + 604_800);
    assert!((10..=20).contains(&contract.premium_bps.unwrap()));
    assert_eq!(contract.dev_fee_outputs.len(), 2);
    for fee in &contract.dev_fee_outputs {
        let paid = world.chain.balance(fee.address.as_ref().unwrap());
        assert_eq!(paid, fee.satoshis);
    }
    let locked = world.chain.balance(&contract.contract_address);
    assert_eq!(i128::from(locked), contract.output_satoshis());

    // From here on it is a contract like any other.
    world.next_price(20_000);
    world.app.check_contracts().await;
    let settled = world.contract(&contract.contract_address);
    assert_eq!(settled.settlement_type, Some(SettlementType::Liquidation));
}

#[tokio::test]
async fn an_offer_can_be_filled_in_parts() {
    let world = World::new(&[]);
    let short = post(&world, Side::Short, 10, 20).await;
    post(&world, Side::Long, 4, 10).await;
    world.next_price(40_000);
    assert_eq!(world.app.match_offers().await, 1);
    let rest = offer(&world, &short);
    assert_eq!(
        (rest.status, rest.terms.lots),
        (OnchainOfferStatus::Open, 6)
    );
    assert_eq!((&rest.txid, rest.vout), (&rest.fills[0].txid, 1));
    assert_eq!(world.chain.balance(&rest.address), rest.satoshis);
    assert_eq!(world.chain.balance(&short.address), 0);
    post(&world, Side::Long, 6, 10).await;
    world.next_price(40_000);
    assert_eq!(world.app.match_offers().await, 1);
    let filled = offer(&world, &short);
    assert_eq!(filled.status, OnchainOfferStatus::Filled);
    let lots: Vec<_> = filled.fills.iter().map(|fill| fill.lots).collect();
    assert_eq!(lots, [4, 6]);
}

#[tokio::test]
async fn offers_that_do_not_cross_wait() {
    let world = World::new(&[]);
    post(&world, Side::Short, 10, 9).await;
    let long = post(&world, Side::Long, 10, 10).await;
    world.next_price(40_000);
    assert_eq!(world.app.match_offers().await, 0);
    post(&world, Side::Short, 10, 10).await;
    world.next_price(40_000);
    assert_eq!(world.app.match_offers().await, 1);
    assert_eq!(status(&world, &long), OnchainOfferStatus::Filled);
}

#[tokio::test]
async fn a_minimum_fill_is_respected_and_blocks_nobody_else() {
    // Four lots are too few for five, five are enough.
    let world = World::new(&[]);
    let strict = post_strict(&world, Side::Short, 10, 20, 5).await;
    post(&world, Side::Long, 4, 10).await;
    world.next_price(40_000);
    assert_eq!(world.app.match_offers().await, 0);
    post(&world, Side::Long, 5, 10).await;
    world.next_price(40_000);
    assert_eq!(world.app.match_offers().await, 1);
    assert_eq!(offer(&world, &strict).fills[0].lots, 5);

    // Small offers that came first are left out for the one that is large enough.
    let world = World::new(&[]);
    let strict = post_strict(&world, Side::Short, 100, 20, 50).await;
    for _ in 0..12 {
        post(&world, Side::Long, 1, 5).await;
    }
    post(&world, Side::Long, 60, 10).await;
    world.next_price(40_000);
    assert_eq!(world.app.match_offers().await, 1);
    assert_eq!(offer(&world, &strict).fills[0].lots, 60);

    // Without one, the strict offer stands back and the small ones match.
    let world = World::new(&[]);
    let strict = post_strict(&world, Side::Short, 100, 50, 50).await;
    let small = post(&world, Side::Short, 5, 20).await;
    post(&world, Side::Long, 2, 10).await;
    post(&world, Side::Long, 3, 10).await;
    world.next_price(40_000);
    assert_eq!(world.app.match_offers().await, 2);
    assert_eq!(status(&world, &small), OnchainOfferStatus::Filled);
    assert!(offer(&world, &strict).fills.is_empty());
}

/// Offers cost next to nothing, so a pile of unfillable ones must not stop the others.
#[tokio::test]
async fn many_strict_offers_do_not_stop_the_others() {
    let world = World::new(&[]);
    let trader = &world.third;
    for index in 0..21 {
        let side = if index == 0 { Side::Long } else { Side::Short };
        let mut request = world.offer_request(trader, side, 21, if index == 0 { 0 } else { 50 });
        request.min_fill_lots = Some(21);
        world.post_offer(trader, request).await;
    }
    let short = post(&world, Side::Short, 20, 20).await;
    post(&world, Side::Long, 20, 10).await;
    world.next_price(40_000);
    assert_eq!(world.app.match_offers().await, 1);
    assert_eq!(status(&world, &short), OnchainOfferStatus::Filled);
}

#[tokio::test]
async fn an_offer_that_is_gone_is_replaced_in_the_same_round() {
    let world = World::new(&[]);
    let best = post(&world, Side::Short, 10, 20).await;
    let second = post(&world, Side::Short, 10, 15).await;
    post(&world, Side::Long, 10, 10).await;
    cancel_elsewhere(&world, &best);
    world.next_price(40_000);
    assert_eq!(world.app.match_offers().await, 1);
    assert_eq!(status(&world, &best), OnchainOfferStatus::Cancelled);
    assert_eq!(status(&world, &second), OnchainOfferStatus::Filled);

    let world = World::new(&[]);
    let large = post(&world, Side::Short, 100, 30).await;
    let small = post(&world, Side::Short, 9, 20).await;
    post(&world, Side::Long, 5, 10).await;
    post(&world, Side::Long, 4, 10).await;
    cancel_elsewhere(&world, &large);
    world.next_price(40_000);
    assert_eq!(world.app.match_offers().await, 2);
    assert_eq!(status(&world, &small), OnchainOfferStatus::Filled);
}

#[tokio::test]
async fn an_offer_the_chain_does_not_show_is_left_out() {
    let world = World::new(&[]);
    let mut shorts = Vec::new();
    for lots in 1..=4 {
        shorts.push(post(&world, Side::Short, lots, 20).await);
        post(&world, Side::Long, lots, 10).await;
    }
    let funding = world.chain.forget(&shorts[1].txid);
    world.next_price(40_000);
    assert_eq!(world.app.match_offers().await, 3);
    assert_eq!(status(&world, &shorts[1]), OnchainOfferStatus::Open);
    world.next_price(40_000);
    assert_eq!(world.app.match_offers().await, 0);
    world.chain.add(funding);
    world.app.refresh_offers().await;
    assert_eq!(world.app.match_offers().await, 1);
}

#[tokio::test]
async fn the_same_pair_matches_once_per_price() {
    let world = World::new(&[]);
    for _ in 0..2 {
        post(&world, Side::Short, 5, 20).await;
        post(&world, Side::Long, 5, 20).await;
    }
    world.next_price(40_000);
    assert_eq!(world.app.match_offers().await, 1);
    assert_eq!(world.app.match_offers().await, 0);
    world.next_price(40_000);
    assert_eq!(world.app.match_offers().await, 1);
    assert!(open_offers(&world).is_empty());
}

#[tokio::test]
async fn contracts_pause_when_chainlink_shows_another_price() {
    let world = World::new(&[("CHAINLINK_BSC_RPC_URLS", "https://node")]);
    let short = post(&world, Side::Short, 10, 20).await;
    post(&world, Side::Long, 10, 10).await;
    world.chainlink_reports(500).await;
    world.next_price(40_000);
    assert_eq!(world.app.match_offers().await, 0);
    let paused = take(&world, &world.third, &short.id, 1).await.unwrap_err();
    assert!(paused.to_string().contains("New contracts are paused"));
    world.chainlink_reports(400).await;
    assert_eq!(world.app.match_offers().await, 1);
}

// -- taking -----------------------------------------------------------------

#[tokio::test]
async fn a_part_of_an_offer_can_be_taken() {
    for side in [Side::Short, Side::Long] {
        let world = World::new(&[]);
        let posted = post(&world, side, 10, 15).await;
        let taker = &world.third;
        world.next_price(40_000);
        let signed = signed_take(&world.app, &world, taker, &posted.id, 4).await;
        let (prepared, signed) = signed.unwrap();
        assert_eq!(prepared.start_price, Some(40_000));
        let unsigned = &prepared.unsigned_transaction_hex;
        let refused = world.app.submit_offer_spend(&posted.id, unsigned).await;
        assert!(refused.is_err());
        assert_eq!(offer(&world, &posted).terms.lots, 10);

        let taken = world.app.submit_offer_spend(&posted.id, &signed).await;
        let taken = taken.unwrap();
        assert_eq!(
            (taken.status, taken.terms.lots),
            (OnchainOfferStatus::Open, 6)
        );
        assert_eq!(taken.fills[0].premium_bps, 15);
        let contract = contract_of(&world, &posted);
        assert_eq!(
            Some(&contract.contract_address),
            prepared.contract_address.as_ref()
        );
        assert_eq!(contract.status, ContractStatus::Funded);
        let (owner, other) = match side {
            Side::Short => (
                &contract.short_payout_address,
                &contract.long_payout_address,
            ),
            Side::Long => (
                &contract.long_payout_address,
                &contract.short_payout_address,
            ),
        };
        assert_eq!(*owner, world.trader(side).address());
        assert_eq!(*other, taker.address());
        let paid = prepared.taker_pays_satoshis.unwrap();
        assert_eq!(world.chain.balance(&taker.address()), COINS - paid);
        let again = world.app.submit_offer_spend(&posted.id, &signed).await;
        assert!(again
            .unwrap_err()
            .to_string()
            .contains("this offer has changed"));
    }
}

#[tokio::test]
async fn an_offer_sets_the_size_of_a_take() {
    let world = World::new(&[]);
    let posted = post_strict(&world, Side::Short, 10, 15, 3).await;
    // At the lowest price it accepts, the offer has to hold enough for every step.
    let lowest = posted.terms.min_start_price;
    world.next_price(lowest);
    let own = take(&world, &world.short, &posted.id, 3).await.unwrap_err();
    assert!(own.to_string().contains("your own offer"));
    for (lots, expected) in [(2, "below the minimum fill"), (11, "exceeds the offer")] {
        let refused = take(&world, &world.long, &posted.id, lots).await;
        let refused = refused.unwrap_err().to_string();
        assert!(refused.contains(expected), "{refused}");
    }
    for (taker, lots) in [
        (&world.long, 3),
        (&world.third, 3),
        (&Trader::new(44), 3),
        // What is left may be less than the minimum.
        (&world.long, 1),
    ] {
        take(&world, taker, &posted.id, lots).await.unwrap();
    }
    assert_eq!(status(&world, &posted), OnchainOfferStatus::Filled);
    let closed = take(&world, &world.long, &posted.id, 1).await.unwrap_err();
    assert_eq!(closed.to_string(), "Offer is filled.");
}

#[tokio::test]
async fn a_take_goes_through_near_its_price_only() {
    for (price, expected) in [(40_404, true), (40_405, false)] {
        let world = World::new(&[]);
        let posted = post(&world, Side::Short, 10, 15).await;
        world.next_price(40_000);
        let signed = signed_take(&world.app, &world, &world.long, &posted.id, 4).await;
        let (_, signed) = signed.unwrap();
        world.next_price(price);
        let sent = world.app.submit_offer_spend(&posted.id, &signed).await;
        assert_eq!(sent.is_ok(), expected, "{price}");
    }
    let world = World::new(&[]);
    let posted = post(&world, Side::Short, 10, 15).await;
    let highest = posted.terms.max_start_price;
    world.next_price(highest + 1);
    let above = take(&world, &world.long, &posted.id, 4).await.unwrap_err();
    assert!(above.to_string().contains("above the offer range"));
    world.next_price(highest);
    assert!(take(&world, &world.long, &posted.id, 4).await.is_ok());
}

/// Whoever sees the market move could otherwise take offers at the price before.
#[tokio::test]
async fn a_new_offer_waits_for_the_next_price() {
    let world = World::new(&[]);
    let trader = &world.short;
    let terms = world.offer_request(trader, Side::Short, 10, 15);
    let mut terms = world.app.prepare_offer(terms).await.unwrap().terms;
    terms.valid_from -= 1_000;
    let funding = funding_with(&world, trader, &terms).await;
    let posted = world.app.submit_offer(from_hex(funding.encode_hex()));
    let posted = posted.await.unwrap();
    let early = take(&world, &world.long, &posted.id, 4).await.unwrap_err();
    assert!(early
        .to_string()
        .contains("newer than the latest signed price"));
    world.next_price(40_000);
    assert!(take(&world, &world.long, &posted.id, 4).await.is_ok());
    let stale = START + 60 + 121;
    world.set_clock(stale * 1_000);
    let stale = take(&world, &world.long, &posted.id, 4).await.unwrap_err();
    assert!(stale.to_string().contains("121s old"));
}

#[tokio::test]
async fn a_taker_opens_the_same_contract_once_per_price() {
    let world = World::new(&[]);
    let posted = post(&world, Side::Short, 20, 15).await;
    world.next_price(40_000);
    let taker = &world.long;
    take(&world, taker, &posted.id, 3).await.unwrap();
    let same = take(&world, taker, &posted.id, 3).await.unwrap_err();
    assert!(same
        .to_string()
        .contains("already opened this same contract"));
    take(&world, taker, &posted.id, 4).await.unwrap();
    world.next_price(40_000);
    take(&world, taker, &posted.id, 3).await.unwrap();
    assert_eq!(world.app.store.contracts().len(), 3);
}

// -- cancelling and refunds --------------------------------------------------

#[tokio::test]
async fn the_owner_takes_an_offer_back() {
    let world = World::new(&[]);
    let posted = post(&world, Side::Short, 10, 15).await;
    let before = world.chain.balance(&world.short.address());
    let signed = signed_cancel(&world, &posted);
    let cancelled = world.app.submit_offer_spend(&posted.id, &signed).await;
    assert_eq!(cancelled.unwrap().status, OnchainOfferStatus::Cancelled);
    let returned = world.chain.balance(&world.short.address()) - before;
    assert!((posted.satoshis - 2_000..posted.satoshis).contains(&returned));
    let closed = world.app.prepare_cancel(&posted.id).unwrap_err();
    assert_eq!(closed.to_string(), "Offer is cancelled.");
    let closed = world.app.submit_offer_spend(&posted.id, &signed).await;
    assert_eq!(closed.unwrap_err().to_string(), "Offer is cancelled.");
    assert!(open_offers(&world).is_empty());
}

#[tokio::test]
async fn an_offer_goes_home_when_its_time_is_over() {
    let world = World::new(&[]);
    let posted = post(&world, Side::Long, 10, 15).await;
    let end = posted.terms.refund_time;
    let refund = async |now: i64, median_time: i64| {
        world.set_clock(now * 1_000);
        world.chain.ledger().tip.median_time_past = median_time;
        world.app.refund_expired_offers().await
    };
    assert_eq!(refund(end - 1, end + 1).await, Ok(0));
    // The network goes by the median time of the last blocks, which lags.
    assert_eq!(refund(end + 3_600, end).await, Ok(0));
    let before = world.chain.balance(&world.long.address());
    assert_eq!(refund(end + 3_600, end + 1).await, Ok(1));
    assert_eq!(status(&world, &posted), OnchainOfferStatus::Refunded);
    let returned = world.chain.balance(&world.long.address()) - before;
    assert!((posted.satoshis - 2_000..posted.satoshis).contains(&returned));
    assert_eq!(refund(end + 3_600, end + 1).await, Ok(0));
}

// -- what a taker is free to choose --------------------------------------------

/// Whoever profits from a contract that is never paid out must not be able to
/// hide it. The contract of the last fill of `posted` pays out at the bound.
async fn is_settled(world: &World, posted: &OnchainOffer) -> bool {
    let contract = contract_of(world, posted);
    assert_eq!(contract.status, ContractStatus::Funded);
    assert_eq!(contract.short_order_id.as_ref(), Some(&posted.id));
    world.next_price(20_000);
    world.app.check_contracts().await;
    contract_of(world, posted).status == ContractStatus::Settled
}

#[tokio::test]
async fn a_second_payment_to_the_contract_hides_nothing() {
    let world = World::new(&[]);
    let posted = post(&world, Side::Short, 4, 15).await;
    world.next_price(40_000);
    let taken = signed_take(&world.app, &world, &world.long, &posted.id, 4).await;
    let (prepared, _) = taken.unwrap();
    let mut request: serde_json::Value =
        serde_json::from_str(&prepared.wallet_connect_request).unwrap();
    let mut fill = Transaction::decode_hex(&prepared.unsigned_transaction_hex).unwrap();
    // The taker pays it out of its own change.
    let mut second = fill.outputs[0].clone();
    second.value = 1_000;
    fill.outputs.last_mut().unwrap().value -= 1_100;
    fill.outputs.push(second);
    request["transaction"] = fill.encode_hex().into();
    let signed = world.long.approve(&request.to_string());
    let submitted = world.app.submit_offer_spend(&posted.id, &signed).await;
    assert_eq!(submitted.unwrap().status, OnchainOfferStatus::Filled);
    assert!(is_settled(&world, &posted).await);
}

#[tokio::test]
async fn a_public_key_that_is_none_hides_nothing() {
    let world = World::new(&[]);
    let posted = post(&world, Side::Short, 4, 15).await;
    let start = world.next_price(40_000).signed;
    let coin = world.fund(&world.long, COINS);
    let coins = world.app.chain().unwrap().coins(&[coin]).await.unwrap();
    let mut party = Party::from_public_key(&world.long.public_key()).unwrap();
    party.public_key = [0; 33];
    let offer_coin = posted.coin();
    let taker = FillLeg::Coins {
        party,
        coins: &coins,
        change_locking_bytecode: world.long.script(),
    };
    let (short, long) = legs_for_take(&posted.terms, &offer_coin, taker);
    let plan = build_fill(FillRequest {
        shape: &posted.terms.shape,
        short,
        long,
        start: &start,
        lots: 4,
        premium_bps: 15,
        fee_outputs: Vec::new(),
    });
    let plan = plan.map_err(|error| error.message).unwrap();
    let mut fill = plan.unsigned.transaction;
    let signed = fill.sign_p2pkh_input(1, &world.long.key, &plan.unsigned.sources);
    signed.unwrap();
    world.chain.add(fill);
    world.app.refresh_offers().await;
    assert_eq!(status(&world, &posted), OnchainOfferStatus::Filled);
    let contract = contract_of(&world, &posted);
    assert_eq!(contract.long_mutual_redeem_public_key, "00".repeat(33));
    assert!(is_settled(&world, &posted).await);
}

/// Anybody can have a contract made for any two keys. It costs nothing.
#[tokio::test]
async fn a_contract_nobody_paid_for_stands_in_no_way() {
    let world = World::new(&[]);
    let posted = post(&world, Side::Short, 4, 15).await;
    world.next_price(40_000);
    let taken = signed_take(&world.app, &world, &world.long, &posted.id, 4).await;
    let (prepared, _) = taken.unwrap();
    let mut same = world.hedge_offer();
    same.collateral_bch = 0.1;
    same.low_liquidation_price_multiplier = 0.5;
    let (same, _) = world.app.create_p2p_offer(same).unwrap();
    let taker = crate::testing::taken_by(&world.long);
    let empty = world.app.take_p2p_offer(&same.offer.id, taker).await;
    let empty = empty.unwrap();
    assert_eq!(
        Some(&empty.contract_address),
        prepared.contract_address.as_ref()
    );
    assert_eq!(empty.status, ContractStatus::AwaitingFunding);

    take(&world, &world.long, &posted.id, 4).await.unwrap();
    assert_eq!(
        contract_of(&world, &posted).contract_address,
        empty.contract_address
    );
    assert!(is_settled(&world, &posted).await);
}

#[tokio::test]
async fn a_contract_that_is_missing_is_recorded_later() {
    let world = World::new(&[]);
    let short = post(&world, Side::Short, 10, 20).await;
    let long = post(&world, Side::Long, 4, 10).await;
    world.next_price(40_000);
    assert_eq!(world.app.match_offers().await, 1);
    let recorded = contract_of(&world, &short);
    for posted in [&short, &long] {
        // A server that knows of the fill but not of its contract.
        let other = world.another_server(&[]);
        let stored = world.app.store.offer(&posted.id).unwrap();
        other.save_offers(vec![(*stored).clone()]).unwrap();
        other.refresh_offers().await;
        let contract = other.contract(&recorded.contract_address).unwrap();
        assert_eq!(contract.status, ContractStatus::Funded);
        assert_eq!(contract.funding_tx_id, recorded.funding_tx_id);
        assert_eq!(
            contract.maker_premium_satoshis,
            recorded.maker_premium_satoshis
        );
        let from = [&contract.short_order_id, &contract.long_order_id];
        assert_eq!(from.into_iter().flatten().collect::<Vec<_>>(), [&posted.id]);
    }
}

// -- switched off ------------------------------------------------------------

/// Nobody gets into an offer there, and whoever is in one still gets out.
#[tokio::test]
async fn a_server_without_offers_only_gives_the_coins_back() {
    let world = World::new(&[]);
    let short = post(&world, Side::Short, 10, 20).await;
    let long = post(&world, Side::Long, 10, 10).await;
    world.next_price(40_000);
    let taking = signed_take(&world.app, &world, &world.third, &short.id, 4).await;
    let (_, taking) = taking.unwrap();
    let cancel = signed_cancel(&world, &short);
    // The same records after a start with the other setting.
    let off = world.another_server(&[("ONCHAIN_OFFERS", "off")]);
    let offers = world.app.store.offers();
    let offers = offers.iter().map(|stored| (**stored).clone()).collect();
    let records = Changes {
        offers,
        ..Changes::default()
    };
    off.store.save(records).unwrap();
    assert!(world.app.has_onchain_offers() && !off.has_onchain_offers());

    let sent = world.chain.ledger().sent.len();
    let request = world.offer_request(&world.third, Side::Short, 10, 20);
    let refusals = [
        off.prepare_offer(request).await.map(|_| ()),
        off.submit_offer(from_txid(&long.txid)).await.map(|_| ()),
        signed_take(&off, &world, &world.third, &short.id, 4)
            .await
            .map(|_| ()),
        off.submit_offer_spend(&short.id, &taking).await.map(|_| ()),
    ];
    for refused in refusals {
        let reason = refused.unwrap_err().to_string();
        assert_eq!(reason, "On-chain offers are switched off on this server.");
    }
    assert_eq!(off.match_offers().await, 0);
    assert!(off.store.offers().iter().all(|o| !off.can_be_taken_now(o)));
    assert_eq!(world.chain.ledger().sent.len(), sent);

    let cancelled = off.submit_offer_spend(&short.id, &cancel).await.unwrap();
    assert_eq!(cancelled.status, OnchainOfferStatus::Cancelled);
    let end = long.terms.refund_time;
    world.set_clock((end + 3_600) * 1_000);
    world.chain.ledger().tip.median_time_past = end + 1;
    assert_eq!(off.refund_expired_offers().await.unwrap(), 1);
    let refunded = off.offer(&long.id).unwrap();
    assert_eq!(refunded.status, OnchainOfferStatus::Refunded);
}

// -- following the chain -----------------------------------------------------

/// A second server without fee recipients that knows the same two offers.
async fn filled_elsewhere(world: &World) -> [OnchainOffer; 2] {
    let short = post(world, Side::Short, 10, 20).await;
    let long = post(world, Side::Long, 4, 10).await;
    let other = world.another_server(&[
        ("OPTN_HEDGE_FEE_RECIPIENT_1", ""),
        ("OPTN_HEDGE_FEE_RECIPIENT_2", ""),
    ]);
    for posted in [&short, &long] {
        other.submit_offer(from_txid(&posted.txid)).await.unwrap();
    }
    world.next_price(40_000);
    assert_eq!(other.match_offers().await, 1);
    [short, long]
}

#[tokio::test]
async fn a_fill_by_another_server_is_recorded_as_it_was_made() {
    let world = World::new(&[]);
    let [short, long] = filled_elsewhere(&world).await;
    assert_eq!(offer(&world, &short).terms.lots, 10);
    world.app.refresh_offers().await;
    assert_eq!(offer(&world, &short).terms.lots, 6);
    assert_eq!(status(&world, &long), OnchainOfferStatus::Filled);
    let contract = contract_of(&world, &short);
    assert_eq!(contract.status, ContractStatus::Funded);
    assert!(contract.dev_fee_outputs.is_empty());
    assert_eq!(contract.total_dev_fee_satoshis, 0);
    assert_eq!(contract.long_order_id, Some(long.id));
}

/// An unconfirmed transaction can be replaced. One empty answer does not mean it was.
#[tokio::test]
async fn a_fill_that_vanishes_is_undone() {
    let world = World::new(&[]);
    let [short, long] = filled_elsewhere(&world).await;
    world.app.refresh_offers().await;
    let contract = contract_of(&world, &short);
    let fill = world.chain.forget(&contract.funding_tx_id.clone().unwrap());
    for _ in 0..10 {
        look(&world).await;
        assert_eq!(offer(&world, &short).terms.lots, 6);
    }
    look(&world).await;
    let restored = offer(&world, &short);
    assert_eq!((restored.terms.lots, &restored.txid), (10, &short.txid));
    assert_eq!(restored.satoshis, short.satoshis);
    assert!(restored.fills.is_empty());
    assert_eq!(status(&world, &long), OnchainOfferStatus::Open);
    let voided = world.contract(&contract.contract_address);
    assert_eq!(voided.status, ContractStatus::Voided);
    assert!(voided.funding_issue.unwrap().contains("replaced"));

    world.chain.add(fill);
    look(&world).await;
    assert_eq!(offer(&world, &short).terms.lots, 6);
    let again = world.contract(&contract.contract_address);
    assert_eq!(again.status, ContractStatus::Funded);
}

#[tokio::test]
async fn a_short_or_rare_absence_undoes_nothing() {
    let world = World::new(&[]);
    let [short, _] = filled_elsewhere(&world).await;
    world.app.refresh_offers().await;
    let lots = || offer(&world, &short).terms.lots;
    // Many looks within ten minutes.
    world.chain.ledger().indexed = Some(0);
    for _ in 0..20 {
        world.advance(1_000);
        world.app.refresh_offers().await;
    }
    assert_eq!(lots(), 6);
    // Seen once, the count starts again.
    world.chain.ledger().indexed = None;
    look(&world).await;
    world.chain.ledger().indexed = Some(0);
    // Few looks over a long time.
    for _ in 0..4 {
        world.advance(24 * 60 * MINUTE);
        world.app.refresh_offers().await;
    }
    assert_eq!(lots(), 6);
    // No answer at all is no look.
    world.chain.ledger().offline = true;
    for _ in 0..20 {
        look(&world).await;
    }
    assert_eq!(lots(), 6);
    world.chain.ledger().offline = false;
    look(&world).await;
    assert_eq!(lots(), 10);
}

#[tokio::test]
async fn fills_on_top_of_a_vanished_one_are_undone_with_it() {
    let world = World::new(&[]);
    let short = post(&world, Side::Short, 10, 15).await;
    world.next_price(40_000);
    take(&world, &world.long, &short.id, 3).await.unwrap();
    let first = contract_of(&world, &short);
    take(&world, &world.third, &short.id, 4).await.unwrap();
    let second = contract_of(&world, &short);
    assert_eq!(offer(&world, &short).terms.lots, 3);
    for contract in [&second, &first] {
        world.chain.forget(contract.funding_tx_id.as_ref().unwrap());
    }
    for _ in 0..11 {
        look(&world).await;
    }
    assert_eq!(offer(&world, &short).terms.lots, 10);
    for contract in [&first, &second] {
        let voided = world.contract(&contract.contract_address);
        assert_eq!(voided.status, ContractStatus::Voided);
    }
}

#[tokio::test]
async fn a_fill_in_a_block_is_final() {
    let world = World::new(&[]);
    let [short, _] = filled_elsewhere(&world).await;
    world.app.refresh_offers().await;
    let txid = offer(&world, &short).txid;
    world.chain.confirm(&txid);
    look(&world).await;
    let stored = world.app.store.offer(&short.id).unwrap();
    assert!(stored.pending_spends.is_empty());
    assert_eq!(stored.confirmed_txid, Some(txid));
    world.chain.ledger().indexed = Some(0);
    for _ in 0..30 {
        look(&world).await;
    }
    assert_eq!(offer(&world, &short).terms.lots, 6);
}

/// Two offers of the same size on this server and on another one.
async fn twin_offers(world: &World) -> (Arc<App>, OnchainOffer, OnchainOffer) {
    let first = post(world, Side::Short, 4, 15).await;
    let second = post(world, Side::Short, 4, 15).await;
    let other = world.another_server(&[]);
    for posted in [&first, &second] {
        other.submit_offer(from_txid(&posted.txid)).await.unwrap();
    }
    world.next_price(40_000);
    (other, first, second)
}

/// The same two keys, size and price make the same contract, whoever built it.
#[tokio::test]
async fn equal_fills_share_a_record_that_moves_to_the_other_coin() {
    let world = World::new(&[]);
    let (other, first, second) = twin_offers(&world).await;
    take(&world, &world.long, &first.id, 4).await.unwrap();
    let signed = signed_take(&other, &world, &world.long, &second.id, 4).await;
    let (_, signed) = signed.unwrap();
    other.submit_offer_spend(&second.id, &signed).await.unwrap();
    world.app.refresh_offers().await;
    let contract = contract_of(&world, &first);
    assert_eq!(contract_of(&world, &second), contract);
    let locked = world.chain.balance(&contract.contract_address);
    assert_eq!(i128::from(locked), 2 * contract.output_satoshis());

    world.chain.forget(contract.funding_tx_id.as_ref().unwrap());
    for _ in 0..11 {
        look(&world).await;
    }
    assert_eq!(status(&world, &first), OnchainOfferStatus::Open);
    assert_eq!(status(&world, &second), OnchainOfferStatus::Filled);
    let moved = world.contract(&contract.contract_address);
    assert_eq!(moved.status, ContractStatus::Funded);
    assert_eq!(moved.funding_tx_id, offer(&world, &second).closed_txid);
}

#[tokio::test]
async fn a_settled_contract_opens_again_for_an_equal_fill() {
    let world = World::new(&[]);
    let (other, first, second) = twin_offers(&world).await;
    let signed = signed_take(&other, &world, &world.long, &second.id, 4).await;
    let (_, late) = signed.unwrap();
    take(&world, &world.long, &first.id, 4).await.unwrap();
    world.next_price(20_000);
    world.app.check_contracts().await;
    let settled = contract_of(&world, &first);
    assert_eq!(settled.status, ContractStatus::Settled);

    let late = Transaction::decode_hex(&late).unwrap();
    let late = world.chain.add(late);
    world.app.refresh_offers().await;
    let reopened = contract_of(&world, &second);
    assert_eq!(reopened.contract_address, settled.contract_address);
    assert_eq!(reopened.status, ContractStatus::Funded);
    assert_eq!(reopened.funding_tx_id, Some(late));
    world.app.check_contracts().await;
    let again = contract_of(&world, &second);
    assert_eq!(again.status, ContractStatus::Settled);
    let earlier = again.earlier_settlements.unwrap();
    assert_eq!(earlier.len(), 1);
    assert_eq!(
        Some(&earlier[0].settlement_tx_id),
        settled.settlement_tx_id.as_ref()
    );
}

#[tokio::test]
async fn an_offer_whose_funding_vanishes_is_dropped_and_may_come_back() {
    let world = World::new(&[]);
    let posted = post(&world, Side::Short, 10, 20).await;
    let vanish = async || {
        let funding = world.chain.forget(&posted.txid);
        for _ in 0..10 {
            look(&world).await;
            assert_eq!(status(&world, &posted), OnchainOfferStatus::Open);
        }
        look(&world).await;
        assert_eq!(status(&world, &posted), OnchainOfferStatus::Dropped);
        assert!(open_offers(&world).is_empty());
        funding
    };
    // It turns up again by itself, or its owner posts it again.
    world.chain.add(vanish().await);
    look(&world).await;
    assert_eq!(open_offers(&world), [posted.id.as_str()]);
    let funding = vanish().await;
    let again = world.app.submit_offer(from_hex(funding.encode_hex())).await;
    let again = again.unwrap();
    assert_eq!((&again.id, again.seq), (&posted.id, posted.seq));
    assert_eq!(open_offers(&world), [posted.id.as_str()]);

    // A week after its end nobody looks for it any more.
    world.chain.add(vanish().await);
    let last = posted.terms.refund_time + LOOK_FOR_DROPPED_SECONDS;
    world.set_clock(last * 1_000);
    world.app.refresh_offers().await;
    assert_eq!(status(&world, &posted), OnchainOfferStatus::Dropped);
    world.set_clock((last - 1) * 1_000);
    world.app.refresh_offers().await;
    assert_eq!(status(&world, &posted), OnchainOfferStatus::Open);
}

#[tokio::test]
async fn an_offer_in_a_block_is_never_dropped() {
    let world = World::new(&[]);
    let posted = post(&world, Side::Short, 10, 20).await;
    world.chain.confirm(&posted.txid);
    look(&world).await;
    world.chain.ledger().indexed = Some(0);
    for _ in 0..30 {
        look(&world).await;
    }
    assert_eq!(status(&world, &posted), OnchainOfferStatus::Open);
}
