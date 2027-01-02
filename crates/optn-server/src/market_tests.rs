// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

use super::*;
use crate::offers::SubmitOfferRequest;
use crate::records::OptionRecord;
use crate::testing::{
    dollars, on_mainnet, option_collateral, payment_of, Trader, World, DAY, SERIES,
};
use optn_core::option::OptionTerms;
use optn_core::spot::{SpotSide, SpotTerms};
use optn_core::tokens::dollar_token;
use optn_core::tx::{Assets, TxOutput};
use serde_json::json;

const MINUTE: i64 = 60_000;
const BCH: i64 = 100_000_000;

/// The seven days contract, which every order in these tests is for.
fn hedge(world: &World) -> HedgeMarket {
    let mut hedges = world.app.market().hedges;
    let position = hedges.iter().position(|hedge| hedge.series_id == SERIES);
    hedges.swap_remove(position.unwrap())
}

fn option_day(world: &World) -> OptionMarket {
    let mut options = world.app.market().options;
    assert_eq!(options.len(), 1);
    options.remove(0)
}

/// Price, satoshis and place of a quote.
fn hedge_quote(quote: &Option<Quote<HedgeOffer>>) -> (f64, i64, Place) {
    let quote = quote.as_ref().unwrap();
    (quote.price, quote.satoshis, quote.offer.place)
}

fn option_quote(quote: &Option<Quote<OptionOffer>>) -> (f64, i64) {
    let quote = quote.as_ref().unwrap();
    (quote.price, quote.satoshis)
}

async fn post(world: &World, trader: &Trader, side: Side, lots: i64, limit: i64) {
    let request = world.offer_request(trader, side, lots, limit);
    world.post_offer(trader, request).await;
}

/// A put with other satoshis and another premium, at 800 dollars for one BCH.
async fn offer_small(world: &World, satoshis: i64, premium_satoshis: i64) -> OptionRecord {
    let mut terms = world.option_terms(OptionKind::Put);
    terms.strike.satoshis = satoshis;
    terms.premium_satoshis = premium_satoshis;
    let collateral = Assets {
        satoshis: 2_000,
        ..dollars(satoshis * 80_000 / BCH)
    };
    terms.fee = world.app.option_fee(&terms, &collateral).unwrap();
    offer_on(world, &terms, &collateral).await
}

async fn buy(world: &World, option: OptionRecord) {
    let signed = world.sign_option_take(&world.long, &[option]);
    world.app.submit_option_spends(&signed).await.unwrap();
}

async fn offer_on(world: &World, terms: &OptionTerms, collateral: &Assets) -> OptionRecord {
    let request = SubmitOfferRequest {
        transaction_hex: Some(world.sign_options(terms, collateral, 1)),
        txid: None,
    };
    world.app.submit_options(request).await.unwrap().remove(0)
}

#[test]
fn an_empty_book_has_no_prices() {
    let world = World::new(&[]);
    let market = world.app.market();
    let days: Vec<u32> = market.hedges.iter().map(|hedge| hedge.days).collect();
    assert_eq!(days, [1, 7, 30, 90]);
    for hedge in market.hedges {
        assert_eq!((hedge.paused, hedge.last), (None, None));
        let Book { sell, buy, .. } = hedge.book;
        assert!(sell.is_none() && buy.is_none());
    }
    assert!(market.options.is_empty());
    assert_eq!(market.oracle.unwrap().price, 400.0);
    assert_eq!(market.chainlink, None);
}

#[tokio::test]
async fn the_premium_in_the_book_makes_the_price_of_a_hedge() {
    let world = World::new(&[]);
    world.place(Side::Short, 5, 20).await;
    assert!(hedge(&world).book.sell.is_none());
    assert_eq!(
        (hedge(&world).book.spread, hedge(&world).book.middle),
        (None, None)
    );

    // One order to sell a lot dearer, which is not the best, and the best one.
    let another = world.order(&world.third, Side::Long, 3, 60);
    world.app.submit_order(another).await.unwrap();
    world.place(Side::Long, 3, 45).await;
    let book = hedge(&world).book;
    assert_eq!(hedge_quote(&book.sell), (398.2, 7_500_000, Place::Auction));
    assert_eq!(hedge_quote(&book.buy), (399.21, 12_500_000, Place::Auction));
    assert_eq!((book.spread, book.middle), (Some(1.01), Some(398.705)));
    // The orders are for one series only.
    let market = world.app.market();
    let with_prices = market.hedges.iter().filter(|h| h.book.sell.is_some());
    assert_eq!(with_prices.count(), 1);
}

