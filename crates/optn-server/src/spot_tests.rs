// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

use super::*;
use crate::chain::Utxo;
use crate::options::MAX_READS;
use crate::testing::{
    dollars, on_mainnet, option_collateral, payment, payment_of, sats, Trader, World, WEEK,
};
use optn_core::draft::Draft;
use optn_core::option::OptionKind;
use optn_core::spot::{build_cancel, build_fill, build_order, SpotFill, MAX_HOME_FEE, RESERVE};
use optn_core::tx::{Assets, NftData, TxOutput};
use SpotSide::{Buy, Sell};

const MINUTE: i64 = 60_000;
const BCH: i64 = 100_000_000;
/// 400 dollars for one BCH, which is what the oracle of the tests says as well.
const PRICE: i64 = 40_000;
const SIDES: [SpotSide; 2] = [Sell, Buy];

fn from_hex(hex: String) -> SubmitOfferRequest {
    SubmitOfferRequest {
        transaction_hex: Some(hex),
        txid: None,
    }
}

fn from_txid(txid: &str) -> SubmitOfferRequest {
    SubmitOfferRequest {
        transaction_hex: None,
        txid: Some(txid.into()),
    }
}

async fn place(world: &World, side: SpotSide, satoshis: i64) -> SpotRecord {
    world.place_spot(&world.spot_terms(side), satoshis).await
}

async fn submit(app: &App, signed: &str) -> Result<SpotRecord> {
    let mut orders = app.submit_spot_spends(signed).await?;
    assert_eq!(orders.len(), 1);
    Ok(orders.remove(0))
}

async fn fill(world: &World, order: &SpotRecord, satoshis: i64) -> SpotRecord {
    let signed = world.sign_spot_fill(&world.long, &[(order, satoshis)]);
    submit(&world.app, &signed).await.unwrap()
}

fn signed_cancel(world: &World, order: &SpotRecord) -> String {
    let draft = build_cancel(&[order.order()]);
    world.short.sign_draft(draft.unwrap())
}

fn decode(hex: &str) -> Transaction {
    Transaction::decode_hex(hex).unwrap()
}

fn owned(world: &World, trader: &Trader) -> (i64, i64) {
    let coins = world.chain.utxos(&trader.script()).unwrap();
    let amount = |coin: &Utxo| coin.token.as_ref().map_or(0, |token| token.amount);
    (
        coins.iter().map(|coin| coin.satoshis).sum(),
        coins.iter().map(amount).sum(),
    )
}

fn now_on(app: &App, order: &SpotRecord) -> SpotRecord {
    app.stored_spot(&order.id).unwrap().order
}

fn listed(app: &App) -> Vec<String> {
    let orders = app.list_spot(&SpotQuery::default());
    orders.into_iter().map(|order| order.id).collect()
}

fn set_time(world: &World, clock: i64) {
    world.chain.ledger().tip.median_time_past = clock;
    world.set_clock(world.now().max(clock * 1_000));
}

/// One pass over the chain a minute after the last one.
async fn look(world: &World) {
    world.advance(MINUTE);
    world.app.refresh_spot().await;
}

/// Looks until `order` is one look away from counting as gone.
async fn look_until_almost_gone(world: &World, order: &SpotRecord) {
    let mut is_next = false;
    while !is_next {
        look(world).await;
        let absent = world.app.stored_spot(&order.id).unwrap().absent.unwrap();
        world.advance(MINUTE);
        is_next = world.app.is_gone(&world.app.absence(Some(&absent)));
        world.advance(-MINUTE);
    }
}

// -- from the order to the end ------------------------------------------------

#[tokio::test]
async fn both_sides_go_from_the_order_to_the_last_fill_and_home() {
    for side in SIDES {
        let world = World::new(&[]);
        let app = &world.app;
        let placed = place(&world, side, BCH).await;
        assert_eq!(placed.status, SpotStatus::Open);
        assert_eq!(placed.id, placed.coin.outpoint());
        assert_eq!(placed.terms, world.spot_terms(side));
        assert_eq!(placed.coin.assets, placed.terms.coin_for(BCH).unwrap());
        assert_eq!((placed.open_satoshis, placed.trades.len()), (BCH, 0));
        assert_eq!(listed(app), [&*placed.id]);

        let before = owned(&world, &world.short);
        let part = fill(&world, &placed, BCH / 4).await;
        assert_eq!(part.status, SpotStatus::Open);
        assert_eq!((&part.id, part.coin.vout), (&placed.id, 0));
        assert_eq!(part.open_satoshis, BCH - part.trades[0].satoshis);
        assert_eq!(part.trades[0].tokens, 10_000);
        assert!((BCH / 4 - 3_000..=BCH / 4).contains(&part.trades[0].satoshis));
        assert_eq!(owned(&world, &world.short), before, "it stays in the order");

        let full = fill(&world, &part, part.open_satoshis).await;
        assert_eq!(full.status, SpotStatus::Filled);
        assert_eq!((full.trades.len(), full.closed_txid.as_ref()), (2, None));
        let tokens: i64 = full.trades.iter().map(|trade| trade.tokens).sum();
        assert_eq!(tokens, 40_000);
        assert!(listed(app).is_empty());

        // The server sends the maker what came in.
        assert_eq!(app.send_spot_home().await, Ok(1));
        assert_eq!(app.send_spot_home().await, Ok(0));
        let home = now_on(app, &placed);
        assert_eq!(home.status, SpotStatus::Filled);
        assert!(home.closed_txid.is_some());
        let after = owned(&world, &world.short);
        let (satoshis, dollars) = (after.0 - before.0, after.1 - before.1);
        match side {
            Sell => assert_eq!(dollars, 40_000),
            Buy => assert!(
                dollars == 0 && satoshis > BCH - 5_000 && satoshis <= BCH + RESERVE,
                "{satoshis}"
            ),
        }
        let refused = submit(app, &signed_cancel(&world, &full)).await;
        assert!(refused
            .unwrap_err()
            .to_string()
            .contains("not listed any more"));
    }
}

