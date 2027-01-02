// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! The reference bot next to a server: what it keeps on offer, what it does for
//! those who take it up, and what it gives to newcomers.

use super::*;
use crate::close::MutualCloseRequest;
use crate::orderbook::OfferFilter;
use crate::testing::{taken_by, DAY};
use optn_core::address::p2pkh_address;
use optn_core::draft::Draft;
use optn_core::market_hedge::HedgeWish;
use optn_core::mutual_close::plan_mutual_close;
use optn_core::offer_series::OnchainOffer;
use optn_core::option::{EarlyEnd, AGE_STEP_SECONDS, EARLY_STEPS, REST_STEPS};
use optn_core::premium::USUAL_VOLATILITY;
use optn_core::tokens::dollar_token;
use optn_core::tx::Assets;
use optn_core::types::{other_side, Contract, MutualCloseKind};
use optn_mm::coins::Gifts;
use optn_mm::direct::Desk;
use optn_mm::hedges::LongSide;
use optn_mm::onchain::Board;

type Work = fn(&mut Bot, i64) -> Result<Vec<String>, String>;

const FUND: Work = |bot, now_ms| bot.handle_funding(now_ms / 1_000);
const CLOSE: Work = |bot, now_ms| bot.close_early(now_ms / 1_000);
const DEAL: Work = |bot, now_ms| bot.trade_directly(now_ms);
const POST: Work = |bot, now_ms| bot.post_offers(now_ms / 1_000);
const QUOTE: Work = |bot, now_ms| bot.refresh_quotes(now_ms);
const PREPARE: Work = |bot, now_ms| bot.prepare_coins(now_ms / 1_000);
const TAKE: Work = |bot, now_ms| {
    let oracle = bot.oracles[0].clone();
    bot.take_hedges(&oracle, now_ms / 1_000)
};
const SETTLE: Work = |bot, now_ms| {
    let oracle = bot.oracles[0].clone();
    bot.settle_options(&oracle, now_ms / 1_000)
};
const WATCH: Work = |bot, now_ms| {
    let oracle = bot.oracles[0].clone();
    bot.watch_hedges(&oracle, now_ms / 1_000)
};
const GIVE: Work = |bot, now_ms| bot.give_test_coins(now_ms / 1_000);

struct Trading {
    world: World,
    api: Api,
    bot: Arc<Mutex<Bot>>,
    owner: Trader,
}

impl Trading {
    async fn new(config: BotConfig, coins: &[i64]) -> Trading {
        let (world, api) = world(&[]).await;
        let (bot, owner) = bot_next_to(&world, &api, config, coins);
        bot.lock().unwrap().oracles = world.app.prices.catalog.clone();
        Trading {
            world,
            api,
            bot,
            owner,
        }
    }

    /// The bot does a part of its work, and says what came of it.
    async fn does(&self, work: Work) -> Vec<String> {
        let (bot, now) = (self.bot.clone(), self.world.now());
        let work = move || work(&mut bot.lock().unwrap(), now);
        tokio::task::spawn_blocking(work).await.unwrap().unwrap()
    }

    async fn is_done(&self, work: Work) {
        assert_eq!(self.does(work).await, [""; 0]);
    }

    fn change(&self, change: impl FnOnce(&mut BotConfig)) {
        change(&mut self.bot.lock().unwrap().config);
    }

    /// The ids of the offers with free terms that `side` can take.
    fn free_terms_for(&self, side: Side) -> Vec<String> {
        let filter = OfferFilter {
            taker_side: Some(side.as_str().into()),
            ..OfferFilter::default()
        };
        let offers = self.world.app.open_p2p_offers(&filter).into_iter();
        offers.map(|offer| offer.offer.id).collect()
    }

    /// A trader and the bot fund a contract. The trader goes first.
    async fn fund(&self, contract: &Contract, side: Side) {
        let world = &self.world;
        let address = &contract.contract_address;
        // Whoever only takes an offer ties up no coin of the bot.
        self.is_done(FUND).await;
        world.commit_coin(address, side, COIN).await.unwrap();
        let own = other_side(side).as_str();
        let named = self.does(FUND).await;
        assert_eq!(named, [format!("committed {own} inputs to {address}")]);
        let signed = self.does(FUND).await;
        assert_eq!(signed.len(), 1, "{signed:?}");
        let start = format!("signed {own} funding (");
        assert!(signed[0].starts_with(&start), "{signed:?}");
        let funded = world.sign_funding(address, side).await.unwrap();
        assert_eq!(funded.status, ContractStatus::Funded);
        self.is_done(FUND).await;
    }

    fn on_chain(&self) -> Vec<OnchainOffer> {
        let open = OnchainOfferStatus::Open;
        self.world.app.list_offers(Some(SERIES), open, 100)
    }
}

/// A hedge and a bet on a rise, for two hours and for a day.
fn desk() -> Desk {
    Desk {
        hours: vec![2, 24],
        collateral_bch: 0.1,
        premium_bps: 0,
        most_satoshis: COIN,
    }
}

