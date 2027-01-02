// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! The bot and the spot market: options that pay their own strike with the orders
//! and pools of others, orders that fit each other, and the bot's own orders.

use super::*;
use crate::records::{SpotRecord, SpotStatus};
use optn_core::draft::Draft;
use optn_core::solver::Pool;
use optn_core::spot::SpotSide;
use optn_mm::solver::Market;
use optn_mm::spot::Stand;
use SpotSide::{Buy, Sell};

const BCH: i64 = 100_000_000;
/// When the holder's share has fallen so far that a settlement pays.
const LATE: i64 = SETTLE_SECONDS * 7 / 10;
const OWNER: &str = "77";

type Work = fn(&mut Bot, i64) -> Result<Vec<String>, String>;

const SOLVE: Work = |bot, now| bot.settle_through_market(now);
const CROSS: Work = |bot, now| bot.cross_orders(now);
const STAND: Work = |bot, now| {
    let oracle = bot.oracles[0].clone();
    bot.trade_spot(&oracle, now)
};

/// The bot does a part of its work at a time in seconds, and says what came of it.
async fn does(bot: &Arc<Mutex<Bot>>, work: Work, now: i64) -> Vec<String> {
    let bot = bot.clone();
    let work = move || work(&mut bot.lock().unwrap(), now);
    tokio::task::spawn_blocking(work).await.unwrap().unwrap()
}

/// An order of the short trader that stands for a month.
async fn place(world: &World, side: SpotSide, price: i64, satoshis: i64) -> SpotRecord {
    let mut terms = world.spot_terms(side);
    (terms.price, terms.end) = (price, terms.end + 30 * 86_400);
    world.place_spot(&terms, satoshis).await
}

/// A pool of somebody whom only the settings of the bot name.
fn add_pool(world: &World, satoshis: i64, cents: i64) {
    let held = Assets {
        satoshis,
        ..dollars(cents)
    };
    let script = Pool::locking_bytecode_of(&OWNER.repeat(20)).unwrap();
    let coin = TxOutput::holding(&held, &script).unwrap();
    world.chain.add(payment_of(vec![coin]));
}

fn spot(world: &World, order: &SpotRecord) -> SpotRecord {
    world.app.store.spot_order(&order.id).unwrap().order.clone()
}

/// Options that ended so long ago that settling them pays, and a bot with one small coin.
async fn ended(kind: OptionKind, price: i64) -> Keeper {
    let keeper = Keeper::new(kind, price, &[20_000], Some(50)).await;
    let end = keeper.options[0].terms.expiry;
    keeper.world.chain.ledger().tip.median_time_past = end + LATE + 1;
    keeper.world.price_at(end + LATE, price);
    keeper.bot.lock().unwrap().config.market = Market {
        pool_owners: vec![OWNER.repeat(20)],
        least_satoshis: 1_000,
    };
    keeper
}