#[tokio::test]
async fn a_maker_takes_an_order_back_and_gets_what_came_in() {
    for side in SIDES {
        let world = World::new(&[]);
        let placed = place(&world, side, BCH).await;
        let part = fill(&world, &placed, BCH / 2).await;
        let before = owned(&world, &world.short);
        let cancelled = submit(&world.app, &signed_cancel(&world, &part)).await;
        let cancelled = cancelled.unwrap();
        assert_eq!(cancelled.status, SpotStatus::Cancelled);
        assert_eq!(cancelled.coin, part.coin, "what it held last");
        let after = owned(&world, &world.short);
        let held = &part.coin.assets;
        assert_eq!(
            after.1 - before.1,
            held.token.as_ref().map_or(0, |t| t.amount)
        );
        let fee = held.satoshis - (after.0 - before.0);
        assert!((0..=MAX_HOME_FEE).contains(&fee), "{fee}");
        assert!(listed(&world.app).is_empty());
        assert!(!world.app.stored_spot(&placed.id).unwrap().is_settled);
    }
}

#[tokio::test]
async fn an_order_goes_home_after_its_end_and_not_before() {
    for side in SIDES {
        let world = World::new(&[]);
        let app = &world.app;
        let placed = place(&world, side, BCH).await;
        let end = placed.terms.end;
        world.set_clock(end * 1_000 - 1);
        assert_eq!(listed(app), [&*placed.id]);
        let late = world.sign_spot_fill(&world.long, &[(&placed, BCH)]);
        world.set_clock(end * 1_000);
        assert!(listed(app).is_empty());
        let refused = submit(app, &late).await.unwrap_err().to_string();
        assert!(refused.contains("has ended"), "{refused}");

        // The network takes the median of the last blocks for its time.
        set_time(&world, end);
        world.advance(MINUTE);
        assert_eq!(app.send_spot_home().await, Ok(0));
        set_time(&world, end + 1);
        assert_eq!(app.send_spot_home().await, Ok(1));
        let home = now_on(app, &placed);
        assert_eq!(home.status, SpotStatus::Ended);
        // Nobody looks at it again once that is in a block.
        let txid = home.closed_txid.unwrap();
        look(&world).await;
        assert!(!app.stored_spot(&placed.id).unwrap().is_settled);
        world.chain.confirm(&txid);
        look(&world).await;
        assert!(app.stored_spot(&placed.id).unwrap().is_settled);
    }
}

#[tokio::test]
async fn orders_of_both_sides_are_filled_in_one_transaction() {
    let world = World::new(&[]);
    let sell = place(&world, Sell, BCH).await;
    let buy = place(&world, Buy, 2 * BCH).await;
    let signed = world.sign_spot_fill(&world.long, &[(&sell, BCH), (&buy, BCH)]);
    let moved = world.app.submit_spot_spends(&signed).await.unwrap();
    let of = |order: &SpotRecord| moved.iter().find(|one| one.id == order.id).unwrap();
    assert_eq!(of(&sell).status, SpotStatus::Filled);
    assert_eq!(of(&buy).status, SpotStatus::Open);
    assert!(moved.iter().all(|order| order.trades[0].tokens == 40_000));
    let trades = world.app.spot_trades();
    let deals: Vec<_> = trades.iter().map(|one| one.deal).collect();
    assert!(deals.contains(&Deal::Buy) && deals.contains(&Deal::Sell));
    // Both pay the fee into the box that hands it out.
    let fee_box = FeeBox::of(&world.app.config.fees).unwrap();
    let paid = world.chain.utxos(&fee_box.locking_bytecode().unwrap());
    let paid: Vec<_> = paid.unwrap().iter().map(|coin| coin.satoshis).collect();
    assert_eq!(paid.len(), 2);
    assert!(
        paid.iter().all(|fee| (99_990..=100_000).contains(fee)),
        "{paid:?}"
    );
    world.app.share_fees().await.unwrap();
    let left = world.chain.utxos(&fee_box.locking_bytecode().unwrap());
    assert!(left.unwrap().is_empty());
    assert_eq!(world.app.store.fee_boxes().unwrap(), [fee_box]);
}

#[tokio::test]
async fn a_new_order_takes_the_place_of_an_old_one() {
    let world = World::new(&[]);
    let old = place(&world, Sell, BCH).await;
    let other = world.another_server(&[]);
    other.submit_spot(from_txid(&old.coin.txid)).await.unwrap();
    let new = SpotTerms {
        price: PRICE + 500,
        ..world.spot_terms(Sell)
    };
    let signed = world.sign_spot(&new, 2 * BCH, std::slice::from_ref(&old));
    let new = world.app.submit_spot(from_hex(signed)).await.unwrap();
    // The other server is only told where to look.
    let told = other.submit_spot(from_txid(&new.coin.txid)).await;
    assert_eq!(told.unwrap(), new);
    for app in [&world.app, &other] {
        assert_eq!(listed(app), [&*new.id]);
        let old = now_on(app, &old);
        assert_eq!(old.status, SpotStatus::Cancelled);
        assert_eq!(old.closed_txid.as_ref(), Some(&new.coin.txid));
    }
}