#[tokio::test]
async fn an_offer_on_the_chain_counts_while_it_can_be_taken() {
    let world = World::new(&[]);
    world.place(Side::Long, 3, 45).await;
    post(&world, &world.third, Side::Long, 2, 45).await;
    // At the same price both count, and the one that needs no waiting is named.
    let sell = |world: &World| hedge_quote(&hedge(world).book.sell);
    assert_eq!(sell(&world), (398.2, 12_500_000, Place::Offers));
    // Its owner allows a start price up to 3% away.
    // Each offer is rounded down to whole satoshis by itself.
    world.next_price(41_200);
    assert_eq!(sell(&world), (410.15, 12_135_921, Place::Offers));
    world.next_price(41_201);
    assert_eq!(sell(&world), (410.16, 7_281_376, Place::Auction));
}

#[tokio::test]
async fn a_hedge_that_cannot_start_has_no_price() {
    let world = World::new(&[("CHAINLINK_BSC_RPC_URLS", "https://node")]);
    world.place(Side::Long, 3, 45).await;
    let paused = |world: &World| {
        let hedge = hedge(world);
        assert_eq!(hedge.paused.is_none(), hedge.book.sell.is_some());
        hedge.paused
    };
    assert!(paused(&world).unwrap().contains("Chainlink"));
    world.chainlink_reports(500).await;
    assert!(paused(&world).unwrap().contains("Chainlink"));
    world.chainlink_reports(400).await;
    assert_eq!(paused(&world), None);
    assert_eq!(world.app.market().chainlink.unwrap().price, 400.0);
    // The oracle signs once a minute, and its price counts for two.
    world.advance(90_000);
    assert_eq!(paused(&world), None);
    world.advance(1_000);
    assert!(paused(&world).unwrap().contains("121s old"));
}

#[tokio::test]
async fn a_round_leaves_its_premium_behind() {
    let world = World::new(&[]);
    world.place(Side::Short, 5, 20).await;
    world.place(Side::Long, 5, 10).await;
    let price = world.next_price(40_000);
    world.app.run_batch(SERIES).await.unwrap().unwrap();
    let last = hedge(&world).last.unwrap();
    assert!((10..=20).contains(&last.premium_bps));
    assert_eq!(last.at_ms, world.now());
    assert!(price.message.timestamp * 1_000 <= last.at_ms);
    assert!(hedge(&world).book.sell.is_none());
}

#[tokio::test]
async fn options_alone_say_what_bch_costs_on_a_day() {
    let world = World::new(&[]);
    world.offer_options(OptionKind::Put, 2).await;
    let day = option_day(&world);
    // 400 dollars for one BCH, the premium of 0.0015 and the fee, which is a tenth of that.
    assert_eq!(option_quote(&day.book.sell), (399.34, 2 * BCH));
    assert!(day.book.buy.is_none() && day.book.spread.is_none() && day.last.is_none());
    let offer = day.book.sell.unwrap().offer;
    assert_eq!((offer.strike, offer.premium_bps), (400.0, 17));
    assert_eq!(day.day % DAY, 0);
    assert!((day.day..day.day + DAY).contains(&offer.expiry));

    world.offer_options(OptionKind::Call, 1).await;
    let day = option_day(&world);
    // 600 dollars for one BCH less the premium, the fee and the 1,000 satoshis under the dollars.
    assert_eq!(option_quote(&day.book.buy), (601.0, BCH));
    assert_eq!(
        (day.book.spread, day.book.middle),
        (Some(201.66), Some(500.17))
    );
}

#[tokio::test]
async fn the_last_sale_stays_until_its_option_ends() {
    let world = World::new(&[]);
    let mut options = world.offer_options(OptionKind::Put, 2).await;
    world.advance(5 * MINUTE);
    buy(&world, options.remove(0)).await;
    let sold_at = world.now();
    world.advance(MINUTE);
    let sale = |price| LastSale {
        kind: OptionKind::Put,
        price,
        at_ms: sold_at,
    };
    let day = option_day(&world);
    assert_eq!(option_quote(&day.book.sell), (399.34, BCH));
    assert_eq!(day.last, Some(sale(399.34)));

    // Looking at the chain again does not make it a new sale.
    world.app.refresh_options().await;
    assert_eq!(option_day(&world).last, Some(sale(399.34)));

    // The offer that is left ends, and the sale is all there is.
    world.advance(DAY * 1_000);
    let day = option_day(&world);
    assert!(day.book.sell.is_none());
    assert_eq!(day.last, Some(sale(399.34)));
    world.advance(6 * DAY * 1_000);
    assert!(world.app.market().options.is_empty());
}

#[tokio::test]
async fn an_offer_ends_to_the_second() {
    let world = World::new(&[]);
    let option = world.offer_options(OptionKind::Put, 1).await.remove(0);
    world.set_clock(option.terms.offer_end * 1_000 - 1);
    assert!(option_day(&world).book.sell.is_some());
    world.set_clock(option.terms.offer_end * 1_000);
    assert!(world.app.market().options.is_empty());
}