fn with_desk(desk: Desk) -> BotConfig {
    BotConfig {
        desk: Some(desk),
        ..bot_config()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_contract_with_the_terms_of_the_bot_gets_funded() {
    let trading = Trading::new(with_desk(desk()), &[COIN / 2; 2]).await;
    let world = &trading.world;
    let made = trading.does(DEAL).await;
    assert_eq!(made.len(), 4, "{made:?}");
    assert!(all_begin_with(&made, "offers a contract of "), "{made:?}");
    trading.is_done(DEAL).await;
    for side in [Side::Short, Side::Long] {
        let offers = trading.free_terms_for(side);
        assert_eq!(offers.len(), 2);
        let taker = taken_by(world.trader(side));
        let contract = world.app.take_p2p_offer(&offers[0], taker).await.unwrap();
        trading.fund(&contract, side).await;
    }
    // New ones take the place of those that somebody took.
    assert_eq!(trading.does(DEAL).await.len(), 2);

    // One that nobody took is made anew before it ends.
    let old = trading.free_terms_for(Side::Short);
    let hours = (DAY / 4 - 1_800) * 1_000;
    let end = world.now() + hours;
    world.price_at(end / 1_000 - 5, 40_000);
    let renewed = trading.does(DEAL).await;
    assert_eq!(renewed.len(), 8, "{renewed:?}");
    let new = trading.free_terms_for(Side::Short);
    assert!(new.len() == 2 && new.iter().all(|id| !old.contains(id)));

    trading.change(|config| config.desk = None);
    assert_eq!(trading.does(DEAL).await.len(), 4);
    trading.is_done(DEAL).await;
    assert!(trading.free_terms_for(Side::Short).is_empty());
}

/// It offers only what it can pay for.
#[tokio::test(flavor = "multi_thread")]
async fn the_bot_makes_no_offer_without_coins() {
    let trading = Trading::new(with_desk(desk()), &[]).await;
    trading.is_done(DEAL).await;
    trading.world.fund(&trading.owner, COIN / 2);
    assert_eq!(trading.does(DEAL).await.len(), 4);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_bot_takes_offers_that_give_it_what_it_asks_for() {
    let config = with_desk(Desk {
        hours: Vec::new(),
        premium_bps: 10,
        ..desk()
    });
    let trading = Trading::new(config, &[COIN]).await;
    let world = &trading.world;
    let offer = |premium: f64, hours: i64| {
        let mut request = world.hedge_offer();
        request.maker_premium_bps = Some(premium);
        request.duration_in_seconds = (hours * 3_600) as f64;
        world.app.create_p2p_offer(request).unwrap().0.offer.id
    };
    offer(-9.0, 24);
    trading.is_done(DEAL).await;
    let good = offer(-10.0, 24);
    let taken = trading.does(DEAL).await;
    assert_eq!(taken, [format!("took the free-terms offer {good}")]);
    let contract = world.app.store.contracts();
    assert_eq!(contract.len(), 1);
    trading.fund(&contract[0], Side::Short).await;

    // The long side of a hedge of one BCH puts up a third of it, and a fee comes on top.
    offer(-10.0, 25);
    for (most, count) in [(33_000_000, 0), (36_000_000, 1)] {
        trading.change(|config| config.desk.as_mut().unwrap().most_satoshis = most);
        assert_eq!(trading.does(DEAL).await.len(), count, "{most}");
    }
    // Five contracts may wait for coins at a time, with the last one.
    for hours in 26..32 {
        offer(-10.0, hours);
    }
    assert_eq!(trading.does(DEAL).await.len(), 4);
    trading.is_done(DEAL).await;
    trading.is_done(FUND).await;
}

/// Terms that the bot never agreed to are the ones of whoever runs the server.
#[tokio::test(flavor = "multi_thread")]
async fn the_bot_funds_no_contract_that_it_did_not_agree_to() {
    let trading = Trading::new(with_desk(desk()), &[COIN]).await;
    let world = &trading.world;
    let offer = world.app.create_p2p_offer(world.hedge_offer()).unwrap().0;
    let contract = world
        .app
        .take_p2p_offer(&offer.offer.id, taken_by(&trading.owner))
        .await
        .unwrap();
    let address = &contract.contract_address;
    world.commit_coin(address, Side::Short, COIN).await.unwrap();
    let log = trading.does(FUND).await;
    assert_eq!(log.len(), 1, "{log:?}");
    assert!(log[0].starts_with(&format!("funding {address} failed: ")));
    let session = world.contract(address).funding_session.unwrap();
    assert!(session.long.is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_bot_keeps_an_offer_on_each_side_on_the_chain() {
    let config = BotConfig {
        board: Some(Board {
            series: vec![SERIES.into()],
            lots: 5,
        }),
        ..bot_config()
    };
    let trading = Trading::new(config, &[COIN; 3]).await;
    let world = &trading.world;
    let start = format!("offers {SERIES} ");
    let posted = trading.does(POST).await;
    assert_eq!(posted.len(), 2, "{posted:?}");
    assert!(all_begin_with(&posted, &start), "{posted:?}");
    trading.is_done(POST).await;
    let offers = trading.on_chain();
    let sides: Vec<_> = offers.iter().map(|offer| offer.terms.side).collect();
    assert!(sides.contains(&Side::Short) && sides.contains(&Side::Long));

    // The price has left the middle of their range, so new ones take their place.
    world.next_price(42_000);
    let moved = trading.does(POST).await;
    assert_eq!(moved.len(), 4, "{moved:?}");
    assert!(all_begin_with(&moved[..2], "took back "), "{moved:?}");
    assert!(all_begin_with(&moved[2..], &start), "{moved:?}");
    trading.is_done(POST).await;
    let new = trading.on_chain();
    assert_eq!(new.len(), 2);
    assert!(new
        .iter()
        .all(|new| offers.iter().all(|old| old.id != new.id)));

    trading.change(|config| config.board = None);
    let gone = trading.does(POST).await;
    assert!(gone.len() == 2 && all_begin_with(&gone, "took back "));
    trading.is_done(POST).await;
    // All coins are back, except for the miner fees of six transactions.
    let left = world.chain.balance(&trading.owner.address());
    assert!((3 * COIN - 12_000..3 * COIN).contains(&left), "{left}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_bot_makes_a_coin_for_every_quote() {
    let config = BotConfig {
        lots: 10,
        spare_coins: 1,
        ..bot_config()
    };
    let trading = Trading::new(config, &[2 * COIN]).await;
    let coins = || {
        let own = trading.world.chain.utxos(&trading.owner.script());
        own.unwrap().len()
    };
    // Two quotes and one in reserve, and what is left over.
    let made = trading.does(PREPARE).await;
    assert!(made.len() == 1 && made[0].starts_with("made 3 coin(s) of "));
    assert_eq!(coins(), 4);
    let quoted = trading.does(QUOTE).await;
    assert!(quoted.len() == 2 && all_begin_with(&quoted, "quoted "));
    trading.is_done(PREPARE).await;
    assert_eq!(trading.world.app.store.orders().len(), 2);

    // Small coins become one that is large enough.
    let trading = Trading::new(
        BotConfig {
            lots: 10,
            spare_coins: 1,
            ..bot_config()
        },
        &[COIN / 20; 30],
    )
    .await;
    let short = trading.does(QUOTE).await;
    assert!(all_begin_with(&short, "no free coin of "), "{short:?}");
    let made = trading.does(PREPARE).await;
    assert_eq!(made.len(), 1, "{made:?}");
    let quoted = trading.does(QUOTE).await;
    assert!(all_begin_with(&quoted, "quoted "), "{quoted:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_newcomer_gets_test_coins_from_the_bot() {
    let gifts = Gifts {
        satoshis: 5_000_001,
        daily_satoshis: 15_000_002,
    };
    let config = BotConfig {
        gifts: Some(gifts),
        ..bot_config()
    };
    let trading = Trading::new(config, &[COIN]).await;
    let (world, api) = (&trading.world, &trading.api);
    let ask = async |trader: &Trader| {
        let address = json!({"address": trader.address()});
        api.post("/api/v1/test-coins", address).await
    };
    assert_eq!(ask(&world.short).await.status, 400);
    trading.is_done(GIVE).await;
    for trader in [&world.short, &world.long] {
        let waiting = json!({"gift": {"address": trader.address(), "satoshis": null}});
        assert_eq!(ask(trader).await.json(), waiting);
    }
    let gave = trading.does(GIVE).await;
    assert_eq!(gave, ["gave test coins to 2 address(es): 10000002 sats"]);
    trading.is_done(GIVE).await;
    let gift = &ask(&world.short).await.json()["gift"];
    let coins = world.chain.utxos(&world.short.script()).unwrap();
    // Each order needs a coin of its own.
    let satoshis: Vec<i64> = coins.iter().map(|coin| coin.satoshis).collect();
    assert_eq!(satoshis, [1_250_001, 1_250_000, 1_250_000, 1_250_000]);
    assert_eq!(gift["txid"], coins[0].txid);
    assert_eq!(gift["satoshis"], "5000001");

    // Nothing is left for today. It does not ask any more, so the server says so.
    assert_eq!(ask(&world.third).await.status, 200);
    trading.is_done(GIVE).await;
    world.advance(60_001);
    trading.is_done(GIVE).await;
    let late = Trader::new(44);
    assert_eq!(ask(&late).await.status, 400);
    // The day after, whoever still waits comes first.
    world.advance(DAY * 1_000);
    let one = ["gave test coins to 1 address(es): 5000001 sats"];
    assert_eq!(trading.does(GIVE).await, one);
    let coins = world.chain.balance(&world.third.address());
    assert_eq!(coins, 5_000_001);
    assert_eq!(ask(&late).await.status, 200);
    assert_eq!(trading.does(GIVE).await, one);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_signed_transaction_goes_on_to_the_network() {
    let trading = Trading::new(bot_config(), &[]).await;
    let (world, api) = (&trading.world, &trading.api);
    world.fund(&world.short, COIN);
    let outputs = [(COIN / 4, world.long.script())];
    let wallet = world.wallet(&world.short);
    let draft = Draft::payment(&[], &outputs, &wallet, &world.short.script()).unwrap();
    let signed = json!({"signedTransactionHex": world.short.sign_draft(draft)});
    let path = "/api/v1/chain/transactions";
    let sent = api.post(path, signed).await;
    assert_eq!(sent.status, 200, "{}", sent.body);
    let coins = world.chain.utxos(&world.long.script()).unwrap();
    assert_eq!((coins.len(), coins[0].satoshis), (1, COIN / 4));
    assert_eq!(sent.json()["txid"], coins[0].txid);

    let unsigned = spending(&coins[0].txid, 0).encode_hex();
    for refused in ["00", &unsigned] {
        let refused = json!({"signedTransactionHex": refused});
        assert_eq!(api.post(path, refused).await.status, 400);
    }
}

/// A wallet has to know which of its coins are promised already.
#[tokio::test]
async fn coins_behind_an_order_or_a_contract_are_marked() {
    let (world, api) = world(&[]).await;
    let in_use = async |trader: &Trader| {
        let wallet = json!({"addresses": [trader.address()]});
        let coins = api.post("/api/v1/chain/utxos", wallet).await.json();
        let coins = coins["utxos"].as_array().unwrap().clone();
        let coins = coins.into_iter().map(|coin| {
            let id = format!("{}:{}", coin["txid"].as_str().unwrap(), coin["vout"]);
            (id, coin["inUse"].as_bool().unwrap())
        });
        coins.collect::<HashMap<_, _>>()
    };
    let free = world.fund(&world.short, COIN);
    assert_eq!(
        in_use(&world.short).await,
        HashMap::from([(free.clone(), false)])
    );

    let order = world.place(Side::Short, 10, 15).await;
    let promised = order.funding_outpoints[0].clone();
    let both = HashMap::from([(free.clone(), false), (promised, true)]);
    assert_eq!(in_use(&world.short).await, both);
    // The same after a match, before the trader names the coin once more.
    world.place(Side::Long, 10, 15).await;
    world.next_price(40_000);
    let batch = world.app.run_batch(SERIES).await.unwrap().unwrap();
    assert_eq!(batch.result.matched_lots, 10);
    assert_eq!(in_use(&world.short).await, both);
    // Without a contract nobody waits for it any more.
    world.advance(601_000);
    world.app.expire_funding().await;
    assert!(!in_use(&world.short).await.values().any(|in_use| *in_use));

    world.price_at(world.now() / 1_000, 40_000);
    let contract = world.new_contract(WEEK).await;
    let address = &contract.contract_address;
    let session = world.commit_coin(address, Side::Long, COIN).await.unwrap();
    let named = session.funding_session.unwrap().long.unwrap().inputs[0].outpoint();
    assert_eq!(in_use(&world.long).await.get(&named), Some(&true));
}

#[tokio::test(flavor = "multi_thread")]
async fn several_people_can_take_one_quote() {
    let config = BotConfig {
        lots: 6,
        ..bot_config()
    };
    // One coin for each quote, and one for each contract that the first quote has none for.
    let trading = Trading::new(config, &[COIN; 4]).await;
    let world = &trading.world;
    assert_eq!(trading.does(QUOTE).await.len(), 2);
    for lots in [1, 2, 3] {
        world.place(Side::Short, lots, 25).await;
    }
    world.next_price(40_000);
    let batch = world.app.run_batch(SERIES).await.unwrap().unwrap();
    assert_eq!(batch.contract_addresses.len(), 3);
    for address in &batch.contract_addresses {
        world.commit_coin(address, Side::Short, COIN).await.unwrap();
    }
    for done in ["committed long inputs to ", "signed long funding ("] {
        let log = trading.does(FUND).await;
        assert_eq!(log.len(), 3, "{log:?}");
        assert!(all_begin_with(&log, done), "{log:?}");
    }
    for address in &batch.contract_addresses {
        let funded = world.sign_funding(address, Side::Short).await.unwrap();
        assert_eq!(funded.status, ContractStatus::Funded);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_contract_ends_early_when_that_is_fair() {
    let config = BotConfig {
        early_close_bps: Some(50),
        ..with_desk(desk())
    };
    let trading = Trading::new(config, &[COIN / 2; 2]).await;
    let world = &trading.world;
    trading.does(DEAL).await;
    let offers = trading.free_terms_for(Side::Short);
    let taker = taken_by(&world.short);
    let contract = world.app.take_p2p_offer(&offers[0], taker).await.unwrap();
    trading.fund(&contract, Side::Short).await;
    let address = &contract.contract_address;
    let contract = world.contract(address);
    trading.is_done(CLOSE).await;

    let propose = async |price: i64| {
        let kind = MutualCloseKind::EarlyMaturation;
        let plan = plan_mutual_close(&contract, kind, Some(price)).unwrap();
        let request = MutualCloseRequest {
            side: Side::Short,
            kind: Some(kind),
            settlement_price: Some(price),
            signature_hex: Some(hex::encode(plan.sign(&world.short.key).unwrap())),
            signed_transaction_hex: None,
        };
        world.app.submit_close(address, request).await.unwrap();
        plan.payouts
    };
    // The bot is on the side that gains when BCH rises, and this would take some of that away.
    let offered = propose(39_000).await.long;
    let refused = trading.does(CLOSE).await;
    let reason = format!("did not close {address} early: it pays {offered} sats, and ");
    assert!(refused[0].starts_with(&reason), "{refused:?}");
    // It says so once and leaves the proposal alone for a minute.
    trading.is_done(CLOSE).await;
    world.advance(1_000);
    let agreed = propose(40_000).await;
    trading.change(|config| config.early_close_bps = None);
    trading.is_done(CLOSE).await;
    trading.change(|config| config.early_close_bps = Some(0));
    let done = format!("closed {address} early for {} sats", agreed.long);
    assert_eq!(trading.does(CLOSE).await, [done]);
    assert_eq!(world.contract(address).status, ContractStatus::Settled);
    trading.is_done(CLOSE).await;
}

/// A hedge of two BCH for a week that the market settles, at the usual premium.
async fn offer_hedge(world: &World, writer: &Trader) -> OptionRecord {
    offer_hedge_watched_by(world, writer, None).await
}

/// The same, and with somebody who watches it, it can end early.
async fn offer_hedge_watched_by(
    world: &World,
    writer: &Trader,
    watcher: Option<&Trader>,
) -> OptionRecord {
    let mut terms = world.option_terms(OptionKind::Call);
    let wish = HedgeWish {
        satoshis: COIN,
        price: 40_000,
        fall_percent: 25,
        seconds: terms.expiry - world.now() / 1_000,
        premium_bps: None,
        ends_early: watcher.is_some(),
    };
    let hedge = wish.preview().unwrap().hedge;
    terms.early = hedge.early.map(|early| EarlyEnd {
        tokens: early.dollars,
        watch_pubkey: watcher.map(Trader::public_key),
        running: 0,
    });
    let collateral = Assets {
        satoshis: hedge.collateral,
        token: None,
    };
    terms.writer_pubkey = writer.public_key();
    terms.premium_satoshis = hedge.long_pays;
    terms.strike = dollars(hedge.dollars);
    terms.fee = world.app.option_fee(&terms, &collateral).unwrap();
    world.fund(writer, 2 * COIN);
    let draft = build_offers(&terms, &collateral, 1, &[], &world.wallet(writer));
    let offer = SubmitOfferRequest {
        transaction_hex: Some(writer.sign_draft(draft.unwrap())),
        txid: None,
    };
    world.app.submit_options(offer).await.unwrap().remove(0)
}

fn with_long_side(most_satoshis: i64) -> BotConfig {
    let long_side = LongSide {
        most_satoshis,
        margin_bps: 10,
        volatility: USUAL_VOLATILITY,
    };
    BotConfig {
        long_side: Some(long_side),
        ..bot_config()
    }
}

fn taken(hedge: &OptionRecord) -> String {
    let cost = hedge.terms.cost();
    format!("took the other side of hedge {} for {cost} sats", hedge.id)
}

#[tokio::test(flavor = "multi_thread")]
async fn the_bot_takes_the_other_side_of_a_hedge_that_is_worth_it() {
    let trading = Trading::new(with_long_side(COIN), &[2 * COIN]).await;
    let world = &trading.world;
    // An ordinary option is none, and a hedge of its own has nobody on the other side.
    world.offer_options(OptionKind::Call, 1).await;
    offer_hedge(world, &trading.owner).await;
    trading.is_done(TAKE).await;

    let first = offer_hedge(world, &world.short).await;
    world.next_price(39_000);
    trading.is_done(TAKE).await;
    world.next_price(40_000);
    trading.change(|config| config.long_side = None);
    trading.is_done(TAKE).await;
    let cost = first.terms.cost();
    assert!(cost > first.terms.premium_satoshis);
    trading.change(|config| *config = with_long_side(cost - 1));
    trading.is_done(TAKE).await;
    trading.change(|config| *config = with_long_side(cost));
    assert_eq!(trading.does(TAKE).await, [taken(&first)]);
    let bought = world.app.store.option(&first.id).unwrap().option.clone();
    assert_eq!(bought.holder_pubkey, Some(trading.owner.public_key()));

    // What it has paid for others counts, as long as they run.
    let second = offer_hedge(world, &world.short).await;
    let both = cost + second.terms.cost();
    trading.change(|config| *config = with_long_side(both - 1));
    trading.is_done(TAKE).await;
    trading.change(|config| *config = with_long_side(both));
    assert_eq!(trading.does(TAKE).await, [taken(&second)]);
    trading.is_done(TAKE).await;
}

/// The network's clock goes on by so many steps, and BCH costs this much then.
fn after_steps(world: &World, steps: i64, price: i64) {
    let time = {
        let mut ledger = world.chain.ledger();
        ledger.tip.median_time_past += steps * AGE_STEP_SECONDS;
        ledger.tip.median_time_past
    };
    world.price_at(time.max(world.now() / 1_000), price);
}

/// The bot buys the other side of a hedge, sees that it has to end, and ends it: once
/// nobody else is there, and once with a hedge that somebody else has bought.
#[tokio::test(flavor = "multi_thread")]
async fn the_bot_ends_a_hedge_before_its_bch_run_short() {
    for is_own in [true, false] {
        let trading = Trading::new(with_long_side(COIN), &[2 * COIN]).await;
        trading.change(|config| config.settle_margin_bps = Some(50));
        let world = &trading.world;
        let offered = offer_hedge_watched_by(world, &world.short, Some(&trading.owner)).await;
        if is_own {
            assert_eq!(trading.does(TAKE).await, [taken(&offered)]);
        } else {
            let signed = world.sign_option_take(&world.long, std::slice::from_ref(&offered));
            world.app.submit_option_spends(&signed).await.unwrap();
        }
        let id = &offered.id;
        let now = || world.app.store.option(id).unwrap().option.clone();
        let in_a_block = async || {
            world.chain.confirm_now(&now().coin.txid);
            world.advance(60_000);
            world.app.refresh_options().await;
            assert!(now().aged_from.is_some());
        };
        // 2.66666667 BCH for 800 dollars: it is time when they are worth 864 at most, which
        // the last of their satoshis is above at 324.
        after_steps(world, 0, 32_399);
        trading.is_done(WATCH).await;
        in_a_block().await;
        let aged_from = now().aged_from.unwrap();
        let rest_end = aged_from + REST_STEPS * AGE_STEP_SECONDS;
        world.chain.ledger().tip.median_time_past = rest_end - 1;
        world.price_at((rest_end - 1).max(world.now() / 1_000), 32_399);
        trading.is_done(WATCH).await;
        world.chain.ledger().tip.median_time_past = rest_end;
        world.price_at(rest_end.max(world.now() / 1_000), 32_400);
        trading.is_done(WATCH).await;
        after_steps(world, 0, 32_399);
        let started = format!("started the early auction of hedge {id}");
        assert_eq!(trading.does(WATCH).await, [&*started]);
        trading.is_done(WATCH).await;
        let running = now();
        assert_eq!(running.terms.auction(), Some(dollars(79_200)));
        let all = running.coin.assets.satoshis;
        assert_eq!(all, 266_666_667);

        world.fund_dollars(&trading.owner, 79_200);
        if is_own {
            // The bot does not wait until it has to share with whoever comes first.
            // 792 dollars cost 244451990 sats at 323.99. The miners get 1462, and 1000 go to
            // the writer under the dollars.
            let gained = all - 244_451_990 - 2_462;
            let settled = format!("settled {id}, its own right, {gained} sats beyond the strike");
            assert_eq!(trading.does(SETTLE).await, [settled]);
            assert_eq!(now().payout.unwrap().satoshis, all);
        } else {
            // 792 dollars and the margin leave 0.2099 BCH, a part of 0.0787. After 44 steps
            // the share is a part of 0.0817, and after 45 one of 0.0748.
            trading.is_done(SETTLE).await;
            in_a_block().await;
            for _ in 0..44 {
                after_steps(world, 1, 32_399);
                trading.is_done(SETTLE).await;
            }
            after_steps(world, 1, 32_399);
            let settled = trading.does(SETTLE).await;
            assert!(
                settled[0].starts_with(&format!("settled {id}, the holder got 209")),
                "{settled:?}"
            );
        }
        let over = now();
        assert_eq!(over.status, OptionStatus::Settled);
        assert_eq!(over.early_strike, Some(dollars(79_200)));
        trading.is_done(SETTLE).await;
    }
}

/// When the BCH are not worth the dollars any more, the bot keeps its dollars. And what it does
/// not have to pay itself, the orders of others can pay.
#[tokio::test(flavor = "multi_thread")]
async fn the_bot_uses_its_own_right_only_when_that_is_worth_it() {
    let trading = Trading::new(with_long_side(COIN), &[2 * COIN]).await;
    trading.change(|config| config.settle_margin_bps = Some(50));
    let world = &trading.world;
    let hedge = offer_hedge(world, &world.short).await;
    assert_eq!(trading.does(TAKE).await, [taken(&hedge)]);
    world.fund_dollars(&trading.owner, 80_000);
    let end = hedge.terms.expiry;
    let at = |seconds: i64, price: i64| {
        world.chain.ledger().tip.median_time_past = end + seconds;
        world.price_at((end + seconds).max(world.now() / 1_000), price);
    };
    // 2.66666667 BCH cost 800 dollars at 300.00, and the bot pays about 2,000 sats besides.
    at(0, 40_000);
    trading.is_done(SETTLE).await;
    at(1, 30_000);
    trading.is_done(SETTLE).await;
    at(1, 30_001);
    let (id, all) = (&hedge.id, hedge.coin.assets.satoshis);
    // 800 dollars cost 266657779 sats at 300.01. The miners get 1085 here.
    let gained = all - 266_657_779 - 2_085;
    let settled = format!("settled {id}, its own right, {gained} sats beyond the strike");
    assert_eq!(trading.does(SETTLE).await, [settled]);
    let over = world.app.store.option(id).unwrap().option.clone();
    assert_eq!(over.payout.unwrap().satoshis, all);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_bot_starts_no_auction_for_bch_that_nobody_would_take() {
    let trading = Trading::new(with_long_side(COIN), &[COIN]).await;
    trading.change(|config| config.settle_margin_bps = Some(50));
    let world = &trading.world;
    let offered = offer_hedge_watched_by(world, &world.short, Some(&trading.owner)).await;
    let signed = world.sign_option_take(&world.long, std::slice::from_ref(&offered));
    let bought = world.app.submit_option_spends(&signed).await.unwrap();
    world.chain.confirm_now(&bought[0].coin.txid);
    world.advance(60_000);
    world.app.refresh_options().await;
    // 102% of 792 dollars for 2.66666667 BCH are 302.94.
    after_steps(world, REST_STEPS, 30_293);
    trading.is_done(WATCH).await;
    after_steps(world, 0, 30_294);
    // A refusal is said once, and the bot tries again ten minutes later.
    world.chain.ledger().refusal = Some("not today".into());
    let refused = trading.does(WATCH).await;
    assert!(refused[0].ends_with("not today"), "{refused:?}");
    world.chain.ledger().refusal = None;
    trading.is_done(WATCH).await;
    world.advance(600_000);
    after_steps(world, 0, 30_294);
    let started = format!("started the early auction of hedge {}", offered.id);
    assert_eq!(trading.does(WATCH).await, [&*started]);
    // Nobody takes part, and the server brings it back.
    let running = world.app.store.option(&offered.id).unwrap().option.clone();
    world.chain.confirm_now(&running.coin.txid);
    world.advance(60_000);
    world.app.refresh_options().await;
    after_steps(world, EARLY_STEPS, 20_000);
    trading.is_done(SETTLE).await;
    assert_eq!(world.app.rest_failed_auctions().await, Ok(1));
}

/// After the end anybody can settle the hedge for all of its dollars. An auction that is still on
/// then would give the BCH away.
#[tokio::test(flavor = "multi_thread")]
async fn the_bot_starts_no_auction_that_would_go_on_after_the_end() {
    for (late, starts) in [(1, false), (0, true)] {
        let trading = Trading::new(bot_config(), &[COIN]).await;
        let world = &trading.world;
        let offered = offer_hedge_watched_by(world, &world.short, Some(&trading.owner)).await;
        let signed = world.sign_option_take(&world.long, std::slice::from_ref(&offered));
        let bought = world.app.submit_option_spends(&signed).await.unwrap();
        world.chain.confirm_now(&bought[0].coin.txid);
        world.advance(60_000);
        world.app.refresh_options().await;
        // The clock of the bot is five seconds ahead of the network's here.
        let last = offered.terms.last_start() - 5 + late;
        world.chain.ledger().tip.median_time_past = last;
        world.price_at(last, 32_000);
        let log = trading.does(WATCH).await;
        assert_eq!(log.len(), usize::from(starts), "{log:?}");
        assert!(
            log.iter().all(|line| line.starts_with("started ")),
            "{log:?}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_bot_leaves_a_hedge_alone_that_it_cannot_pay_for() {
    let trading = Trading::new(with_long_side(COIN), &[COIN / 10]).await;
    let world = &trading.world;
    let hedge = offer_hedge(world, &world.short).await;
    let refused = trading.does(TAKE).await;
    let reason = format!("take the other side of hedge {} failed: ", hedge.id);
    assert!(refused[0].starts_with(&reason), "{refused:?}");
    world.fund(&trading.owner, COIN);
    trading.is_done(TAKE).await;
    // Ten minutes, and it tries again.
    for _ in 0..11 {
        world.next_price(40_000);
    }
    assert_eq!(trading.does(TAKE).await, [taken(&hedge)]);
}

/// Real dollars do not come from a faucet: what its own rights cost is not there for others.
#[tokio::test(flavor = "multi_thread")]
async fn on_mainnet_the_bot_saves_its_dollars_for_the_rights_it_has_bought() {
    let fees = [0x11, 0x22].map(|byte| p2pkh_address(Network::Mainnet.prefix(), &[byte; 20]));
    let (world, api) = world(&[
        ("BCH_NETWORK", "mainnet"),
        ("OPTION_DOLLAR", "MUSD,PUSD"),
        ("OPTN_HEDGE_FEE_RECIPIENT_1", &fees[0]),
        ("OPTN_HEDGE_FEE_RECIPIENT_2", &fees[1]),
    ])
    .await;
    let pusd = dollar_token(Network::Mainnet, "PUSD").unwrap();
    let real = |amount| {
        let mut assets = dollars(amount);
        assets.token.as_mut().unwrap().category = pusd.category.into();
        assets
    };
    let config = BotConfig {
        network: Network::Mainnet,
        settle_margin_bps: Some(50),
        ..bot_config()
    };
    let (bot, owner) = bot_next_to(&world, &api, config, &[COIN; 2]);
    let give = |amount| {
        let coin = TxOutput::holding(&real(amount), &owner.script()).unwrap();
        world.chain.add(payment_of(vec![coin]));
    };

    // The bot and somebody else may each buy one BCH for 600 dollars, the bot a day longer.
    let end = world.option_terms(OptionKind::Call).expiry;
    let mut rights = Vec::new();
    for (holder, expiry) in [(&owner, end + DAY), (&world.long, end)] {
        let held = option_collateral(OptionKind::Call);
        let mut terms = world.option_terms(OptionKind::Call);
        (terms.strike, terms.expiry, terms.fee) = (real(60_000), expiry, None);
        terms.fee = world.app.option_fee(&terms, &held).unwrap();
        let offer = SubmitOfferRequest {
            transaction_hex: Some(world.sign_options(&terms, &held, 1)),
            txid: None,
        };
        let offered = world.app.submit_options(offer).await.unwrap();
        let signed = world.sign_option_take(holder, &offered);
        rights.extend(world.app.submit_option_spends(&signed).await.unwrap());
    }

    let time = end + SETTLE_SECONDS * 7 / 10;
    world.chain.ledger().tip.median_time_past = time + 1;
    let round = |seconds: i64, work: Work| {
        world.price_at(time + seconds, 75_000);
        let bot = bot.clone();
        bot.lock().unwrap().oracles = world.app.prices.catalog.clone();
        let work = move || work(&mut bot.lock().unwrap(), (time + seconds) * 1_000);
        async { tokio::task::spawn_blocking(work).await.unwrap().unwrap() }
    };
    let settle: Work = |bot, now_ms| {
        let oracle = bot.oracles[0].clone();
        bot.settle_options(&oracle, now_ms / 1_000)
    };
    let write: Work = |bot, now_ms| {
        let oracle = bot.oracles[0].clone();
        bot.write_options(&oracle, now_ms / 1_000)
    };

    give(119_999);
    let other = &rights[1].id;
    let missing = |needed: i64, held: i64| {
        format!("failed: it takes {needed} units of the dollar token, and the bot has {held}")
    };
    let log = round(0, settle).await;
    assert_eq!(
        log,
        [format!("settle {other} {}", missing(120_000, 119_999))]
    );
    give(1);
    let log = round(660, settle).await;
    assert!(log[0].starts_with(&format!("settled {other}, ")), "{log:?}");

    // What is left is for its own right, and not for rights to sell that it writes.
    let write_in = |dollar| {
        let shelf = small_shelf();
        bot.lock().unwrap().config.shelf = Some(Shelf { dollar, ..shelf });
    };
    let puts = |log: Vec<String>| -> Vec<String> {
        let puts = log
            .into_iter()
            .filter(|line| line.contains("options to sell"));
        puts.collect()
    };
    // Nobody has told the bot which dollar, so it takes the first one of the server. It has none of those.
    write_in(None);
    let refused = puts(round(720, write).await);
    assert!(refused[0].contains(" units of MUSD until "), "{refused:?}");
    assert!(refused[0].ends_with(", and the bot has 0"), "{refused:?}");
    // In a dollar that the server does not take it writes nothing. The rights to buy from the round before go back.
    write_in(dollar_token(Network::Chipnet, "TEST-USD"));
    let log = round(780, write).await;
    assert_eq!(log.len(), 1, "{log:?}");
    assert!(log[0].starts_with("took back 2 options"), "{log:?}");
    write_in(Some(pusd));
    let each = 760;
    let refused = puts(round(840, write).await);
    let reason = missing(60_000 + 2 * each, 60_000);
    assert!(refused[0].ends_with(&reason), "{refused:?}");
    give(2 * each);
    let written = puts(round(900, write).await);
    assert!(
        written[0].starts_with("wrote 2 options to sell"),
        "{written:?}"
    );
    // Its own right needs only its own 60,000 units, not reserved a second time.
    let own = &rights[0].id;
    let own_time = end + DAY + 1;
    world.chain.ledger().tip.median_time_past = own_time;
    world.price_at(own_time, 75_000);
    let own_log = {
        let bot = bot.clone();
        bot.lock().unwrap().oracles = world.app.prices.catalog.clone();
        let work = move || {
            let mut bot = bot.lock().unwrap();
            let oracle = bot.oracles[0].clone();
            bot.settle_options(&oracle, own_time)
        };
        tokio::task::spawn_blocking(work).await.unwrap().unwrap()
    };
    assert!(
        own_log
            .iter()
            .any(|line| line.starts_with(&format!("settled {own}, its own right"))),
        "{own_log:?}"
    );
}

/// The bot still settles its own right after the auction closes and before it is brought back.
#[tokio::test(flavor = "multi_thread")]
async fn the_bot_uses_its_own_right_after_the_auction_closes() {
    for late in [EARLY_STEPS - 1, EARLY_STEPS] {
        let trading = Trading::new(with_long_side(COIN), &[2 * COIN]).await;
        trading.change(|config| config.settle_margin_bps = Some(50));
        let world = &trading.world;
        let offered = offer_hedge_watched_by(world, &world.short, Some(&world.third)).await;
        assert_eq!(trading.does(TAKE).await, [taken(&offered)]);
        let now = || world.app.store.option(&offered.id).unwrap().option.clone();
        let in_a_block = async || {
            world.chain.confirm_now(&now().coin.txid);
            world.advance(60_000);
            world.app.refresh_options().await;
        };
        in_a_block().await;
        after_steps(world, REST_STEPS, 40_000);
        let held = now();
        world.fund(&world.short, 10_000);
        let me = world.short.public_key();
        let holder = held.holder_pubkey.clone().unwrap();
        let wallet = world.wallet(&world.short);
        let draft =
            optn_core::option::build_start(&held.terms, &holder, &held.coin, 79_200, &me, &wallet);
        let signed = world.short.sign_draft(draft.unwrap());
        world.app.submit_option_spends(&signed).await.unwrap();
        in_a_block().await;
        world.fund_dollars(&trading.owner, 79_200);
        after_steps(world, late, 40_000);
        let log = trading.does(SETTLE).await;
        let over = now();
        assert_eq!(over.status, OptionStatus::Settled, "age {late}: {log:?}");
        assert_eq!(over.payout.unwrap().satoshis, over.coin.assets.satoshis);
    }
}

/// When the bot holds the long side with no dollars and a spot order pays the strike, it uses
/// its own right at once without waiting for its share to fall.
#[tokio::test(flavor = "multi_thread")]
async fn the_bot_uses_its_own_right_through_the_market_at_once() {
    let trading = Trading::new(with_long_side(COIN), &[2 * COIN]).await;
    trading.change(|config| {
        config.settle_margin_bps = Some(50);
        config.market = optn_mm::solver::Market {
            pool_owners: vec![],
            least_satoshis: 1_000,
        };
    });
    let world = &trading.world;
    let offered = offer_hedge_watched_by(world, &world.short, Some(&trading.owner)).await;
    assert_eq!(trading.does(TAKE).await, [taken(&offered)]);
    let now = || world.app.store.option(&offered.id).unwrap().option.clone();
    let in_a_block = async || {
        world.chain.confirm_now(&now().coin.txid);
        world.advance(60_000);
        world.app.refresh_options().await;
    };
    in_a_block().await;
    after_steps(world, REST_STEPS, 32_399);
    assert_eq!(trading.does(WATCH).await.len(), 1);
    in_a_block().await;
    let mut terms = world.spot_terms(optn_core::spot::SpotSide::Buy);
    (terms.price, terms.end) = (32_300, terms.end + 30 * 86_400);
    world.place_spot(&terms, 5 * COIN).await;
    let log = trading
        .does(|bot, now_ms| bot.settle_through_market(now_ms / 1_000))
        .await;
    assert_eq!(now().status, OptionStatus::Exercised, "{log:?}");
}