// -- what is listed -----------------------------------------------------------

#[tokio::test]
async fn the_best_prices_come_first_and_makers_find_everything() {
    let world = World::new(&[]);
    let at = async |side, price| {
        world.advance(1_000);
        let terms = SpotTerms {
            price,
            ..world.spot_terms(side)
        };
        world.place_spot(&terms, BCH).await.id
    };
    let sells = [
        at(Sell, 41_000).await,
        at(Sell, 40_500).await,
        at(Sell, 41_000).await,
    ];
    let buys = [
        at(Buy, 39_000).await,
        at(Buy, 39_500).await,
        at(Buy, 39_000).await,
    ];
    let book = [
        &sells[1], &sells[0], &sells[2], &buys[1], &buys[0], &buys[2],
    ];
    assert_eq!(listed(&world.app), book.map(String::as_str));
    let first = now_on(&world.app, &world.app.stored_spot(&sells[0]).unwrap().order);
    let cancel = signed_cancel(&world, &first);
    submit(&world.app, &cancel).await.unwrap();
    assert_eq!(listed(&world.app).len(), 5);
    let of = |keys: String| {
        let public_keys = Some(keys);
        world.app.list_spot(&SpotQuery { public_keys })
    };
    let (short, long) = (world.short.public_key(), world.long.public_key());
    let mine = of(format!("{long},{short}"));
    assert_eq!(mine.len(), 6);
    assert_eq!(mine[0].id, buys[2], "newest first");
    assert!(of(long).is_empty());
}

#[tokio::test]
async fn orders_that_nobody_filled_are_forgotten_after_a_week() {
    let world = World::new(&[]);
    let app = &world.app;
    let (filled, unfilled) = (
        place(&world, Sell, BCH).await,
        place(&world, Sell, BCH).await,
    );
    let filled = fill(&world, &filled, BCH / 2).await;
    for order in [&filled, &unfilled] {
        let cancelled = submit(app, &signed_cancel(&world, order)).await.unwrap();
        world.chain.confirm(&cancelled.closed_txid.unwrap());
    }
    let open = place(&world, Buy, BCH).await;
    look(&world).await;
    let know = || {
        let orders = app.store.spot_orders();
        let mut ids: Vec<_> = orders.iter().map(|one| one.order.id.clone()).collect();
        ids.sort();
        ids
    };
    let sorted = |orders: &[&SpotRecord]| {
        let mut ids: Vec<_> = orders.iter().map(|one| one.id.clone()).collect();
        ids.sort();
        ids
    };
    world.set_clock(unfilled.created_at_ms + WEEK * 1_000);
    app.forget_unfilled_spot().unwrap();
    assert_eq!(know(), sorted(&[&filled, &unfilled, &open]));
    world.advance(1_000);
    app.forget_unfilled_spot().unwrap();
    assert_eq!(know(), sorted(&[&filled, &open]));
}

// -- what is refused ------------------------------------------------------------

#[tokio::test]
async fn what_is_no_order_is_refused_before_anything_is_sent() {
    let world = World::new(&[]);
    let refuse = async |request, reason: &str| {
        let refused = world.app.submit_spot(request).await.unwrap_err();
        assert!(refused.to_string().contains(reason), "{refused}");
    };
    refuse(SubmitOfferRequest::default(), "transactionHex or a").await;
    refuse(from_txid(&"ab".repeat(32)), "No such").await;
    let plain = payment(&[(world.short.script(), 5_000)]);
    refuse(from_hex(plain.encode_hex()), "announces no valid").await;

    let change = |change: &dyn Fn(&mut SpotTerms)| {
        let mut terms = world.spot_terms(Sell);
        change(&mut terms);
        from_hex(world.sign_spot(&terms, BCH, &[]))
    };
    let now = world.now() / 1_000;
    let least = world.app.least_spot_fill().unwrap();
    assert_eq!(least, 1_000_000, "0.01 BCH pays the smallest fee");
    let foreign = change(&|terms| terms.category = "ab".repeat(32));
    refuse(foreign, "TEST-USD only").await;
    let elsewhere = change(&|terms| terms.fee.as_mut().unwrap().script_hash = "ab".repeat(32));
    refuse(elsewhere, "not the one of this site").await;
    refuse(change(&|terms| terms.fee = None), "not the one of").await;
    let less = change(&|terms| terms.fee.as_mut().unwrap().rate -= 1);
    refuse(less, "not the one of this site").await;
    refuse(
        change(&|terms| terms.min_satoshis = least - 1),
        "1000000 sats or more",
    )
    .await;
    refuse(change(&|terms| terms.end = now), "before it starts").await;
    let long = change(&|terms| terms.end = now + MAX_ORDER_SECONDS + 1);
    refuse(long, "a year at most").await;

    // An announcement without the coin it speaks of, or with the wrong thing in it.
    let sell = world.spot_terms(Sell);
    let announcement = TxOutput::new(0, sell.announcement().unwrap()).unwrap();
    let locked = |assets| TxOutput::holding(&assets, &sell.locking_bytecode().unwrap()).unwrap();
    let made = |outputs| from_hex(payment_of(outputs).encode_hex());
    refuse(made(vec![announcement.clone()]), "holds the order").await;
    let wrong = vec![locked(sats(RESERVE)), announcement];
    refuse(made(wrong), "holds the order").await;
    assert!(world.chain.ledger().sent.is_empty());
    assert!(world.app.store.spot_orders().is_empty());

    // At the limits they are taken.
    let at_limit: [&dyn Fn(&mut SpotTerms); 3] = [
        &|terms| terms.end = now + 1,
        &|terms| terms.end = now + MAX_ORDER_SECONDS,
        &|terms| terms.min_satoshis = least + 1,
    ];
    for limit in at_limit {
        world.app.submit_spot(change(limit)).await.unwrap();
    }
}