#[tokio::test]
async fn an_offer_that_the_chain_does_not_show_makes_no_price() {
    let world = World::new(&[]);
    let option = world.offer_options(OptionKind::Put, 1).await.remove(0);
    world.chain.forget(&option.coin.txid);
    world.app.refresh_options().await;
    assert_eq!(world.app.market().options.len(), 0);
}

#[tokio::test]
async fn options_that_end_on_one_day_stand_together() {
    let world = World::new(&[]);
    let collateral = option_collateral(OptionKind::Put);
    let mut terms = world.option_terms(OptionKind::Put);
    let midnight = terms.expiry - terms.expiry.rem_euclid(DAY) + DAY;
    for expiry in [midnight - 1, midnight, midnight + DAY - 1] {
        terms.expiry = expiry;
        offer_on(&world, &terms, &collateral).await;
    }
    let market = world.app.market();
    let days = market.options.iter();
    let days = days.map(|option| (option.day, option.book.sell.as_ref().unwrap().satoshis));
    let days: Vec<_> = days.collect();
    assert_eq!(days, [(midnight - DAY, BCH), (midnight, 2 * BCH)]);
}

/// The same offer in each of them costs the same, rounded to the smallest unit of the
/// token: a cent of PUSD, a millionth of MUSD.
#[tokio::test]
async fn each_dollar_has_a_market_of_its_own() {
    let world = on_mainnet(&[("OPTION_DOLLAR", "PUSD,MUSD")]);
    for (symbol, dollar) in [("PUSD", 100), ("MUSD", 1_000_000)] {
        let category = dollar_token(Network::Mainnet, symbol).unwrap().category;
        let real = |assets: &mut Assets, amount: i64| {
            let token = assets.token.as_mut().unwrap();
            (token.category, token.amount) = (category.into(), amount * dollar);
        };
        for kind in [OptionKind::Call, OptionKind::Put] {
            let mut terms = world.option_terms(kind);
            let mut collateral = option_collateral(kind);
            match kind {
                OptionKind::Call => real(&mut terms.strike, 600),
                OptionKind::Put => real(&mut collateral, 400),
            }
            terms.fee = world.app.option_fee(&terms, &collateral).unwrap();
            let coin = TxOutput::holding(&collateral, &world.short.script()).unwrap();
            world.chain.add(payment_of(vec![coin]));
            offer_on(&world, &terms, &collateral).await;
        }
    }
    let options = world.app.market().options;
    let found: Vec<_> = options.iter().map(|option| option.symbol).collect();
    assert_eq!(found, ["PUSD", "MUSD"]);
    let prices = |of: fn(&Book<OptionOffer>) -> &Option<Quote<OptionOffer>>| {
        let prices = options
            .iter()
            .map(|option| option_quote(of(&option.book)).0);
        prices.collect::<Vec<_>>()
    };
    assert_eq!(prices(|book| &book.buy), [601.0, 600.997657]);
    assert_eq!(prices(|book| &book.sell), [399.34, 399.341087]);
}

#[tokio::test]
async fn dust_makes_no_price() {
    let world = World::new(&[]);
    // The right to sell so little for twice what the others pay.
    let dust = offer_small(&world, LEAST_SATOSHIS - 1, 546).await;
    assert!(option_day(&world).book.sell.is_none());
    world.offer_options(OptionKind::Put, 1).await;
    assert_eq!(option_quote(&option_day(&world).book.sell).0, 399.34);
    buy(&world, dust).await;
    assert_eq!(option_day(&world).last, None);
    // One satoshi more is enough.
    let small = offer_small(&world, LEAST_SATOSHIS, 546).await;
    let (price, _) = option_quote(&option_day(&world).book.sell);
    assert!(price > 790.0, "{price}");
    buy(&world, small).await;
    let last = option_day(&world).last.unwrap();
    assert_eq!(last.price, price);
}

#[tokio::test]
async fn a_sale_from_before_this_server_knew_the_option_has_no_time() {
    let world = World::new(&[]);
    let offered = world.offer_options(OptionKind::Put, 1).await.remove(0);
    let hear_of_it = || SubmitOfferRequest {
        transaction_hex: None,
        txid: Some(offered.coin.txid.clone()),
    };
    let watching = world.another_server(&[]);
    watching.submit_options(hear_of_it()).await.unwrap();
    buy(&world, offered.clone()).await;
    world.advance(MINUTE);
    watching.refresh_options().await;
    let seen = watching.market().options.remove(0).last.unwrap();
    assert_eq!((seen.price, seen.at_ms), (399.34, world.now()));

    let late = world.another_server(&[]);
    late.submit_options(hear_of_it()).await.unwrap();
    late.refresh_options().await;
    assert!(late.market().options.is_empty());
}