#[tokio::test(flavor = "multi_thread")]
async fn somebody_with_one_small_coin_settles_through_the_orders_of_others() {
    for (kind, price, side) in [
        (OptionKind::Put, 36_000, Sell),
        (OptionKind::Call, 75_000, Buy),
    ] {
        let keeper = ended(kind, price).await;
        let now = keeper.options[0].terms.expiry + LATE;
        // Nobody has anything to swap with.
        assert_eq!(does(&keeper.bot, SOLVE, now).await, [""; 0]);
        let order = place(&keeper.world, side, price, 5 * BCH).await;
        let log = does(&keeper.bot, SOLVE, now).await;
        assert_eq!(log.len(), 2, "{log:?}");
        let through = |line: &String| line.contains(" through the market, the holder got ");
        assert!(log.iter().all(through), "{log:?}");
        assert_eq!(keeper.settled(), 2);
        for option in keeper.now() {
            assert_eq!(option.status, OptionStatus::Settled);
        }
        // The server knows at once what is left of the order, and both trades.
        let order = spot(&keeper.world, &order);
        assert_eq!((order.status, order.trades.len()), (SpotStatus::Open, 2));
        assert!(order.open_satoshis < 4 * BCH, "{}", order.open_satoshis);
        // It has earned half a percent of each strike.
        let earned = keeper.wealth() - 20_000;
        assert!((700_000..1_100_000).contains(&earned), "{earned}");
        assert_eq!(does(&keeper.bot, SOLVE, now).await, [""; 0]);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pool_pays_the_strike_as_well() {
    let keeper = ended(OptionKind::Call, 75_000).await;
    let now = keeper.options[0].terms.expiry + LATE;
    add_pool(&keeper.world, 200 * BCH, 200 * 75_000);
    let log = does(&keeper.bot, SOLVE, now).await;
    assert_eq!(log.len(), 2, "{log:?}");
    assert_eq!(keeper.settled(), 2, "{log:?}");
    // The second one finds the pool as the first one left it, at a slightly worse price.
    let payouts = keeper.payouts();
    assert!(payouts[0] != payouts[1], "{payouts:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_bot_settles_in_the_way_that_leaves_the_holder_more() {
    for (price, is_through) in [(74_000, false), (76_000, true)] {
        let keeper = ended(OptionKind::Call, 75_000).await;
        keeper.world.fund(&keeper.owner, BCH);
        place(&keeper.world, Buy, price, 5 * BCH).await;
        let log = keeper.round(LATE).await;
        assert_eq!(keeper.settled(), 2, "{log:?}");
        let through = log
            .iter()
            .filter(|line| line.contains("through the market"));
        let count = through.count();
        assert_eq!(count, if is_through { 2 } else { 0 }, "{log:?}");
    }
    // What it may not pay itself, others can pay, also when that leaves less.
    let keeper = ended(OptionKind::Put, 36_000).await;
    keeper.world.fund(&keeper.owner, 5 * BCH);
    keeper.bot.lock().unwrap().config.settle_daily_satoshis = 0;
    place(&keeper.world, Sell, 36_100, 5 * BCH).await;
    let log = keeper.round(LATE).await;
    assert_eq!(keeper.settled(), 2, "{log:?}");
}

/// Puts so many orders before all others and takes them back at once. The server does not know that yet.
async fn place_and_take_back(world: &World, count: i64) {
    for number in 1..=count {
        let order = place(world, Buy, 76_000 + number, 5 * BCH).await;
        let back = optn_core::spot::build_cancel(&[order.order()]).unwrap();
        let back = world.short.sign_draft(back);
        let back = optn_core::tx::Transaction::decode_hex(&back).unwrap();
        world.chain.add(back);
    }
}

/// Otherwise the writer could keep an option from being settled until they get the BCH back.
#[tokio::test(flavor = "multi_thread")]
async fn orders_that_are_gone_do_not_keep_an_option_from_being_settled() {
    const TRIES: i64 = 5;
    for gone in [1, TRIES - 1, TRIES] {
        let keeper = ended(OptionKind::Call, 75_000).await;
        let now = keeper.options[0].terms.expiry + LATE;
        let good = place(&keeper.world, Buy, 75_000, 5 * BCH).await;
        place_and_take_back(&keeper.world, gone).await;
        let log = does(&keeper.bot, SOLVE, now).await;
        if gone == TRIES {
            // That was too often for the first one. It is tried again after a minute.
            assert!(log[0].contains(" failed: "), "{log:?}");
            assert_eq!(keeper.settled(), 1, "{log:?}");
            assert_eq!(does(&keeper.bot, SOLVE, now + 59).await, [""; 0]);
            does(&keeper.bot, SOLVE, now + 60).await;
        }
        assert_eq!(keeper.settled(), 2, "{log:?}");
        assert_eq!(spot(&keeper.world, &good).trades.len(), 2);
    }
}

/// However many there are: a bot that can pay does not wait for the market to come to rest.
/// The server only answers so many requests in a minute, and then the rest comes after it.
#[tokio::test(flavor = "multi_thread")]
async fn without_the_orders_that_are_gone_the_bot_pays_the_strike_itself() {
    for (gone, at_once) in [(2, 2), (4, 2), (5, 2), (25, 2)] {
        let keeper = ended(OptionKind::Call, 75_000).await;
        keeper.world.fund(&keeper.owner, BCH);
        keeper.world.fund_dollars(&keeper.owner, 1_000_000);
        place_and_take_back(&keeper.world, gone).await;
        let mut log = keeper.round(LATE).await;
        assert_eq!(keeper.settled(), at_once, "{gone}: {log:?}");
        log.extend(keeper.round(LATE + 60).await);
        assert_eq!(keeper.settled(), 2, "{gone}: {log:?}");
        assert!(!log.iter().any(|line| line.contains("through the market")));
    }
}

/// With three pools every try takes four of the thirty requests that the server answers in a minute.
#[tokio::test(flavor = "multi_thread")]
async fn a_bot_with_pools_gets_to_paying_the_strike_itself() {
    let keeper = ended(OptionKind::Call, 75_000).await;
    let owners = ["77", "78", "79"].map(|byte| byte.repeat(20));
    keeper.bot.lock().unwrap().config.market.pool_owners = owners.to_vec();
    keeper.world.fund(&keeper.owner, BCH);
    keeper.world.fund_dollars(&keeper.owner, 1_000_000);
    for round in 0..2 {
        place_and_take_back(&keeper.world, 10).await;
        let log = keeper.round(LATE + 60 * round).await;
        assert!(keeper.settled() as i64 > round, "{log:?}");
        keeper.world.advance(60_000);
    }
}

/// Nobody knows then whether the swap went out, so the bot does not make another one in its place.
#[tokio::test(flavor = "multi_thread")]
async fn after_an_unclear_answer_the_bot_waits() {
    let keeper = ended(OptionKind::Call, 75_000).await;
    keeper.world.fund(&keeper.owner, BCH);
    keeper.world.fund_dollars(&keeper.owner, 1_000_000);
    place(&keeper.world, Buy, 76_000, 5 * BCH).await;
    let asked = Arc::new(Mutex::new(0));
    let counted = asked.clone();
    let proxy = from_fn(move |request: Request, next: Next| {
        let is_swap = request.uri().path() == "/api/v1/options/submit";
        *counted.lock().unwrap() += usize::from(is_swap);
        async move {
            match is_swap {
                true => StatusCode::BAD_GATEWAY.into_response(),
                false => next.run(request).await,
            }
        }
    });
    let routes = router(keeper.world.app.clone()).layer(proxy);
    let address = testing::serve(routes).await;
    keeper.bot.lock().unwrap().api = Endpoint::parse(&format!("http://{address}")).unwrap();
    for (seconds, swaps) in [(0, 2), (59, 2), (60, 4)] {
        let log = keeper.round(LATE + seconds).await;
        assert!(log.iter().all(|line| line.contains(" failed: ")), "{log:?}");
        assert_eq!(*asked.lock().unwrap(), swaps, "{log:?}");
    }
    assert_eq!(keeper.settled(), 0);
}

/// The server refuses the book after it has refused the swap, because that were too many requests.
#[tokio::test(flavor = "multi_thread")]
async fn a_book_that_does_not_come_keeps_the_bot_from_settling_for_a_minute() {
    let (world, api) = world(&[("RATE_LIMIT_HEAVY_PER_MIN", "4")]).await;
    let offered = world.offer_options(OptionKind::Call, 1).await;
    let signed = world.sign_option_take(&world.long, &offered);
    let options = world.app.submit_option_spends(&signed).await.unwrap();
    let config = BotConfig {
        settle_margin_bps: Some(50),
        market: Market {
            pool_owners: vec![OWNER.repeat(20)],
            least_satoshis: 1_000,
        },
        ..bot_config()
    };
    let (bot, _) = bot_next_to(&world, &api, config, &[20_000]);
    let now = options[0].terms.expiry + LATE;
    world.chain.ledger().tip.median_time_past = now + 1;
    world.price_at(now, 75_000);
    place(&world, Buy, 75_000, 5 * BCH).await;
    place_and_take_back(&world, 1).await;
    let log = does(&bot, SOLVE, now).await;
    assert!(log[0].contains("Too many requests"), "{log:?}");
    world.advance(60_000);
    assert_eq!(does(&bot, SOLVE, now + 59).await, [""; 0]);
    let log = does(&bot, SOLVE, now + 60).await;
    assert!(log[0].contains(" through the market, "), "{log:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn orders_that_fit_each_other_are_filled_by_anybody() {
    let (world, api) = world(&[]).await;
    // Not a single coin.
    let (bot, owner) = bot_next_to(&world, &api, bot_config(), &[]);
    let now = world.now() / 1_000;
    let sell = place(&world, Sell, 40_000, BCH).await;
    let buy = place(&world, Buy, 40_010, 2 * BCH).await;
    // The fees of both orders are more than the difference.
    assert_eq!(does(&bot, CROSS, now).await, [""; 0]);
    let better = place(&world, Buy, 40_400, 2 * BCH).await;
    let log = does(&bot, CROSS, now).await;
    assert_eq!(log.len(), 1, "{log:?}");
    assert!(
        log[0].starts_with("filled 2 orders and pools in "),
        "{log:?}"
    );
    assert_eq!(spot(&world, &sell).status, SpotStatus::Filled);
    assert_eq!(spot(&world, &buy).trades.len(), 0);
    assert_eq!(spot(&world, &better).trades.len(), 1);
    let coins = world.chain.utxos(&owner.script()).unwrap();
    let earned: i64 = coins.iter().map(|coin| coin.satoshis).sum();
    assert!((700_000..800_000).contains(&earned), "{earned}");
    assert_eq!(does(&bot, CROSS, now).await, [""; 0]);
}

/// The network refuses the first transaction, because one of its orders is gone and
/// the server has not seen that. The others still fill each other in the same round.
#[tokio::test(flavor = "multi_thread")]
async fn one_order_that_is_gone_does_not_stop_the_others() {
    for gone in [Sell, Buy] {
        let (world, api) = world(&[]).await;
        let (bot, _) = bot_next_to(&world, &api, bot_config(), &[]);
        let now = world.now() / 1_000;
        let sells = [
            place(&world, Sell, 40_000, BCH).await,
            place(&world, Sell, 40_100, BCH).await,
        ];
        let buys = [
            place(&world, Buy, 41_000, BCH).await,
            place(&world, Buy, 40_900, BCH).await,
        ];
        let [taken, other] = if gone == Sell { &sells } else { &buys };
        let all = taken.open_satoshis;
        let fill = world.sign_spot_fill(&world.long, &[(taken, all)]);
        world
            .chain
            .add(optn_core::tx::Transaction::decode_hex(&fill).unwrap());
        let log = does(&bot, CROSS, now).await;
        assert!(log[0].contains(" failed: "), "{log:?}");
        let filled = log.iter().filter(|line| line.starts_with("filled 2 "));
        assert_eq!(filled.count(), 1, "{log:?}");
        // A buyer who pays more than the seller asks gets a little less than all of it.
        assert_eq!(spot(&world, other).trades.len(), 1, "{log:?}");
        // After the refusal the server has looked, and knows who was faster.
        assert_eq!(spot(&world, taken).status, SpotStatus::Filled);
        // For a minute it asks for nothing more.
        assert_eq!(does(&bot, CROSS, now + 59).await, [""; 0]);
    }
}

fn with_stand(satoshis: i64) -> BotConfig {
    let stand = Stand {
        dollar: None,
        satoshis,
        spread_bps: 100,
        most_satoshis: 3 * satoshis / 2,
    };
    BotConfig {
        stand: Some(stand),
        ..bot_config()
    }
}

/// The bot's orders that can be filled: side and price.
fn on_offer(world: &World) -> Vec<(SpotSide, i64)> {
    let orders = world.app.list_spot(&Default::default());
    let orders = orders.iter().map(|o| (o.terms.side, o.terms.price));
    orders.collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_bot_keeps_an_order_on_each_side_of_the_price() {
    let (world, api) = world(&[]).await;
    let (bot, owner) = bot_next_to(&world, &api, with_stand(BCH), &[4 * BCH; 2]);
    bot.lock().unwrap().oracles = world.app.prices.catalog.clone();
    let round = async |price| {
        world.next_price(price);
        does(&bot, STAND, world.now() / 1_000).await
    };
    let log = round(40_000).await;
    assert_eq!(log.len(), 2, "{log:?}");
    assert_eq!(on_offer(&world), [(Sell, 40_400), (Buy, 39_600)]);
    // A small move changes nothing, and a larger one changes both, each in one transaction.
    assert_eq!(round(40_100).await, [""; 0]);
    let log = round(40_400).await;
    assert!(log.iter().all(|l| l.contains("in the place of 1 others")));
    assert_eq!(on_offer(&world), [(Sell, 40_804), (Buy, 39_996)]);

    // Somebody takes most of one, and it is filled up as long as the limit of the day allows.
    let first = |side| {
        let mut orders = world.app.list_spot(&Default::default()).into_iter();
        orders.find(|order| order.terms.side == side).unwrap()
    };
    let take = async |satoshis| {
        let signed = world.sign_spot_fill(&world.long, &[(&first(Sell), satoshis)]);
        world.app.submit_spot_spends(&signed).await.unwrap();
    };
    take(BCH * 9 / 10).await;
    assert_eq!(round(40_400).await.len(), 1);
    let left = first(Sell).open_satoshis;
    assert!((BCH * 59 / 100..=BCH * 61 / 100).contains(&left), "{left}");
    take(left).await;
    assert_eq!(round(40_400).await, [""; 0]);
    assert_eq!(on_offer(&world), [(Buy, 39_996)]);

    // Told to have none any more, it takes back what is there.
    bot.lock().unwrap().config.stand = None;
    let log = round(40_400).await;
    assert_eq!(log, ["took back 1 spot orders"]);
    assert_eq!(on_offer(&world), []);
    assert!(!world.chain.utxos(&owner.script()).unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_price_the_bot_takes_its_orders_back() {
    let (world, api) = world(&[]).await;
    let (bot, _) = bot_next_to(&world, &api, with_stand(BCH), &[4 * BCH; 2]);
    bot.lock().unwrap().oracles = world.app.prices.catalog.clone();
    world.next_price(40_000);
    let now = world.now() / 1_000;
    assert_eq!(does(&bot, STAND, now).await.len(), 2);
    // The last price still counts for a while.
    assert_eq!(does(&bot, STAND, now + 500).await, [""; 0]);
    let log = does(&bot, STAND, now + 700).await;
    assert!(log[0].starts_with("nothing is on offer without a price"));
    assert_eq!(log[1], "took back 2 spot orders", "{log:?}");
    assert_eq!(on_offer(&world), []);
}

/// An answer that got lost: the order is on the chain, and the server does not list it.
#[tokio::test(flavor = "multi_thread")]
async fn the_bot_tells_the_server_again_what_it_does_not_list() {
    let (world, api) = world(&[]).await;
    let (bot, _) = bot_next_to(&world, &api, with_stand(BCH), &[4 * BCH; 2]);
    bot.lock().unwrap().oracles = world.app.prices.catalog.clone();
    world.next_price(40_000);
    let now = world.now() / 1_000;
    does(&bot, STAND, now).await;
    let offered = on_offer(&world);
    let ids = world.app.list_spot(&Default::default());
    let changes = Changes {
        forgotten_spot_orders: ids.into_iter().map(|order| order.id).collect(),
        ..Changes::default()
    };
    world.app.store.save(changes).unwrap();
    assert_eq!(on_offer(&world), []);
    assert_eq!(does(&bot, STAND, now).await, [""; 0]);
    assert_eq!(on_offer(&world), offered);
}

fn own_order(world: &World, owner: &Trader, side: SpotSide) -> Option<SpotRecord> {
    let orders = world.app.list_spot(&crate::spot::SpotQuery {
        public_keys: Some(owner.public_key()),
    });
    let is_open = |order: &SpotRecord| order.status == SpotStatus::Open;
    let mut orders = orders
        .into_iter()
        .filter(|o| is_open(o) && o.terms.side == side);
    orders.next()
}

/// Near the limit of the day an order is small, and it stays.
#[tokio::test(flavor = "multi_thread")]
async fn a_small_order_at_the_end_of_the_day_is_not_written_again() {
    let (world, api) = world(&[]).await;
    let (bot, owner) = bot_next_to(&world, &api, with_stand(BCH), &[4 * BCH; 2]);
    bot.lock().unwrap().oracles = world.app.prices.catalog.clone();
    world.next_price(40_000);
    let now = world.now() / 1_000;
    assert_eq!(does(&bot, STAND, now).await.len(), 2);
    let take = async |satoshis| {
        let order = own_order(&world, &owner, Sell).unwrap();
        let signed = world.sign_spot_fill(&world.long, &[(&order, satoshis)]);
        world.app.submit_spot_spends(&signed).await.unwrap();
    };
    // 1.5 BCH a day: 0.9, then 0.3, and 0.3 are left.
    take(BCH * 9 / 10).await;
    assert_eq!(does(&bot, STAND, now + 1).await.len(), 1);
    take(BCH * 3 / 10).await;
    for second in 2..5 {
        assert_eq!(does(&bot, STAND, now + second).await, [""; 0]);
    }
    let left = own_order(&world, &owner, Sell).unwrap().open_satoshis;
    assert!((29 * BCH / 100..=31 * BCH / 100).contains(&left), "{left}");
    // Less than one fill is left of the day: what is on offer goes back.
    take(BCH * 29 / 100 + 500_000).await;
    let log = does(&bot, STAND, now + 5).await;
    assert!(own_order(&world, &owner, Sell).is_none(), "{log:?}");
    assert_eq!(does(&bot, STAND, now + 6).await, [""; 0]);
}

/// Somebody places orders in the name of the bot and trades with them. That
/// neither uses up the limit of the day nor makes room in it.
#[tokio::test(flavor = "multi_thread")]
async fn trades_in_the_name_of_the_bot_do_not_count() {
    let (world, api) = world(&[]).await;
    let (bot, owner) = bot_next_to(&world, &api, with_stand(BCH), &[4 * BCH; 2]);
    bot.lock().unwrap().oracles = world.app.prices.catalog.clone();
    world.next_price(40_000);
    let now = world.now() / 1_000;
    // A sale of 2 BCH for two cents, paid by a stranger and taken by one.
    let mut terms = world.spot_terms(Sell);
    (terms.maker_pubkey, terms.price) = (owner.public_key(), 1);
    world.fund(&world.third, 10 * BCH);
    let outputs = [
        (2 * BCH + 2_000, terms.locking_bytecode().unwrap()),
        (0, terms.announcement().unwrap()),
    ];
    let coins = world.wallet(&world.third);
    let draft = Draft::payment(&coins, &outputs, &[], &world.third.script()).unwrap();
    let request = SubmitOfferRequest {
        transaction_hex: Some(world.third.sign_draft(draft)),
        txid: None,
    };
    let forged = world.app.submit_spot(request).await.unwrap();
    let signed = world.sign_spot_fill(&world.long, &[(&forged, 2 * BCH)]);
    let traded = world.app.submit_spot_spends(&signed).await.unwrap();
    assert_eq!(traded[0].trades[0].satoshis, 2 * BCH);

    assert_eq!(does(&bot, STAND, now).await.len(), 2);
    let mut bought = 0;
    for second in 1..8 {
        let Some(order) = own_order(&world, &owner, Buy) else {
            break;
        };
        let signed = world.sign_spot_fill(&world.long, &[(&order, order.open_satoshis)]);
        world.app.submit_spot_spends(&signed).await.unwrap();
        bought += order.open_satoshis;
        does(&bot, STAND, now + second).await;
    }
    let (limit, unit) = (3 * BCH / 2, BCH / 40_000);
    assert!(
        (limit - unit * 10..=limit + unit).contains(&bought),
        "{bought}"
    );
}

/// Orders in two dollars, and one that is gone: all the others go back.
#[tokio::test(flavor = "multi_thread")]
async fn what_can_go_back_goes_back() {
    let (world, api) = world(&[]).await;
    let (bot, owner) = bot_next_to(&world, &api, with_stand(BCH), &[4 * BCH; 2]);
    bot.lock().unwrap().oracles = world.app.prices.catalog.clone();
    world.next_price(40_000);
    let now = world.now() / 1_000;
    assert_eq!(does(&bot, STAND, now).await.len(), 2);
    let order = own_order(&world, &owner, Sell).unwrap();
    let fill = world.sign_spot_fill(&world.long, &[(&order, BCH / 2)]);
    world
        .chain
        .add(optn_core::tx::Transaction::decode_hex(&fill).unwrap());
    bot.lock().unwrap().config.stand = None;
    let log = does(&bot, STAND, now + 1).await;
    assert!(log[0].starts_with("take back 2 spot orders at once failed"));
    assert!(log.contains(&"took back 1 spot orders".into()), "{log:?}");
    assert_eq!(on_offer(&world), [(Sell, 40_400)]);
    // The server sees the fill, and after its rest the last one goes back as well.
    world.advance(60_000);
    world.app.refresh_spot().await;
    assert_eq!(does(&bot, STAND, now + 2).await, [""; 0]);
    let log = does(&bot, STAND, now + 601).await;
    assert_eq!(log, ["took back 1 spot orders"]);
    assert_eq!(on_offer(&world), []);
}