#[tokio::test]
async fn an_order_is_no_larger_than_any_contract_here() {
    // One lot is ten dollars, so at 400 dollars this is a quarter of a BCH.
    let world = World::new(&[("MAX_ORDER_LOTS", "10")]);
    let post = async |side, satoshis| {
        let signed = world.sign_spot(&world.spot_terms(side), satoshis, &[]);
        world.app.submit_spot(from_hex(signed)).await
    };
    for side in SIDES {
        post(side, BCH / 4).await.unwrap();
        let refused = post(side, BCH / 4 + 10_000).await.unwrap_err().to_string();
        assert!(refused.contains("at most 100 USD"), "{refused}");
    }
}

#[tokio::test]
async fn spot_orders_can_be_off_and_old_ones_still_end() {
    assert!(World::new(&[]).app.has_spot());
    assert!(!on_mainnet(&[]).app.has_spot());
    let chosen = on_mainnet(&[("SPOT_DOLLAR", "PUSD")]);
    assert!(chosen.app.has_spot() && !chosen.app.has_options());

    let world = World::new(&[]);
    let order = place(&world, Sell, BCH).await;
    let off = world.another_server(&[("SPOT_DOLLAR", "off")]);
    assert!(!off.has_spot() && !off.shows_spot());
    let refused = off.submit_spot(from_txid(&order.coin.txid)).await;
    assert!(refused.unwrap_err().to_string().contains("no spot orders"));
    // One that was listed before is followed to its end.
    off.save_spot(vec![StoredSpot::new(order.clone())]).unwrap();
    assert!(!off.has_spot() && off.shows_spot());
    let part = world.sign_spot_fill(&world.long, &[(&order, BCH / 2)]);
    let part = submit(&off, &part).await.unwrap();
    submit(&off, &signed_cancel(&world, &part)).await.unwrap();
    assert!(!off.shows_spot());

    // Without recipients there is no fee, and small fills are fine.
    let free = world.another_server(&[
        ("OPTN_HEDGE_FEE_RECIPIENT_1", ""),
        ("OPTN_HEDGE_FEE_RECIPIENT_2", ""),
    ]);
    assert_eq!(free.spot_fee().unwrap(), None);
    assert_eq!(free.least_spot_fill().unwrap(), MIN_SATOSHIS);
}

#[tokio::test]
async fn only_listed_orders_are_spent_here() {
    let world = World::new(&[]);
    let app = &world.app;
    let refuse = async |signed: &str, reason: &str| {
        let refused = app.submit_spot_spends(signed).await.unwrap_err();
        assert!(refused.to_string().contains(reason), "{refused}");
    };
    let plain = payment(&[(world.short.script(), 5_000)]);
    refuse(&plain.encode_hex(), "does not spend a spot order").await;
    let (one, two) = (
        place(&world, Sell, BCH).await,
        place(&world, Buy, BCH).await,
    );
    let (first, second) = (
        world.sign_spot_fill(&world.long, &[(&one, BCH / 2)]),
        world.sign_spot_fill(&world.third, &[(&one, BCH / 2), (&two, BCH / 2)]),
    );
    submit(app, &first).await.unwrap();
    let sent = world.chain.ledger().sent.len();
    refuse(&second, "Somebody may have been faster").await;
    assert_eq!(world.chain.ledger().sent.len(), sent);
    assert!(now_on(app, &two).trades.is_empty());

    // What the network refuses changes nothing either.
    let third = world.sign_spot_fill(&world.third, &[(&two, BCH / 2)]);
    world.chain.ledger().refusal = Some("mempool full".into());
    refuse(&third, "mempool full").await;
    assert!(now_on(app, &two).trades.is_empty());
}

// -- following the chain ----------------------------------------------------------

#[tokio::test]
async fn another_server_needs_nothing_but_the_chain() {
    let world = World::new(&[]);
    let placed = place(&world, Buy, BCH).await;
    let early = world.another_server(&[]);
    let txid = &placed.coin.txid;
    assert_eq!(early.submit_spot(from_txid(txid)).await.unwrap(), placed);
    let mut now = placed.clone();
    for _ in 0..3 {
        now = fill(&world, &now, BCH / 4).await;
    }
    // Three fills since it last looked, and one that hears of the order only now.
    early.refresh_spot().await;
    assert_eq!(now_on(&early, &placed), now);
    let late = world.another_server(&[]);
    assert_eq!(late.submit_spot(from_txid(txid)).await.unwrap(), now);

    let home = submit(&late, &signed_cancel(&world, &now)).await.unwrap();
    for app in [&world.app, &early] {
        app.refresh_spot().await;
        assert_eq!(now_on(app, &placed), home);
    }
    let refused = world.another_server(&[]).submit_spot(from_txid(txid)).await;
    assert!(refused.unwrap_err().to_string().contains("still open"));
}

