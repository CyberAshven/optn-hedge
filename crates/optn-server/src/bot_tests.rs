//! The reference bot next to a server: what it keeps on offer, what it does for
//! those who take it up, and what it gives to newcomers.

use super::*;
use crate::close::MutualCloseRequest;
use crate::orderbook::OfferFilter;
use crate::testing::{taken_by, DAY};
use optn_core::draft::Draft;
use optn_core::mutual_close::plan_mutual_close;
use optn_core::offer_series::OnchainOffer;
use optn_core::types::{other_side, Contract, MutualCloseKind};
use optn_mm::coins::Gifts;
use optn_mm::direct::Desk;
use optn_mm::onchain::Board;

type Work = fn(&mut Bot, i64) -> Result<Vec<String>, String>;

const FUND: Work = |bot, now_ms| bot.handle_funding(now_ms / 1_000);
const CLOSE: Work = |bot, now_ms| bot.close_early(now_ms / 1_000);
const DEAL: Work = |bot, now_ms| bot.trade_directly(now_ms);
const POST: Work = |bot, now_ms| bot.post_offers(now_ms / 1_000);
const QUOTE: Work = |bot, now_ms| bot.refresh_quotes(now_ms);
const PREPARE: Work = |bot, now_ms| bot.prepare_coins(now_ms / 1_000);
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