#[tokio::test]
async fn the_answer_has_the_form_the_documentation_shows() {
    let world = World::new(&[]);
    world.place(Side::Long, 3, 45).await;
    world.offer_options(OptionKind::Put, 1).await;
    let market = json!(world.app.market());
    let now = world.now();
    assert_eq!(
        (&market["network"], &market["asOfMs"]),
        (&json!("chipnet"), &json!(now))
    );
    assert_eq!(
        market["oracle"],
        json!({"price": 400, "atMs": now - 30_000})
    );
    assert_eq!(market["chainlink"], json!(null));
    let sell = json!({"price": 398.2, "satoshis": "7500000", "premiumBps": 45, "place": "auction"});
    assert_eq!(
        market["hedges"][1],
        json!({"seriesId": SERIES, "unitCode": "USD", "days": 7,
            "sell": sell, "buy": null, "spread": null, "middle": null})
    );
    let expiry = world.option_terms(OptionKind::Put).expiry;
    let sell = json!({"price": 399.34, "satoshis": "100000000", "premiumBps": 17,
        "strike": 400, "expiry": expiry});
    let category = &dollars(1).token.unwrap().category;
    assert_eq!(
        market["options"],
        json!([{"category": category, "symbol": "TEST-USD", "day": expiry - expiry % DAY,
            "sell": sell, "buy": null, "spread": null, "middle": null}])
    );
}

#[tokio::test]
async fn spot_orders_say_what_people_pay_for_bch_now() {
    let world = World::new(&[]);
    let spot = || world.app.market().spot.remove(0);
    let empty = spot();
    assert_eq!((empty.symbol, &empty.last), ("TEST-USD", &None));
    assert_eq!((&empty.book.sell, &empty.book.buy), (&None, &None));

    let post = async |side, price, satoshis| {
        let terms = SpotTerms {
            price,
            ..world.spot_terms(side)
        };
        world.place_spot(&terms, satoshis).await
    };
    // Dust on the better price counts together with the next one.
    let few = post(SpotSide::Sell, 40_000, LEAST_SATOSHIS).await;
    let more = post(SpotSide::Sell, 41_000, BCH).await;
    let buyer = post(SpotSide::Buy, 39_000, BCH / 2).await;
    let quote = |quote: &Option<Quote<SpotOffer>>| {
        let quote = quote.as_ref().unwrap();
        (quote.price, quote.satoshis, quote.offer.order_id.clone())
    };
    // A tenth of a percent goes to the site, so buying costs more and selling brings less.
    let now = spot();
    assert_eq!(
        quote(&now.book.buy),
        (400.41, LEAST_SATOSHIS, few.id.clone())
    );
    assert_eq!(quote(&now.book.sell), (389.61, BCH / 2, buyer.id.clone()));
    assert_eq!(
        (now.book.spread, now.book.middle),
        (Some(10.8), Some(395.01))
    );

    let signed = world.sign_spot_fill(&world.long, &[(&few, LEAST_SATOSHIS)]);
    world.app.submit_spot_spends(&signed).await.unwrap();
    let first = world.now();
    let now = spot();
    assert_eq!(quote(&now.book.buy), (410.42, BCH, more.id.clone()));
    let last = |deal, price, at_ms| Some(LastTrade { deal, price, at_ms });
    assert_eq!(now.last, last(Deal::Buy, 400.41, first));
    world.advance(1_000);
    let signed = world.sign_spot_fill(&world.long, &[(&buyer, BCH / 4)]);
    world.app.submit_spot_spends(&signed).await.unwrap();
    assert_eq!(spot().last, last(Deal::Sell, 389.61, world.now()));
    assert_eq!(quote(&spot().book.sell).1, BCH / 4);

    // At its end an order says nothing any more, and the last trade stays.
    world.set_clock(more.terms.end * 1_000);
    let now = spot();
    assert_eq!((&now.book.sell, &now.book.buy), (&None, &None));
    assert!(now.last.is_some());
}

/// A cent of PUSD is one unit, and a cent of MUSD 10,000.
#[tokio::test]
async fn each_dollar_has_spot_orders_of_its_own() {
    let world = on_mainnet(&[("SPOT_DOLLAR", "PUSD,MUSD")]);
    for (symbol, dollar) in [("PUSD", 100), ("MUSD", 1_000_000)] {
        let category = dollar_token(Network::Mainnet, symbol).unwrap().category;
        let terms = SpotTerms {
            category: category.into(),
            price: 400 * dollar,
            ..world.spot_terms(SpotSide::Sell)
        };
        world.place_spot(&terms, BCH).await;
    }
    let spot = world.app.market().spot;
    let prices: Vec<_> = spot
        .iter()
        .map(|spot| (spot.symbol, spot.book.buy.as_ref().unwrap().price))
        .collect();
    assert_eq!(prices, [("PUSD", 400.41), ("MUSD", 400.400401)]);
}