#[tokio::test]
async fn a_fill_that_another_one_replaced_gives_way_to_it() {
    let world = World::new(&[]);
    let app = &world.app;
    let placed = place(&world, Sell, BCH).await;
    let other = world.sign_spot_fill(&world.third, &[(&placed, BCH / 4)]);
    let part = fill(&world, &placed, BCH / 2).await;
    let more = fill(&world, &part, BCH / 4).await;
    assert_eq!(more.trades.len(), 2);
    world.chain.forget(&more.trades[1].txid);
    world.chain.forget(&more.trades[0].txid);
    let other = decode(&other);
    world.chain.add(other.clone());
    look(&world).await;
    let now = now_on(app, &placed);
    assert_eq!(now.trades.len(), 1);
    assert_eq!(now.trades[0].txid, other.txid());
    assert_eq!(now.coin.txid, other.txid());
    assert_eq!(now.status, SpotStatus::Open);
}

/// A chain server that lags behind shows less than was sent. Only after a while
/// does that mean it is gone.
#[tokio::test]
async fn an_order_goes_back_only_after_its_fill_is_missing_for_a_while() {
    let world = World::new(&[]);
    let app = &world.app;
    let placed = place(&world, Sell, BCH).await;
    let part = fill(&world, &placed, BCH / 2).await;
    let fill = world.chain.forget(&part.coin.txid);
    look(&world).await;
    assert_eq!(now_on(app, &placed), part);
    assert!(listed(app).is_empty(), "nobody can fill what is not there");
    // It was only late.
    world.chain.add(fill);
    look(&world).await;
    assert_eq!(listed(app), [&*placed.id]);
    assert_eq!(now_on(app, &placed), part);

    world.chain.forget(&part.coin.txid);
    look_until_almost_gone(&world, &placed).await;
    assert_eq!(now_on(app, &placed), part);
    look(&world).await;
    let back = now_on(app, &placed);
    assert_eq!((back.trades.len(), back.coin.clone()), (0, placed.coin));
    assert_eq!(listed(app), [&*placed.id]);
}

#[tokio::test]
async fn an_order_that_left_the_chain_is_dropped_and_can_come_back() {
    let world = World::new(&[]);
    let app = &world.app;
    let placed = place(&world, Buy, BCH).await;
    let gone = world.chain.forget(&placed.coin.txid);
    look_until_almost_gone(&world, &placed).await;
    assert_eq!(now_on(app, &placed), placed);
    look(&world).await;
    assert_eq!(now_on(app, &placed).status, SpotStatus::Dropped);
    assert!(listed(app).is_empty());
    look(&world).await;
    world.chain.add(gone);
    look(&world).await;
    assert_eq!(now_on(app, &placed), placed);
}

#[tokio::test]
async fn an_order_nobody_answered_for_is_found_when_it_did_go_out() {
    let world = World::new(&[]);
    let app = &world.app;
    let signed = world.sign_spot(&world.spot_terms(Sell), BCH, &[]);
    let post = async || app.submit_spot(from_hex(signed.clone())).await;
    world.chain.ledger().refusal = Some("mempool full".into());
    assert_eq!(post().await.unwrap_err().to_string(), "mempool full");
    assert!(app.store.spot_orders().is_empty());
    world.chain.ledger().refusal = None;
    world.chain.ledger().loses_answers = true;
    world.chain.ledger().leaves_after_sending = true;
    let unclear = post().await.unwrap_err().to_string();
    assert!(unclear.contains("not known whether"), "{unclear}");
    look(&world).await;
    assert!(listed(app).is_empty());
    world.chain.ledger().offline = false;
    look(&world).await;
    let found = listed(app);
    assert_eq!(found.len(), 1);
    // Asking again in the dark takes nothing away.
    world.chain.ledger().offline = true;
    let _ = post().await;
    assert_eq!(listed(app), found);
}

/// A page hears of everything that happens to an order, once.
#[tokio::test]
async fn pages_hear_of_every_change_once() {
    let world = World::new(&[]);
    let mut events = world.app.events.subscribe();
    let placed = place(&world, Sell, BCH).await;
    fill(&world, &placed, BCH / 2).await;
    look(&world).await;
    let mut heard = Vec::new();
    while let Ok(event) = events.try_recv() {
        heard.push(event.to_string());
    }
    let news: Vec<_> = heard
        .iter()
        .filter(|e| e.contains("spot_updated"))
        .collect();
    assert_eq!(news.len(), 2, "{heard:?}");
    let tokens = dollars(1).token.unwrap().category;
    assert!(news.iter().all(|event| event.contains(&tokens)));
}

// -- what strangers do with an order ------------------------------------------

/// Adds an output to what a taker has drafted, and the change pays for it.
fn add_output(draft: &mut Draft, taker: &Trader, output: TxOutput) {
    let outputs = &mut draft.unsigned.transaction.outputs;
    let own = outputs
        .iter_mut()
        .filter(|o| o.locking_field == taker.script());
    let change = own.max_by_key(|o| o.value).unwrap();
    change.value -= output.value + 1_000;
    // The last output is the fee of the first input.
    outputs.insert(outputs.len() - 1, output);
}

fn draft_fill(world: &World, order: &SpotRecord, satoshis: i64) -> Draft {
    let taker = &world.long;
    world.fund(taker, 2_000_000_000);
    world.fund_dollars(taker, 1_000_000);
    let order = order.order();
    let fills = [SpotFill { order, satoshis }];
    build_fill(&fills, &taker.public_key(), &world.wallet(taker)).unwrap()
}

#[tokio::test]
async fn what_a_fill_leaves_is_no_new_order() {
    for side in SIDES {
        let world = World::new(&[]);
        let app = &world.app;
        let order = place(&world, side, BCH).await;
        // A fill that announces the terms of the order once more.
        let mut draft = draft_fill(&world, &order, BCH / 4);
        let announcement = || TxOutput::new(0, order.terms.announcement().unwrap()).unwrap();
        add_output(&mut draft, &world.long, announcement());
        let signed = world.long.sign_draft(draft);
        let refused = app.submit_spot(from_hex(signed.clone())).await.unwrap_err();
        assert!(refused.to_string().contains("No output"), "{refused}");
        // On the chain it counts as the fill that it is.
        let txid = world.chain.add(decode(&signed));
        assert!(app.submit_spot(from_txid(&txid)).await.is_err());
        look(&world).await;
        assert_eq!(listed(app), [&*order.id]);
        let filled = now_on(app, &order);
        assert_eq!(filled.trades.len(), 1);
        assert!(app.submit_spot(from_txid(&txid)).await.is_err());

        // A new order with the same terms next to the next fill is one.
        let mut draft = draft_fill(&world, &filled, BCH / 4);
        let held = order.terms.coin_for(BCH / 10).unwrap();
        let script = order.terms.locking_bytecode().unwrap();
        if side == Sell {
            add_output(
                &mut draft,
                &world.long,
                TxOutput::holding(&held, &script).unwrap(),
            );
            add_output(&mut draft, &world.long, announcement());
            let signed = world.long.sign_draft(draft);
            let second = app.submit_spot(from_hex(signed)).await.unwrap();
            assert_ne!(second.coin.vout, 0);
            assert!(!second.signed_by_maker);
            assert_eq!(now_on(app, &order).trades.len(), 2);
            assert_eq!(listed(app).len(), 2);
        }
    }
}

#[tokio::test]
async fn an_order_says_whether_its_maker_signed_it() {
    let world = World::new(&[]);
    let app = &world.app;
    let own = place(&world, Sell, BCH).await;
    assert!(own.signed_by_maker);
    // One that pays for the next, also after a part of it was filled.
    world.advance(MINUTE);
    let own = fill(&world, &own, BCH / 4).await;
    let terms = world.spot_terms(Sell);
    let draft = build_order(&terms, BCH / 2, &[own.order()], &[]).unwrap();
    let next = app.submit_spot(from_hex(world.short.sign_draft(draft)));
    let next = next.await.unwrap();
    assert!(next.signed_by_maker);
    assert_eq!(now_on(app, &own).status, SpotStatus::Cancelled);

    // A stranger pays for an order in the name of the maker.
    world.advance(MINUTE);
    world.fund(&world.third, 3 * BCH);
    let held = terms.coin_for(BCH).unwrap();
    let outputs = [
        (held.satoshis, terms.locking_bytecode().unwrap()),
        (0, terms.announcement().unwrap()),
    ];
    let coins = world.wallet(&world.third);
    let draft = Draft::payment(&coins, &outputs, &[], &world.third.script()).unwrap();
    let forged = app.submit_spot(from_hex(world.third.sign_draft(draft)));
    let forged = forged.await.unwrap();
    assert!(!forged.signed_by_maker);
    // It stands behind everything that the maker did place, however new it is.
    let all = app.list_spot(&SpotQuery {
        public_keys: Some(world.short.public_key()),
    });
    let ids: Vec<_> = all.iter().map(|order| &order.id).collect();
    assert_eq!(ids, [&next.id, &own.id, &forged.id]);
}

/// A coin with the script OP_2DROP OP_DROP OP_1 takes the words with which a maker once
/// took an order back. Anybody can make one, and the network takes it.
#[tokio::test]
async fn nobody_can_say_that_a_maker_or_a_writer_has_signed() {
    let world = World::new(&[]);
    let app = &world.app;
    let own = place(&world, Sell, BCH).await;
    let shown = decode(&signed_cancel(&world, &own));
    let with_their_words = |held: &Assets, script: Vec<u8>, announcement: Vec<u8>| {
        let free = payment(&[(vec![0x6d, 0x75, 0x51], 5 * i128::from(BCH))]);
        let free = world.chain.add(free);
        let mut forged = payment_of(vec![
            TxOutput::holding(held, &script).unwrap(),
            TxOutput::new(0, announcement).unwrap(),
        ]);
        let input = &mut forged.inputs[0];
        input.prev_txid = hex::decode(free).unwrap().try_into().unwrap();
        input.unlocking_bytecode = shown.inputs[0].unlocking_bytecode.clone();
        from_txid(&world.chain.add(forged))
    };
    let terms = SpotTerms {
        price: 1,
        ..world.spot_terms(Sell)
    };
    let order = with_their_words(
        &terms.coin_for(BCH).unwrap(),
        terms.locking_bytecode().unwrap(),
        terms.announcement().unwrap(),
    );
    assert!(!app.submit_spot(order).await.unwrap().signed_by_maker);
    let terms = world.option_terms(OptionKind::Call);
    let option = with_their_words(
        &option_collateral(OptionKind::Call),
        terms.locking_bytecode(None).unwrap(),
        terms.announcement().unwrap(),
    );
    assert!(!app.submit_options(option).await.unwrap()[0].signed_by_writer);
}

/// How an order comes back that somebody has put an NFT into.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Way {
    AtItsEnd,
    TakenBack,
    ForANewOne,
}

#[tokio::test]
async fn an_nft_in_an_order_does_not_stop_it() {
    for way in [Way::AtItsEnd, Way::TakenBack, Way::ForANewOne] {
        let world = World::new(&[]);
        let app = &world.app;
        let order = place(&world, Sell, BCH).await;
        let before = owned(&world, &world.short).1;
        let mut filled = decode(&world.sign_spot_fill(&world.long, &[(&order, BCH / 2)]));
        // An immutable NFT of the same category: one more bit next to the amount.
        let field = &mut filled.outputs[0].locking_field;
        assert_eq!(field[33], 0x10);
        field[33] |= 0x20;
        let txid = world.chain.add(filled);
        look(&world).await;
        let now = now_on(app, &order);
        assert_eq!((now.trades.len(), &now.coin.txid), (1, &txid));
        assert_eq!(now.coin.assets.token.as_ref().unwrap().amount, 20_000);
        // It is not on offer, and waits for its maker or its end.
        assert_eq!(now.nft.as_deref(), Some(""));
        assert!(listed(app).is_empty());
        assert_eq!(app.send_spot_home().await.unwrap(), 0);
        let status = match way {
            Way::AtItsEnd => {
                set_time(&world, order.terms.end + 1);
                assert_eq!(app.send_spot_home().await.unwrap(), 1);
                SpotStatus::Ended
            }
            Way::TakenBack => {
                submit(app, &signed_cancel(&world, &now)).await.unwrap();
                SpotStatus::Cancelled
            }
            Way::ForANewOne => {
                let terms = world.spot_terms(Sell);
                let draft = build_order(&terms, BCH / 4, &[now.order()], &[]).unwrap();
                let next = app.submit_spot(from_hex(world.short.sign_draft(draft)));
                let next = next.await.unwrap();
                assert!(next.signed_by_maker && next.nft.is_none());
                assert_eq!(listed(app), [next.id]);
                SpotStatus::Cancelled
            }
        };
        assert_eq!(now_on(app, &order).status, status, "{way:?}");
        assert_eq!(owned(&world, &world.short).1 - before, 20_000, "{way:?}");
    }
}

/// Without dollars in it only the NFT shows the category that the contract wants back.
#[tokio::test]
async fn a_full_order_goes_home_with_the_nft_in_it() {
    let world = World::new(&[]);
    let app = &world.app;
    let order = place(&world, Buy, BCH).await;
    let fills = [(&order, order.open_satoshis)];
    let mut filled = decode(&world.sign_spot_fill(&world.long, &fills));
    let output = &mut filled.outputs[0];
    let nft = NftData {
        category: order.terms.category.clone(),
        capability: 0,
        commitment_hex: "0badc0de".into(),
        amount: 0,
    };
    let (held, script) = output.contents().unwrap();
    assert_eq!(held.token, None);
    *output = TxOutput::holding_nft(held.satoshis, &nft, script).unwrap();
    world.chain.add(filled);
    look(&world).await;
    let now = now_on(app, &order);
    assert_eq!(now.status, SpotStatus::Filled);
    assert_eq!(now.nft.as_deref(), Some("0badc0de"));
    assert_eq!(app.send_spot_home().await.unwrap(), 1);
    let home = now_on(app, &order).closed_txid.unwrap();
    let home = world.chain.transaction(&home).unwrap();
    let (_, sent, script) = home.outputs[0].nft_contents().unwrap();
    assert_eq!((sent, script), (Some(nft), &*world.short.script()));
}

/// Somebody was faster, and the network says so before the server has seen it.
#[tokio::test]
async fn what_is_gone_is_off_the_book_as_soon_as_the_network_refuses_it() {
    let world = World::new(&[]);
    let app = &world.app;
    let gone = place(&world, Sell, BCH).await;
    let there = place(&world, Sell, BCH).await;
    world.chain.add(decode(&signed_cancel(&world, &gone)));
    assert_eq!(listed(app).len(), 2);
    let signed = world.sign_spot_fill(&world.long, &[(&gone, BCH), (&there, BCH)]);
    let refused = app.submit_spot_spends(&signed).await.unwrap_err();
    assert!(refused.to_string().contains("conflict"), "{refused}");
    assert_eq!(listed(app), [&*there.id]);
    assert_eq!(now_on(app, &gone).status, SpotStatus::Cancelled);
    fill(&world, &there, BCH).await;
}

/// The same while the maker puts a new order in the place of one that is gone.
#[tokio::test]
async fn what_is_gone_is_off_the_book_when_a_new_order_is_refused() {
    let world = World::new(&[]);
    let app = &world.app;
    let old = place(&world, Sell, BCH).await;
    let signed = world.sign_spot(&world.spot_terms(Sell), BCH / 2, std::slice::from_ref(&old));
    let fills = [(&old, BCH)];
    world
        .chain
        .add(decode(&world.sign_spot_fill(&world.long, &fills)));
    let refused = app.submit_spot(from_hex(signed)).await.unwrap_err();
    assert!(refused.to_string().contains("conflict"), "{refused}");
    assert_eq!(now_on(app, &old).status, SpotStatus::Filled);
    assert_eq!(listed(app), [""; 0]);
}

/// What anybody can send without a coin or a key: a transaction that names these orders.
fn nonsense(world: &World, orders: &[SpotRecord]) -> String {
    let mut inputs = Vec::new();
    for some in orders.chunks(MAX_ORDERS) {
        let fills: Vec<_> = some.iter().map(|order| (order, BCH / 50)).collect();
        let signed = decode(&world.sign_spot_fill(&world.third, &fills));
        inputs.extend(signed.inputs.into_iter().take(some.len()));
    }
    let mut outputs = Vec::new();
    for (input, order) in inputs.iter().zip(orders) {
        assert_eq!(input.outpoint(), order.coin.outpoint());
        // More than there is.
        let held = sats(2_000_000_000_000);
        let script = order.terms.locking_bytecode().unwrap();
        outputs.push(TxOutput::holding(&held, &script).unwrap());
    }
    Transaction {
        inputs,
        outputs,
        ..payment_of(vec![])
    }
    .encode_hex()
}

#[tokio::test]
async fn what_the_network_refuses_hides_no_order() {
    let world = World::new(&[]);
    let app = &world.app;
    let moved = place(&world, Buy, BCH).await;
    let signed = world.sign_spot_fill(&world.long, &[(&moved, BCH / 4)]);
    let next = world.sign_spot(&world.spot_terms(Sell), BCH, &[]);
    world.fund(&world.third, 30 * BCH);
    world.fund_dollars(&world.third, 1_000_000);
    // The lists of the chain server are a moment behind: it shows neither of these two.
    world.chain.stop_index();
    let moved = submit(app, &signed).await.unwrap();
    let new = app.submit_spot(from_hex(next)).await.unwrap();
    for order in [moved, new] {
        let before = app.stored_spot(&order.id).unwrap();
        let forged = nonsense(&world, std::slice::from_ref(&order));
        app.submit_spot_spends(&forged).await.unwrap_err();
        assert_eq!(app.stored_spot(&order.id).unwrap(), before);
    }
    assert_eq!(listed(app).len(), 2);
}

/// One transaction can name many orders, and all of them wait until the server has looked.
#[tokio::test]
async fn a_refused_transaction_costs_one_short_question_for_each_order() {
    let world = World::new(&[]);
    let app = &world.app;
    // Orders that fill each other: as many of each side as one transaction takes.
    let most = 2 * MAX_ORDERS;
    let mut orders = Vec::new();
    for _ in 0..=most {
        orders.push(place(&world, Sell, BCH).await);
    }
    let back: Vec<_> = orders.iter().map(|o| signed_cancel(&world, o)).collect();
    let too_many = nonsense(&world, &orders);
    let forged = nonsense(&world, &orders[..most]);
    world.chain.ledger().asked = 0;
    // One with more of them asks for nothing, and waits for no order.
    let lock = app.locks.lock(&orders[0].id).await;
    let refused = app.submit_spot_spends(&too_many).await.unwrap_err();
    assert!(refused.to_string().contains("at most 40"), "{refused}");
    assert_eq!(world.chain.ledger().asked, 0);
    drop(lock);

    app.submit_spot_spends(&forged).await.unwrap_err();
    // The first two are for the transaction itself. The others leave seats to the next who asks.
    assert_eq!(world.chain.ledger().asked, 2 + most);
    assert_eq!(world.chain.ledger().waiting, (0, SEATS));
    assert_eq!(listed(app).len(), most + 1);

    // All of them can be gone, and the server notices each.
    for signed in &back {
        world.chain.add(decode(signed));
    }
    app.submit_spot_spends(&forged).await.unwrap_err();
    assert_eq!(listed(app), [&*orders[most].id]);
}

/// A transaction waits for the locks of its orders. Meanwhile another order comes to a coin
/// that it spends, and the transaction waits for that one too.
#[tokio::test]
async fn a_transaction_gets_the_lock_of_every_order_it_spends() {
    let world = World::new(&[]);
    let app = world.app.clone();
    let orders = [
        place(&world, Sell, BCH).await,
        place(&world, Sell, BCH).await,
    ];
    let part = world.sign_spot_fill(&world.long, &[(&orders[1], BCH / 4)]);
    let moved = &decode(&part);
    let moved = orders[1].after(moved, world.now()).unwrap();
    let both = world.sign_spot_fill(&world.third, &[(&orders[0], BCH), (&moved, BCH / 4)]);
    let lock = app.locks.lock(&orders[0].id).await;
    let waiting = {
        let app = app.clone();
        tokio::spawn(async move { app.submit_spot_spends(&both).await })
    };
    tokio::task::yield_now().await;
    submit(&app, &part).await.unwrap();
    assert_eq!(now_on(&app, &orders[1]), moved);
    // It has the first lock now, and waits for the second one.
    let second = app.locks.lock(&orders[1].id).await;
    drop(lock);
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
    assert!(!waiting.is_finished());
    assert_eq!(listed(&app).len(), 2);
    drop(second);
    let filled = waiting.await.unwrap().unwrap();
    assert_eq!(filled.len(), 2);
    assert_eq!(now_on(&app, &orders[0]).status, SpotStatus::Filled);
    assert_eq!(now_on(&app, &orders[1]).trades.len(), 2);
}

#[tokio::test]
async fn an_order_with_very_many_fills_comes_to_an_end() {
    let world = World::new(&[]);
    let app = &world.app;
    let mut order = place(&world, Sell, 3 * BCH).await;
    let taker = &world.long;
    world.fund(taker, BCH);
    world.fund_dollars(taker, 1_000_000);
    for _ in 0..=MAX_READS {
        let fills = [SpotFill {
            order: order.order(),
            satoshis: 1_000_000,
        }];
        let draft = build_fill(&fills, &taker.public_key(), &world.wallet(taker)).unwrap();
        order = submit(app, &taker.sign_draft(draft)).await.unwrap();
    }
    let over = submit(app, &signed_cancel(&world, &order)).await.unwrap();
    look(&world).await;
    assert!(!app.stored_spot(&order.id).unwrap().is_settled);
    world.chain.confirm(&over.closed_txid.clone().unwrap());
    look(&world).await;
    let stored = app.stored_spot(&order.id).unwrap();
    assert!(stored.is_settled);
    assert_eq!(stored.order, over);
}
